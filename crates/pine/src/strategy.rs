// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! What a strategy run returns besides the study outputs: the Strategy
//! Report of `joseph-backtest`'s broker, with the fills and the orders
//! still waiting.
//!
//! [`crate::PineStudy::report`] and [`crate::Instance::report`] build it
//! from the bars the script ran on. Everything here is serde-serializable;
//! the report holds every tab TradingView's Strategy Tester shows
//! (Overview with the equity series, Performance, Trades analysis,
//! Risk/performance ratios, the List of trades and Properties).
//!
//! [`StrategyReport`] is `joseph-backtest`'s: Python and Rust SDK
//! strategies return the same contract, so one Strategy Report serves
//! every strategy.

pub use joseph_backtest::StrategyReport;
