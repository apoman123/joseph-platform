// Copyright (c) 2026 apoman123
// SPDX-License-Identifier: MIT
//! The trade-outcome analytics beyond TradingView: the tail risk of the
//! trades' and the equity's returns (VaR and CVaR), the pain and ulcer
//! indexes of the equity curve's drawdowns, and the time in market.
//!
//! Not to be confused with [`crate::outcome`], the Strategy Report
//! contract every script host builds from the broker.

use serde::{Deserialize, Serialize};

use crate::analytics::percentile;
use crate::ledger::Trade;

/// The confidence level of the VaR and CVaR figures, percent.
pub const DEFAULT_CONFIDENCE: f64 = 95.0;

/// Value at risk and conditional value at risk of one return population.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RiskTail {
    /// The confidence level, percent.
    pub confidence: f64,
    /// The (100 − confidence) percentile of the returns: the loss
    /// threshold the run does not cross with `confidence` percent
    /// certainty, negative for a loss.
    pub var: f64,
    /// The mean of the returns at or below `var`: the expected shortfall,
    /// the loss the run makes on average once it crosses `var`.
    pub cvar: f64,
}

/// Returns the mean of `values`, 0.0 when there are none.
fn mean_or_zero(values: impl Iterator<Item = f64>) -> f64 {
    let (sum, count) = values.fold((0.0, 0usize), |(s, n), v| (s + v, n + 1));
    if count == 0 { 0.0 } else { sum / count as f64 }
}

/// Returns the RiskTail of `returns` at `confidence` percent: VaR is the
/// (100 − confidence) percentile, linearly interpolated like the
/// analytics' distributions, and CVaR the mean of the returns at or
/// below it. The tail is never empty, so CVaR is always defined.
fn risk_tail(returns: &[f64], confidence: f64) -> RiskTail {
    let mut sorted: Vec<f64> = returns.to_vec();
    sorted.sort_by(f64::total_cmp);
    let var = percentile(&sorted, 1.0 - confidence / 100.0);
    let cvar = mean_or_zero(sorted.iter().copied().filter(|r| *r <= var));
    RiskTail {
        confidence,
        var,
        cvar,
    }
}

/// The trade-outcome analytics beyond TradingView of one run.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Outcomes {
    /// The VaR and CVaR of the closed trades' returns (profit over entry
    /// value); `None` without closed trades.
    pub trade_returns: Option<RiskTail>,
    /// The VaR and CVaR of the equity curve's close-to-close returns, the
    /// first bar measured against the initial capital; bars after a
    /// non-positive equity carry no return.
    pub equity_returns: RiskTail,
    /// Time in market: the share of bars closed with a position,
    /// percent.
    pub time_in_market: f64,
    /// Pain index: the mean drawdown from the equity curve's running
    /// peak, in currency.
    pub pain_index: f64,
    /// Ulcer index: the root mean square of the equity curve's
    /// drawdown percentages (drawdown over its peak, in percent).
    pub ulcer_index: f64,
}

