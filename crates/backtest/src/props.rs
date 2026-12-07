// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! A strategy's properties: the arguments of Pine's `strategy(...)`.
//!
//! Ported from OpenTern `crates/engine/src/broker.rs` (`Props`, `QtyType`,
//! `Commission`, `min_qty_for`, `merge_json`) at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6`. Changes in the port:
//! - `close_any` became [`CloseEntriesRule`] and `limit_ticks` became
//!   `fill_limits_assumption`, named after the Pine arguments.
//! - `allow_entry_in` moved to the risk rules ([`crate::RiskRules`]),
//!   where `strategy.risk.allow_entry_in` sets it.
//! - New: `risk_free_rate` (Sharpe and Sortino, which OpenTern fixed at
//!   2%), `use_bar_magnifier`, `currency`, and [`Props::validate`] for
//!   host input.

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// How an order without a quantity is sized (`default_qty_type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QtyType {
    /// `strategy.fixed`: `qty_value` contracts.
    #[default]
    Fixed,
    /// `strategy.cash`: `qty_value` of account currency.
    Cash,
    /// `strategy.percent_of_equity`: `qty_value` percent of equity.
    PercentOfEquity,
}

/// How commission is charged on each fill (`commission_type`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommissionType {
    /// Percent of the fill's value.
    #[default]
    Percent,
    /// Account currency per contract.
    CashPerContract,
    /// Account currency per fill.
    CashPerOrder,
}

/// Which open entries an exit closes first (`close_entries_rule`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseEntriesRule {
    /// The oldest entries close first, whichever entry an exit names.
    #[default]
    Fifo,
    /// An exit closes the entry it names (`from_entry`).
    Any,
}

/// `strategy(...)`'s properties, with TradingView's defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Props {
    /// Starting equity in account currency.
    pub initial_capital: f64,
    /// How orders without a quantity are sized.
    pub qty_type: QtyType,
    /// Contracts, cash or percent, per `qty_type`.
    pub qty_value: f64,
    /// The most entries in one direction; 0 and 1 both mean one.
    pub pyramiding: u32,
    /// How commission is charged.
    pub commission_type: CommissionType,
    /// Percent, or account currency per contract or per order.
    pub commission_value: f64,
    /// Ticks added against every market and stop fill.
    pub slippage: u32,
    /// Fills market orders placed at a bar's close on that close.
    pub process_orders_on_close: bool,
    /// Runs the script again after each group of fills on a bar.
    pub calc_on_order_fills: bool,
    /// Runs on every update of a live bar, keeping its orders between
    /// updates; off, a live bar's orders are as if it ran once, at the close.
    pub calc_on_every_tick: bool,
    /// The symbol's tick size (`syminfo.mintick`), for slippage and ticks.
    pub mintick: f64,
    /// Margin for longs, percent of the position's value (100 = no leverage,
    /// 0 = never checked).
    pub margin_long: f64,
    /// Margin for shorts, percent of the position's value.
    pub margin_short: f64,
    /// The smallest tradable quantity (`syminfo.mincontract`): sizes worked
    /// out from cash or equity round down to it, as do margin-call
    /// liquidations. 0 means fractional.
    pub min_qty: f64,
    /// Pine v6's `strategy.exit`: given both `limit` and `profit` (or `stop`
    /// and `loss`), the level price reaches first wins; v5 took the
    /// absolute price.
    pub nearest_exit: bool,
    /// Which entries an exit closes first.
    pub close_entries_rule: CloseEntriesRule,
    /// `backtest_fill_limits_assumption`: ticks price must go past a limit
    /// for it to fill.
    pub fill_limits_assumption: u32,
    /// Annual risk-free rate in percent, for Sharpe and Sortino.
    pub risk_free_rate: f64,
    /// Fills along lower-timeframe bars the host supplies.
    pub use_bar_magnifier: bool,
    /// The account currency (`strategy(currency=...)`); `None` is the
    /// symbol's own. The host converts through `BarInput::fx_rate`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub currency: Option<String>,
}

