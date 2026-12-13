// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT

//! The run's benchmark analytics, beyond TradingView: how the strategy
//! compares to a benchmark symbol the run names. The host fetches the
//! benchmark's closes and aligns them with the run's bars; this module
//! turns them into the comparison equity (normalized to the initial
//! capital) and the alpha, beta and information ratio of the two
//! return populations.
//!
//! Not to be confused with the buy-and-hold benchmark of the report's
//! `benchmarking` section, which compares against the run's own
//! symbol.

use serde::{Deserialize, Serialize};

/// The benchmark a run names, as the host passes it to the report.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkContext {
    /// The benchmark's instrument, as the run names it.
    pub instrument: String,
    /// The benchmark's closes, aligned one per bar of the run (the host
    /// aligns them by bar time, carrying the previous close forward).
    pub closes: Vec<f64>,
}

/// One point of the comparison equity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct BenchmarkPoint {
    /// The bar's start, UTC epoch milliseconds.
    pub time_ms: i64,
    /// The benchmark equity, normalized to the run's initial capital.
    pub equity: f64,
}

/// The benchmark analytics of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Benchmark {
    /// The benchmark's instrument.
    pub instrument: String,
    /// The annualisation-free alpha: the strategy's mean return minus
    /// beta times the benchmark's mean return; `None` without a beta.
    pub alpha: Option<f64>,
    /// The beta of the strategy's returns on the benchmark's: the
    /// covariance over the benchmark's variance; `None` below two
    /// aligned return pairs or without benchmark variation.
    pub beta: Option<f64>,
    /// The information ratio: the mean of the strategy's returns minus
    /// the benchmark's, over their population standard deviation;
    /// `None` below two pairs or without variation.
    pub information_ratio: Option<f64>,
    /// The comparison equity, normalized to the initial capital.
    pub equity: Vec<BenchmarkPoint>,
}

/// The mean of `values`, or zero when empty.
fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

/// The population standard deviation of `values`.
fn std_dev(values: &[f64]) -> f64 {
    if values.len() < 2 {
        return 0.0;
    }
    let m = mean(values);
    let variance = values.iter().map(|v| (v - m) * (v - m)).sum::<f64>() / values.len() as f64;
    variance.sqrt()
}

