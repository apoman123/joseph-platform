// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pure mappings of the IBKR adapter (the "Pure mappings" section of
//! `adapters/brokers/ibkr.py`): contracts, order fields, statuses, fills
//! and account-number masking.

use std::sync::LazyLock;

use joseph_execution_core::decimals;
use joseph_execution_core::enums::{OrderSide, OrderState, OrderType, TimeInForce};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{PortResult, VenueFill, VenueOrderRequest, VenueOrderState};
use regex::Regex;
use rust_decimal::Decimal;

use super::model::{Fill, LogEntry, Trade};
use super::wire::Py;
use crate::base;
use crate::pyfloat;

/// IBKR statuses reported as working (`_WORKING`).
pub const WORKING: &[&str] = &["PendingSubmit", "ApiPending", "PreSubmitted", "Submitted"];
/// IBKR statuses of finished orders (`_DONE`).
pub const DONE: &[&str] = &["Filled", "Cancelled", "ApiCancelled", "Inactive"];
/// Transitional statuses never reported as an order state.
pub const TRANSITIONAL: &[&str] = &["PendingCancel", "ValidationError", "ApiUpdate"];
/// Cancel refusals: 135 order id not found, 161 not cancellable, 10147 and
/// 10148 order to cancel not found / not cancellable.
pub const CANCEL_ERRORS: &[i64] = &[135, 161, 10_147, 10_148];
/// Order refusals: 103 duplicate order id, 110 price off the tick grid,
/// 200 no security definition, 201 rejected, 203 security not allowed,
/// 434 zero size.
pub const ORDER_ERRORS: &[i64] = &[103, 110, 200, 201, 203, 434];
/// 202 "order canceled": a cancel, not a rejection.
pub const CANCELED_CODE: i64 = 202;
/// Trade log messages `ib_async` writes for itself (not reasons).
const BOOKKEEPING: &[&str] = &["Modify", "Modified"];
/// Maximum order age for which IBKR's open and completed-order lists are
/// trusted to prove an order's absence.
pub const COMPLETED_WINDOW_MS: i64 = 12 * 3_600_000;
/// How long an order IBKR still shows as working after a cancel request is
/// reported as "cancel pending".
pub const CANCEL_GRACE_MS: i64 = 30_000;

/// IBKR account numbers: a one- to three-letter prefix (U individual, DU
/// paper, F and DF advisor, I and DI broker) followed by digits.
static ACCOUNT_NUMBER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[A-Z]{1,3}\d{5,}\b").expect("the account-number pattern is valid")
});

/// Primary exchange by lower-case listing exchange.
const PRIMARY_BY_LISTING: &[(&str, &str)] = &[
    ("nasdaq", "NASDAQ"),
    ("nyse", "NYSE"),
    ("nyse arca", "ARCA"),
    ("arca", "ARCA"),
    ("nyse american", "AMEX"),
    ("amex", "AMEX"),
    ("cboe bzx", "BATS"),
    ("bats", "BATS"),
];
/// Primary exchange by Joseph venue.
const PRIMARY_BY_VENUE: &[(&str, &str)] =
    &[("nasdaq", "NASDAQ"), ("nyse", "NYSE"), ("cboe", "BATS")];
/// Joseph venue by IBKR primary exchange.
const VENUE_BY_PRIMARY: &[(&str, &str)] = &[
    ("NASDAQ", "nasdaq"),
    ("ISLAND", "nasdaq"),
    ("NYSE", "nyse"),
    ("ARCA", "nyse"),
    ("AMEX", "nyse"),
    ("BATS", "cboe"),
];

