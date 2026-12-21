// SPDX-License-Identifier: MIT
//! OKX spot pairs from `GET /api/v5/public/instruments?instType=SPOT` and
//! USDT-margined linear perpetual swaps from `instType=SWAP`, as the Python
//! adapter's `parse_instrument` and `parse_swap` list them: the spot pairs
//! first, then the swaps. Swap sizes are in the base currency (contracts
//! times `ctVal` and `ctMult`); inverse and USDC swaps are not listed, as
//! the swap candle feed serves only `BASE-USDT-SWAP`. A failed swap listing
//! keeps the previous swaps and never fails the spot pairs, as in Python.

use super::{
    Body, VenueListing, canonical_coin, coin_class, decimal, get, get_json, nonzero,
    optional_decimal, required, text,
};
use crate::http;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::Value;
use std::sync::{Arc, Mutex, PoisonError};

/// Public REST origin.
pub const DEFAULT_ORIGIN: &str = "https://www.okx.com";

/// Returns the contract status of an OKX `state`.
fn status(state: &str) -> &'static str {
    match state {
        "live" => "TRADING",
        "suspend" => "HALTED",
        "preopen" | "test" => "PRE_LAUNCH",
        _ => "UNKNOWN",
    }
}

/// Converts one spot `row` fetched at `now_ms`.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Value, MarketError> {
    let inst_id = required(row, "instId")?;
    let base = canonical_coin(&required(row, "baseCcy")?);
    let quote = required(row, "quoteCcy")?.to_uppercase();
    let lot = decimal(get(row, "lotSz").unwrap_or(&Value::String("1".into())))?;
    Ok(Body {
        venue: Venue::Okx,
        market_type: MarketType::Spot,
        venue_market_id: inst_id.clone(),
        canonical_base: base.clone(),
        settlement: quote.clone(),
        quote,
        display_symbol: inst_id,
        tick_size: decimal(get(row, "tickSz").unwrap_or(&Value::String("0.01".into())))?,
        lot_size: lot,
        min_qty: nonzero(optional_decimal(row.get("minSz"))?).unwrap_or(lot),
        max_qty: None,
        min_notional: None,
        contract_multiplier: Decimal::ONE,
        linear: true,
        status: status(&text(row.get("state"))),
        funding_interval_hours: None,
        max_leverage: None,
        asset_class: coin_class(&base),
        source: "okx.rest",
        as_of_ms: now_ms,
        name: None,
        calendar: "24x7",
        listing_exchange: None,
        tick_ladder: Vec::new(),
    }
    .into_value())
}

/// Converts one swap `row` fetched at `now_ms`, or returns None for a swap
/// that is not a USDT-margined linear perpetual.
pub fn parse_swap_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    let inst_id = required(row, "instId")?;
    if !inst_id.ends_with("-USDT-SWAP") || text(row.get("ctType")) != "linear" {
        return Ok(None);
    }
    let underlying = get(row, "uly").map_or_else(|| inst_id.clone(), |uly| text(Some(uly)));
    let underlying = underlying.split('-').next().unwrap_or_default().to_owned();
    let base = canonical_coin(&get(row, "ctValCcy").map_or(underlying, |ccy| text(Some(ccy))));
    let one = Value::String("1".into());
    let size =
        decimal(get(row, "ctVal").unwrap_or(&one))? * decimal(get(row, "ctMult").unwrap_or(&one))?;
    let lot = decimal(get(row, "lotSz").unwrap_or(&one))?;
    let settlement = get(row, "settleCcy")
        .map_or_else(|| "USDT".to_owned(), |ccy| text(Some(ccy)))
        .to_uppercase();
    Ok(Some(
        Body {
            venue: Venue::Okx,
            market_type: MarketType::Perp,
            venue_market_id: inst_id.clone(),
            canonical_base: base.clone(),
            quote: "USDT".into(),
            settlement,
            display_symbol: inst_id,
            tick_size: decimal(get(row, "tickSz").unwrap_or(&Value::String("0.01".into())))?,
            lot_size: lot * size,
            min_qty: nonzero(optional_decimal(row.get("minSz"))?).unwrap_or(lot) * size,
            max_qty: None,
            min_notional: None,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status: status(&text(row.get("state"))),
            funding_interval_hours: None,
            max_leverage: optional_decimal(row.get("lever"))?,
            asset_class: coin_class(&base),
            source: "okx.rest",
            as_of_ms: now_ms,
            name: None,
            calendar: "24x7",
            listing_exchange: None,
            tick_ladder: Vec::new(),
        }
        .into_value(),
    ))
}

