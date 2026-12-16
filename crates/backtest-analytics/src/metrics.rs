// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The scalar metric suite — one pure closed-form `f64` function per metric,
//! each documented with its formula and the quantstats call whose semantics
//! it mirrors (the golden fixtures in `fixtures/` pin every convention).
//!
//! Global input conventions:
//!
//! * Inputs are **simple returns** already in return space (the engine's
//!   compare flow hands us returns, never prices), so quantstats'
//!   `_prepare_returns` price-detection step is a no-op here; `inf` values
//!   are treated as `NaN` and `NaN` observations are skipped exactly where
//!   pandas `skipna=True` aggregations skip them.
//! * `rf` is an **annualized** rate; metrics that use it de-annualize it
//!   over `periods` (`(1+rf)^(1/periods) - 1`) before subtracting, matching
//!   quantstats `to_excess_returns`. `rf == 0` leaves the series untouched.
//! * Undefined results are `NaN` (the bundle maps non-finite to JSON `null`).

use std::collections::BTreeMap;

use crate::bench;
use crate::math;
use crate::request::MetricsRequest;
use crate::series::{self, DrawdownDetail, Timestamp};

/// quantstats `rar()` and `calmar()` call `cagr()` **without forwarding the
/// caller's `periods`**, so their internal CAGR always annualizes over the
/// 252-period default. The golden fixtures pin this behavior (intraday
/// `rar` = 0.00241 while `cagr` = 1.733 on the same series). Kept as a named
/// constant so a contract revision can override it deliberately.
pub const QUANTSTATS_CAGR_DEFAULT_PERIODS: f64 = 252.0;

/// Rolling-Sharpe window used for the contract's `series.rolling_sharpe`
/// (quantstats `rolling_sharpe` default).
pub const ROLLING_SHARPE_WINDOW: usize = 126;

/// rf de-annualization, quantstats `to_excess_returns`:
/// `per = (1 + rf)^(1/periods) - 1`, subtracted from every bar.
///
/// `rf == 0` returns the input unchanged. A non-zero `rf` without a usable
/// `periods` (≤ 0 or `1 + rf ≤ 0`) yields all-`NaN` — quantstats raises
/// `ValueError` there; degrading to NaN keeps the crate infallible.
fn excess_returns(r: &[f64], rf: f64, periods: f64) -> Vec<f64> {
    if rf == 0.0 {
        return r.to_vec();
    }
    if periods > 0.0 && 1.0 + rf > 0.0 {
        let per = (1.0 + rf).powf(1.0 / periods) - 1.0;
        return r.iter().map(|x| x - per).collect();
    }
    vec![f64::NAN; r.len()]
}

/// Total compounded return: `Π(1+r) - 1` (quantstats `comp`; `NaN` bars are
/// skipped, i.e. contribute a factor of 1).
pub fn comp(r: &[f64]) -> f64 {
    let factors: Vec<f64> = r.iter().map(|x| 1.0 + x).collect();
    math::prod(&factors) - 1.0
}

/// Compound annual growth rate (quantstats `cagr`, `compounded=true`):
/// `years = count/r`, `wealth = 1 + comp`, result `wealth^(1/years) - 1`.
///
/// `rf` is deliberately **not** subtracted (quantstats passes
/// `apply_rf=False` — long-standing behavior). `NaN` for empty input, a
/// non-positive `periods`, or terminal wealth below zero.
pub fn cagr(r: &[f64], compounded: bool, periods: f64) -> f64 {
    let n = math::count_observed(r);
    if n == 0 || periods <= 0.0 {
        return f64::NAN;
    }
    let years = n as f64 / periods;
    let total = if compounded { comp(r) } else { math::sum(r) };
    let wealth = 1.0 + total;
    if wealth < 0.0 {
        return f64::NAN;
    }
    wealth.powf(1.0 / years) - 1.0
}

/// Expected per-period return = geometric mean (quantstats
/// `expected_return`/`geometric_mean`): `nanprod(1+r)^(1/count) - 1`.
pub fn expected_return(r: &[f64]) -> f64 {
    let n = math::count_observed(r);
    if n == 0 {
        return f64::NAN;
    }
    let factors: Vec<f64> = r.iter().map(|x| 1.0 + x).collect();
    math::prod(&factors).powf(1.0 / n as f64) - 1.0
}

/// Geometric mean — alias of [`expected_return`] (quantstats `geometric_mean`).
pub fn geometric_mean(r: &[f64]) -> f64 {
    expected_return(r)
}

/// Best (maximum) single-period return; `NaN` when nothing observed.
pub fn best(r: &[f64]) -> f64 {
    reduce_extreme(r, f64::NEG_INFINITY, f64::max)
}

/// Worst (minimum) single-period return; `NaN` when nothing observed.
pub fn worst(r: &[f64]) -> f64 {
    reduce_extreme(r, f64::INFINITY, f64::min)
}

fn reduce_extreme(r: &[f64], _init: f64, f: impl Fn(f64, f64) -> f64) -> f64 {
    let mut acc: Option<f64> = None;
    for x in r.iter().filter(|x| !x.is_nan()) {
        acc = Some(match acc {
            None => *x,
            Some(a) => f(a, *x),
        });
    }
    acc.unwrap_or(f64::NAN)
}

