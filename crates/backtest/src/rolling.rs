// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Rolling-window metrics: the closed trades' order does not have to be
//! the only view of a run's performance — the report also rolls windows
//! of consecutive closed trades and consecutive bars over the equity
//! curve, and reports each window's net profit, win rate, Sharpe and
//! Sortino. The windows slide one trade or one bar at a time, so the
//! series shows where in the run the strategy earned (or lost) its
//! money.
//!
//! The ratios follow the report's convention with a zero risk-free rate:
//! the mean of the window's returns over the population standard
//! deviation, and over the downside deviation below zero. A window's
//! returns are the per-trade profits relative to their entry values for
//! the trade windows, and the close-to-close equity changes for the bar
//! windows; the first bar of a run measures against the initial capital.
//!
//! This is a pure computation: no I/O, no clock, no threads.

/// The trade-window size the report rolls with: closed trades per window.
pub const DEFAULT_ROLLING_TRADES: usize = 30;

/// The bar-window size the report rolls with: bars per window.
pub const DEFAULT_ROLLING_BARS: usize = 100;

use serde::{Deserialize, Serialize};

use super::ledger::Trade;
use crate::report::sharpe_sortino;

/// One window of the rolling series.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RollingPoint {
    /// Trade windows: the 1-based number of the window's last trade. Bar
    /// windows: the 0-based index of the window's last bar.
    pub index: usize,
    /// Trade windows: the last trade's exit time. Bar windows: the last
    /// bar's start time. UTC epoch milliseconds.
    pub time_ms: i64,
    /// Trade windows: the sum of the window's trade profits. Bar
    /// windows: the equity's change across the window, against the bar
    /// before it (the initial capital for the first window).
    pub net_profit: f64,
    /// Share of the window's trades with a positive profit (trade
    /// windows) or of its bars up on the bar before (bar windows), in
    /// percent.
    pub win_rate: f64,
    /// The window's Sharpe ratio, `None` when it has fewer than two
    /// returns or they do not vary.
    pub sharpe: Option<f64>,
    /// The window's Sortino ratio, `None` as [`RollingPoint::sharpe`].
    pub sortino: Option<f64>,
}

/// One rolling series: a window size and the points it rolled over the
/// run's data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RollingSeries {
    /// The window's size, in trades or in bars.
    pub window: usize,
    /// The windows, oldest first, one point per position.
    pub points: Vec<RollingPoint>,
}

/// The report's rolling-window analytics: the trade windows and the bar
/// windows, each `None` when the run has too little data for its window.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rolling {
    /// The rolling series of closed-trade windows.
    pub trades: Option<RollingSeries>,
    /// The rolling series of bar windows over the equity curve.
    pub bars: Option<RollingSeries>,
}

/// Returns the rolling series of `window` consecutive closed trades.
///
/// Args:
///     trades: The closed trades, oldest first.
///     window: The window's size in trades, at least 1.
///
/// Returns:
///     The series, or `None` when the run has fewer trades than the
///     window.
fn trade_series(trades: &[Trade], window: usize) -> Option<RollingSeries> {
    let n = trades.len();
    if window == 0 || n < window {
        return None;
    }
    let mut points = Vec::with_capacity(n - window + 1);
    for start in 0..=(n - window) {
        let slice = &trades[start..start + window];
        let net: f64 = slice.iter().map(|t| t.pnl).sum();
        let wins = slice.iter().filter(|t| t.pnl > 0.0).count();
        let returns: Vec<f64> = slice
            .iter()
            .map(|t| {
                if t.entry_value > 0.0 {
                    t.pnl / t.entry_value
                } else {
                    0.0
                }
            })
            .collect();
        let (sharpe, sortino) = sharpe_sortino(&returns, 0.0);
        let last = slice.last()?;
        points.push(RollingPoint {
            index: start + window,
            time_ms: last.exit_time_ms,
            net_profit: net,
            win_rate: wins as f64 * 100.0 / window as f64,
            sharpe,
            sortino,
        });
    }
    Some(RollingSeries { window, points })
}

/// Returns the rolling series of `window` consecutive bars over the
/// equity curve.
///
/// Args:
///     equity: The equity at each bar's close, oldest first.
///     times: The bars' start times, aligned with `equity`.
///     capital: The initial capital, the base of the first bar's return.
///     window: The window's size in bars, at least 1.
///
/// Returns:
///     The series, or `None` when the run has fewer bars than the window.
fn bar_series(equity: &[f64], times: &[i64], capital: f64, window: usize) -> Option<RollingSeries> {
    let n = equity.len();
    if window == 0 || n < window || times.len() < n {
        return None;
    }
    // The return of each bar against the bar before it, the capital for
    // the first bar.
    let returns: Vec<f64> = equity
        .iter()
        .enumerate()
        .map(|(i, value)| {
            let base = if i > 0 { equity[i - 1] } else { capital };
            if base > 0.0 { value / base - 1.0 } else { 0.0 }
        })
        .collect();
    let mut points = Vec::with_capacity(n - window + 1);
    for start in 0..=(n - window) {
        let end = start + window - 1;
        let base = if start > 0 {
            equity[start - 1]
        } else {
            capital
        };
        let net = equity[end] - base;
        let wins = returns[start..=end].iter().filter(|r| **r > 0.0).count();
        let (sharpe, sortino) = sharpe_sortino(&returns[start..=end], 0.0);
        points.push(RollingPoint {
            index: end,
            time_ms: times[end],
            net_profit: net,
            win_rate: wins as f64 * 100.0 / window as f64,
            sharpe,
            sortino,
        });
    }
    Some(RollingSeries { window, points })
}