/// Returns the `data` rows of an instruments `payload`, or Unavailable when
/// its `code` is not `"0"`.
fn rows(payload: &Value) -> Result<Vec<Value>, MarketError> {
    if text(payload.get("code")) != "0" {
        return Err(MarketError::Unavailable);
    }
    Ok(get(payload, "data")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default())
}

/// Converts the spot instruments `payload` fetched at `now_ms`, or returns
/// Unavailable when its `code` is not `"0"`.
pub fn parse(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let bodies = rows(payload)?
        .iter()
        .map(|row| parse_row(row, now_ms))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(super::unique(bodies))
}

/// Converts the swap instruments `payload` fetched at `now_ms` to the USDT
/// perpetuals, or returns Unavailable when its `code` is not `"0"`.
pub fn parse_swaps(payload: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    let mut bodies = Vec::new();
    for row in rows(payload)? {
        if let Some(body) = parse_swap_row(&row, now_ms)? {
            bodies.push(body);
        }
    }
    Ok(super::unique(bodies))
}

/// Lists OKX spot pairs and USDT perpetual swaps.
pub struct OkxListing {
    /// Bounded HTTP client.
    client: reqwest::Client,
    /// REST origin, such as [`DEFAULT_ORIGIN`].
    origin: String,
    /// Swaps of the last successful swap listing.
    swaps: Mutex<Vec<Value>>,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl OkxListing {
    /// Lists from `origin`, stamping fetch times with `clock`. Returns
    /// Unavailable when the HTTP client cannot initialize.
    pub fn new(origin: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            client: http::client()?,
            origin: origin.into(),
            swaps: Mutex::default(),
            clock,
        })
    }
}

impl VenueListing for OkxListing {
    /// Returns OKX.
    fn venue(&self) -> Venue {
        Venue::Okx
    }

    /// Fetches and parses the spot pairs, then the swaps.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let url = format!("{}/api/v5/public/instruments", self.origin);
            let spot = get_json(&self.client, &url, &[("instType", "SPOT".into())]).await?;
            let now_ms = self.clock.now_ms();
            let mut bodies = parse(&spot, now_ms)?;
            let listed = match get_json(&self.client, &url, &[("instType", "SWAP".into())]).await {
                Ok(swaps) => parse_swaps(&swaps, now_ms),
                Err(err) => Err(err),
            };
            let mut kept = self.swaps.lock().unwrap_or_else(PoisonError::into_inner);
            match listed {
                Ok(swaps) => *kept = swaps,
                Err(err) => eprintln!("okx swap listing failed: {err}"),
            }
            bodies.extend(kept.iter().cloned());
            Ok(bodies)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};

    /// Lists the sample spot pairs and USDT swaps like the Python adapter.
    #[test]
    fn matches_python_goldens() {
        let payload: Value =
            serde_json::from_str(include_str!("../../fixtures/okx/instruments_spot.json")).unwrap();
        let swaps: Value =
            serde_json::from_str(include_str!("../../fixtures/okx/instruments_swap.json")).unwrap();
        let mut bodies = parse(&payload, NOW_MS).unwrap();
        bodies.extend(parse_swaps(&swaps, NOW_MS).unwrap());
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "okx:perp:BTC-USDT-SWAP")
        );
        assert!(
            !bodies
                .iter()
                .any(|body| body["instrument_id"] == "okx:perp:BTC-USD-SWAP")
        );
        assert_matches(&bodies, include_str!("../../fixtures/listings/okx.json"));
        assert!(parse(&serde_json::json!({"code": "50011", "data": []}), NOW_MS).is_err());
    }
}
