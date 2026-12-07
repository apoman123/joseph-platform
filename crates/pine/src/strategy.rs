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

use crate::bar::Bar;
use joseph_backtest::{Broker, Fill, Order, Report, ReportContext};
use serde::{Deserialize, Serialize};

/// A strategy's results after a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrategyReport {
    /// The Strategy Report: every tab, the List of trades and the equity
    /// series.
    pub report: Report,
    /// Every fill in order, for chart marks.
    pub fills: Vec<Fill>,
    /// The orders still waiting to fill.
    pub pending: Vec<Order>,
}

impl StrategyReport {
    /// Returns the report of `broker` after running on `bars` (oldest
    /// first), with the host's `context` on the Properties tab.
    pub fn new(broker: &Broker, bars: &[Bar], context: &ReportContext) -> Self {
        let bars: Vec<joseph_backtest::Bar> = bars.iter().map(crate::natives::bt).collect();
        StrategyReport {
            report: Report::with_context(broker, &bars, context),
            fills: broker.fills.clone(),
            pending: broker.pending.clone(),
        }
    }
}
