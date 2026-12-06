// SPDX-License-Identifier: MIT
//! Durable facts of the PAPER and SHADOW simulators (port of Python
//! `domain/simulation.py`).
//!
//! The simulators keep their working state in memory. What the order, fill
//! and position tables do not already hold is recorded here, in the same
//! transaction as the change it belongs to, so a restarted simulator
//! (Python or Rust) resumes exactly where the database says it was.

use rust_decimal::{Decimal, RoundingStrategy};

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

/// Decimal places of the simulators' cash ledger amounts.
pub const LEDGER_PLACES: u32 = 12;

/// Returns a cash amount as the simulators' ledger adds it (Python
/// `ledger_amount`): rounded half-even to [`LEDGER_PLACES`] decimals,
/// without trailing zeros. Sums of such amounts are exact whatever their
/// order, so cash rebuilt from the stored fills equals, to the last
/// digit, the cash the simulator accumulated fill by fill.
pub fn ledger_amount(value: Decimal) -> Decimal {
    let rounded =
        value.round_dp_with_strategy(LEDGER_PLACES, RoundingStrategy::MidpointNearestEven);
    if rounded.is_zero() {
        Decimal::ZERO
    } else {
        rounded.normalize()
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

    /// Checks the ledger rounding (half-even, 12 places) and that amounts
    /// carry no trailing zeros, like Python.
    #[test]
    fn ledger_amounts_round_half_even_to_twelve_places() {
        assert_eq!(ledger_amount(d("-0.475000")).to_string(), "-0.475");
        assert_eq!(ledger_amount(d("0.000")).to_string(), "0");
        assert_eq!(ledger_amount(d("100.00")).to_string(), "100");
        assert_eq!(
            ledger_amount(d("1.2345678901234567")).to_string(),
            "1.234567890123"
        );
        assert_eq!(ledger_amount(d("0.0000000000005")).to_string(), "0");
        assert_eq!(
            ledger_amount(d("0.0000000000015")).to_string(),
            "0.000000000002"
        );
        assert_eq!(ledger_amount(d("-0.0000000000001")).to_string(), "0");
    }
}