/// Win rate (quantstats `win_rate`): `count(r > 0) / count(r != 0)` after
/// dropping `NaN`. Zero-return bars (flat periods) leave both counts.
/// All-zero (or empty) input gives `0.0`, matching the quantstats warning path.
pub fn win_rate(r: &[f64]) -> f64 {
    let observed: Vec<f64> = r.iter().copied().filter(|x| !x.is_nan()).collect();
    let non_zero = observed.iter().filter(|x| **x != 0.0).count();
    if non_zero == 0 {
        return 0.0;
    }
    let wins = observed.iter().filter(|x| **x > 0.0).count();
    wins as f64 / non_zero as f64
}

/// Average return per period over non-zero bars (quantstats `avg_return`);
/// `NaN` when there are none.
pub fn avg_return(r: &[f64]) -> f64 {
    mean_where(r, |x| *x != 0.0)
}

/// Average winning return (quantstats `avg_win`): mean of bars `> 0`.
pub fn avg_win(r: &[f64]) -> f64 {
    mean_where(r, |x| *x > 0.0)
}

/// Average losing return (quantstats `avg_loss`): mean of bars `< 0`
/// (negative by construction).
pub fn avg_loss(r: &[f64]) -> f64 {
    mean_where(r, |x| *x < 0.0)
}

fn mean_where(r: &[f64], pred: impl Fn(&f64) -> bool) -> f64 {
    let sel: Vec<f64> = r
        .iter()
        .filter(|x| !x.is_nan())
        .filter(|x| pred(x))
        .copied()
        .collect();
    if sel.is_empty() {
        f64::NAN
    } else {
        math::sum(&sel) / sel.len() as f64
    }
}

/// Maximum consecutive winning bars (quantstats `consecutive_wins`,
/// `_count_consecutive(...).max()`): longest run of strictly positive bars.
/// Empty input gives `NaN` (pandas `max` of an empty series).
pub fn consecutive_wins(r: &[f64]) -> f64 {
    max_run(r, |x| *x > 0.0)
}

/// Maximum consecutive losing bars (quantstats `consecutive_losses`): longest
/// run of strictly negative bars.
pub fn consecutive_losses(r: &[f64]) -> f64 {
    max_run(r, |x| *x < 0.0)
}

fn max_run(r: &[f64], pred: impl Fn(&f64) -> bool) -> f64 {
    if r.is_empty() {
        return f64::NAN;
    }
    let mut best = 0usize;
    let mut cur = 0usize;
    for x in r {
        if !x.is_nan() && pred(x) {
            cur += 1;
            best = best.max(cur);
        } else {
            cur = 0;
        }
    }
    best as f64
}

/// Payoff ratio (quantstats `payoff_ratio`): `avg_win / |avg_loss|`; `NaN`
/// when there are no losing bars.
pub fn payoff_ratio(r: &[f64]) -> f64 {
    let al = avg_loss(r);
    if al == 0.0 || al.is_nan() {
        return f64::NAN;
    }
    avg_win(r) / al.abs()
}

/// Win-loss ratio — alias of [`payoff_ratio`] (quantstats `win_loss_ratio`).
pub fn win_loss_ratio(r: &[f64]) -> f64 {
    payoff_ratio(r)
}

/// Profit ratio (quantstats `profit_ratio`): `|mean(wins)/n_wins| /
/// |mean(losses)/n_losses|` where wins are bars `>= 0` (zeros included in
/// the wins count) and losses bars `< 0`. `0.0` with no wins, `NaN` with no
/// losses or a zero loss ratio.
pub fn profit_ratio(r: &[f64]) -> f64 {
    let wins: Vec<f64> = r
        .iter()
        .copied()
        .filter(|x| !x.is_nan() && *x >= 0.0)
        .collect();
    let losses: Vec<f64> = r
        .iter()
        .copied()
        .filter(|x| !x.is_nan() && *x < 0.0)
        .collect();
    if wins.is_empty() {
        return 0.0;
    }
    if losses.is_empty() {
        return f64::NAN;
    }
    // quantstats quirk: `abs(wins.mean() / win_count)` — the mean is
    // divided by the count a second time (sum / n²), not once.
    let n_w = wins.len() as f64;
    let n_l = losses.len() as f64;
    let win_ratio = (math::sum(&wins) / (n_w * n_w)).abs();
    let loss_ratio = (math::sum(&losses) / (n_l * n_l)).abs();
    if loss_ratio == 0.0 {
        return f64::NAN;
    }
    win_ratio / loss_ratio
}

/// Profit factor (quantstats `profit_factor`): `sum(r >= 0) / |sum(r < 0)|`.
/// Zero denominator: `0.0` when there are no wins either, `+inf` otherwise.
pub fn profit_factor(r: &[f64]) -> f64 {
    let wins_sum: f64 = r.iter().filter(|x| !x.is_nan() && **x >= 0.0).sum();
    let losses_sum: f64 = r
        .iter()
        .filter(|x| !x.is_nan() && **x < 0.0)
        .sum::<f64>()
        .abs();
    if losses_sum == 0.0 {
        return if wins_sum == 0.0 { 0.0 } else { f64::INFINITY };
    }
    wins_sum / losses_sum
}

/// CPC index (quantstats `cpc_index`): `profit_factor · win_rate ·
/// win_loss_ratio`.
pub fn cpc_index(r: &[f64]) -> f64 {
    profit_factor(r) * win_rate(r) * win_loss_ratio(r)
}

