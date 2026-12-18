// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The cross-instrument headline and the best/worst leaderboard.
//!
//! The headline pools every instrument: trade-based statistics over all
//! trades and bar-based risk metrics over the pooled equity curve (delegated
//! to the analytics crate). The leaderboard ranks instruments by net P&L,
//! profit factor, Sharpe and drawdown — all four are "higher is better"
//! (drawdown is negative, so its shallowest value wins).

use joseph_backtest_analytics::{metrics, series};

use crate::persymbol::PerSymbolRow;
use crate::request::MultiRequest;
use crate::transforms;

/// Pooled, cross-instrument headline performance.
#[derive(Clone, Debug)]
pub struct Headline {
    /// Number of instruments in the run.
    pub instruments: usize,
    /// Sum of every instrument's realised trade P&L, account currency.
    pub net_pnl: f64,
    /// Total number of trades across all instruments.
    pub trades: usize,
    /// Trades with positive P&L.
    pub wins: usize,
    /// Trades with negative P&L.
    pub losses: usize,
    /// `wins / trades`; NaN when there are no trades.
    pub win_rate: f64,
    /// Gross winning P&L over gross losing P&L across all trades.
    pub profit_factor: f64,
    /// Mean winning-trade P&L.
    pub avg_win: f64,
    /// Mean losing-trade P&L (negative).
    pub avg_loss: f64,
    /// Largest single-trade P&L across all instruments.
    pub best_trade: f64,
    /// Smallest single-trade P&L across all instruments.
    pub worst_trade: f64,
    /// Deepest drawdown of the pooled equity curve (fraction <= 0).
    pub max_drawdown: f64,
    /// Annualised Sharpe ratio of the pooled returns.
    pub sharpe: f64,
    /// Annualised Sortino ratio of the pooled returns.
    pub sortino: f64,
    /// Annualised volatility of the pooled returns.
    pub volatility: f64,
    /// Compound annual growth rate of the pooled returns.
    pub cagr: f64,
}

/// One ranked instrument in the leaderboard.
#[derive(Clone, Debug)]
pub struct Rank {
    /// The instrument this rank refers to.
    pub instrument_id: String,
    /// The metric value that earned the rank.
    pub value: f64,
}

/// Best and worst instrument for one leaderboard metric.
#[derive(Clone, Debug)]
pub struct LeaderboardEntry {
    /// Metric name: `net_pnl`, `profit_factor`, `sharpe` or `max_drawdown`.
    pub metric: String,
    /// Highest-valued instrument; None when every value is NaN.
    pub best: Option<Rank>,
    /// Lowest-valued instrument; None when every value is NaN.
    pub worst: Option<Rank>,
}

/// Computes the pooled headline from all trades and the pooled equity curve.
pub fn compute_headline(req: &MultiRequest, rows: &[PerSymbolRow]) -> Headline {
    let all_pnls: Vec<f64> = req
        .instruments
        .iter()
        .flat_map(|i| i.trades.iter().map(|t| t.pnl))
        .collect();
    let net_pnl: f64 = all_pnls.iter().sum();
    let trades = all_pnls.len();
    let wins = all_pnls.iter().filter(|p| **p > 0.0).count();
    let losses = all_pnls.iter().filter(|p| **p < 0.0).count();
    let win_rate = if trades > 0 {
        wins as f64 / trades as f64
    } else {
        f64::NAN
    };
    let gross_win: f64 = all_pnls.iter().filter(|p| **p > 0.0).sum();
    let gross_loss: f64 = all_pnls.iter().filter(|p| **p < 0.0).sum();
    let profit_factor = if gross_loss < 0.0 {
        gross_win / -gross_loss
    } else if gross_win > 0.0 {
        f64::INFINITY
    } else {
        f64::NAN
    };
    let avg_win = if wins > 0 {
        gross_win / wins as f64
    } else {
        0.0
    };
    let avg_loss = if losses > 0 {
        gross_loss / losses as f64
    } else {
        0.0
    };
    let (best_trade, worst_trade) = if all_pnls.is_empty() {
        (f64::NAN, f64::NAN)
    } else {
        (
            all_pnls.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
            all_pnls.iter().cloned().fold(f64::INFINITY, f64::min),
        )
    };

    let (pooled_ts, pooled_eq) = transforms::pooled_equity(&req.instruments);
    let pooled_points: Vec<(i64, f64)> = pooled_ts.into_iter().zip(pooled_eq).collect();
    let pooled_returns = transforms::equity_to_returns(&pooled_points);
    let periods = req.periods_per_year;

    Headline {
        instruments: rows.len(),
        net_pnl,
        trades,
        wins,
        losses,
        win_rate,
        profit_factor,
        avg_win,
        avg_loss,
        best_trade,
        worst_trade,
        max_drawdown: series::max_drawdown(&pooled_returns),
        sharpe: metrics::sharpe(&pooled_returns, req.rf, periods, false),
        sortino: metrics::sortino(&pooled_returns, req.rf, periods, false),
        volatility: metrics::volatility(&pooled_returns, periods),
        cagr: metrics::cagr(&pooled_returns, true, periods),
    }
}

/// Computes the best/worst leaderboard over net P&L, profit factor, Sharpe
/// and drawdown, in request order. NaN values are skipped.
pub fn compute_leaderboard(rows: &[PerSymbolRow]) -> Vec<LeaderboardEntry> {
    vec![
        ranked("net_pnl", rows, |r| r.net_pnl),
        ranked("profit_factor", rows, |r| r.profit_factor),
        ranked("sharpe", rows, |r| r.sharpe),
        ranked("max_drawdown", rows, |r| r.max_drawdown),
    ]
}

fn ranked(
    metric: &str,
    rows: &[PerSymbolRow],
    key: impl Fn(&PerSymbolRow) -> f64,
) -> LeaderboardEntry {
    let mut best: Option<Rank> = None;
    let mut worst: Option<Rank> = None;
    for row in rows {
        let value = key(row);
        if value.is_nan() {
            continue;
        }
        let better = best.as_ref().map_or(true, |b| value > b.value);
        let worse = worst.as_ref().map_or(true, |w| value < w.value);
        if better {
            best = Some(Rank {
                instrument_id: row.instrument_id.clone(),
                value,
            });
        }
        if worse {
            worst = Some(Rank {
                instrument_id: row.instrument_id.clone(),
                value,
            });
        }
    }
    LeaderboardEntry {
        metric: metric.to_string(),
        best,
        worst,
    }
}
