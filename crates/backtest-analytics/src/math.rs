// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Statistical primitives shared by the metric suite.
//!
//! Every function mirrors a pandas/numpy estimator the golden fixtures pin
//! (see the crate root docs): means, standard deviations and moments skip
//! `NaN` observations the way pandas `skipna=True` aggregations do, standard
//! deviations use the sample (ddof=1) convention by default, and quantiles
//! use pandas' default *linear* interpolation. The normal CDF/PPF pair is
//! implemented from scratch (erf power series + erfc continued fraction,
//! Acklam-init Newton refinement) so the crate keeps zero stats dependencies.

use std::f64::consts::{PI, SQRT_2};

/// Sum of the non-`NaN` observations (pandas `Series.sum`).
///
/// Empty (or all-`NaN`) input sums to `0.0`.
pub fn sum(xs: &[f64]) -> f64 {
    xs.iter().copied().filter(|x| !x.is_nan()).sum()
}

/// Product of the non-`NaN` observations with `NaN` treated as the
/// multiplicative identity (pandas `Series.prod`, `skipna=True`).
///
/// An all-`NaN` (or empty) product is `1.0`, matching pandas.
pub fn prod(xs: &[f64]) -> f64 {
    let mut acc = 1.0_f64;
    for x in xs {
        if !x.is_nan() {
            acc *= x;
        }
    }
    acc
}

/// Count of non-`NaN` observations (pandas `Series.count`).
pub fn count_observed(xs: &[f64]) -> usize {
    xs.iter().filter(|x| !x.is_nan()).count()
}

/// Mean of the non-`NaN` observations (pandas `Series.mean`).
///
/// Returns `NaN` when nothing was observed.
pub fn mean(xs: &[f64]) -> f64 {
    let n = count_observed(xs);
    if n == 0 {
        return f64::NAN;
    }
    sum(xs) / n as f64
}

/// Sample variance with the given degrees-of-freedom correction, over the
/// non-`NaN` observations.
///
/// `variance = Σ(x - mean)² / (n - ddof)`; `NaN` when `n <= ddof`. This is
/// pandas `Series.var(ddof=…)`: the fixture suite uses ddof=1 everywhere.
pub fn variance(xs: &[f64], ddof: u64) -> f64 {
    let n = count_observed(xs);
    if n == 0 || (n as u64) <= ddof {
        return f64::NAN;
    }
    let m = mean(xs);
    let s2: f64 = xs
        .iter()
        .filter(|x| !x.is_nan())
        .map(|x| (x - m) * (x - m))
        .sum();
    s2 / (n as u64 - ddof) as f64
}

/// Standard deviation with the given ddof, over the non-`NaN` observations
/// (pandas `Series.std`). Constant series give exactly `0.0`.
pub fn std_dev(xs: &[f64], ddof: u64) -> f64 {
    variance(xs, ddof).sqrt()
}

/// Skewness — pandas `Series.skew`, the *adjusted* Fisher-Pearson
/// standardized moment coefficient (equivalent to `scipy.stats.skew`,
/// `bias=False`):
///
/// ```text
/// G1 = (m3 / m2^(3/2)) · sqrt(n(n-1)) / (n-2)
/// m2 = Σ(x-x̄)²/n,  m3 = Σ(x-x̄)³/n
/// ```
///
/// `NaN` when fewer than three observations or zero variance.
pub fn skew(xs: &[f64]) -> f64 {
    let n = count_observed(xs);
    if n < 3 {
        return f64::NAN;
    }
    let m = mean(xs);
    let n_f = n as f64;
    let mut m2 = 0.0_f64;
    let mut m3 = 0.0_f64;
    for x in xs.iter().filter(|x| !x.is_nan()) {
        let d = x - m;
        m2 += d * d;
        m3 += d * d * d;
    }
    m2 /= n_f;
    m3 /= n_f;
    if m2 == 0.0 {
        return f64::NAN;
    }
    (m3 / m2.powf(1.5)) * (n_f * (n_f - 1.0)).sqrt() / (n_f - 2.0)
}