/// Common sense ratio (quantstats `common_sense_ratio`): `profit_factor ·
/// tail_ratio` at the 0.95 cutoff.
pub fn common_sense_ratio(r: &[f64]) -> f64 {
    profit_factor(r) * tail_ratio(r, 0.95)
}

/// Outlier win ratio (quantstats `outlier_win_ratio`): `quantile(r, q) /
/// mean(r >= 0)` (default `q = 0.99`); `NaN` when the positive mean is `NaN`
/// or zero.
pub fn outlier_win_ratio(r: &[f64], quantile: f64) -> f64 {
    let pm = mean_where(r, |x| *x >= 0.0);
    if pm.is_nan() || pm == 0.0 {
        return f64::NAN;
    }
    math::quantile(r, quantile) / pm
}

/// Outlier loss ratio (quantstats `outlier_loss_ratio`): `quantile(r, q) /
/// mean(r < 0)` (default `q = 0.01`); `NaN` when the negative mean is `NaN`
/// or zero.
pub fn outlier_loss_ratio(r: &[f64], quantile: f64) -> f64 {
    let nm = mean_where(r, |x| *x < 0.0);
    if nm.is_nan() || nm == 0.0 {
        return f64::NAN;
    }
    math::quantile(r, quantile) / nm
}

/// Annualized volatility (quantstats `volatility`, `annualize=true`):
/// `std(r, ddof=1) · sqrt(periods)`.
pub fn volatility(r: &[f64], periods: f64) -> f64 {
    math::std_dev(r, 1) * periods.sqrt()
}

/// Implied volatility — quantstats `implied_volatility` is a rolling series
/// (`logret.rolling(periods).std() · sqrt(periods)`); the frozen contract
/// convention takes its **last value** (the fixture `conventions` metadata
/// pins this). Log returns are `ln(1+r)`; bars with `r <= -1` (and windows
/// shorter than `periods`) yield `NaN` — the intraday fixture's
/// `implied_volatility` is exactly that case (window 105120 > 8640 bars).
pub fn implied_volatility(r: &[f64], periods: f64) -> f64 {
    let window = periods as usize; // quantstats rolling() takes an int window
    if window == 0 || r.len() < window {
        return f64::NAN;
    }
    let logret: Vec<f64> = r
        .iter()
        .map(|x| if *x <= -1.0 { f64::NAN } else { (1.0 + x).ln() })
        .collect();
    let tail = &logret[r.len() - window..];
    if tail.iter().any(|x| x.is_nan()) {
        return f64::NAN;
    }
    math::std_dev(tail, 1) * periods.sqrt()
}

/// Sharpe ratio (quantstats `sharpe`, `annualize=true`):
/// `mean(excess) / std(excess, ddof=1) · sqrt(periods)`, where `excess`
/// subtracts the de-annualized rf. `smart=true` multiplies the divisor by
/// [`autocorr_penalty`] (quantstats `smart_sharpe`).
pub fn sharpe(r: &[f64], rf: f64, periods: f64, smart: bool) -> f64 {
    let ex = excess_returns(r, rf, periods);
    let mut divisor = math::std_dev(&ex, 1);
    if smart {
        divisor *= autocorr_penalty(&ex);
    }
    math::mean(&ex) / divisor * periods.sqrt()
}

/// Smart Sharpe — [`sharpe`] with the autocorrelation penalty.
pub fn smart_sharpe(r: &[f64], rf: f64, periods: f64) -> f64 {
    sharpe(r, rf, periods, true)
}

/// Per-period (unannualized) Sharpe base used by the probabilistic ratios.
fn sharpe_base(ex: &[f64]) -> f64 {
    math::mean(ex) / math::std_dev(ex, 1)
}

/// Sortino ratio (quantstats `sortino`, `annualize=true`):
/// `mean(excess) / downside · sqrt(periods)` with downside deviation
/// `sqrt(Σ(r<0)² / count)` — the count is **all** observed bars, not just the
/// negative ones (quantstats divides by `returns.count()`). Downside zero →
/// `NaN`. `smart=true` multiplies the downside by [`autocorr_penalty`]
/// (quantstats `smart_sortino`).
pub fn sortino(r: &[f64], rf: f64, periods: f64, smart: bool) -> f64 {
    let ex = excess_returns(r, rf, periods);
    let n = math::count_observed(&ex);
    if n == 0 {
        return f64::NAN;
    }
    let down_sq: f64 = ex.iter().filter(|x| **x < 0.0).map(|x| x * x).sum();
    let mut downside = (down_sq / n as f64).sqrt();
    if smart {
        downside *= autocorr_penalty(&ex);
    }
    if downside == 0.0 {
        return f64::NAN;
    }
    math::mean(&ex) / downside * periods.sqrt()
}

/// Smart Sortino — [`sortino`] with the autocorrelation penalty.
pub fn smart_sortino(r: &[f64], rf: f64, periods: f64) -> f64 {
    sortino(r, rf, periods, true)
}

/// Per-period (unannualized) Sortino base for the probabilistic ratio.
fn sortino_base(ex: &[f64]) -> f64 {
    let n = math::count_observed(ex);
    if n == 0 {
        return f64::NAN;
    }
    let down_sq: f64 = ex.iter().filter(|x| **x < 0.0).map(|x| x * x).sum();
    let downside = (down_sq / n as f64).sqrt();
    if downside == 0.0 {
        return f64::NAN;
    }
    math::mean(ex) / downside
}

