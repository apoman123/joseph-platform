// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! Cross-instrument return correlation for the multi-aggregation report.
//!
//! Every instrument's equity curve is forward filled across the union of
//! all instruments' bar timestamps (the same grid `pooled_equity` uses in
//! `transforms`), converted to simple returns on that grid, and each pair
//! of instruments is correlated with the Pearson formula over the bars
//! where both series are defined. Undefined pairs — fewer than two
//! aligned bars, or zero variance on either side — are `NaN`, matching the
//! crate-wide "NaN means undefined" convention.

use std::collections::HashMap;

use crate::request::{InstrumentRun, MultiRequest};
use crate::transforms;
use joseph_backtest_analytics::math;

/// The correlation section's output: labels, matrix, and two summaries.
#[derive(Clone, Debug)]
pub struct CorrelationReport {
    /// Instrument ids, in request order; index `i` labels row/column `i`.
    pub labels: Vec<String>,
    /// Symmetric `n x n` Pearson matrix; the diagonal is `1.0` and
    /// undefined pairs are `NaN`.
    pub matrix: Vec<Vec<f64>>,
    /// Mean of the unique off-diagonal entries (`i < j`), skipping
    /// `NaN`; `NaN` when no pair has a defined correlation.
    pub average_pairwise: f64,
    /// Diversification heuristic in `[0.0, 1.0]`; `NaN` exactly when
    /// [`CorrelationReport::average_pairwise`] is `NaN`. See
    /// [`compute_correlation`] for the formula.
    pub diversification_score: f64,
}

/// Computes the cross-instrument correlation report.
///
/// Returns are simple returns on the union timestamp grid: each
/// instrument's equity is carried forward across gaps (nothing before its
/// first bar), so every instrument's return series spans the same bars and
/// a pair correlates over the bars where both are defined. A pair's
/// correlation is `NaN` when fewer than two bars align or either aligned
/// series has zero variance; the diagonal is always `1.0`.
///
/// `diversification_score` is `(1.0 - average_pairwise)` clamped to
/// `[0.0, 1.0]`: it falls linearly from `1.0` at zero average pairwise
/// correlation to `0.0` at perfect average correlation, and any negative
/// average correlation also scores `1.0` (the clamp). The bounded linear
/// form was chosen over the effective-N variant
/// (`n / (1 + (n - 1) * rho)`) because the latter's scale depends on the
/// instrument count and is not comparable across runs, while this score
/// stays in a fixed, documented range.
pub fn compute_correlation(req: &MultiRequest) -> CorrelationReport {
    let n = req.instruments.len();
    let labels: Vec<String> = req
        .instruments
        .iter()
        .map(|inst| inst.instrument_id.clone())
        .collect();

    let grid = union_grid(&req.instruments);
    let returns: Vec<Vec<f64>> = req
        .instruments
        .iter()
        .map(|inst| aligned_returns(inst, &grid))
        .collect();

    let mut matrix = vec![vec![1.0; n]; n];
    let mut off_diagonal: Vec<f64> = Vec::new();
    for i in 0..n {
        for j in (i + 1)..n {
            let r = pearson_aligned(&returns[i], &returns[j]);
            matrix[i][j] = r;
            matrix[j][i] = r;
            off_diagonal.push(r);
        }
    }

    let observed: Vec<f64> = off_diagonal.into_iter().filter(|r| !r.is_nan()).collect();
    let average_pairwise = if observed.is_empty() {
        f64::NAN
    } else {
        observed.iter().sum::<f64>() / observed.len() as f64
    };
    let diversification_score = if average_pairwise.is_nan() {
        f64::NAN
    } else {
        (1.0 - average_pairwise).clamp(0.0, 1.0)
    };

    CorrelationReport {
        labels,
        matrix,
        average_pairwise,
        diversification_score,
    }
}

/// Sorted, deduplicated union of every instrument's bar timestamps.
fn union_grid(instruments: &[InstrumentRun]) -> Vec<i64> {
    let mut grid: Vec<i64> = instruments
        .iter()
        .flat_map(|inst| inst.equity_curve.iter().map(|&(t, _)| t))
        .collect();
    grid.sort_unstable();
    grid.dedup();
    grid
}