/// Computes the benchmark analytics of a run: the comparison equity
/// (the benchmark normalized to `capital`) and the alpha, beta and
/// information ratio of the strategy's and the benchmark's
/// close-to-close returns, paired bar by bar from the second bar on.
///
/// `None` when the benchmark is empty or misaligned with the equity,
/// the run has no bars, the capital or the benchmark's first close is
/// not positive, or the benchmark carries no movement to measure
/// against.
pub fn benchmark(
    context: &BenchmarkContext,
    equity: &[f64],
    times: &[i64],
    capital: f64,
) -> Option<Benchmark> {
    if context.closes.is_empty()
        || context.closes.len() != equity.len()
        || equity.is_empty()
        || !(capital.is_finite() && capital > 0.0)
        || !(context.closes[0].is_finite() && context.closes[0] > 0.0)
    {
        return None;
    }
    let first = context.closes[0];
    let curve: Vec<BenchmarkPoint> = context
        .closes
        .iter()
        .zip(times.iter())
        .map(|(close, time)| BenchmarkPoint {
            time_ms: *time,
            equity: capital * close / first,
        })
        .collect();
    // The return pairs: bar i's strategy and benchmark returns, kept
    // only when both denominators are positive, so the populations
    // stay aligned.
    let mut strategy_returns = Vec::new();
    let mut benchmark_returns = Vec::new();
    for i in 1..equity.len() {
        if equity[i - 1] > 0.0 && context.closes[i - 1] > 0.0 {
            strategy_returns.push(equity[i] / equity[i - 1] - 1.0);
            benchmark_returns.push(context.closes[i] / context.closes[i - 1] - 1.0);
        }
    }
    let beta = if strategy_returns.len() < 2 {
        None
    } else {
        let m_s = mean(&strategy_returns);
        let m_b = mean(&benchmark_returns);
        let covariance = strategy_returns
            .iter()
            .zip(benchmark_returns.iter())
            .map(|(s, b)| (s - m_s) * (b - m_b))
            .sum::<f64>()
            / strategy_returns.len() as f64;
        let variance = benchmark_returns
            .iter()
            .map(|b| (b - m_b) * (b - m_b))
            .sum::<f64>()
            / benchmark_returns.len() as f64;
        if variance > 0.0 {
            Some(covariance / variance)
        } else {
            None
        }
    };
    let alpha = beta.map(|beta| mean(&strategy_returns) - beta * mean(&benchmark_returns));
    let differences: Vec<f64> = strategy_returns
        .iter()
        .zip(benchmark_returns.iter())
        .map(|(s, b)| s - b)
        .collect();
    let spread = std_dev(&differences);
    let information_ratio = if differences.len() < 2 || spread <= 0.0 {
        None
    } else {
        Some(mean(&differences) / spread)
    };
    Some(Benchmark {
        instrument: context.instrument.clone(),
        alpha,
        beta,
        information_ratio,
        equity: curve,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A strategy tracking the benchmark exactly has beta 1, no alpha
    /// and no information ratio (the difference never varies).
    #[test]
    fn a_tracking_strategy_has_beta_one_and_no_alpha() {
        let context = BenchmarkContext {
            instrument: "mock:perp:BTCUSD".into(),
            closes: vec![100.0, 110.0, 99.0],
        };
        let equity = [1000.0, 1100.0, 990.0];
        let times = [0, 1, 2];
        let out = benchmark(&context, &equity, &times, 1000.0).expect("analytics");
        assert_eq!(out.equity.len(), 3);
        assert!((out.equity[2].equity - 990.0).abs() < 1e-9);
        assert!((out.beta.expect("beta") - 1.0).abs() < 1e-12);
        assert!(out.alpha.expect("alpha").abs() < 1e-12);
        assert_eq!(out.information_ratio, None);
    }

    /// A diverging strategy has the hand-worked beta, alpha and
    /// information ratio of its and the benchmark's return pairs.
    #[test]
    fn a_diverging_strategy_measures_against_the_benchmark() {
        let context = BenchmarkContext {
            instrument: "bench".into(),
            closes: vec![100.0, 120.0, 100.0],
        };
        // The strategy's equity: +5% then +4.7619%.
        let equity = [1000.0, 1050.0, 1100.0];
        let times = [0, 1, 2];
        let out = benchmark(&context, &equity, &times, 1000.0).expect("analytics");
        // The benchmark's returns are +20% and -1/6; the strategy's
        // are +5% and +1/21. The covariance is 0.000218 over the
        // benchmark's variance 0.033611, so beta is 0.006494; alpha
        // the means' difference; and the information ratio the mean
        // difference (0.032143) over its population standard
        // deviation (0.182143).
        assert!((out.beta.expect("beta") - 0.006493506493506).abs() < 1e-12);
        assert!((out.alpha.expect("alpha") - 0.048701298701299).abs() < 1e-12);
        assert!((out.information_ratio.expect("ir") - 0.176470588235294).abs() < 1e-12);
    }

    /// Misaligned, empty or dead benchmarks carry no analytics.
    #[test]
    fn unusable_benchmarks_carry_no_analytics() {
        let equity = [1000.0, 1100.0];
        let times = [0, 1];
        let good = BenchmarkContext {
            instrument: "b".into(),
            closes: vec![100.0, 110.0],
        };
        assert!(benchmark(&good, &equity, &times, 1000.0).is_some());
        // Misaligned closes.
        let short = BenchmarkContext {
            instrument: "b".into(),
            closes: vec![100.0],
        };
        assert!(benchmark(&short, &equity, &times, 1000.0).is_none());
        // No bars.
        assert!(benchmark(&good, &[], &[], 1000.0).is_none());
        // A dead capital or first close.
        assert!(benchmark(&good, &equity, &times, 0.0).is_none());
        let dead = BenchmarkContext {
            instrument: "b".into(),
            closes: vec![0.0, 110.0],
        };
        assert!(benchmark(&dead, &equity, &times, 1000.0).is_none());
    }
}
