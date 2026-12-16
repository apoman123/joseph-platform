// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Benchmark-relative metrics: beta/alpha (OLS greeks), R², information
//! ratio and the Treynor ratio.
//!
//! Pairing convention (quantstats `_paired_observations`): joint estimators
//! run over the **intersection** of the two timestamp sets, keeping only
//! pairs where both sides are observed and non-`NaN`. Duplicate timestamps
//! are not part of the input contract; if they occur, the last occurrence
//! wins (pandas would reject them — documented divergence, unreachable for
//! engine-produced series).
//!
//! `NaN`-to-zero convention (quantstats `greeks(...).fillna(0)`): an
//! undefined beta (zero benchmark variance, or fewer than two paired
//! observations) and the alpha derived from it both report `0.0`, never
//! `NaN`. Treynor then hits its `beta == 0 → 0` branch.

use std::collections::BTreeMap;

use crate::math;
use crate::metrics::comp;
use crate::series::Timestamp;

/// Inner-joins strategy and benchmark onto their shared, non-`NaN`
/// timestamps, ordered by timestamp.
pub fn paired(r: &[f64], rt: &[Timestamp], b: &[f64], bt: &[Timestamp]) -> (Vec<f64>, Vec<f64>) {
    let mut bm: BTreeMap<Timestamp, f64> = BTreeMap::new();
    for (t, v) in bt.iter().zip(b.iter()) {
        bm.insert(t.clone(), *v);
    }
    let mut out_r: Vec<f64> = Vec::new();
    let mut out_b: Vec<f64> = Vec::new();
    let mut seen_r: BTreeMap<Timestamp, f64> = BTreeMap::new();
    for (t, v) in rt.iter().zip(r.iter()) {
        seen_r.insert(t.clone(), *v);
    }
    for (t, rv) in seen_r.iter() {
        let bv = match bm.get(t) {
            Some(bv) if !rv.is_nan() && !bv.is_nan() => bv,
            _ => continue,
        };
        out_r.push(*rv);
        out_b.push(*bv);
    }
    (out_r, out_b)
}

/// Raw OLS beta, `cov(r, b) / var(b)` with sample (ddof=1) moments; `NaN`
/// with fewer than two paired observations or zero benchmark variance.
fn beta_raw(pr: &[f64], pb: &[f64]) -> f64 {
    let n = pr.len();
    if n < 2 {
        return f64::NAN;
    }
    let mr = math::mean(pr);
    let mb = math::mean(pb);
    let n_f = (n - 1) as f64;
    let cov: f64 = pr
        .iter()
        .zip(pb.iter())
        .map(|(a, b)| (a - mr) * (b - mb))
        .sum::<f64>()
        / n_f;
    let var_b: f64 = pb.iter().map(|v| (v - mb) * (v - mb)).sum::<f64>() / n_f;
    if var_b == 0.0 {
        return f64::NAN;
    }
    cov / var_b
}

/// Portfolio greeks, quantstats `greeks`: returns `(beta, alpha)` with the
/// `fillna(0)` convention applied. Alpha is the per-period intercept
/// `mean(r) - beta·mean(b)` annualized by `periods` (a straight multiply —
/// quantstats `alpha * periods`, not a geometric annualization).
pub fn greeks(
    r: &[f64],
    rt: &[Timestamp],
    b: &[f64],
    bt: &[Timestamp],
    periods: f64,
) -> (f64, f64) {
    let (pr, pb) = paired(r, rt, b, bt);
    let beta = beta_raw(&pr, &pb);
    let alpha = if pr.len() >= 2 && !beta.is_nan() {
        (math::mean(&pr) - beta * math::mean(&pb)) * periods
    } else {
        f64::NAN
    };
    (
        if beta.is_nan() { 0.0 } else { beta },
        if alpha.is_nan() { 0.0 } else { alpha },
    )
}

/// R² (quantstats `r_squared`): squared Pearson correlation of the paired
/// series (what `scipy.stats.linregress(...).rvalue**2` returns). `NaN` with
/// fewer than two pairs or a zero-variance side.
pub fn r_squared(r: &[f64], rt: &[Timestamp], b: &[f64], bt: &[Timestamp]) -> f64 {
    let (pr, pb) = paired(r, rt, b, bt);
    if pr.len() < 2 {
        return f64::NAN;
    }
    let sr = math::std_dev(&pr, 1);
    let sb = math::std_dev(&pb, 1);
    if sr == 0.0 || sb == 0.0 {
        return f64::NAN;
    }
    let mr = math::mean(&pr);
    let mb = math::mean(&pb);
    let cov: f64 = pr
        .iter()
        .zip(pb.iter())
        .map(|(a, b)| (a - mr) * (b - mb))
        .sum::<f64>()
        / (pr.len() - 1) as f64;
    let corr = cov / (sr * sb);
    corr * corr
}

/// Information ratio (quantstats `information_ratio`):
/// `mean(r - b) / std(r - b, ddof=1)` over paired observations, **not
/// annualized**. A zero tracking error gives `0.0` (quantstats' explicit
/// branch); fewer than two pairs give `NaN`.
pub fn information_ratio(r: &[f64], rt: &[Timestamp], b: &[f64], bt: &[Timestamp]) -> f64 {
    let (pr, pb) = paired(r, rt, b, bt);
    let diff: Vec<f64> = pr.iter().zip(pb.iter()).map(|(a, b)| a - b).collect();
    let sd = math::std_dev(&diff, 1);
    if sd == 0.0 {
        return 0.0;
    }
    math::mean(&diff) / sd
}

/// Treynor ratio (quantstats `treynor_ratio`): `(comp(r) - rf) / beta` with
/// the greeks beta (zero-filled); a zero beta returns `0` (quantstats warns
/// and returns 0). Note the numerator compounds the **full** strategy series,
/// not the paired subset — quantstats behavior, pinned by the fixture.
pub fn treynor_ratio(
    r: &[f64],
    rt: &[Timestamp],
    b: &[f64],
    bt: &[Timestamp],
    rf: f64,
    periods: f64,
) -> f64 {
    let (beta, _alpha) = greeks(r, rt, b, bt, periods);
    if beta == 0.0 {
        return 0.0;
    }
    (comp(r) - rf) / beta
}