/// Excess kurtosis — pandas `Series.kurtosis`, bias-corrected (equivalent to
/// `scipy.stats.kurtosis`, `bias=False`):
///
/// ```text
/// g2 = m4/m2² - 3                      (biased excess kurtosis)
/// G2 = ((n+1)·g2 + 6) · (n-1)/((n-2)(n-3))
/// m2 = Σ(x-x̄)²/n,  m4 = Σ(x-x̄)⁴/n
/// ```
///
/// `NaN` when fewer than four observations or zero variance.
pub fn kurtosis(xs: &[f64]) -> f64 {
    let n = count_observed(xs);
    if n < 4 {
        return f64::NAN;
    }
    let m = mean(xs);
    let n_f = n as f64;
    let mut m2 = 0.0_f64;
    let mut m4 = 0.0_f64;
    for x in xs.iter().filter(|x| !x.is_nan()) {
        let d2 = (x - m) * (x - m);
        m2 += d2;
        m4 += d2 * d2;
    }
    m2 /= n_f;
    m4 /= n_f;
    if m2 == 0.0 {
        return f64::NAN;
    }
    let g2 = m4 / (m2 * m2) - 3.0;
    ((n_f + 1.0) * g2 + 6.0) * (n_f - 1.0) / ((n_f - 2.0) * (n_f - 3.0))
}

/// Quantile with pandas' default *linear* interpolation (pandas
/// `Series.quantile`, `method="linear"`): with the non-`NaN` values sorted,
/// `h = q·(n-1)`, and the result linearly interpolates between the values at
/// `floor(h)` and `ceil(h)`. `q` is clamped to `[0, 1]`.
///
/// `NaN` for an empty sample.
pub fn quantile(xs: &[f64], q: f64) -> f64 {
    let mut sorted: Vec<f64> = xs.iter().copied().filter(|x| !x.is_nan()).collect();
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    let q = q.clamp(0.0, 1.0);
    let h = q * (n - 1) as f64;
    let lo = (h.floor() as usize).min(n - 1);
    let hi = (h.ceil() as usize).min(n - 1);
    let lo_v = sorted[lo];
    let hi_v = sorted[hi];
    lo_v + (h - lo as f64) * (hi_v - lo_v)
}

/// Error function, `erf(x) = 2/√π · Σ (-1)^k x^(2k+1) / (k!(2k+1))`, evaluated
/// by its power series (accurate to ~1e-14 for `|x| ≤ 2.5`, where the
/// alternating cancellation factor `e^(x²)` stays small).
pub fn erf(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let sign = if x < 0.0 { -1.0 } else { 1.0 };
    let x = x.abs();
    if x > 2.5 {
        // 1 - erfc keeps full precision in the far tail.
        return sign * (1.0 - erfc(x));
    }
    // Power series; term_{k+1} = term_k · (-x²)·(2k+1)/((k+1)(2k+3)).
    let mut term = x; // k = 0 term (before the 2/√π factor)
    let mut acc = term;
    let x2 = x * x;
    for k in 0..300 {
        let k_f = k as f64;
        term *= -x2 * (2.0 * k_f + 1.0) / ((k_f + 1.0) * (2.0 * k_f + 3.0));
        acc += term;
        if k > 8 && term.abs() <= 1e-18 * acc.abs() {
            break;
        }
    }
    sign * acc * 2.0 / PI.sqrt()
}

