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
//! statistics libraries. Inputs are simple returns derived from the supplied
//! equity curves, never prices.
//!
//! # Layout
//!
//! * [`request`] — the input contract: one [`request::MultiRequest`] per
//!   multi-instrument aggregation.
//!
//! More modules (the aggregate report bundle and its sections) land on top
//! of this contract.

pub mod request;

pub use request::MultiRequest;