/// Jack Schwager's adjusted Sortino (quantstats `adjusted_sortino`):
/// `sortino / sqrt(2)` — directly comparable to the Sharpe ratio.
pub fn adjusted_sortino(r: &[f64], rf: f64, periods: f64) -> f64 {
    sortino(r, rf, periods, false) / 2.0_f64.sqrt()
}

/// Autocorrelation penalty (quantstats `autocorr_penalty`, Lo 2002):
/// with `coef = |corr(r[:-1], r[1:])|` over the de-gapped series,
/// `sqrt(1 + 2·Σ_{x=1..n-1} ((n-x)/n)·coef^x)`. Fewer than two observations,
/// zero variance, or a negative argument under the root give the neutral
/// `1.0` / `NaN` respectively (quantstats returns 1.0 on a NaN coefficient).
pub fn autocorr_penalty(r: &[f64]) -> f64 {
    let obs: Vec<f64> = r.iter().copied().filter(|x| !x.is_nan()).collect();
    let n = obs.len();
    if n < 2 {
        return 1.0;
    }
    let head = &obs[..n - 1];
    let tail = &obs[1..];
    let m1 = math::mean(head);
    let m2 = math::mean(tail);
    let cov: f64 = head
        .iter()
        .zip(tail.iter())
        .map(|(a, b)| (a - m1) * (b - m2))
        .sum();
    // np.corrcoef Pearson form: |cov| / sqrt(Σa² · Σb²). Computed from raw
    // sums of squares — no ddof/n normalization to get wrong (head and tail
    // carry n-1 elements, not n).
    let sa: f64 = head.iter().map(|x| (x - m1) * (x - m1)).sum();
    let sb: f64 = tail.iter().map(|x| (x - m2) * (x - m2)).sum();
    if sa == 0.0 || sb == 0.0 {
        return 1.0; // np.corrcoef → NaN → quantstats neutral 1.0
    }
    let coef = (cov / (sa * sb).sqrt()).abs();
    if coef.is_nan() {
        return 1.0;
    }
    let n_f = n as f64;
    let mut corr = 0.0_f64;
    for x in 1..n {
        corr += (n_f - x as f64) / n_f * coef.powf(x as f64);
    }
    let arg = 1.0 + 2.0 * corr;
    if arg < 0.0 {
        return f64::NAN; // np.sqrt of a negative → NaN (faithful)
    }
    arg.sqrt()
}

/// Omega ratio (quantstats `omega`): with the threshold
/// `(1 + required_return)^(1/periods) - 1` (exactly `required_return` when
/// `periods == 1`), `Σ(dev > 0) / -Σ(dev < 0)` on excess returns minus the
/// threshold. Fewer than two bars, an invalid threshold (`<= -1`) or a
/// non-positive denominator give `NaN`.
pub fn omega(r: &[f64], rf: f64, required_return: f64, periods: f64) -> f64 {
    if r.len() < 2 {
        return f64::NAN;
    }
    if required_return <= -1.0 {
        return f64::NAN;
    }
    let ex = excess_returns(r, rf, periods);
    let threshold = if periods == 1.0 {
        required_return
    } else {
        (1.0 + required_return).powf(1.0 / periods) - 1.0
    };
    let numer: f64 = ex.iter().map(|x| x - threshold).filter(|d| *d > 0.0).sum();
    let denom = -ex
        .iter()
        .map(|x| x - threshold)
        .filter(|d| *d < 0.0)
        .sum::<f64>();
    if denom > 0.0 { numer / denom } else { f64::NAN }
}

/// Gain-to-pain ratio (quantstats `gain_to_pain_ratio`, `resolution="D"`):
/// returns are resampled to **calendar-day sums** first, then
/// `Σ(day sums) / |Σ(negative day sums)|`. `rf` is accepted for API parity
/// but deliberately not applied (quantstats passes `apply_rf=False`). Pain
/// zero → `NaN`.
pub fn gain_to_pain_ratio(r: &[f64], ts: &[Timestamp]) -> f64 {
    let days = series::daily_sums(ts, r);
    let total: f64 = days.iter().sum();
    let pain = days.iter().filter(|v| **v < 0.0).sum::<f64>().abs();
    if pain == 0.0 { f64::NAN } else { total / pain }
}

/// Risk-Adjusted Return (quantstats `rar`): `CAGR / exposure` over
/// rf-adjusted returns. **Quirk pinned by the fixtures:** the internal CAGR
/// uses [`QUANTSTATS_CAGR_DEFAULT_PERIODS`], never the caller's `periods`
/// (quantstats drops the argument at the `cagr` call). A zero exposure
/// divides through IEEE semantics (`±inf`/`NaN`).
pub fn rar(r: &[f64], rf: f64, periods: f64) -> f64 {
    let ex = excess_returns(r, rf, periods);
    cagr(&ex, true, QUANTSTATS_CAGR_DEFAULT_PERIODS) / exposure(&ex)
}

/// Calmar ratio (quantstats `calmar`): `CAGR / |max_drawdown|`. The caller
/// supplies the CAGR annualization; the golden fixtures were recorded with
/// quantstats' default [`QUANTSTATS_CAGR_DEFAULT_PERIODS`], so the bundle
/// passes that constant. A zero max drawdown divides through IEEE semantics.
pub fn calmar(r: &[f64], cagr_periods: f64) -> f64 {
    let mdd = series::max_drawdown(r);
    cagr(r, true, cagr_periods) / mdd.abs()
}