/// Complementary error function. For `x > 2.5` uses the continued fraction
/// (A&S 7.1.14) evaluated with the modified Lentz algorithm — accurate to
/// machine precision in the deep tails where the `1 - erf` form loses digits:
///
/// ```text
/// erfc(x) = e^(-x²)/√π · 1/(x + (1/2)/(x + 1/(x + (3/2)/(x + 2/(x + …)))))
/// ```
///
/// For `x ≤ 2.5` falls back to `1 - erf(x)`.
pub fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x < 0.0 {
        // erfc(-x) = 2 - erfc(x); use the positive branch.
        return 2.0 - erfc(-x);
    }
    if x <= 2.5 {
        return 1.0 - erf(x);
    }
    // Modified Lentz on b0 = x, b_j = x, a_j = j/2.
    let tiny = 1e-300_f64;
    let mut f = x;
    let mut c = x;
    let mut d = 0.0_f64;
    for k in 1..=500 {
        let a = k as f64 / 2.0;
        let mut d_new = x + a * d;
        if d_new.abs() < tiny {
            d_new = tiny;
        }
        d = 1.0 / d_new;
        let mut c_new = x + a / c;
        if c_new.abs() < tiny {
            c_new = tiny;
        }
        c = c_new;
        let delta = c * d;
        f *= delta;
        if (delta - 1.0).abs() < 1e-16 {
            break;
        }
    }
    (-x * x).exp() / PI.sqrt() / f
}

/// Standard normal PDF, `φ(x) = e^(-x²/2)/√(2π)`.
pub fn norm_pdf(x: f64) -> f64 {
    (-0.5 * x * x).exp() / (2.0 * PI).sqrt()
}

/// Standard normal CDF, `Φ(x) = ½·erfc(-x/√2)`, computed so both tails keep
/// full precision (the form avoids the `1 - Φ(-x)` cancellation).
pub fn norm_cdf(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    let z = -x / SQRT_2;
    if z >= 0.0 {
        0.5 * erfc(z)
    } else {
        1.0 - 0.5 * erfc(-z)
    }
}