/// One instrument's simple returns aligned to the union grid: entry `i` is
/// the return between grid points `i` and `i + 1`, or `NaN` while the
/// instrument has no equity at either point (before its first bar). Equity
/// is forward filled across gaps, so a bar inside the instrument's span
/// without its own quote carries the last equity and yields a `0.0`
/// return — every instrument's series then spans the same bars.
fn aligned_returns(inst: &InstrumentRun, grid: &[i64]) -> Vec<f64> {
    let by_time: HashMap<i64, f64> = inst.equity_curve.iter().cloned().collect();
    let mut first: Option<usize> = None;
    let mut last: Option<f64> = None;
    let mut filled: Vec<(i64, f64)> = Vec::new();
    for (idx, &t) in grid.iter().enumerate() {
        if let Some(&equity) = by_time.get(&t) {
            last = Some(equity);
            if first.is_none() {
                first = Some(idx);
            }
        }
        if let Some(equity) = last {
            filled.push((t, equity));
        }
    }
    let mut out = vec![f64::NAN; grid.len().saturating_sub(1)];
    // `filled[k]` sits at grid index `first + k`, so the return between
    // `filled[k]` and `filled[k + 1]` is bar `first + k`.
    if let Some(first_idx) = first {
        for (k, &r) in transforms::equity_to_returns(&filled).iter().enumerate() {
            out[first_idx + k] = r;
        }
    }
    out
}

/// Pearson correlation over the bars where both aligned series are
/// defined (`NaN` entries are skipped pairwise). `NaN` when fewer than
/// two bars align or either side has zero variance; the result is clamped
/// to `[-1.0, 1.0]` to absorb floating-point overshoot.
fn pearson_aligned(x: &[f64], y: &[f64]) -> f64 {
    let pairs: Vec<(f64, f64)> = x
        .iter()
        .copied()
        .zip(y.iter().copied())
        .filter(|&(a, b)| !a.is_nan() && !b.is_nan())
        .collect();
    if pairs.len() < 2 {
        return f64::NAN;
    }
    let xs: Vec<f64> = pairs.iter().map(|&(a, _)| a).collect();
    let ys: Vec<f64> = pairs.iter().map(|&(_, b)| b).collect();
    let mx = math::mean(&xs);
    let my = math::mean(&ys);
    let mut cov = 0.0_f64;
    let mut vx = 0.0_f64;
    let mut vy = 0.0_f64;
    for &(a, b) in &pairs {
        let dx = a - mx;
        let dy = b - my;
        cov += dx * dy;
        vx += dx * dx;
        vy += dy * dy;
    }
    if vx == 0.0 || vy == 0.0 {
        return f64::NAN;
    }
    (cov / (vx * vy).sqrt()).clamp(-1.0, 1.0)
}

#[cfg(test)]
mod tests {
    use crate::request::{InstrumentRun, MultiRequest};

    use super::compute_correlation;

    fn inst(id: &str, curve: Vec<(i64, f64)>) -> InstrumentRun {
        InstrumentRun {
            instrument_id: id.to_string(),
            venue: "binance".to_string(),
            asset_class: "CRYPTO".to_string(),
            market_type: "spot".to_string(),
            initial_equity: curve.first().map(|&(_, e)| e).unwrap_or(0.0),
            equity_curve: curve,
            trades: Vec::new(),
        }
    }

    fn req(instruments: Vec<InstrumentRun>) -> MultiRequest {
        MultiRequest {
            from_ms: 0,
            to_ms: 86_400_000,
            periods_per_year: 252.0,
            rf: 0.0,
            account_currency: "USD".to_string(),
            instruments,
        }
    }

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn hand_computed_pairwise_correlation() {
        // A: +1%, +2%, +3% per bar; B: +2%, +1%, +3%. With x = [0.01,
        // 0.02, 0.03] and y = [0.02, 0.01, 0.03] both means are 0.02,
        // the deviations are ±0.01/0, so cov = 0.0001 and each variance
        // is 0.0002: Pearson = 0.5 exactly.
        let a = inst(
            "A",
            vec![(0, 100.0), (1, 101.0), (2, 103.02), (3, 106.1106)],
        );
        let b = inst(
            "B",
            vec![(0, 100.0), (1, 102.0), (2, 103.02), (3, 106.1106)],
        );
        let report = compute_correlation(&req(vec![a, b]));
        assert_eq!(report.labels, vec!["A".to_string(), "B".to_string()]);
        assert_eq!(report.matrix.len(), 2);
        assert_eq!(report.matrix[0][0], 1.0);
        assert_eq!(report.matrix[1][1], 1.0);
        assert!(close(report.matrix[0][1], 0.5));
        assert_eq!(report.matrix[0][1], report.matrix[1][0]);
        assert!(close(report.average_pairwise, 0.5));
        assert!(close(report.diversification_score, 0.5));
    }