/// Ulcer index (quantstats `ulcer_index`):
/// `sqrt(Σ dd² / (n - 1))` over the drawdown series, with `n` the **full
/// series length** (quantstats uses `returns.shape[0]`, not the observed
/// count). Fewer than two bars give `NaN`; a single bar follows IEEE
/// division (`+inf` when it declined, `NaN` when flat).
pub fn ulcer_index(r: &[f64]) -> f64 {
    let dd = series::drawdown(r);
    let n = r.len();
    if n == 0 {
        return f64::NAN;
    }
    let sq: f64 = dd.iter().map(|x| x * x).sum();
    (sq / (n - 1) as f64).sqrt()
}

/// Ulcer Performance Index (quantstats `ulcer_performance_index`):
/// `(comp - rf) / ulcer_index`; `NaN` on a zero ulcer index.
pub fn ulcer_performance_index(r: &[f64], rf: f64) -> f64 {
    let ulcer = ulcer_index(r);
    if ulcer == 0.0 {
        return f64::NAN;
    }
    (comp(r) - rf) / ulcer
}

/// Closed-form expected shortfall of a normal (quantstats
/// `_gaussian_expected_shortfall`): `mu - sd·φ(Φ⁻¹(α))/α`; a zero or NaN
/// scale returns `mu`.
pub fn gaussian_expected_shortfall(mu: f64, sd: f64, alpha: f64) -> f64 {
    if sd == 0.0 || sd.is_nan() {
        return mu;
    }
    let z = math::norm_ppf(alpha);
    mu - sd * math::norm_pdf(z) / alpha
}

/// Serenity index (quantstats `serenity_index`, KeyQuant):
/// `(Σr - rf) / (ulcer · pitfall)` where `pitfall = -CVaR₉₅(dd) / std(r)`
/// and the CVaR is the parametric (normal) expected shortfall of the
/// drawdown series at the 5% tail. Zero std or zero denominator → `NaN`.
pub fn serenity_index(r: &[f64], rf: f64) -> f64 {
    let sd = math::std_dev(r, 1);
    if sd == 0.0 {
        return f64::NAN;
    }
    let dd = series::drawdown(r);
    let cvar_dd = gaussian_expected_shortfall(math::mean(&dd), math::std_dev(&dd, 1), 0.05);
    let pitfall = -cvar_dd / sd;
    let denom = ulcer_index(r) * pitfall;
    if denom == 0.0 {
        return f64::NAN;
    }
    (math::sum(r) - rf) / denom
}

/// Probabilistic Sharpe ratio (quantstats
/// `probabilistic_sharpe_ratio`, Bailey & López de Prado 2012):
/// `Φ(base / σ_SR)` with the per-period Sharpe `base`, skewness and **raw**
/// kurtosis (`kurtosis + 3`) of the raw returns, and
/// `σ_SR² = (1 - skew·base + ((kurt-1)/4)·base²) / (n-1)`. Fewer than two
/// bars give `NaN` (a contract choice — quantstats would surface IEEE
/// artifacts there).
pub fn probabilistic_sharpe_ratio(r: &[f64], rf: f64, periods: f64) -> f64 {
    let n = r.len();
    if n < 2 {
        return f64::NAN;
    }
    let ex = excess_returns(r, rf, periods);
    let base = sharpe_base(&ex);
    probabilistic_ratio(base, r, n)
}

/// Probabilistic Sortino ratio — [`probabilistic_sharpe_ratio`] with the
/// per-period Sortino base.
pub fn probabilistic_sortino_ratio(r: &[f64], rf: f64, periods: f64) -> f64 {
    let n = r.len();
    if n < 2 {
        return f64::NAN;
    }
    let ex = excess_returns(r, rf, periods);
    let base = sortino_base(&ex);
    probabilistic_ratio(base, r, n)
}

fn probabilistic_ratio(base: f64, r: &[f64], n: usize) -> f64 {
    let skew_no = math::skew(r);
    let kurt_no = math::kurtosis(r) + 3.0; // raw kurtosis (normal = 3)
    let n_f = n as f64;
    let var_sr = (1.0 - skew_no * base + ((kurt_no - 1.0) / 4.0) * base * base) / (n_f - 1.0);
    let sigma_sr = var_sr.sqrt();
    math::norm_cdf(base / sigma_sr)
}

/// Value at Risk, variance-covariance (parametric) method (quantstats
/// `value_at_risk`): `mu + sigma_mult·std(r, ddof=1)·Φ⁻¹(1 - confidence)`.
/// A `confidence` above 1 is read as a percentage (quantstats behavior).
pub fn value_at_risk(r: &[f64], sigma_mult: f64, confidence: f64) -> f64 {
    let mu = math::mean(r);
    let sd = sigma_mult * math::std_dev(r, 1);
    let conf = if confidence > 1.0 {
        confidence / 100.0
    } else {
        confidence
    };
    mu + sd * math::norm_ppf(1.0 - conf)
}