/// Looks `key` up in `table`.
fn lookup(table: &[(&str, &'static str)], key: &str) -> Option<&'static str> {
    table.iter().find(|(k, _)| *k == key).map(|(_, v)| *v)
}

/// Returns the Joseph venue of IBKR primary exchange `primary` (upper-cased).
pub fn venue_by_primary(primary: &str) -> Option<&'static str> {
    lookup(VENUE_BY_PRIMARY, &primary.to_uppercase())
}

/// Maps `listing_exchange` (e.g. `NYSE Arca`) or else `venue` to the IBKR
/// `primaryExchange`.
///
/// # Errors
///
/// `UNSUPPORTED` for venues IBKR is not used for here.
pub fn primary_exchange(listing_exchange: Option<&str>, venue: &str) -> PortResult<String> {
    if let Some(listing) = listing_exchange.filter(|l| !l.is_empty())
        && let Some(code) = lookup(PRIMARY_BY_LISTING, &listing.trim().to_lowercase())
    {
        return Ok(code.to_owned());
    }
    lookup(PRIMARY_BY_VENUE, venue)
        .map(str::to_owned)
        .ok_or_else(|| {
            ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("Interactive Brokers is not configured for {venue} listings"),
            )
        })
}

/// Converts Joseph `symbol` (`BRK.B`) to IBKR form (`BRK B`).
pub fn ib_symbol(symbol: &str) -> String {
    symbol.replace(['.', '/'], " ")
}

/// Converts IBKR `symbol` (`BRK B`) back to Joseph form (`BRK.B`).
pub fn joseph_symbol(symbol: &str) -> String {
    symbol.replace(' ', ".")
}

/// Returns `price` as a decimal printed in plain notation (`plain`), so
/// `6E+2` never reaches the gateway.
pub fn plain(price: Decimal) -> Py {
    Py::Dec(decimals::fmt(price).parse().unwrap_or(price))
}

/// Maps `request` for IBKR `account` to `ib_async.Order` fields.
///
/// # Errors
///
/// `UNSUPPORTED_ORDER_TYPE` for FOK and other unused time in force values,
/// `INVALID_LOT_SIZE` for fractional shares (nothing is sent).
pub fn order_fields(
    request: &VenueOrderRequest,
    account: &str,
) -> PortResult<Vec<(&'static str, Py)>> {
    let tif = match request.time_in_force {
        TimeInForce::Day => "DAY",
        TimeInForce::Gtc => "GTC",
        TimeInForce::Ioc => "IOC",
        other => {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                format!(
                    "time in force {} is not used with Interactive Brokers (DAY, GTC or IOC)",
                    other.as_str()
                ),
            ));
        }
    };
    if !decimals::is_multiple(request.quantity_base, Decimal::ONE) {
        return Err(ExecutionError::adapter_unavailable(
            ErrorCode::InvalidLotSize,
            "IBKR stock orders are in whole shares",
        ));
    }
    let order_type = match request.order_type {
        OrderType::Market => "MKT",
        OrderType::Limit => "LMT",
        OrderType::StopMarket => "STP",
        OrderType::StopLimit => "STP LMT",
    };
    let action = if request.side == OrderSide::Buy {
        "BUY"
    } else {
        "SELL"
    };
    let quantity: i64 = request
        .quantity_base
        .trunc()
        .to_string()
        .parse()
        .unwrap_or(0);
    let mut fields = vec![
        ("action", Py::Str(action.to_owned())),
        ("totalQuantity", Py::Int(quantity)),
        ("orderType", Py::Str(order_type.to_owned())),
        ("tif", Py::Str(tif.to_owned())),
        ("outsideRth", Py::Bool(request.outside_rth)),
        ("orderRef", Py::Str(request.client_order_id.clone())),
        ("account", Py::Str(account.to_owned())),
        ("transmit", Py::Bool(true)),
    ];
    let price = |value: Option<Decimal>| value.map_or(Py::None, plain);
    if matches!(request.order_type, OrderType::Limit | OrderType::StopLimit) {
        fields.push(("lmtPrice", price(request.limit_price)));
    }
    if matches!(
        request.order_type,
        OrderType::StopMarket | OrderType::StopLimit
    ) {
        fields.push(("auxPrice", price(request.trigger_price)));
    }
    Ok(fields)
}

