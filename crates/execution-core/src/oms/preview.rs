// SPDX-License-Identifier: MIT
//! Order normalization, cost estimates and signed preview tokens.

use hmac::{Hmac, Mac};
use rust_decimal::Decimal;
use serde_json::Value;
use sha2::Sha256;

use crate::decimals::{self, BPS, fmt};
use crate::domain::equities;
use crate::domain::intents::{Bracket, OrderIntentRequest, StopLossSpec, TakeProfitSpec};
use crate::domain::market::{BookView, InstrumentMeta, MarketQuote};
use crate::enums::{OrderSide, OrderType, TimeInForce};
use crate::error::{ErrorCode, ExecutionError};
use crate::ids;

/// Fee assumptions for estimates; Taiwan securities use
/// [`equities::taiwan_fee`] instead.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FeeSchedule {
    /// Maker fee in basis points (POST_ONLY orders).
    pub maker_bps: Decimal,
    /// Taker fee in basis points (every other order).
    pub taker_bps: Decimal,
}

impl Default for FeeSchedule {
    /// Returns 2 bps maker and 5 bps taker.
    fn default() -> Self {
        Self {
            maker_bps: Decimal::from(2),
            taker_bps: Decimal::from(5),
        }
    }
}

/// Cost estimates of an order; `None` when unknowable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimates {
    /// Expected execution price.
    pub reference_price: Option<Decimal>,
    /// Quantity x reference price x contract multiplier.
    pub notional: Option<Decimal>,
    /// Estimated fee in the quote currency.
    pub fee: Option<Decimal>,
    /// Estimated market-order slippage in percent.
    pub slippage_pct: Option<Decimal>,
    /// `notional / leverage + fee`; 0 for reduce-only.
    pub margin_required: Option<Decimal>,
}

/// Rounds the quantity of `request` down to the lot of `instrument` and its
/// prices to the nearest tick at each price; returns the normalized request
/// (token cleared) and one warning per changed value.
///
/// # Errors
///
/// `INVALID_LOT_SIZE` when the quantity rounds to zero.
pub fn normalize(
    request: &OrderIntentRequest,
    instrument: &InstrumentMeta,
) -> Result<(OrderIntentRequest, Vec<String>), ExecutionError> {
    let mut warnings = Vec::new();
    let qty = decimals::floor_to_step(request.quantity_base, instrument.lot_size)?;
    if qty != request.quantity_base {
        warnings.push(format!(
            "Quantity rounded down to {} (lot size {}).",
            fmt(qty),
            fmt(instrument.lot_size)
        ));
    }
    let mut price =
        |value: Option<Decimal>, label: &str| -> Result<Option<Decimal>, ExecutionError> {
            let Some(value) = value else {
                return Ok(None);
            };
            let tick = instrument.tick_for(value);
            let rounded = decimals::round_to_step(value, tick)?;
            if rounded != value {
                warnings.push(format!(
                    "{label} rounded to {} (tick {}).",
                    fmt(rounded),
                    fmt(tick)
                ));
            }
            Ok(Some(rounded))
        };
    let mut bracket = Bracket::default();
    if let Some(stop) = &request.bracket.stop_loss {
        let trigger = price(Some(stop.trigger), "Stop-loss")?.unwrap_or(stop.trigger);
        bracket.stop_loss = Some(StopLossSpec {
            trigger,
            basis: stop.basis,
        });
    }
    for leg in &request.bracket.take_profit {
        let trigger = price(Some(leg.trigger), "Take-profit")?.unwrap_or(leg.trigger);
        bracket.take_profit.push(TakeProfitSpec {
            trigger,
            fraction: leg.fraction,
        });
    }
    if qty <= Decimal::ZERO {
        return Err(ExecutionError::new(
            ErrorCode::InvalidLotSize,
            format!(
                "quantity rounds to zero with lot size {}",
                fmt(instrument.lot_size)
            ),
        ));
    }
    let limit_price = price(request.limit_price, "Limit price")?;
    let trigger_price = price(request.trigger_price, "Trigger price")?;
    let normalized = OrderIntentRequest {
        quantity_base: qty,
        limit_price,
        trigger_price,
        bracket,
        preview_token: None,
        ..request.clone()
    };
    Ok((normalized, warnings))
}