/// Conditional VaR / expected shortfall, parametric method (quantstats
/// `conditional_value_at_risk`, `method="parametric"`): the closed-form
/// normal ES [`gaussian_expected_shortfall`] at the same tail. The
/// "historical" method is out of the frozen contract's scope.
pub fn conditional_value_at_risk(r: &[f64], sigma_mult: f64, confidence: f64) -> f64 {
    let conf = if confidence > 1.0 {
        confidence / 100.0
    } else {
        confidence
    };
    let alpha = 1.0 - conf;
    gaussian_expected_shortfall(math::mean(r), sigma_mult * math::std_dev(r, 1), alpha)
}

/// Expected shortfall — alias of [`conditional_value_at_risk`] (quantstats
/// `expected_shortfall`).
pub fn expected_shortfall(r: &[f64], sigma_mult: f64, confidence: f64) -> f64 {
    conditional_value_at_risk(r, sigma_mult, confidence)
}

/// Tail ratio (quantstats `tail_ratio`): `|quantile(r, cutoff) /
/// quantile(r, 1-cutoff)|` (pandas linear interpolation); `NaN` on a NaN
/// quantile or a zero lower quantile.
pub fn tail_ratio(r: &[f64], cutoff: f64) -> f64 {
    let upper = math::quantile(r, cutoff);
    let lower = math::quantile(r, 1.0 - cutoff);
    if upper.is_nan() || lower.is_nan() || lower == 0.0 {
        f64::NAN
    } else {
        (upper / lower).abs()
    }
}

/// Risk of ruin (quantstats `risk_of_ruin`, gambler's-ruin form):
/// `((1 - win_rate) / (1 + win_rate))^count`. Underflow to `0.0` matches
/// numpy (the intraday fixture's `risk_of_ruin` is exactly that). Empty
/// input gives `NaN`.
pub fn risk_of_ruin(r: &[f64]) -> f64 {
    let n = math::count_observed(r);
    if n == 0 {
        return f64::NAN;
    }
    let wr = win_rate(r);
    ((1.0 - wr) / (1.0 + wr)).powf(n as f64)
}

/// Kelly criterion, fixed-odds fraction (quantstats `kelly_criterion`,
/// 0.0.84+ semantics): `f* = (payoff·p - (1-p)) / payoff` with `p` the win
/// rate and `payoff` the [`payoff_ratio`]. `NaN` on a zero/NaN payoff.
pub fn kelly_criterion(r: &[f64]) -> f64 {
    let payoff = payoff_ratio(r);
    if payoff == 0.0 || payoff.is_nan() {
        return f64::NAN;
    }
    let wr = win_rate(r);
    (payoff * wr - (1.0 - wr)) / payoff
}

/// Skewness (quantstats `skew` → pandas `Series.skew`, adjusted
/// Fisher-Pearson). See [`math::skew`].
pub fn skew(r: &[f64]) -> f64 {
    math::skew(r)
}

/// Excess kurtosis (quantstats `kurtosis` → pandas `Series.kurtosis`,
/// bias-corrected). See [`math::kurtosis`].
pub fn kurtosis(r: &[f64]) -> f64 {
    math::kurtosis(r)
}

/// Exposure (quantstats `exposure`): share of observed bars with non-zero
/// returns, **rounded up to the nearest percent** (`ceil(frac·100)/100`) so
/// rounding cannot report zero exposure. No observed bars → `0.0`.
pub fn exposure(r: &[f64]) -> f64 {
    let observed = math::count_observed(r);
    if observed == 0 {
        return 0.0;
    }
    let non_zero = r.iter().filter(|x| !x.is_nan() && **x != 0.0).count();
    let frac = non_zero as f64 / observed as f64;
    (frac * 100.0).ceil() / 100.0
}

/// Recovery factor (quantstats `recovery_factor`):
/// `|Σr - rf| / |max_drawdown|`; `NaN` on a zero max drawdown.
pub fn recovery_factor(r: &[f64], rf: f64) -> f64 {
    let total = math::sum(r) - rf;
    let mdd = series::max_drawdown(r);
    if mdd == 0.0 {
        return f64::NAN;
    }
    total.abs() / mdd.abs()
}

/// Everything the contract consumes for one request: scalar metrics, the
/// structured monthly pivot and drawdown details, and the chart series.
#[derive(Clone, Debug)]
pub struct MetricsOutput {
    /// Scalar metrics keyed by contract metric key; `NaN` = undefined.
    /// Benchmark-dependent keys are **absent** when no benchmark was given.
    pub scalars: BTreeMap<String, f64>,
    /// Flat `{"YYYY-MM": compounded}` monthly pivot.
    pub monthly_returns: BTreeMap<String, f64>,
    /// Drawdown episodes in fixture order.
    pub drawdown_details: Vec<DrawdownDetail>,
    /// Equity curve, aligned with the input timestamps.
    pub equity: Vec<f64>,
    /// Benchmark equity curve (paired timestamps), when a benchmark exists.
    pub benchmark_equity: Option<Vec<f64>>,
    /// Drawdown series (fractions ≤ 0), aligned with the input timestamps.
    pub drawdown: Vec<f64>,
    /// Rolling Sharpe series (window [`ROLLING_SHARPE_WINDOW`]), aligned;
    /// `None` until the window is full.
    pub rolling_sharpe: Vec<Option<f64>>,
}

