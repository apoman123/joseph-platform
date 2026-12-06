// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The `ib_async` objects the adapter reads: `Trade`, `OrderStatus`,
//! `TradeLogEntry`, `Fill` and `Position`.
//!
//! `ib_async` keeps live, mutable `Trade` objects that its wrapper updates
//! in place and that the Python adapter holds references to; [`TradeRef`]
//! and [`FillRef`] keep that identity (a reference outlives a session
//! reset exactly as a Python reference does).

use std::sync::{Arc, Mutex};

use jiff::civil::DateTime;
use jiff::tz::TimeZone;

use super::wire::{CommissionReport, Contract, Execution, Order};

/// A shared, live `ib_async.Trade`.
pub type TradeRef = Arc<Mutex<Trade>>;

/// A shared, live `ib_async.Fill`.
pub type FillRef = Arc<Mutex<Fill>>;

/// IBKR statuses of finished orders (`OrderStatus.DoneStates`).
pub const DONE_STATES: &[&str] = &["Filled", "Cancelled", "ApiCancelled", "Inactive"];

/// An `ib_async.OrderStatus`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OrderStatus {
    /// Order id.
    pub order_id: i64,
    /// Status text (`PendingSubmit`, `Submitted`, `Filled`, ...).
    pub status: String,
    /// Filled shares.
    pub filled: f64,
    /// Remaining shares.
    pub remaining: f64,
    /// Average fill price.
    pub avg_fill_price: f64,
    /// Permanent id.
    pub perm_id: i64,
    /// Parent id.
    pub parent_id: i64,
    /// Last fill price.
    pub last_fill_price: f64,
    /// API client id.
    pub client_id: i64,
    /// Why the order is held.
    pub why_held: String,
    /// Market cap price.
    pub mkt_cap_price: f64,
}

/// An `ib_async.TradeLogEntry`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogEntry {
    /// Status at the time of the entry.
    pub status: String,
    /// Message (`Modify`, `Fill 10.0@190.01`, `Error 201, reqId ...`).
    pub message: String,
    /// TWS error code, 0 when none.
    pub error_code: i64,
}

/// An `ib_async.Trade`.
#[derive(Debug, Clone)]
pub struct Trade {
    /// Contract.
    pub contract: Contract,
    /// Order (updated in place).
    pub order: Order,
    /// Status (updated in place).
    pub status: OrderStatus,
    /// Fills of the trade.
    pub fills: Vec<FillRef>,
    /// Log of status changes, fills and errors.
    pub log: Vec<LogEntry>,
}

impl Trade {
    /// Returns whether the order is finished (`Trade.isDone`).
    pub fn is_done(&self) -> bool {
        DONE_STATES.contains(&self.status.status.as_str())
    }
}

/// An `ib_async.Fill`.
#[derive(Debug, Clone)]
pub struct Fill {
    /// Contract.
    pub contract: Contract,
    /// Execution.
    pub execution: Execution,
    /// Commission report (empty until IBKR reports it; updated in place).
    pub commission: CommissionReport,
    /// Execution time, epoch milliseconds.
    pub time_ms: i64,
}

/// An `ib_async.Position`.
#[derive(Debug, Clone, PartialEq)]
pub struct Position {
    /// Account number.
    pub account: String,
    /// Contract.
    pub contract: Contract,
    /// Signed position.
    pub position: f64,
    /// Average cost.
    pub avg_cost: f64,
}

/// Parses `local` (`%Y%m%d%H:%M:%S` after `ib_async`'s clean-up, e.g.
/// `2026010514:30:00`).
fn civil(local: &str) -> Option<DateTime> {
    let bytes = local.as_bytes();
    if bytes.len() != 16 || bytes[10] != b':' || bytes[13] != b':' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| -> Option<i16> {
        let part = local.get(range)?;
        if part.chars().all(|c| c.is_ascii_digit()) {
            part.parse().ok()
        } else {
            None
        }
    };
    let year = number(0..4)?;
    let month = i8::try_from(number(4..6)?).ok()?;
    let day = i8::try_from(number(6..8)?).ok()?;
    let hour = i8::try_from(number(8..10)?).ok()?;
    let minute = i8::try_from(number(11..13)?).ok()?;
    let second = i8::try_from(number(14..16)?).ok()?;
    DateTime::new(year, month, day, hour, minute, second, 0).ok()
}

/// Parses an IBKR execution time into epoch milliseconds
/// (`util.parseIBDatetime` followed by `astimezone`).
///
/// `20260105 14:30:00 US/Eastern` carries its zone; epoch seconds are UTC;
/// zone-less forms (`20260105  14:30:00`, `20260105-14:30:00`) are local
/// times of this host, as Python's `astimezone` reads naive times. `None`
/// for text Python cannot parse (the message is dropped).
pub fn parse_ib_datetime(text: &str) -> Option<i64> {
    if text.len() == 8 {
        // A bare date: `astimezone` fails on a date in Python.
        return None;
    }
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
        let seconds: i64 = text.parse().ok()?;
        return seconds.checked_mul(1_000);
    }
    if text.matches(' ').count() >= 2 && !text.contains("  ") {
        let mut parts = text.splitn(3, ' ');
        let date = parts.next()?;
        let time = parts.next()?;
        let zone = parts.next()?;
        let local = civil(&format!("{date}{time}"))?;
        let tz = TimeZone::get(zone).ok()?;
        return local
            .to_zoned(tz)
            .ok()
            .map(|z| z.timestamp().as_millisecond());
    }
    let cleaned: String = text.chars().filter(|c| *c != ' ' && *c != '-').collect();
    let cleaned: String = cleaned.chars().take(16).collect();
    let local = civil(&cleaned)?;
    local
        .to_zoned(TimeZone::system())
        .ok()
        .map(|z| z.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the IBKR time formats.
    #[test]
    fn parses_ib_times() {
        // 2026-01-05 14:30 New York is 19:30 UTC.
        assert_eq!(
            parse_ib_datetime("20260105 14:30:00 US/Eastern"),
            Some(1_767_641_400_000)
        );
        assert_eq!(parse_ib_datetime("1767641400"), Some(1_767_641_400_000));
        assert!(parse_ib_datetime("20260105").is_none());
        assert!(parse_ib_datetime("garbage").is_none());
        assert!(parse_ib_datetime("20260105 14:30:00 Not/AZone").is_none());
    }
}
