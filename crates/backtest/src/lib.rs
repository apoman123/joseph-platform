// Copyright (c) 2026 Ahaan Shah (Opentern original)
// Copyright 2026 apoman123 (port)
// SPDX-License-Identifier: MIT
//! Joseph's strategy backtester: a broker emulator that fills orders the way
//! TradingView's does, and the Strategy Report computed from its trades.
//!
//! A pure library: no I/O, no clock, no threads. Three hosts share it:
//! the Pine engine's `strategy.*` built-ins, the Rust script SDK and the
//! Rust Market service, and the Python Market service through a PyO3
//! binding. `README.md` describes the API, the fill rules and each
//! assumption.
//!
//! - [`Broker`]: the emulator, driven bar by bar ([`broker`]) or in fill
//!   groups for `calc_on_order_fills` and live bars ([`fills`]).
//! - [`Command`]: the script-level `strategy.*` calls ([`strategy`]).
//! - [`run()`] and [`replay`]: a whole backtest and its replayable tape.
//! - [`Report`]: every Strategy Report metric, and [`trades_csv`].
//!
//! Ported from OpenTern's `crates/engine` (`lib.rs`, `broker.rs`,
//! `report.rs`) and `docs/metrics.md` at commit
//! `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (MIT); each module names what
//! changed. "TradingView" and "Pine Script" are trademarks of TradingView,
//! Inc.; this crate is not affiliated with it.

pub mod alerts;
pub mod analytics;
pub mod bar;
pub mod benchmark;
pub mod broker;
pub mod csv;
pub mod fills;
pub mod ledger;
pub mod order;
pub mod outcome;
pub mod outcomes;
mod path;
pub mod props;
pub mod report;
pub mod risk;
pub mod rolling;
pub mod run;
pub mod script;
pub mod seasonality;
pub mod session;
pub mod strategy;
pub mod time;

pub use alerts::{DEFAULT_ALERT_MESSAGE, FillAlert, FillAlerts, OrderAlerts, order_alerts_of};
pub use analytics::{DEFAULT_DRAWS, DEFAULT_SEED, Distribution, FanBands, MonteCarlo, monte_carlo};
pub use bar::{Bar, BarInput, magnifier_tf};
pub use benchmark::{Benchmark, BenchmarkContext, BenchmarkPoint, benchmark};
pub use broker::{Broker, ExitLeg, MARGIN_CALL, RISK_MANAGEMENT};
pub use csv::trades_csv;
pub use ledger::{Fill, Lot, Trade};
pub use order::{Direction, OcaType, Order, OrderKind};
pub use outcome::{
    CurvePoint, FillEffect, FillSide, LastBar, OrderAction, Protection, RoundTrip, SignalOrder,
    SimulatedFill, StrategyReport, Summary, report_metrics, summarize,
};
pub use outcomes::{DEFAULT_CONFIDENCE, Outcomes, RiskTail, outcomes};
pub use props::{
    CloseEntriesRule, CommissionType, Props, PropsError, QtyType, merge_json, min_qty_for,
};
pub use report::{
    EquityPoint, InputValue, Period, Properties, Report, ReportContext, SideStats, SignalStats,
    Streaks, TimeBucket, TimePatterns, TradeRow,
};
pub use risk::{LossLimit, Risk, RiskHalt, RiskRule, RiskRules};
pub use rolling::{
    DEFAULT_ROLLING_BARS, DEFAULT_ROLLING_TRADES, Rolling, RollingPoint, RollingSeries, rolling,
};
pub use run::{Ctx, Run, Stage, Step, Tape, replay, run};
pub use script::{
    Backtest, HostOutcome, HostRun, RunRequest, RunSettings, ScriptError, ScriptSession, Verified,
    bar_inputs, bar_inputs_with, bar_inputs_with_rates, check_command, fx_rate_at, new_sessions,
    new_sessions_in, run_settings_json, script_props, target_commands, verify, verify_json,
    verify_run, verify_with_intrabars, verify_with_rates,
};
pub use seasonality::{
    SeasonEntryCell, SeasonMonth, SeasonWeekday, SeasonYear, Seasonality, seasonality,
};
pub use session::Session;
pub use strategy::{CloseAllArgs, CloseArgs, Command, EntryArgs, ExitArgs};