/// Computes every contract metric for a request. Mirrors the golden
/// generator's call table key for key (including its quantstats quirks,
/// documented per function).
pub fn compute_metrics(req: &MetricsRequest) -> MetricsOutput {
    let r = &req.returns;
    let ts = &req.timestamps;
    let ppy = req.periods_per_year;
    let rf = req.rf;
    let mut s: BTreeMap<String, f64> = BTreeMap::new();

    s.insert("comp".into(), comp(r));
    s.insert("cagr".into(), cagr(r, true, ppy));
    s.insert("expected_return".into(), expected_return(r));
    s.insert("geometric_mean".into(), geometric_mean(r));
    s.insert("best".into(), best(r));
    s.insert("worst".into(), worst(r));
    s.insert("win_rate".into(), win_rate(r));
    s.insert("avg_return".into(), avg_return(r));
    s.insert("avg_win".into(), avg_win(r));
    s.insert("avg_loss".into(), avg_loss(r));
    s.insert("consecutive_wins".into(), consecutive_wins(r));
    s.insert("consecutive_losses".into(), consecutive_losses(r));
    s.insert("payoff_ratio".into(), payoff_ratio(r));
    s.insert("win_loss_ratio".into(), win_loss_ratio(r));
    s.insert("profit_ratio".into(), profit_ratio(r));
    s.insert("profit_factor".into(), profit_factor(r));
    s.insert("cpc_index".into(), cpc_index(r));
    s.insert("common_sense_ratio".into(), common_sense_ratio(r));
    s.insert("outlier_win_ratio".into(), outlier_win_ratio(r, 0.99));
    s.insert("outlier_loss_ratio".into(), outlier_loss_ratio(r, 0.01));
    s.insert("volatility".into(), volatility(r, ppy));
    s.insert("implied_volatility".into(), implied_volatility(r, ppy));
    s.insert("sharpe".into(), sharpe(r, rf, ppy, false));
    s.insert("smart_sharpe".into(), smart_sharpe(r, rf, ppy));
    s.insert("sortino".into(), sortino(r, rf, ppy, false));
    s.insert("smart_sortino".into(), smart_sortino(r, rf, ppy));
    s.insert("adjusted_sortino".into(), adjusted_sortino(r, rf, ppy));
    s.insert("omega".into(), omega(r, rf, 0.0, ppy));
    s.insert("gain_to_pain_ratio".into(), gain_to_pain_ratio(r, ts));
    s.insert("rar".into(), rar(r, rf, ppy));
    s.insert("calmar".into(), calmar(r, QUANTSTATS_CAGR_DEFAULT_PERIODS));
    s.insert("ulcer_index".into(), ulcer_index(r));
    s.insert(
        "ulcer_performance_index".into(),
        ulcer_performance_index(r, rf),
    );
    s.insert("serenity_index".into(), serenity_index(r, rf));
    s.insert(
        "probabilistic_sharpe_ratio".into(),
        probabilistic_sharpe_ratio(r, rf, ppy),
    );
    s.insert(
        "probabilistic_sortino_ratio".into(),
        probabilistic_sortino_ratio(r, rf, ppy),
    );
    s.insert("value_at_risk".into(), value_at_risk(r, 1.0, 0.95));
    s.insert(
        "conditional_value_at_risk".into(),
        conditional_value_at_risk(r, 1.0, 0.95),
    );
    s.insert(
        "expected_shortfall".into(),
        expected_shortfall(r, 1.0, 0.95),
    );
    s.insert("tail_ratio".into(), tail_ratio(r, 0.95));
    s.insert("risk_of_ruin".into(), risk_of_ruin(r));
    s.insert("kelly_criterion".into(), kelly_criterion(r));
    s.insert("skew".into(), skew(r));
    s.insert("kurtosis".into(), kurtosis(r));
    s.insert("max_drawdown".into(), series::max_drawdown(r));
    s.insert("exposure".into(), exposure(r));
    s.insert("recovery_factor".into(), recovery_factor(r, rf));
    s.insert("autocorr_penalty".into(), autocorr_penalty(r));

    // Benchmark-dependent metrics: absent (→ JSON null) without a benchmark.
    if let (Some(b), Some(bt)) = (&req.benchmark, &req.benchmark_timestamps) {
        s.insert(
            "treynor_ratio".into(),
            bench::treynor_ratio(r, ts, b, bt, rf, ppy),
        );
        s.insert("r_squared".into(), bench::r_squared(r, ts, b, bt));
        s.insert(
            "information_ratio".into(),
            bench::information_ratio(r, ts, b, bt),
        );
        let (beta, alpha) = bench::greeks(r, ts, b, bt, ppy);
        s.insert("alpha".into(), alpha);
        s.insert("beta".into(), beta);
    }

    MetricsOutput {
        scalars: s,
        monthly_returns: series::monthly_returns(r, ts),
        drawdown_details: series::drawdown_details(ts, &series::drawdown(r)),
        equity: series::equity(r),
        benchmark_equity: req.benchmark.as_ref().map(|b| series::equity(b)),
        drawdown: series::drawdown(r),
        rolling_sharpe: series::rolling_sharpe(r, ROLLING_SHARPE_WINDOW, ppy, rf),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() <= 1e-12 * a.abs().max(b.abs())
    }

    #[test]
    fn comp_cagr_hand_computed() {
        // Π(1.1·0.9·1.05) - 1 = 0.0395
        assert!(close(comp(&[0.1, -0.1, 0.05]), 0.0395));
        // 504 bars at comp → years = 2 → wealth^(1/2)-1 (square root).
        let g = cagr(&[0.1, -0.1, 0.05], true, 3.0); // years = 1 → == comp
        assert!(close(g, 0.0395));
        assert!(cagr(&[], true, 252.0).is_nan());
        // Terminal wealth below zero → NaN (no abs() resurrection).
        assert!(cagr(&[-1.5], true, 252.0).is_nan());
    }

    #[test]
    fn win_rate_excludes_zeros_from_both_sides() {
        // 2 wins, 1 loss, 3 zeros → 2/3 (zeros leave numerator and
        // denominator), the zero_heavy convention.
        assert!(close(
            win_rate(&[0.01, -0.01, 0.02, 0.0, 0.0, 0.0]),
            2.0 / 3.0
        ));
        assert_eq!(win_rate(&[0.0, 0.0]), 0.0);
        assert_eq!(win_rate(&[]), 0.0);
    }

    #[test]
    fn profit_factor_zero_loss_branches() {
        assert!(profit_factor(&[0.1, 0.2]).is_infinite());
        assert_eq!(profit_factor(&[0.0, 0.0]), 0.0);
        assert!(close(profit_factor(&[0.1, -0.05]), 2.0));
    }

    #[test]
    fn consecutive_runs() {
        assert_eq!(consecutive_wins(&[0.1, 0.2, -0.1, 0.3, 0.4, 0.5]), 3.0);
        assert_eq!(consecutive_losses(&[0.1, -0.1, -0.2, 0.2]), 2.0);
        assert_eq!(consecutive_wins(&[-0.1]), 0.0);
        assert!(consecutive_wins(&[]).is_nan());
    }

    #[test]
    fn exposure_rounds_up() {
        // 90/252 non-zero → 0.357142… → ceil → 0.36 (zero_heavy golden).
        let mut xs = vec![0.0; 252];
        for x in xs.iter_mut().take(90) {
            *x = 0.001;
        }
        assert_eq!(exposure(&xs), 0.36);
        assert_eq!(exposure(&[0.1; 10]), 1.0);
        assert_eq!(exposure(&[0.0; 10]), 0.0);
        assert_eq!(exposure(&[]), 0.0);
    }

    #[test]
    fn risk_of_ruin_underflows_to_zero() {
        // win_rate ≈ 0.501 over 8640 bars underflows float64 (intraday golden).
        let xs: Vec<f64> = (0..8640)
            .map(|i| if i % 2 == 0 { 0.001 } else { -0.0009 })
            .collect();
        assert_eq!(risk_of_ruin(&xs), 0.0);
    }

    #[test]
    fn sortino_denominator_uses_full_count() {
        // Downside deviation divides by ALL observed bars (quantstats
        // returns.count()), not just the negative ones.
        let r = [0.04, -0.02, 0.03, -0.01, 0.02];
        let n = 5.0;
        let down = ((0.02_f64).powi(2) + (0.01_f64).powi(2)) / n;
        let expected = math::mean(&r) / down.sqrt() * 252.0_f64.sqrt();
        assert!(close(sortino(&r, 0.0, 252.0, false), expected));
        // No negative bars → downside 0 → NaN.
        assert!(sortino(&[0.1, 0.2], 0.0, 252.0, false).is_nan());
    }

    #[test]
    fn implied_volatility_window_guard() {
        // Window longer than the series → NaN (intraday fixture case).
        assert!(implied_volatility(&[0.01, -0.02], 252.0).is_nan());
        // Exact window → std of the log returns.
        let r = [0.01_f64, -0.02_f64, 0.03_f64];
        let lr: Vec<f64> = r.iter().map(|x| (1.0 + x).ln()).collect();
        let expected = math::std_dev(&lr, 1) * 3.0_f64.sqrt();
        assert!(close(implied_volatility(&r, 3.0), expected));
        // A bar at -100% poisons the window.
        assert!(implied_volatility(&[0.01, -1.0, 0.03], 3.0).is_nan());
    }

    #[test]
    fn autocorr_penalty_neutral_cases() {
        assert_eq!(autocorr_penalty(&[]), 1.0);
        assert_eq!(autocorr_penalty(&[0.1]), 1.0);
        assert_eq!(autocorr_penalty(&[0.1, 0.1]), 1.0); // zero variance
    }

    #[test]
    fn gaussian_es_zero_scale_returns_mu() {
        assert_eq!(gaussian_expected_shortfall(0.001, 0.0, 0.05), 0.001);
        // mu - sd·φ(z)/α with z = Φ⁻¹(0.05): hand-checkable constant.
        let z = math::norm_ppf(0.05);
        let expected = 0.0 - 0.02 * math::norm_pdf(z) / 0.05;
        assert!(close(
            gaussian_expected_shortfall(0.0, 0.02, 0.05),
            expected
        ));
    }

    #[test]
    fn tail_ratio_zero_denominator_gives_nan() {
        // Lower quantile exactly zero → NaN (quantstats guard).
        assert!(tail_ratio(&[0.0, 0.0, 0.01], 0.95).is_nan());
        // Ordinary three-bar series: both quantiles finite and nonzero.
        let tr = tail_ratio(&[0.01, -0.02, 0.03], 0.95);
        assert!(tr.is_finite() && tr > 0.0);
    }
}
