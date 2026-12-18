// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The per-symbol summary table: one [`PerSymbolRow`] per instrument, mixing
//! trade-based performance statistics (freqtrade-style: net P&L, wins and
//! losses, profit factor, best/worst trade, streaks) with bar-based risk
//! metrics delegated to the analytics crate (Sharpe, Sortino, volatility,
//! max drawdown and CAGR on the instrument's own simple returns).

use joseph_backtest_analytics::{metrics, series};

use crate::request::{InstrumentRun, MultiRequest};
use crate::transforms;

/// One instrument's row in the per-symbol summary table.
#[derive(Clone, Debug)]
pub struct PerSymbolRow {
    /// Venue-qualified instrument id.
    pub instrument_id: String,
    /// Venue name.
    pub venue: String,
    /// Asset class (`CRYPTO`, `EQUITY`, …).
    pub asset_class: String,
    /// Market type (`spot`, `perp`, `stock`, …).
    pub market_type: String,
    /// Sum of realised trade P&L, in account currency.
    pub net_pnl: f64,
    /// Number of trades in the run.
    pub trades: usize,
    /// Trades with positive P&L.
    pub wins: usize,
    /// Trades with negative P&L.
    pub losses: usize,
    /// `wins / trades`; NaN when there are no trades.
    pub win_rate: f64,
    /// Gross winning P&L over gross losing P&L; NaN when neither side has
    /// any trade, `+inf` when there are wins but no losses.
    pub profit_factor: f64,
    /// Mean winning-trade P&L.
    pub avg_win: f64,
    /// Mean losing-trade P&L (negative).
    pub avg_loss: f64,
    /// Largest single-trade P&L.
    pub best_trade: f64,
    /// Smallest single-trade P&L.
    pub worst_trade: f64,
    /// Longest winning streak.
    pub max_consecutive_wins: usize,
    /// Longest losing streak.
    pub max_consecutive_losses: usize,
    /// Deepest drawdown on the instrument's equity curve (fraction <= 0).
    pub max_drawdown: f64,
    /// Annualised Sharpe ratio on the instrument's returns.
    pub sharpe: f64,
    /// Annualised Sortino ratio on the instrument's returns.
    pub sortino: f64,
    /// Annualised volatility of the instrument's returns.
    pub volatility: f64,
    /// Compound annual growth rate of the instrument's returns.
    pub cagr: f64,
}

/// Computes the per-symbol table: one row per instrument, in request order.
pub fn compute_per_symbol(req: &MultiRequest) -> Vec<PerSymbolRow> {
    req.instruments
        .iter()
        .map(|inst| compute_row(inst, req))
        .collect()
}

fn compute_row(inst: &InstrumentRun, req: &MultiRequest) -> PerSymbolRow {
    let pnls: Vec<f64> = inst.trades.iter().map(|t| t.pnl).collect();
    let net_pnl: f64 = pnls.iter().sum();
    let trades = pnls.len();
    let wins = pnls.iter().filter(|p| **p > 0.0).count();
    let losses = pnls.iter().filter(|p| **p < 0.0).count();
    let win_rate = if trades > 0 {
        wins as f64 / trades as f64
    } else {
        f64::NAN
    };
    let gross_win: f64 = pnls.iter().filter(|p| **p > 0.0).sum();
    let gross_loss: f64 = pnls.iter().filter(|p| **p < 0.0).sum();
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
    let (best_trade, worst_trade) = if pnls.is_empty() {
        (f64::NAN, f64::NAN)
    } else {
        (
            pnls.iter().cloned().fold(f64::NEG_INFINITY, f64::max),
            pnls.iter().cloned().fold(f64::INFINITY, f64::min),
        )
    };
    let (max_consecutive_wins, max_consecutive_losses) = max_consecutive(&pnls);

    let returns = transforms::equity_to_returns(&inst.equity_curve);
    let periods = req.periods_per_year;
    PerSymbolRow {
        instrument_id: inst.instrument_id.clone(),
        venue: inst.venue.clone(),
        asset_class: inst.asset_class.clone(),
        market_type: inst.market_type.clone(),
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
        max_consecutive_wins,
        max_consecutive_losses,
        max_drawdown: series::max_drawdown(&returns),
        sharpe: metrics::sharpe(&returns, req.rf, periods, false),
        sortino: metrics::sortino(&returns, req.rf, periods, false),
        volatility: metrics::volatility(&returns, periods),
        cagr: metrics::cagr(&returns, true, periods),
    }
}

/// Longest consecutive winning and losing streaks over trade P&L signs. A
/// breakeven trade (exactly `0.0`) breaks both streaks.
fn max_consecutive(pnls: &[f64]) -> (usize, usize) {
    let (mut wins, mut losses) = (0, 0);
    let (mut best_wins, mut best_losses) = (0, 0);
    for p in pnls {
        if *p > 0.0 {
            wins += 1;
            losses = 0;
            best_wins = best_wins.max(wins);
        } else if *p < 0.0 {
            losses += 1;
            wins = 0;
            best_losses = best_losses.max(losses);
        } else {
            wins = 0;
            losses = 0;
        }
    }
    (best_wins, best_losses)
}
