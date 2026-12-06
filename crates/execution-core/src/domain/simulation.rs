// SPDX-License-Identifier: MIT
//! Durable facts of the PAPER and SHADOW simulators (port of Python
//! `domain/simulation.py`).
//!
//! The simulators keep their working state in memory. What the order, fill
//! and position tables do not already hold is recorded here, in the same
//! transaction as the change it belongs to, so a restarted simulator
//! (Python or Rust) resumes exactly where the database says it was.

use rust_decimal::Decimal;

use crate::enums::{OrderMode, OrderState};

/// Order modes whose venue is a simulator.
pub const SIMULATED_MODES: [OrderMode; 2] = [OrderMode::Paper, OrderMode::Shadow];

/// OMS states of the orders a restarted simulator holds again.
///
/// SUBMITTING and UNKNOWN_RECONCILING orders are left to reconciliation:
/// the restarted simulator does not know them, so the OMS resubmits them
/// within its budget (a submit is idempotent by client order id) or fails
/// them.
pub const RESTORED_STATES: [OrderState; 3] = [
    OrderState::Acknowledged,
    OrderState::PartiallyFilled,
    OrderState::CancelPending,
];

/// Simulator facts of one working order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrderRecord {
    /// When the simulator accepted the order (DAY orders expire at the
    /// close of that session).
    pub accepted_ms: i64,
    /// Whether its stop has triggered.
    pub triggered: bool,
}

/// A simulated securities cash flow and when it settles.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settlement {
    /// Cash flow net of fees (negative = payable).
    pub amount: Decimal,
    /// Settlement time (the open of the T+n session).
    pub settles_at_ms: i64,
}

/// One stored simulated fill, as the simulator's cash ledger needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerFill {
    /// Account.
    pub account_id: String,
    /// Simulator fill id.
    pub exchange_fill_id: String,
    /// PnL the fill realized, net of its fee.
    pub realized_pnl: Decimal,
    /// Its securities settlement, or `None` when the fill settled at once
    /// (its realized PnL moved the cash).
    pub settlement: Option<Settlement>,
}

/// Returns `value` as the database gives it back: the same number without
/// trailing zeros (Python `decimals.to_decimal(decimals.fmt(value))`).
pub fn as_stored(value: Decimal) -> Decimal {
    if value.is_zero() {
        Decimal::ZERO
    } else {
        value.normalize()
    }
}

/// Returns the number `identifier` ends with after `prefix` (`paper-12`
/// with `paper-` is 12), or 0 when it is not of that form.
pub fn sequence_of(identifier: Option<&str>, prefix: &str) -> u64 {
    identifier
        .and_then(|id| id.strip_prefix(prefix))
        .filter(|digits| !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|digits| digits.parse().ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testkit::d;

    /// Checks the id numbers the restored counters continue after.
    #[test]
    fn sequences_parse_only_their_prefix() {
        assert_eq!(sequence_of(Some("paper-12"), "paper-"), 12);
        assert_eq!(sequence_of(Some("paper-fill-7"), "paper-fill-"), 7);
        assert_eq!(sequence_of(Some("paper-fill-7"), "paper-"), 0);
        assert_eq!(sequence_of(Some("shadow-3"), "paper-"), 0);
        assert_eq!(sequence_of(Some("paper-"), "paper-"), 0);
        assert_eq!(sequence_of(None, "paper-"), 0);
    }

    /// Checks that stored amounts drop trailing zeros like Python.
    #[test]
    fn stored_amounts_have_no_trailing_zeros() {
        assert_eq!(as_stored(d("-0.475000")).to_string(), "-0.475");
        assert_eq!(as_stored(d("0.000")).to_string(), "0");
        assert_eq!(as_stored(d("100.00")).to_string(), "100");
    }
}
