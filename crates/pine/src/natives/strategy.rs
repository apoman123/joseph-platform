// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The `strategy.*` seam.
//!
//! Strategy scripts compile: `strategy()` is parsed into the program's
//! properties ([`crate::Script::strategy_props`]), every `strategy.*`
//! function and variable is in the built-in table with its parameters (so
//! names, argument binding, completions and the editor work), and the
//! runtime keeps a strategy that calculates only on the close off forming
//! bars. What is missing is the broker: the shared emulator is being built
//! in `crates/backtest` (`joseph-backtest`). Until it is wired in here and in
//! `run::PineStudy::bar` (the bar open, the intrabar fill path for
//! `calc_on_order_fills`, and the bar close), calling any `strategy.*`
//! function or reading any `strategy.*` variable stops the script with a
//! runtime error that says so. The signatures follow TradingView's v6
//! reference.

use super::{NatDef, d};
use crate::run::G;
use crate::value::V;

/// The parameters of `strategy.entry` and `strategy.order`.
const ENTRY: &[&str] = &[
    "id",
    "direction",
    "qty",
    "limit",
    "stop",
    "oca_name",
    "oca_type",
    "comment",
    "alert_message",
    "disable_alert",
    "when",
];

/// The parameters of `strategy.exit`.
const EXIT: &[&str] = &[
    "id",
    "from_entry",
    "qty",
    "qty_percent",
    "profit",
    "limit",
    "loss",
    "stop",
    "trail_price",
    "trail_points",
    "trail_offset",
    "oca_name",
    "comment",
    "comment_profit",
    "comment_loss",
    "comment_trailing",
    "alert_message",
    "alert_profit",
    "alert_loss",
    "alert_trailing",
    "disable_alert",
    "when",
];

/// The strategy functions and their parameters.
const FUNCTIONS: &[(&str, &[&str])] = &[
    ("strategy.entry", ENTRY),
    ("strategy.order", ENTRY),
    ("strategy.exit", EXIT),
    (
        "strategy.close",
        &[
            "id",
            "comment",
            "qty",
            "qty_percent",
            "alert_message",
            "immediately",
            "disable_alert",
            "when",
        ],
    ),
    (
        "strategy.close_all",
        &[
            "comment",
            "alert_message",
            "immediately",
            "disable_alert",
            "when",
        ],
    ),
    ("strategy.cancel", &["id", "when"]),
    ("strategy.cancel_all", &["when"]),
    ("strategy.risk.allow_entry_in", &["value"]),
    (
        "strategy.risk.max_cons_loss_days",
        &["count", "alert_message"],
    ),
    (
        "strategy.risk.max_drawdown",
        &["value", "type", "alert_message"],
    ),
    (
        "strategy.risk.max_intraday_filled_orders",
        &["count", "alert_message"],
    ),
    (
        "strategy.risk.max_intraday_loss",
        &["value", "type", "alert_message"],
    ),
    ("strategy.risk.max_position_size", &["contracts"]),
    ("strategy.convert_to_account", &["value"]),
    ("strategy.convert_to_symbol", &["value"]),
    ("strategy.default_entry_qty", &["fill_price"]),
    ("strategy.closedtrades.entry_price", &["trade_num"]),
    ("strategy.closedtrades.exit_price", &["trade_num"]),
    ("strategy.closedtrades.entry_bar_index", &["trade_num"]),
    ("strategy.closedtrades.exit_bar_index", &["trade_num"]),
    ("strategy.closedtrades.entry_time", &["trade_num"]),
    ("strategy.closedtrades.exit_time", &["trade_num"]),
    ("strategy.closedtrades.entry_id", &["trade_num"]),
    ("strategy.closedtrades.exit_id", &["trade_num"]),
    ("strategy.closedtrades.entry_comment", &["trade_num"]),
    ("strategy.closedtrades.exit_comment", &["trade_num"]),
    ("strategy.closedtrades.profit", &["trade_num"]),
    ("strategy.closedtrades.profit_percent", &["trade_num"]),
    ("strategy.closedtrades.commission", &["trade_num"]),
    ("strategy.closedtrades.size", &["trade_num"]),
    ("strategy.closedtrades.max_runup", &["trade_num"]),
    ("strategy.closedtrades.max_runup_percent", &["trade_num"]),
    ("strategy.closedtrades.max_drawdown", &["trade_num"]),
    ("strategy.closedtrades.max_drawdown_percent", &["trade_num"]),
    ("strategy.opentrades.entry_price", &["trade_num"]),
    ("strategy.opentrades.entry_bar_index", &["trade_num"]),
    ("strategy.opentrades.entry_time", &["trade_num"]),
    ("strategy.opentrades.entry_id", &["trade_num"]),
    ("strategy.opentrades.entry_comment", &["trade_num"]),
    ("strategy.opentrades.size", &["trade_num"]),
    ("strategy.opentrades.profit", &["trade_num"]),
    ("strategy.opentrades.profit_percent", &["trade_num"]),
    ("strategy.opentrades.commission", &["trade_num"]),
    ("strategy.opentrades.max_runup", &["trade_num"]),
    ("strategy.opentrades.max_runup_percent", &["trade_num"]),
    ("strategy.opentrades.max_drawdown", &["trade_num"]),
    ("strategy.opentrades.max_drawdown_percent", &["trade_num"]),
];

/// The strategy variables, read without brackets.
const VARIABLES: &[&str] = &[
    "strategy.account_currency",
    "strategy.avg_losing_trade",
    "strategy.avg_losing_trade_percent",
    "strategy.avg_trade",
    "strategy.avg_trade_percent",
    "strategy.avg_winning_trade",
    "strategy.avg_winning_trade_percent",
    "strategy.closedtrades",
    "strategy.closedtrades.first_index",
    "strategy.equity",
    "strategy.eventrades",
    "strategy.grossloss",
    "strategy.grossloss_percent",
    "strategy.grossprofit",
    "strategy.grossprofit_percent",
    "strategy.initial_capital",
    "strategy.losstrades",
    "strategy.margin_liquidation_price",
    "strategy.max_contracts_held_all",
    "strategy.max_contracts_held_long",
    "strategy.max_contracts_held_short",
    "strategy.max_drawdown",
    "strategy.max_drawdown_percent",
    "strategy.max_runup",
    "strategy.max_runup_percent",
    "strategy.netprofit",
    "strategy.netprofit_percent",
    "strategy.openprofit",
    "strategy.openprofit_percent",
    "strategy.opentrades",
    "strategy.opentrades.capital_held",
    "strategy.position_avg_price",
    "strategy.position_entry_name",
    "strategy.position_size",
    "strategy.wintrades",
];

/// Stops the script: the broker is not wired in yet.
fn unavailable(_: &mut G, _: &[V], _: &mut Option<super::Ta>) -> Result<V, String> {
    Err(
        "strategy.* functions need the strategy broker, which this engine doesn't include yet. \
         Run the script as an indicator, or wait for strategy support."
            .into(),
    )
}

/// Returns the `strategy.*` built-ins, every one stopping the script until
/// the broker is wired in.
pub(crate) fn defs() -> Vec<NatDef> {
    FUNCTIONS
        .iter()
        .map(|&(name, params)| d(name, params, unavailable))
        .chain(
            VARIABLES
                .iter()
                .map(|&name| d(name, &[], unavailable).var()),
        )
        .collect()
}
