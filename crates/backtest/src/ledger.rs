// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! The broker's ledger: open entries, closed trades and fills.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`Lot`, `Trade`,
//! `Fill`) and the per-trade readers of `crates/pine/src/natives/strategy.rs`
//! at commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the
//! port:
//! - Times are `*_time_ms` fields.
//! - Lots and trades carry `entry_value` (quantity × entry price in account
//!   currency), so percentages are of the money put in. OpenTern's
//!   `Trade::pnl_pct` was the price change without commission, while Pine's
//!   `strategy.closedtrades.profit_percent` divided the net profit by the
//!   entry value; [`Trade::profit_pct`] is that one definition everywhere.
//! - Money converts to the account currency through the broker's rate.

use crate::broker::ExitLeg;
use crate::order::OrderKind;
use serde::{Deserialize, Serialize};

/// Returns 1 for a long and -1 for a short.
pub(crate) fn sign(long: bool) -> f64 {
    if long { 1.0 } else { -1.0 }
}

/// Returns `part / whole` in percent, or 0 when `whole` is 0.
pub(crate) fn percent_of(part: f64, whole: f64) -> f64 {
    if whole == 0.0 {
        0.0
    } else {
        part / whole * 100.0
    }
}

/// An open entry; a position is a list of entries, oldest first.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lot {
    /// The entry's id.
    pub id: String,
    /// Whether the entry is long.
    pub long: bool,
    /// Contracts still open.
    pub qty: f64,
    /// Contracts when it was entered (exits' `qty_percent` refers to it).
    pub orig_qty: f64,
    /// Fill price.
    pub price: f64,
    /// Bar index of the fill.
    pub bar: usize,
    /// Start time of the fill's bar, UTC epoch milliseconds.
    pub time_ms: i64,
    /// Entry commission still to be attributed to closing trades.
    pub commission: f64,
    /// Value of the open contracts at entry, in account currency.
    pub entry_value: f64,
    /// The entry's comment.
    pub comment: String,
    /// Highest price seen while open (run-up and drawdown).
    pub hi: f64,
    /// Lowest price seen while open.
    pub lo: f64,
}

impl Lot {
    /// Returns the signed size: + long, − short.
    pub fn size(&self) -> f64 {
        self.qty * sign(self.long)
    }

    /// Returns the open profit at `close` after the entry commission, in
    /// account currency at rate `fx` (`strategy.opentrades.profit`).
    pub fn profit(&self, close: f64, fx: f64) -> f64 {
        (close - self.price) * self.size() * fx - self.commission
    }

    /// Returns the price change to `close` in percent of the entry price
    /// (`strategy.opentrades.profit_percent`).
    pub fn profit_percent(&self, close: f64) -> f64 {
        percent_of(close - self.price, self.price) * sign(self.long)
    }

    /// Returns the best price seen while open.
    fn best(&self) -> f64 {
        if self.long { self.hi } else { self.lo }
    }

    /// Returns the worst price seen while open.
    fn worst(&self) -> f64 {
        if self.long { self.lo } else { self.hi }
    }

    /// Returns the largest open profit so far, at rate `fx`, zero or more.
    pub fn max_runup(&self, fx: f64) -> f64 {
        ((self.best() - self.price) * self.size() * fx).max(0.0)
    }

    /// Returns the largest open loss so far, at rate `fx`, as a positive
    /// amount.
    pub fn max_drawdown(&self, fx: f64) -> f64 {
        -((self.worst() - self.price) * self.size() * fx).min(0.0)
    }

    /// Returns the largest favourable price move in percent of the entry.
    pub fn max_runup_percent(&self) -> f64 {
        (percent_of(self.best() - self.price, self.price) * sign(self.long)).max(0.0)
    }

    /// Returns the largest adverse price move in percent of the entry, as a
    /// positive amount.
    pub fn max_drawdown_percent(&self) -> f64 {
        -(percent_of(self.worst() - self.price, self.price) * sign(self.long)).min(0.0)
    }
}

/// A closed trade, as in the Strategy Report's List of trades.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Trade {
    /// The entry's id.
    pub entry_id: String,
    /// The id of the order that closed it.
    pub exit_id: String,
    /// Whether the trade was long.
    pub long: bool,
    /// Contracts closed.
    pub qty: f64,
    /// Entry fill price.
    pub entry_price: f64,
    /// Bar index of the entry.
    pub entry_bar: usize,
    /// Start time of the entry's bar, UTC epoch milliseconds.
    pub entry_time_ms: i64,
    /// Exit fill price.
    pub exit_price: f64,
    /// Bar index of the exit.
    pub exit_bar: usize,
    /// Start time of the exit's bar, UTC epoch milliseconds.
    pub exit_time_ms: i64,
    /// Profit after entry and exit commission, in account currency.
    pub pnl: f64,
    /// Value of the contracts at entry, in account currency.
    pub entry_value: f64,
    /// Entry and exit commission.
    pub commission: f64,
    /// The entry's share of `commission`.
    pub entry_commission: f64,
    /// Largest open profit while open, zero or more.
    pub runup: f64,
    /// Largest open loss while open, zero or less.
    pub drawdown: f64,
    /// The entry's comment.
    pub entry_comment: String,
    /// The exit's comment.
    pub exit_comment: String,
}