/// Masks IBKR account numbers in free `text` (such as a TWS message):
/// every `known` number, longest first in one pass, then every word
/// shaped like an IBKR account number, by its [`base::mask`] form.
pub fn mask_accounts<'a>(text: &str, known: impl IntoIterator<Item = &'a str>) -> String {
    let mut numbers: Vec<&str> = known.into_iter().filter(|n| !n.is_empty()).collect();
    numbers.sort_unstable();
    numbers.dedup();
    numbers.sort_by_key(|n| std::cmp::Reverse(n.len()));
    let mut text = text.to_owned();
    if !numbers.is_empty() {
        let pattern = numbers
            .iter()
            .map(|n| regex::escape(n))
            .collect::<Vec<_>>()
            .join("|");
        if let Ok(known) = Regex::new(&pattern) {
            text = known
                .replace_all(&text, |caps: &regex::Captures<'_>| base::mask(&caps[0]))
                .into_owned();
        }
    }
    ACCOUNT_NUMBER
        .replace_all(&text, |caps: &regex::Captures<'_>| base::mask(&caps[0]))
        .into_owned()
}

/// Returns whether log `entry` says nothing about a cancel or
/// modification: a fill (`Fill 10.0@190.01`) or a warning (`ib_async` logs
/// warnings with status `ValidationError`).
fn skipped(entry: &LogEntry) -> bool {
    entry.message.starts_with("Fill ")
        || (entry.status == "ValidationError" && entry.error_code != 0)
}

/// Returns whether entry `index` of `log` is IBKR refusing a cancel or a
/// modification. `ib_async` marks a trade `Cancelled` on any non-warning
/// order error, including a refused cancel ([`CANCEL_ERRORS`]) and an
/// error answering a modification (the entry before it, fills and
/// warnings aside, is `Modify`); either leaves the order as it was.
fn refusal_at(log: &[LogEntry], index: usize) -> bool {
    let entry = &log[index];
    if entry.error_code == 0 || entry.status != "Cancelled" {
        return false;
    }
    if CANCEL_ERRORS.contains(&entry.error_code) {
        return true;
    }
    log[..index]
        .iter()
        .rev()
        .find(|earlier| !skipped(earlier))
        .is_some_and(|earlier| earlier.message == "Modify")
}

/// Returns whether `trade` is `Cancelled` only by a refused cancel or
/// modification (its latest log entry).
pub fn refused(trade: &Trade) -> bool {
    trade.status.status == "Cancelled"
        && !trade.log.is_empty()
        && refusal_at(&trade.log, trade.log.len() - 1)
}

/// Returns the status a refused cancel or modification left in place: the
/// status of the entry before the refusal, fills and warnings aside
/// (`PendingCancel` after a cancel request, the working status of the
/// `Modify` entry after a modification); `PendingCancel` when none.
pub fn status_before_refusal(trade: &Trade) -> String {
    let earlier = trade.log.len().saturating_sub(1);
    trade.log[..earlier]
        .iter()
        .rev()
        .find(|entry| !skipped(entry))
        .map_or_else(|| "PendingCancel".to_owned(), |entry| entry.status.clone())
}

/// Returns whether IBKR answered the modification logged at index
/// `marker` of the log of `trade`: an entry after it reports a status
/// (`Modified` or a status change); fills, warnings and errors do not.
pub fn answered(trade: &Trade, marker: usize) -> bool {
    trade
        .log
        .iter()
        .skip(marker + 1)
        .any(|entry| entry.error_code == 0 && !skipped(entry))
}

/// Returns the error code of the latest error entry of `trade`, 0 when
/// none; refused cancels and modifications are skipped (they did not end
/// the order).
pub fn last_error(trade: &Trade) -> i64 {
    (0..trade.log.len())
        .rev()
        .find(|&i| trade.log[i].error_code != 0 && !refusal_at(&trade.log, i))
        .map_or(0, |i| trade.log[i].error_code)
}

/// Returns the latest log message of `trade` that can explain an order's
/// end: `ib_async`'s own bookkeeping (`Modify`, `Modified`, fills) and
/// refused cancels and modifications are skipped.
pub fn last_message(trade: &Trade) -> Option<String> {
    (0..trade.log.len())
        .rev()
        .find(|&i| {
            let message = &trade.log[i].message;
            !message.is_empty()
                && !BOOKKEEPING.contains(&message.as_str())
                && !message.starts_with("Fill ")
                && !refusal_at(&trade.log, i)
        })
        .map(|i| trade.log[i].message.clone())
}

/// Returns the filled shares of `trade`.
pub fn exact_filled(trade: &Trade) -> Decimal {
    pyfloat::to_decimal(trade.status.filled).unwrap_or(Decimal::ZERO)
}

/// Maps the IBKR status of `trade` to a venue state, `None` for
/// transitional or unknown statuses. `ib_async` marks an order whose
/// placement failed as `Cancelled` with the error in the log, so a
/// `Cancelled` order with a non-202 error (from the log, else
/// `error_code`) and no fill is a rejection. It also marks a trade
/// `Cancelled` when IBKR refuses a cancel or a modification ([`refused`]);
/// such an order was not canceled, so its state is unknown (`None`).
pub fn map_status(trade: &Trade, error_code: i64) -> Option<OrderState> {
    let status = trade.status.status.as_str();
    let filled = exact_filled(trade);
    if WORKING.contains(&status) {
        return Some(if filled > Decimal::ZERO {
            OrderState::PartiallyFilled
        } else {
            OrderState::Acknowledged
        });
    }
    match status {
        "Filled" => Some(OrderState::Filled),
        "Cancelled" | "ApiCancelled" => {
            if refused(trade) {
                return None;
            }
            let code = match last_error(trade) {
                0 => error_code,
                code => code,
            };
            if filled.is_zero() && code != 0 && code != CANCELED_CODE {
                Some(OrderState::Rejected)
            } else {
                Some(OrderState::Canceled)
            }
        }
        "Inactive" => Some(OrderState::Rejected),
        _ => None,
    }
}

/// Builds the venue state of `trade` at `now_ms`: the reason of rejected
/// and canceled orders is the latest log message with account numbers
/// (`known_accounts` and IBKR-shaped words) masked; `None` for
/// transitional statuses.
pub fn venue_state<'a>(
    trade: &Trade,
    now_ms: i64,
    error_code: i64,
    known_accounts: impl IntoIterator<Item = &'a str>,
) -> Option<VenueOrderState> {
    let status = map_status(trade, error_code)?;
    let perm_id = trade.order.int("permId");
    let exchange_id = if perm_id != 0 {
        perm_id
    } else {
        trade.order.int("orderId")
    };
    let reason = match last_message(trade) {
        Some(message) if matches!(status, OrderState::Rejected | OrderState::Canceled) => {
            Some(mask_accounts(&message, known_accounts))
        }
        _ => None,
    };
    Some(VenueOrderState {
        client_order_id: trade.order.text("orderRef"),
        exchange_order_id: (exchange_id != 0).then(|| exchange_id.to_string()),
        status,
        filled_base: exact_filled(trade),
        reason,
        ts_ms: now_ms,
    })
}

/// Returns the Joseph fill id of IBKR execution `exec_id`: IBKR corrects an
/// execution by re-sending it with the last segment incremented, so the id
/// without that segment ignores corrections instead of double counting.
pub fn fill_id(exec_id: &str) -> String {
    match exec_id.rsplit_once('.') {
        Some((head, _)) if head.matches('.').count() >= 2 => format!("ibkr-{head}"),
        _ => format!("ibkr-{exec_id}"),
    }
}

/// Maps `fill` to a venue fill (fee 0 until the commission report
/// arrives).
pub fn venue_fill(fill: &Fill) -> VenueFill {
    let execution = &fill.execution;
    let report = &fill.commission;
    let has_report = !report.exec_id.is_empty();
    let decimal = |value: f64| pyfloat::to_decimal(value).unwrap_or(Decimal::ZERO);
    let fee_asset = if report.currency.is_empty() {
        "USD".to_owned()
    } else {
        report.currency.clone()
    };
    VenueFill {
        exchange_fill_id: fill_id(&execution.exec_id),
        client_order_id: execution.order_ref.clone(),
        price: decimal(execution.price),
        quantity_base: decimal(execution.shares),
        fee: if has_report {
            decimal(report.commission)
        } else {
            Decimal::ZERO
        },
        fee_asset,
        // IBKR lastLiquidity: 1 added liquidity, 2 removed, 3 routed out.
        liquidity: if execution.last_liquidity == 1 {
            "maker"
        } else {
            "taker"
        }
        .to_owned(),
        ts_ms: fill.time_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks contract naming (Python `test_contract_naming`).
    #[test]
    fn contract_naming() {
        assert_eq!(
            primary_exchange(Some("Nasdaq"), "nasdaq").unwrap(),
            "NASDAQ"
        );
        assert_eq!(primary_exchange(Some("NYSE Arca"), "nyse").unwrap(), "ARCA");
        assert_eq!(
            primary_exchange(Some("NYSE American"), "nyse").unwrap(),
            "AMEX"
        );
        assert_eq!(primary_exchange(None, "nyse").unwrap(), "NYSE");
        assert_eq!(primary_exchange(Some("Cboe"), "nasdaq").unwrap(), "NASDAQ");
        assert_eq!(primary_exchange(Some("Cboe BZX"), "cboe").unwrap(), "BATS");
        assert_eq!(primary_exchange(None, "cboe").unwrap(), "BATS");
        assert!(primary_exchange(None, "twse").unwrap_err().is_unavailable());
        assert_eq!(ib_symbol("BRK.B"), "BRK B");
        assert_eq!(joseph_symbol("BRK B"), "BRK.B");
        assert_eq!(
            fill_id("0000e0d5.65f1a2b3.01.02"),
            "ibkr-0000e0d5.65f1a2b3.01"
        );
        assert_eq!(fill_id("abc"), "ibkr-abc");
    }

    /// Checks account masking in TWS text.
    #[test]
    fn masks_accounts() {
        assert_eq!(
            mask_accounts("account DU1234567 is not permitted", []),
            "account ***4567 is not permitted"
        );
        assert_eq!(
            mask_accounts("acct XY12 and XY123", ["XY123", "XY12"]),
            "acct *** and ***Y123"
        );
    }
}