/// Returns the report's rolling-window analytics: the closed trades'
/// windows and the equity curve's bar windows.
///
/// Args:
///     trades: The closed trades, oldest first.
///     equity: The equity at each bar's close, oldest first.
///     times: The bars' start times, aligned with `equity`.
///     capital: The initial capital.
///     window_trades: The trade window's size in trades.
///     window_bars: The bar window's size in bars.
///
/// Returns:
///     The analytics, or `None` when the run has too little data for both
///     windows.
pub fn rolling(
    trades: &[Trade],
    equity: &[f64],
    times: &[i64],
    capital: f64,
    window_trades: usize,
    window_bars: usize,
) -> Option<Rolling> {
    let trades = trade_series(trades, window_trades);
    let bars = bar_series(equity, times, capital, window_bars);
    if trades.is_none() && bars.is_none() {
        return None;
    }
    Some(Rolling { trades, bars })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ledger::Trade;

    /// Returns a closed trade with the given profit and entry value.
    fn trade(pnl: f64, entry_value: f64, exit_time_ms: i64) -> Trade {
        Trade {
            entry_id: "e".into(),
            exit_id: "x".into(),
            long: pnl >= 0.0,
            qty: 1.0,
            entry_price: 100.0,
            entry_bar: 0,
            entry_time_ms: 0,
            exit_price: 100.0,
            exit_bar: 0,
            exit_time_ms,
            pnl,
            entry_value,
            commission: 0.0,
            entry_commission: 0.0,
            runup: 0.0,
            drawdown: 0.0,
            entry_comment: String::new(),
            exit_comment: String::new(),
        }
    }

    /// The trade windows roll net profit, win rate and the ratios over
    /// consecutive profits, one trade at a time.
    #[test]
    fn trade_windows_roll_the_profits() {
        let trades = [
            trade(10.0, 100.0, 1000),
            trade(-5.0, 100.0, 2000),
            trade(15.0, 100.0, 3000),
            trade(20.0, 100.0, 4000),
        ];
        let series = trade_series(&trades, 2).expect("four trades roll");
        assert_eq!(series.window, 2);
        assert_eq!(series.points.len(), 3);
        // Window (10, -5): net 5, one win of two, returns [0.10, -0.05].
        let first = &series.points[0];
        assert_eq!(first.index, 2);
        assert_eq!(first.time_ms, 2000);
        assert!((first.net_profit - 5.0).abs() < 1e-12);
        assert!((first.win_rate - 50.0).abs() < 1e-12);
        // mean 0.025 over the population SD 0.075; downside 0.0353553.
        assert!((first.sharpe.expect("sharpe") - 1.0 / 3.0).abs() < 1e-12);
        assert!((first.sortino.expect("sortino") - std::f64::consts::FRAC_1_SQRT_2).abs() < 1e-12);
        // Window (-5, 15): net 10, last trade exits at 3000.
        let second = &series.points[1];
        assert_eq!(second.index, 3);
        assert_eq!(second.time_ms, 3000);
        assert!((second.net_profit - 10.0).abs() < 1e-12);
        // Window (15, 20): both win, net 35.
        let third = &series.points[2];
        assert_eq!(third.index, 4);
        assert!((third.win_rate - 100.0).abs() < 1e-12);
        assert!((third.net_profit - 35.0).abs() < 1e-12);
    }

    /// The bar windows roll the equity's close-to-close changes, the
    /// first bar measuring against the capital.
    #[test]
    fn bar_windows_roll_the_equity() {
        let equity = [1000.0, 1010.0, 1020.0, 1005.0];
        let times = [1000, 2000, 3000, 4000];
        let series = bar_series(&equity, &times, 1000.0, 2).expect("rolls");
        assert_eq!(series.points.len(), 3);
        // Window (0, 1): returns [0.0, 0.01], net 10 against the capital.
        let first = &series.points[0];
        assert_eq!(first.index, 1);
        assert_eq!(first.time_ms, 2000);
        assert!((first.net_profit - 10.0).abs() < 1e-12);
        assert!((first.win_rate - 50.0).abs() < 1e-12);
        assert!((first.sharpe.expect("sharpe") - 1.0).abs() < 1e-12);
        // Window (1, 2): both up, net 20 against the first bar.
        let second = &series.points[1];
        assert!((second.net_profit - 20.0).abs() < 1e-12);
        assert!((second.win_rate - 100.0).abs() < 1e-12);
        // Window (2, 3): the last bar is down, net -5 against bar 1.
        let third = &series.points[2];
        assert!((third.net_profit - (-5.0)).abs() < 1e-12);
        assert!((third.win_rate - 50.0).abs() < 1e-12);
        assert!(third.sharpe.expect("sharpe") < 0.0);
    }

    /// A run with too little data for both windows has no analytics.
    #[test]
    fn short_runs_have_no_analytics() {
        let trades = [trade(10.0, 100.0, 1000)];
        let equity = [1000.0, 1010.0];
        let times = [1000, 2000];
        assert!(rolling(&trades, &equity, &times, 1000.0, 30, 100).is_none());
        // One series alone still reports.
        let many: Vec<f64> = (0..100).map(|i| 1000.0 + i as f64).collect();
        let times: Vec<i64> = (0..100).map(|i| i as i64).collect();
        let out = rolling(&[], &many, &times, 1000.0, 30, 100).expect("bars roll");
        assert!(out.trades.is_none());
        assert_eq!(out.bars.expect("bars").points.len(), 1);
    }
}