    #[test]
    fn perfectly_correlated_pairs_hit_the_bounds() {
        // B's returns are exactly 2x A's (correlation +1) and C's are
        // exactly the negation (-1). The unique off-diagonals (1, -1,
        // -1) average to -1/3, and the clamp caps 1 - (-1/3) = 4/3 at
        // 1.0.
        let a = inst("A", vec![(0, 100.0), (1, 101.0), (2, 103.02)]);
        let b = inst("B", vec![(0, 100.0), (1, 102.0), (2, 106.08)]);
        let c = inst("C", vec![(0, 100.0), (1, 99.0), (2, 97.02)]);
        let report = compute_correlation(&req(vec![a, b, c]));
        assert!(close(report.matrix[0][1], 1.0));
        assert!(close(report.matrix[0][2], -1.0));
        assert!(close(report.matrix[1][2], -1.0));
        assert!(close(report.average_pairwise, -1.0 / 3.0));
        assert_eq!(report.diversification_score, 1.0);
    }

    #[test]
    fn average_pairwise_of_a_known_matrix() {
        // A and B as in the hand-computed test (corr 0.5); C is 2x A's
        // equity, so C's returns equal A's: corr(A, C) = 1 and
        // corr(B, C) = 0.5. The unique off-diagonals (0.5, 1.0, 0.5)
        // average to 2/3 and the diversification score is 1 - 2/3.
        let a = inst(
            "A",
            vec![(0, 100.0), (1, 101.0), (2, 103.02), (3, 106.1106)],
        );
        let b = inst(
            "B",
            vec![(0, 100.0), (1, 102.0), (2, 103.02), (3, 106.1106)],
        );
        let c = inst(
            "C",
            vec![(0, 200.0), (1, 202.0), (2, 206.04), (3, 212.2212)],
        );
        let report = compute_correlation(&req(vec![a, b, c]));
        assert_eq!(report.matrix.len(), 3);
        assert!(close(report.matrix[0][1], 0.5));
        assert!(close(report.matrix[0][2], 1.0));
        assert!(close(report.matrix[1][2], 0.5));
        assert!(close(report.average_pairwise, 2.0 / 3.0));
        assert!(close(report.diversification_score, 1.0 / 3.0));
    }

    #[test]
    fn forward_fill_aligns_staggered_instruments() {
        // The union grid is [0, 1, 2]; timestamp 1 exists only in B. A
        // skips it: forward fill carries A's equity through the gap, so
        // A's returns are [0.0, 0.1] — identical to B's — and the pair
        // correlates 1.0. Without the fill A would carry a single
        // return and fewer than two bars would align.
        let a = inst("A", vec![(0, 100.0), (2, 110.0)]);
        let b = inst("B", vec![(0, 100.0), (1, 100.0), (2, 110.0)]);
        let report = compute_correlation(&req(vec![a, b]));
        assert!(close(report.matrix[0][1], 1.0));
    }

    #[test]
    fn degenerate_pairs_are_nan() {
        // D has a single bar (no returns at all), E is flat (zero
        // variance), and F starts late with a single defined return, so
        // fewer than two bars align with A. Every off-diagonal is NaN,
        // and the averages are NaN too.
        let a = inst("A", vec![(0, 100.0), (2, 110.0)]);
        let d = inst("D", vec![(0, 100.0)]);
        let e = inst("E", vec![(0, 100.0), (1, 100.0), (2, 100.0)]);
        let f = inst("F", vec![(1, 50.0), (2, 55.0)]);
        let report = compute_correlation(&req(vec![a, d, e, f]));
        assert_eq!(report.matrix.len(), 4);
        for i in 0..4 {
            assert_eq!(report.matrix[i][i], 1.0);
            for j in 0..4 {
                if i != j {
                    assert!(
                        report.matrix[i][j].is_nan(),
                        "pair ({i}, {j}) should be NaN"
                    );
                }
            }
        }
        assert!(report.average_pairwise.is_nan());
        assert!(report.diversification_score.is_nan());
    }

    #[test]
    fn single_and_empty_instrument_lists() {
        let single = compute_correlation(&req(vec![inst("A", vec![(0, 100.0), (1, 110.0)])]));
        assert_eq!(single.matrix, vec![vec![1.0]]);
        assert!(single.average_pairwise.is_nan());
        assert!(single.diversification_score.is_nan());

        let empty = compute_correlation(&req(vec![]));
        assert!(empty.labels.is_empty());
        assert!(empty.matrix.is_empty());
        assert!(empty.average_pairwise.is_nan());
        assert!(empty.diversification_score.is_nan());
    }
}