/// Returns the Outcomes of the closed trades `trades`, the close equity
/// `equity` and the signed positions `position` (indexed by bar, `None`
/// beyond its end), at `confidence` percent, relative to `capital`.
/// `None` without equity, mirroring the other analytics' rule that a run
/// without data carries no analytics.
pub fn outcomes(
    trades: &[Trade],
    equity: &[f64],
    position: &[f64],
    capital: f64,
    confidence: f64,
) -> Option<Outcomes> {
    if equity.is_empty() {
        return None;
    }
    // The trades' returns: profit over entry value, trades without entry
    // value carrying none.
    let trade_returns = (!trades.is_empty()).then(|| {
        let returns: Vec<f64> = trades
            .iter()
            .filter(|t| t.entry_value > 0.0)
            .map(|t| t.pnl / t.entry_value)
            .collect();
        risk_tail(&returns, confidence)
    });
    // The equity's close-to-close returns, the first against capital.
    let mut returns = Vec::with_capacity(equity.len());
    let mut prev = capital;
    for &value in equity {
        if prev > 0.0 {
            returns.push(value / prev - 1.0);
        }
        prev = value;
    }
    let equity_returns = risk_tail(&returns, confidence);
    // The pain and ulcer indexes over the equity curve's drawdowns from
    // their running peaks, anchored at the capital like the report's.
    let mut peak = capital;
    let (mut pain_sum, mut ulcer_sq_sum) = (0.0, 0.0);
    for &value in equity {
        peak = peak.max(value);
        let drawdown = (peak - value).max(0.0);
        pain_sum += drawdown;
        let depth = if peak > 0.0 {
            drawdown / peak * 100.0
        } else {
            0.0
        };
        ulcer_sq_sum += depth * depth;
    }
    let bars = equity.len() as f64;
    // Time in market: the share of bars closed with a position.
    let in_market = equity
        .iter()
        .enumerate()
        .filter(|(i, _)| position.get(*i).copied().unwrap_or(0.0) != 0.0)
        .count();
    Some(Outcomes {
        trade_returns,
        equity_returns,
        time_in_market: in_market as f64 / bars * 100.0,
        pain_index: pain_sum / bars,
        ulcer_index: (ulcer_sq_sum / bars).sqrt(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a closed long trade with `pnl` and `entry_value`.
    fn trade(pnl: f64, entry_value: f64) -> Trade {
        Trade {
            entry_id: "L".to_owned(),
            exit_id: "L".to_owned(),
            long: true,
            qty: 1.0,
            entry_price: 100.0,
            entry_bar: 0,
            entry_time_ms: 0,
            exit_price: 100.0,
            exit_bar: 1,
            exit_time_ms: 0,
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

    /// Checks the VaR and CVaR of hand-worked returns at 95 percent.
    #[test]
    fn risk_tail_interpolates_the_percentile() {
        // Returns sorted: −0.20, −0.05, 0.02, 0.05, 0.10. The 5th
        // percentile sits at position 0.2: −0.20 + 0.2 × 0.15 = −0.17.
        // Only −0.20 is at or below it, so the CVaR is −0.20.
        let returns = [0.10, -0.05, 0.02, -0.20, 0.05];
        let tail = risk_tail(&returns, 95.0);
        assert_eq!(tail.confidence, 95.0);
        assert!((tail.var - -0.17).abs() < 1e-12);
        assert_eq!(tail.cvar, -0.20);
    }

    /// Checks the outcomes of a hand-worked curve: two trades, an equity
    /// dip and recovery, half the bars in the market.
    #[test]
    fn outcomes_aggregate_the_curve() {
        let trades = [trade(10.0, 100.0), trade(-5.0, 100.0)];
        // Equity 100, 90, 110, 105: returns −0.10, 2/9, −1/22. The 5th
        // percentile of the three sorted returns sits at position 0.1:
        // −0.10 + 0.1 × (−1/22 + 0.10).
        let equity = [100.0, 90.0, 110.0, 105.0];
        let position = [1.0, 1.0, 0.0, 0.0];
        let out = outcomes(&trades, &equity, &position, 100.0, 95.0).unwrap();
        let trade_tail = out.trade_returns.as_ref().unwrap();
        // Two returns sorted: −0.05, 0.10. The 5th percentile sits at
        // position 0.05: −0.05 × 0.95 + 0.10 × 0.05 = −0.0425. Only
        // −0.05 is at or below it, so the CVaR is −0.05.
        assert!((trade_tail.var - -0.0425).abs() < 1e-12);
        assert_eq!(trade_tail.cvar, -0.05);
        // The four equity returns, the first against the capital: 0,
        // −0.10, 2/9, −1/22. Sorted: −0.10, −1/22, 0, 2/9. The 5th
        // percentile sits at position 0.15: −0.10 + 0.15 × (−1/22 +
        // 0.10). Only −0.10 is at or below it.
        let expected_var = -0.10 + 0.15 * (-1.0 / 22.0 + 0.10);
        assert!((out.equity_returns.var - expected_var).abs() < 1e-12);
        assert!((out.equity_returns.cvar + 0.10).abs() < 1e-12);
        // Time in market: 2 of 4 bars.
        assert_eq!(out.time_in_market, 50.0);
        // Pain: drawdowns 0, 10, 0, 5 over 4 bars.
        assert_eq!(out.pain_index, 3.75);
        // Ulcer: depths 0, 10, 0, 50/11 percent, root mean square.
        let depth: f64 = 5.0 / 110.0 * 100.0;
        assert!((out.ulcer_index - ((100.0 + depth * depth) / 4.0).sqrt()).abs() < 1e-12);
    }

    /// Checks that a run without equity carries no outcomes and that a
    /// run without trades still has its equity risk.
    #[test]
    fn empty_runs_have_no_outcomes() {
        assert!(outcomes(&[], &[], &[], 100.0, 95.0).is_none());
        let out = outcomes(&[], &[100.0, 105.0], &[], 100.0, 95.0).unwrap();
        assert!(out.trade_returns.is_none());
        // The two returns are 0 (the first bar against the capital) and
        // +5%: the 5th percentile sits at position 0.05, so the VaR is
        // 0 × 0.95 + 0.05 × 0.05 = 0.0025, and only the 0 is at or
        // below it.
        assert!((out.equity_returns.var - 0.0025).abs() < 1e-12);
        assert_eq!(out.equity_returns.cvar, 0.0);
        assert_eq!(out.time_in_market, 0.0);
        assert_eq!(out.pain_index, 0.0);
        assert_eq!(out.ulcer_index, 0.0);
    }
}
