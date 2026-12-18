// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Pooled and per-instrument drawdown analysis, reusing the analytics
//! crate's quantstats-compatible series primitives.
//!
//! The pooled equity curve comes from `transforms::pooled_equity`; its
//! simple returns feed `series::max_drawdown` and `series::drawdown`.
//! Timestamp alignment follows the analytics crate convention that a return
//! is attributed to the bar that realises it: `equity_to_returns` produces
//! `r[i] = e[i+1]/e[i] - 1`, so the drawdown of return `i` is stamped with
//! pooled timestamp `ts[i+1]` — hence the `skip(1)` below. Drawdown values
//! are fractions (deepest decline as a negative fraction); episode details
//! carry percent values, per the analytics crate.

use crate::request::MultiRequest;
use crate::transforms::{epoch_ms_to_timestamp, equity_to_returns, pooled_equity};
use joseph_backtest_analytics::Timestamp;
use joseph_backtest_analytics::series::{drawdown, drawdown_details, max_drawdown};

pub use joseph_backtest_analytics::series::DrawdownDetail;

/// One instrument's own deepest drawdown.
#[derive(Clone, Debug)]
pub struct InstrumentDrawdown {
    /// Venue-qualified instrument id.
    pub instrument_id: String,
    /// Deepest point-to-trough decline on the instrument's own equity
    /// curve, as a fraction <= 0; `0.0` when it never declines.
    pub max_drawdown: f64,
}

/// Pooled and per-instrument drawdown statistics for one multi-run.
#[derive(Clone, Debug)]
pub struct DrawdownReport {
    /// Deepest drawdown on the pooled (summed) equity curve, fraction <= 0.
    pub pooled_max_drawdown: f64,
    /// Per-episode details of the pooled drawdown series, oldest first.
    pub pooled_episodes: Vec<DrawdownDetail>,
    /// One entry per instrument, in request order.
    pub per_instrument_max_drawdown: Vec<InstrumentDrawdown>,
}