/// Inverse standard normal CDF (probit). Acklam's rational approximation
/// (|rel. error| < 1.2e-9) refined by three Newton steps against the
/// full-precision [`norm_cdf`], landing near machine precision for the tail
/// probabilities the risk metrics use (e.g. `p = 0.05` → -1.6448536269514722).
///
/// `p ≤ 0` → `-inf`, `p ≥ 1` → `+inf`, `NaN` → `NaN`.
pub fn norm_ppf(p: f64) -> f64 {
    if p.is_nan() {
        return f64::NAN;
    }
    if p <= 0.0 {
        return f64::NEG_INFINITY;
    }
    if p >= 1.0 {
        return f64::INFINITY;
    }
    // Acklam's coefficients.
    const A: [f64; 6] = [
        -3.969683028665376e+01,
        2.209460984245205e+02,
        -2.759285104469687e+02,
        1.38357751867269e+02,
        -3.066479806614716e+01,
        2.506628277459239e+00,
    ];
    const B: [f64; 5] = [
        -5.447609879822406e+01,
        1.615858368580409e+02,
        -1.556989798598866e+02,
        6.680131188771972e+01,
        -1.328068155288572e+01,
    ];
    const C: [f64; 6] = [
        -7.784894002430293e-03,
        -3.223964580411365e-01,
        -2.400758277161838e+00,
        -2.549732539343734e+00,
        4.374664141464968e+00,
        2.938163982698783e+00,
    ];
    const D: [f64; 4] = [
        7.784695709041462e-03,
        3.224671290700398e-01,
        2.445134137142996e+00,
        3.754408661907416e+00,
    ];
    let p_low = 0.02425;
    let mut x = if p < p_low {
        let q = (-2.0 * p.ln()).sqrt();
        (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    } else if p <= 1.0 - p_low {
        let q = p - 0.5;
        let r = q * q;
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q
            / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    } else {
        let q = (-2.0 * (1.0 - p).ln()).sqrt();
        -(((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5])
            / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0)
    };
    // Newton refinement: x ← x - (Φ(x) - p)/φ(x).
    for _ in 0..3 {
        let pdf = norm_pdf(x);
        if pdf == 0.0 {
            break;
        }
        let err = norm_cdf(x) - p;
        x -= err / pdf;
    }
    x
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * a.abs().max(b.abs())
    }

    #[test]
    fn sum_prod_skip_nan() {
        let xs = [1.0, f64::NAN, 2.0, -1.0];
        assert!(close(sum(&xs), 2.0, 1e-15));
        assert!(close(prod(&xs), -2.0, 1e-15));
        assert_eq!(prod(&[f64::NAN, f64::NAN]), 1.0);
        assert_eq!(count_observed(&xs), 3);
    }

    #[test]
    fn mean_and_std_ddof1() {
        let xs = [1.0, 2.0, 3.0, 4.0];
        assert!(close(mean(&xs), 2.5, 1e-15));
        // Σ(x-x̄)² = 5 → var(ddof=1) = 5/3.
        assert!(close(std_dev(&xs, 1), (5.0_f64 / 3.0).sqrt(), 1e-15));
        // ddof=0 → 5/4.
        assert!(close(std_dev(&xs, 0), (5.0_f64 / 4.0).sqrt(), 1e-15));
        assert_eq!(std_dev(&[1.0, 1.0, 1.0], 1), 0.0);
        assert!(std_dev(&[1.0], 1).is_nan());
    }

    #[test]
    fn skew_kurtosis_hand_computed() {
        // [1,2,3,4]: symmetric → skew 0.
        let xs = [1.0, 2.0, 3.0, 4.0];
        assert!(skew(&xs).abs() < 1e-15);
        // Hand: m2 = 5/4, m4 = 41/16, g2 = (41/16)/(25/16) - 3 = -1.36,
        // G2 = ((5)(-1.36)+6)·3/(2·1) = -1.2.
        assert!(close(kurtosis(&xs), -1.2, 1e-12));
        assert!(skew(&[1.0, 2.0]).is_nan());
        assert!(kurtosis(&[1.0, 2.0, 3.0]).is_nan());
        assert!(skew(&[2.0; 5]).is_nan()); // zero variance
    }

    #[test]
    fn quantile_linear_interpolation() {
        let xs = [5.0, 1.0, 3.0, 2.0, 4.0]; // sorted: 1..5
        assert!(close(quantile(&xs, 0.0), 1.0, 1e-15));
        assert!(close(quantile(&xs, 1.0), 5.0, 1e-15));
        // h = 0.95·4 = 3.8 → 4 + 0.8·(5-4) = 4.8.
        assert!(close(quantile(&xs, 0.95), 4.8, 1e-15));
        // h = 0.05·4 = 0.2 → 1 + 0.2·1 = 1.2.
        assert!(close(quantile(&xs, 0.05), 1.2, 1e-15));
        assert!(quantile(&[], 0.5).is_nan());
    }

    #[test]
    fn erf_against_known_values() {
        assert!(close(erf(0.0), 0.0, 1e-15));
        assert!(close(erf(1.0), 0.8427007929497149, 1e-13));
        assert!(close(erf(-0.5), -0.5204998778130465, 1e-13));
        assert!(close(erf(2.5), 0.9995930479825551, 1e-13));
        assert!(close(erfc(3.0), 2.209049699858544e-05, 1e-12));
        assert!(close(erfc(5.0), 1.5374597944280351e-12, 1e-9));
    }

    #[test]
    fn normal_cdf_ppf_round_trip() {
        assert!(close(norm_cdf(0.0), 0.5, 1e-15));
        assert!(close(norm_cdf(1.959963984540054), 0.975, 1e-11));
        assert!(close(norm_cdf(-3.0), 0.0013498980316301, 1e-11));
        assert!(close(norm_ppf(0.975), 1.959963984540054, 1e-11));
        assert!(close(norm_ppf(0.05), -1.6448536269514722, 1e-11));
        assert!(close(norm_ppf(0.5), 0.0, 1e-15));
        for p in [0.001, 0.01, 0.05, 0.25, 0.5, 0.75, 0.95, 0.99, 0.999] {
            let z = norm_ppf(p);
            assert!(close(norm_cdf(z), p, 1e-10), "round trip at p={p}");
        }
        assert!(close(norm_pdf(0.0), 0.3989422804014327, 1e-14));
    }
}