/// Estimates execution price, notional, fee, slippage and margin of
/// `request` with `instrument`, `quote`, `book` and `fees` at `now_ms`.
///
/// Market orders walk a fresh book, falling back to the best opposite
/// quote and then the reference price; other orders use their limit, else
/// trigger, price.
pub fn estimate(
    request: &OrderIntentRequest,
    instrument: Option<&InstrumentMeta>,
    quote: Option<&MarketQuote>,
    book: Option<&BookView>,
    fees: &FeeSchedule,
    now_ms: i64,
) -> Estimates {
    let mut slippage = None;
    let reference = if request.order_type == OrderType::Market {
        let mut reference = None;
        if let Some(book) = book.filter(|b| !b.stale) {
            reference = book.walk(request.side, request.quantity_base);
            slippage = book.slippage_pct(request.side, request.quantity_base);
        }
        if reference.is_none()
            && let Some(quote) = quote
        {
            let best = match request.side {
                OrderSide::Buy => quote.best_ask,
                OrderSide::Sell => quote.best_bid,
            };
            reference = best
                .filter(|p| !p.is_zero())
                .or_else(|| quote.reference_price());
        }
        reference
    } else {
        request.price_hint()
    };
    let (Some(reference), Some(instrument)) = (reference, instrument) else {
        return Estimates {
            reference_price: reference,
            notional: None,
            fee: None,
            slippage_pct: slippage,
            margin_required: None,
        };
    };
    let notional = request.quantity_base * reference * instrument.contract_multiplier;
    let rate = if request.time_in_force == TimeInForce::PostOnly {
        fees.maker_bps
    } else {
        fees.taker_bps
    };
    let mut fee = notional * rate / BPS;
    let venue = equities::parse_instrument_id(&request.instrument_id).venue;
    if equities::is_taiwan(&venue) {
        fee = equities::taiwan_fee(
            request.side,
            notional,
            equities::taiwan_tax_class(&request.instrument_id, Some(instrument.asset_class)),
            now_ms,
            false,
        );
    }
    let margin = if request.reduce_only {
        Decimal::ZERO
    } else {
        decimals::py_add(decimals::py_div(notional, request.leverage), fee)
    };
    Estimates {
        reference_price: Some(reference),
        notional: Some(notional),
        fee: Some(fee),
        slippage_pct: slippage,
        margin_required: Some(margin),
    }
}

/// Issues and verifies HMAC-SHA256 preview tokens.
///
/// A token binds the tenant, the normalized request and an expiry, so a
/// confirmed order cannot differ from what the user previewed. Its form is
/// `<expires_at_ms>.<hex HMAC-SHA256>`, identical to Python's.
#[derive(Clone)]
pub struct PreviewSigner {
    /// Server-side HMAC key (never sent to clients).
    secret: Vec<u8>,
    /// Token lifetime in milliseconds.
    pub ttl_ms: i64,
}

impl std::fmt::Debug for PreviewSigner {
    /// Writes the signer without its secret.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewSigner")
            .field("ttl_ms", &self.ttl_ms)
            .finish_non_exhaustive()
    }
}

impl PreviewSigner {
    /// Returns a signer keyed by `secret` issuing tokens valid `ttl_ms`.
    pub fn new(secret: &[u8], ttl_ms: i64) -> Self {
        Self {
            secret: secret.to_vec(),
            ttl_ms,
        }
    }

    /// Computes the hex MAC over `tenant_id`, `expires_at_ms` and `request`
    /// (its preview token ignored).
    fn mac(&self, tenant_id: &str, request: &OrderIntentRequest, expires_at_ms: i64) -> String {
        let mut body = request.to_contract();
        if let Value::Object(map) = &mut body {
            map.remove("preview_token");
        }
        let message = format!("{tenant_id}|{expires_at_ms}|{}", ids::canonical_json(&body));
        // HMAC accepts keys of any length, so construction cannot fail.
        let mut mac = Hmac::<Sha256>::new_from_slice(&self.secret)
            .unwrap_or_else(|_| unreachable!("HMAC-SHA256 accepts keys of any length"));
        mac.update(message.as_bytes());
        mac.finalize()
            .into_bytes()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }

    /// Creates a token for `tenant_id` and `request` expiring `ttl_ms`
    /// after `now_ms`; returns `(token, expires_at_ms)`.
    pub fn sign(
        &self,
        tenant_id: &str,
        request: &OrderIntentRequest,
        now_ms: i64,
    ) -> (String, i64) {
        let expires = now_ms + self.ttl_ms;
        (
            format!("{expires}.{}", self.mac(tenant_id, request, expires)),
            expires,
        )
    }

    /// Verifies `token` against `request` of `tenant_id` at `now_ms`; the
    /// MAC is checked before the expiry, and a token is still valid at
    /// exactly its expiry.
    ///
    /// # Errors
    ///
    /// `PREVIEW_REQUIRED` for a malformed or mismatching token,
    /// `PREVIEW_EXPIRED` when it lapsed.
    pub fn verify(
        &self,
        tenant_id: &str,
        request: &OrderIntentRequest,
        token: &str,
        now_ms: i64,
    ) -> Result<(), ExecutionError> {
        let (expires_text, mac) = token.split_once('.').unwrap_or((token, ""));
        let expires: i64 = expires_text.trim().parse().map_err(|_| {
            ExecutionError::new(ErrorCode::PreviewRequired, "malformed preview token")
        })?;
        let expected = self.mac(tenant_id, request, expires);
        if !constant_time_eq(expected.as_bytes(), mac.as_bytes()) {
            return Err(ExecutionError::new(
                ErrorCode::PreviewRequired,
                "order differs from the previewed order; preview again",
            ));
        }
        if now_ms > expires {
            return Err(ExecutionError::new(
                ErrorCode::PreviewExpired,
                "preview expired; preview again",
            ));
        }
        Ok(())
    }
}

/// Compares `left` and `right` without an early exit on the first
/// differing byte.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.iter()
        .zip(right)
        .fold(0_u8, |acc, (a, b)| acc | (a ^ b))
        == 0
}
