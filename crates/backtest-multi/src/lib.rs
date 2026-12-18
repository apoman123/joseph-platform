// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Cross-instrument backtest aggregation for the Joseph platform.
//!
//! A multi-instrument run executes one strategy on many instruments and
//! reports each instrument on its own (the existing single-instrument
//! Strategy Report) plus one combined summary. This crate computes that
//! summary: a pooled equity curve, a per-symbol table, best/worst
//! rankings, P&L contribution and attribution, a return-correlation matrix,
//! sector / asset-class / venue breakdowns, Daily/Weekly/Monthly/Yearly
//! P&L breakdowns, entry/exit tag statistics, exposure and concurrent
//! position analysis, an open-trades table and drawdown analysis.
//!
//! The design follows [`joseph_backtest_analytics`]: pure closed-form `f64`
//! functions over a JSON contract, validated by committed fixtures, with no
//! statistics libraries. Risk metrics delegate to the analytics crate's
//! primitives (sharpe/sortino/profit_factor/win_rate/drawdown/volatility/
//! cagr) so the aggregate report never re-derives a pinned convention.
//! Inputs are simple returns derived from the supplied equity curves, never
//! prices.
//!
//! # Layout
//!
//! * [`request`] — the input contract: one [`request::MultiRequest`] per
//!   multi-instrument aggregation.
//! * [`transforms`] — time/series primitives: epoch-ms to [`Timestamp`],
//!   equity to simple returns, the pooled equity curve, calendar bucket keys.
//! * [`persymbol`] — the per-symbol summary table: trade-based performance
//!   statistics plus bar-based risk metrics for each instrument.
//! * [`summary`] — the pooled cross-instrument headline and the best/worst
//!   leaderboard.
//! * [`correlation`] — the return-correlation matrix, average pairwise
//!   correlation and diversification score.
//! * [`contributions`] — P&L contribution per symbol, sector and venue.
//! * [`breakdown`] — group breakdowns and the Daily/Weekly/Monthly/Yearly
//!   P&L splits.
//! * [`tags`] — entry/exit tag statistics.
//! * [`exposure`] — time-in-market and concurrent-position analysis.
//! * [`open_trades`] — positions still open at the window end.
//! * [`drawdown`] — pooled drawdown episodes and per-instrument depth.
//! * [`bundle`] — the JSON-out contract: [`bundle::multi_bundle_json`]
//!   assembles every section.

pub mod breakdown;
pub mod bundle;
pub mod contributions;
pub mod correlation;
pub mod drawdown;
pub mod exposure;
pub mod open_trades;
pub mod persymbol;
pub mod request;
pub mod summary;
pub mod tags;
pub mod transforms;

pub use request::MultiRequest;