impl Default for Props {
    /// Returns TradingView's defaults for a Pine v6 strategy.
    fn default() -> Self {
        Self {
            initial_capital: 1_000_000.0,
            qty_type: QtyType::Fixed,
            qty_value: 1.0,
            pyramiding: 0,
            commission_type: CommissionType::Percent,
            commission_value: 0.0,
            slippage: 0,
            process_orders_on_close: false,
            calc_on_order_fills: false,
            calc_on_every_tick: false,
            mintick: 0.01,
            margin_long: 100.0,
            margin_short: 100.0,
            min_qty: 0.0,
            nearest_exit: true,
            close_entries_rule: CloseEntriesRule::Fifo,
            fill_limits_assumption: 0,
            risk_free_rate: 2.0,
            use_bar_magnifier: false,
            currency: None,
        }
    }
}

/// A property value the emulator cannot run with.
#[derive(Clone, Debug, Error, PartialEq)]
pub enum PropsError {
    /// A value that must be finite and above zero is not.
    #[error("{0} must be a finite number above zero")]
    NotPositive(&'static str),
    /// A value that must be finite and not negative is not.
    #[error("{0} must be a finite number of zero or more")]
    Negative(&'static str),
    /// A value that must be finite is not.
    #[error("{0} must be a finite number")]
    NotFinite(&'static str),
}

/// Returns `syminfo.mincontract` for a `syminfo.type` named `kind`: whole
/// shares and contracts, except crypto and forex, which trade in fractions.
pub fn min_qty_for(kind: &str) -> f64 {
    match kind {
        "crypto" | "forex" => 0.0,
        _ => 1.0,
    }
}

/// Returns the JSON object `base` with the keys of `over` replaced.
pub fn merge_json(base: &serde_json::Value, over: &serde_json::Value) -> serde_json::Value {
    let mut out = base.as_object().cloned().unwrap_or_default();
    if let Some(over) = over.as_object() {
        for (key, value) in over {
            out.insert(key.clone(), value.clone());
        }
    }
    serde_json::Value::Object(out)
}

impl Props {
    /// Returns the properties from Pine or script `strategy(...)` arguments
    /// as the JSON object `args`, for a symbol with tick size `mintick` and
    /// minimum quantity `min_qty` (see [`min_qty_for`]).
    ///
    /// `pine_version` picks v5's rules (no margin, absolute exit levels)
    /// or v6's; it defaults to 6. Unknown or malformed keys keep defaults.
    pub fn from_json(args: &serde_json::Value, mintick: f64, min_qty: f64) -> Self {
        let defaults = Self::default();
        let number =
            |key: &str, default: f64| args.get(key).and_then(|v| v.as_f64()).unwrap_or(default);
        let text = |key: &str| args.get(key).and_then(|v| v.as_str()).unwrap_or("");
        let flag = |key: &str| args.get(key).and_then(|v| v.as_bool()).unwrap_or(false);
        let count = |key: &str| {
            let value = number(key, 0.0);
            if value.is_finite() && value > 0.0 {
                value.min(f64::from(u32::MAX)) as u32
            } else {
                0
            }
        };
        let v6 = number("pine_version", 6.0) >= 6.0;
        // Margin defaults to 100% in Pine v6 and to 0 (never checked) in v5.
        let margin = if v6 { 100.0 } else { 0.0 };
        Self {
            initial_capital: number("initial_capital", defaults.initial_capital),
            qty_type: match text("default_qty_type") {
                "cash" | "strategy.cash" => QtyType::Cash,
                "percent_of_equity" | "strategy.percent_of_equity" => QtyType::PercentOfEquity,
                _ => QtyType::Fixed,
            },
            qty_value: number("default_qty_value", 1.0),
            pyramiding: count("pyramiding"),
            commission_type: match text("commission_type") {
                "cash_per_contract" | "strategy.commission.cash_per_contract" => {
                    CommissionType::CashPerContract
                }
                "cash_per_order" | "strategy.commission.cash_per_order" => {
                    CommissionType::CashPerOrder
                }
                _ => CommissionType::Percent,
            },
            commission_value: number("commission_value", 0.0),
            slippage: count("slippage"),
            process_orders_on_close: flag("process_orders_on_close"),
            calc_on_order_fills: flag("calc_on_order_fills"),
            calc_on_every_tick: flag("calc_on_every_tick"),
            mintick: if mintick > 0.0 {
                mintick
            } else {
                defaults.mintick
            },
            margin_long: number("margin_long", margin),
            margin_short: number("margin_short", margin),
            min_qty,
            nearest_exit: v6,
            close_entries_rule: if text("close_entries_rule").eq_ignore_ascii_case("any") {
                CloseEntriesRule::Any
            } else {
                CloseEntriesRule::Fifo
            },
            fill_limits_assumption: count("backtest_fill_limits_assumption"),
            risk_free_rate: number("risk_free_rate", defaults.risk_free_rate),
            use_bar_magnifier: flag("use_bar_magnifier"),
            currency: match text("currency") {
                "" | "NONE" | "currency.NONE" => None,
                code => Some(code.trim_start_matches("currency.").to_owned()),
            },
        }
    }

    /// Returns the `strategy(...)` arguments these properties come from:
    /// the inverse of [`Props::from_json`], minus `mintick` and `min_qty`.
    pub fn to_json(&self) -> serde_json::Value {
        let mut out = serde_json::json!({
            "initial_capital": self.initial_capital,
            "default_qty_type": match self.qty_type {
                QtyType::Fixed => "fixed",
                QtyType::Cash => "cash",
                QtyType::PercentOfEquity => "percent_of_equity",
            },
            "default_qty_value": self.qty_value,
            "pyramiding": self.pyramiding,
            "commission_type": match self.commission_type {
                CommissionType::Percent => "percent",
                CommissionType::CashPerContract => "cash_per_contract",
                CommissionType::CashPerOrder => "cash_per_order",
            },
            "commission_value": self.commission_value,
            "slippage": self.slippage,
            "process_orders_on_close": self.process_orders_on_close,
            "calc_on_order_fills": self.calc_on_order_fills,
            "calc_on_every_tick": self.calc_on_every_tick,
            "margin_long": self.margin_long,
            "margin_short": self.margin_short,
            "close_entries_rule": match self.close_entries_rule {
                CloseEntriesRule::Fifo => "FIFO",
                CloseEntriesRule::Any => "ANY",
            },
            "backtest_fill_limits_assumption": self.fill_limits_assumption,
            "risk_free_rate": self.risk_free_rate,
            "use_bar_magnifier": self.use_bar_magnifier,
            "pine_version": if self.nearest_exit { 6 } else { 5 },
        });
        if let (Some(code), Some(map)) = (&self.currency, out.as_object_mut()) {
            map.insert(
                "currency".to_owned(),
                serde_json::Value::from(code.as_str()),
            );
        }
        out
    }

    /// Returns the keys of `self.to_json()` whose values differ from
    /// `base`'s: the overrides a Properties dialog saves.
    pub fn diff_json(&self, base: &Self) -> serde_json::Value {
        let (mine, theirs) = (self.to_json(), base.to_json());
        let mut out = serde_json::Map::new();
        if let (Some(mine), Some(theirs)) = (mine.as_object(), theirs.as_object()) {
            for (key, value) in mine {
                if theirs.get(key) != Some(value) {
                    out.insert(key.clone(), value.clone());
                }
            }
        }
        serde_json::Value::Object(out)
    }

    /// Checks that every number is one the emulator can run with.
    ///
    /// # Errors
    ///
    /// Returns [`PropsError`] naming the first value that is not finite,
    /// negative where it must not be, or zero where it must be positive.
    pub fn validate(&self) -> Result<(), PropsError> {
        let positive = [
            ("initial_capital", self.initial_capital),
            ("mintick", self.mintick),
        ];
        for (name, value) in positive {
            if !(value.is_finite() && value > 0.0) {
                return Err(PropsError::NotPositive(name));
            }
        }
        let non_negative = [
            ("default_qty_value", self.qty_value),
            ("commission_value", self.commission_value),
            ("margin_long", self.margin_long),
            ("margin_short", self.margin_short),
            ("min_qty", self.min_qty),
        ];
        for (name, value) in non_negative {
            if !(value.is_finite() && value >= 0.0) {
                return Err(PropsError::Negative(name));
            }
        }
        if !self.risk_free_rate.is_finite() {
            return Err(PropsError::NotFinite("risk_free_rate"));
        }
        Ok(())
    }

    /// Returns the margin ratio (0 to 1+) for a position going `long`.
    pub(crate) fn margin_ratio(&self, long: bool) -> f64 {
        let percent = if long {
            self.margin_long
        } else {
            self.margin_short
        };
        percent.max(0.0) / 100.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that properties survive `to_json` and `from_json`, and that
    /// `diff_json` and `merge_json` keep only overrides.
    #[test]
    fn props_round_trip_through_json() {
        let props = Props {
            initial_capital: 5000.0,
            qty_type: QtyType::PercentOfEquity,
            qty_value: 10.0,
            pyramiding: 2,
            commission_type: CommissionType::CashPerOrder,
            commission_value: 1.5,
            slippage: 3,
            process_orders_on_close: true,
            calc_on_order_fills: true,
            calc_on_every_tick: true,
            mintick: 0.5,
            margin_long: 50.0,
            margin_short: 25.0,
            min_qty: 0.0,
            nearest_exit: true,
            close_entries_rule: CloseEntriesRule::Any,
            fill_limits_assumption: 2,
            risk_free_rate: 3.0,
            use_bar_magnifier: true,
            currency: Some("EUR".to_owned()),
        };
        assert_eq!(Props::from_json(&props.to_json(), 0.5, 0.0), props);
        let base = Props::default();
        let diff = props.diff_json(&base);
        assert_eq!(diff.as_object().map(serde_json::Map::len), Some(17));
        let mut changed = base.clone();
        changed.slippage = 2;
        assert_eq!(changed.diff_json(&base), serde_json::json!({"slippage": 2}));
        let merged = merge_json(
            &serde_json::json!({"initial_capital": 100.0, "slippage": 1}),
            &changed.diff_json(&base),
        );
        assert_eq!(
            merged,
            serde_json::json!({"initial_capital": 100.0, "slippage": 2})
        );
    }

    /// Checks that the Pine version picks the default margin and exit rule.
    #[test]
    fn version_picks_the_default_margin() {
        let v5 = Props::from_json(&serde_json::json!({"pine_version": 5}), 0.01, 1.0);
        assert_eq!(
            (v5.margin_long, v5.margin_short, v5.nearest_exit),
            (0.0, 0.0, false)
        );
        let v6 = Props::from_json(&serde_json::json!({"pine_version": 6}), 0.01, 1.0);
        assert_eq!(
            (v6.margin_long, v6.margin_short, v6.nearest_exit),
            (100.0, 100.0, true)
        );
        let set = Props::from_json(
            &serde_json::json!({"pine_version": 5, "margin_long": 50}),
            0.01,
            1.0,
        );
        assert_eq!((set.margin_long, set.margin_short), (50.0, 0.0));
    }

    /// Checks that `validate` rejects values the emulator cannot use.
    #[test]
    fn validate_rejects_impossible_values() {
        assert_eq!(Props::default().validate(), Ok(()));
        let zero_capital = Props {
            initial_capital: 0.0,
            ..Props::default()
        };
        assert_eq!(
            zero_capital.validate(),
            Err(PropsError::NotPositive("initial_capital"))
        );
        let negative_margin = Props {
            margin_short: -1.0,
            ..Props::default()
        };
        assert_eq!(
            negative_margin.validate(),
            Err(PropsError::Negative("margin_short"))
        );
        let nan_rate = Props {
            risk_free_rate: f64::NAN,
            ..Props::default()
        };
        assert_eq!(
            nan_rate.validate(),
            Err(PropsError::NotFinite("risk_free_rate"))
        );
    }

    /// Checks that whole-unit symbols get a minimum quantity of one.
    #[test]
    fn min_qty_follows_the_symbol_type() {
        assert_eq!(min_qty_for("stock"), 1.0);
        assert_eq!(min_qty_for("crypto"), 0.0);
        assert_eq!(min_qty_for("forex"), 0.0);
    }
}