impl Trade {
    /// Returns the signed size: + long, − short (`strategy.closedtrades.size`).
    pub fn size(&self) -> f64 {
        self.qty * sign(self.long)
    }

    /// Returns the net profit in percent of the entry value: TradingView's
    /// "Profit %" (`strategy.closedtrades.profit_percent`).
    pub fn profit_pct(&self) -> f64 {
        percent_of(self.pnl, self.entry_value)
    }

    /// Returns the run-up in percent of the entry value.
    pub fn runup_pct(&self) -> f64 {
        percent_of(self.runup, self.entry_value)
    }

    /// Returns the drawdown in percent of the entry value, zero or less.
    pub fn drawdown_pct(&self) -> f64 {
        percent_of(self.drawdown, self.entry_value)
    }

    /// Returns the number of bars the trade was open.
    pub fn bars(&self) -> usize {
        self.exit_bar.saturating_sub(self.entry_bar)
    }
}

/// A fill, for chart marks and the order log.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fill {
    /// Bar index of the fill.
    pub bar: usize,
    /// Start time of the fill's bar, UTC epoch milliseconds.
    pub time_ms: i64,
    /// Fill price.
    pub price: f64,
    /// Signed contracts: + bought, − sold.
    pub qty: f64,
    /// The id of the order (exits: the exit's id, or "Margin call" and
    /// "Risk management" for forced closes).
    pub id: String,
    /// The fill's comment.
    pub comment: String,
    /// Whether it closed contracts.
    pub exit: bool,
    /// For a reversal's opening leg, the index of its closing fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversal_close: Option<usize>,
    /// The kind of order that filled; `None` for a margin call or a close
    /// forced by a risk rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<OrderKind>,
    /// For an exit, the leg of the bracket that filled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub leg: Option<ExitLeg>,
    /// Commission charged on this fill, in account currency.
    #[serde(default)]
    pub commission: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a long lot of 2 at 100 that ranged from 90 to 120.
    fn lot() -> Lot {
        Lot {
            id: "L".to_owned(),
            long: true,
            qty: 2.0,
            orig_qty: 2.0,
            price: 100.0,
            bar: 0,
            time_ms: 0,
            commission: 1.0,
            entry_value: 200.0,
            comment: String::new(),
            hi: 120.0,
            lo: 90.0,
        }
    }

    /// Checks the open-trade readers against hand-worked values.
    #[test]
    fn open_trade_readers() {
        let lot = lot();
        assert_eq!(lot.profit(110.0, 1.0), 19.0);
        assert_eq!(lot.profit(110.0, 2.0), 39.0);
        assert_eq!(lot.profit_percent(110.0), 10.0);
        assert_eq!(lot.max_runup(1.0), 40.0);
        assert_eq!(lot.max_drawdown(1.0), 20.0);
        assert_eq!(lot.max_runup_percent(), 20.0);
        assert_eq!(lot.max_drawdown_percent(), 10.0);
        let short = Lot { long: false, ..lot };
        assert_eq!(short.size(), -2.0);
        assert_eq!(short.max_runup(1.0), 20.0);
        assert_eq!(short.max_drawdown(1.0), 40.0);
    }

    /// Checks that trade percentages are of the entry value.
    #[test]
    fn trade_percentages_are_of_the_entry_value() {
        let trade = Trade {
            entry_id: "L".to_owned(),
            exit_id: "X".to_owned(),
            long: false,
            qty: 2.0,
            entry_price: 100.0,
            entry_bar: 3,
            entry_time_ms: 0,
            exit_price: 95.0,
            exit_bar: 7,
            exit_time_ms: 0,
            pnl: 9.0,
            entry_value: 200.0,
            commission: 1.0,
            entry_commission: 0.5,
            runup: 12.0,
            drawdown: -4.0,
            entry_comment: String::new(),
            exit_comment: String::new(),
        };
        assert_eq!(trade.size(), -2.0);
        assert_eq!(trade.profit_pct(), 4.5);
        assert_eq!(trade.runup_pct(), 6.0);
        assert_eq!(trade.drawdown_pct(), -2.0);
        assert_eq!(trade.bars(), 4);
    }
}