/// Computes the pooled and per-instrument drawdown report.
pub fn drawdown_report(req: &MultiRequest) -> DrawdownReport {
    let (pooled_ts, pooled_equity) = pooled_equity(&req.instruments);
    let pooled_points: Vec<(i64, f64)> = pooled_ts
        .iter()
        .copied()
        .zip(pooled_equity.iter().copied())
        .collect();
    let pooled_returns = equity_to_returns(&pooled_points);

    let pooled_max_drawdown = max_drawdown(&pooled_returns);
    // Return `i` is realised at pooled point `i + 1`, so the episode
    // timestamps skip the curve's first (baseline) point.
    let aligned_ts: Vec<Timestamp> = pooled_ts
        .iter()
        .skip(1)
        .map(|&t| epoch_ms_to_timestamp(t))
        .collect();
    let pooled_episodes = drawdown_details(&aligned_ts, &drawdown(&pooled_returns));

    let per_instrument_max_drawdown = req
        .instruments
        .iter()
        .map(|inst| {
            let returns = equity_to_returns(&inst.equity_curve);
            InstrumentDrawdown {
                instrument_id: inst.instrument_id.clone(),
                max_drawdown: max_drawdown(&returns),
            }
        })
        .collect();

    DrawdownReport {
        pooled_max_drawdown,
        pooled_episodes,
        per_instrument_max_drawdown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::request::InstrumentRun;

    const DAY_MS: i64 = 86_400_000;
    /// 2026-06-01 (a Monday) at epoch milliseconds.
    const D0: i64 = 1_780_272_000_000;

    fn inst(id: &str, curve: Vec<(i64, f64)>) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: "binance".to_string(),
            asset_class: "CRYPTO".to_string(),
            market_type: "spot".to_string(),
            initial_equity: 10_000.0,
            equity_curve: curve,
            trades: Vec::new(),
        }
    }

    fn req(instruments: Vec<InstrumentRun>) -> MultiRequest {
        MultiRequest {
            from_ms: D0,
            to_ms: D0 + 3 * DAY_MS,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments,
        }
    }

    #[test]
    fn single_drawdown_episode_hand_computed() {
        // 100 -> 120 -> 90 -> 110 on consecutive days (06-01 .. 06-04).
        // Returns: [+0.2, -0.25, +1/9]. Peak 1.2, trough 0.9: the deepest
        // decline is -25%, observed at the 06-03 bar; the series never
        // recovers to its peak, so the episode runs to the last bar.
        let r = req(vec![inst(
            "A",
            vec![
                (D0, 100.0),
                (D0 + DAY_MS, 120.0),
                (D0 + 2 * DAY_MS, 90.0),
                (D0 + 3 * DAY_MS, 110.0),
            ],
        )]);
        let report = drawdown_report(&r);

        assert!((report.pooled_max_drawdown - (-0.25)).abs() < 1e-12);
        assert_eq!(report.pooled_episodes.len(), 1);
        let ep = &report.pooled_episodes[0];
        assert_eq!(ep.start, "2026-06-03");
        assert_eq!(ep.valley, "2026-06-03");
        assert_eq!(ep.end, "2026-06-04");
        assert_eq!(ep.days, 2.0);
        assert!((ep.max_drawdown - (-25.0)).abs() < 1e-12);

        // The single instrument is the whole pool.
        assert_eq!(report.per_instrument_max_drawdown.len(), 1);
        assert!((report.per_instrument_max_drawdown[0].max_drawdown - (-0.25)).abs() < 1e-12);
    }

    #[test]
    fn per_instrument_matches_manual_and_pool_sums() {
        // A: 100 -> 80 (own mdd -0.2). B: 100 -> 100 (mdd 0.0).
        // C: empty curve contributes nothing to the pool.
        let r = req(vec![
            inst("A", vec![(D0, 100.0), (D0 + DAY_MS, 80.0)]),
            inst("B", vec![(D0, 100.0), (D0 + DAY_MS, 100.0)]),
            inst("C", Vec::new()),
        ]);
        let report = drawdown_report(&r);

        // Pool: 200 -> 180, a single -0.1 return.
        assert!((report.pooled_max_drawdown - (-0.1)).abs() < 1e-9);
        // The pool begins inside its only drawdown and never recovers, so
        // the quantstats edge rule yields no episode rows.
        assert!(report.pooled_episodes.is_empty());

        let per = &report.per_instrument_max_drawdown;
        assert_eq!(per.len(), 3);
        assert_eq!(per[0].instrument_id, "A");
        assert!((per[0].max_drawdown - (-0.2)).abs() < 1e-12);
        assert_eq!(per[1].instrument_id, "B");
        assert_eq!(per[1].max_drawdown, 0.0);
        assert_eq!(per[2].instrument_id, "C");
        assert_eq!(per[2].max_drawdown, 0.0);
    }

    #[test]
    fn recovery_episode_closes_at_last_drawdown_bar() {
        // 100 -> 100 -> 90 -> 100: the decline is observed at the 06-03
        // bar and recovery lands on 06-04, so the episode is the single
        // non-zero bar (06-03) before recovery.
        let r = req(vec![inst(
            "A",
            vec![
                (D0, 100.0),
                (D0 + DAY_MS, 100.0),
                (D0 + 2 * DAY_MS, 90.0),
                (D0 + 3 * DAY_MS, 100.0),
            ],
        )]);
        let report = drawdown_report(&r);

        assert!((report.pooled_max_drawdown - (-0.1)).abs() < 1e-12);
        assert_eq!(report.pooled_episodes.len(), 1);
        let ep = &report.pooled_episodes[0];
        assert_eq!(ep.start, "2026-06-03");
        assert_eq!(ep.valley, "2026-06-03");
        assert_eq!(ep.end, "2026-06-03");
        assert_eq!(ep.days, 1.0);
        assert!((ep.max_drawdown - (-10.0)).abs() < 1e-12);
    }
}
