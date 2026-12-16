// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The frozen metrics-contract JSON layer (Phase Q1 contract, schema 1).
//!
//! `metrics_bundle_json(request)` takes the request JSON documented on
//! [`MetricsRequest::from_json`] and returns the contract bundle:
//!
//! * `schema_version`, `meta` (passthrough + computed bars/start/end),
//! * `categories` (the ten frozen category keys),
//! * `metrics` — one entry per contract key with `value` (number or `null`),
//!   `fmt`, `category`, `higher_better`, `label`, `description`,
//! * `series` — `equity`, `benchmark_equity`, `drawdown`,
//!   `monthly_returns`, `rolling_sharpe`,
//! * `drawdown_details` — an **additive** field (the frozen contract has no
//!   slot for the per-episode table; consumers that ignore it are unaffected).
//!
//! Non-finite metric values serialize as `null` (the contract's "undefined"
//! representation — benchmark-dependent keys are `null` without a benchmark,
//! per acceptance criterion QE). `fmt`/`higher_better`/`label`/`description`
//! are display hints frozen here so every consumer renders identically.

use serde_json::{Value, json};

use crate::metrics::{MetricsOutput, compute_metrics};
use crate::request::MetricsRequest;

/// Display metadata for one contract metric key.
struct MetricMeta {
    key: &'static str,
    fmt: &'static str,
    category: &'static str,
    higher_better: Option<bool>,
    label: &'static str,
    description: &'static str,
}

const CATEGORIES: &[(&str, &str, u32)] = &[
    ("returns", "Returns", 1),
    ("win_loss", "Win/Loss", 2),
    ("volatility", "Volatility", 3),
    ("risk_adjusted", "Risk-Adjusted", 4),
    ("probabilistic", "Probabilistic", 5),
    ("tail_risk", "Tail Risk", 6),
    ("distribution_shape", "Distribution Shape", 7),
    ("benchmark_relative", "Benchmark-Relative", 8),
    ("drawdown", "Drawdown", 9),
    ("montecarlo", "Monte Carlo", 10),
];

/// The frozen metric metadata table (55 keys: 53 scalars + the two
/// structured keys `monthly_returns` and `drawdown_details`, whose values
/// live in `series` / the additive `drawdown_details` field).
const METRICS_META: &[MetricMeta] = &[
    metric(
        "comp",
        "pct",
        "returns",
        true,
        "Cumulative Return",
        "Total compounded return over the window, Π(1+r) − 1.",
    ),
    metric(
        "cagr",
        "pct",
        "returns",
        true,
        "CAGR",
        "Compound annual growth rate of the series.",
    ),
    metric(
        "expected_return",
        "pct",
        "returns",
        true,
        "Expected Return",
        "Geometric holding-period return per bar.",
    ),
    metric(
        "geometric_mean",
        "pct",
        "returns",
        true,
        "Geometric Mean",
        "Alias of expected return (per-bar geometric mean).",
    ),
    metric(
        "best",
        "pct",
        "returns",
        true,
        "Best",
        "Best single-bar return.",
    ),
    metric(
        "worst",
        "pct",
        "returns",
        true,
        "Worst",
        "Worst single-bar return.",
    ),
    metric(
        "avg_return",
        "pct",
        "returns",
        true,
        "Average Return",
        "Mean return over non-flat bars.",
    ),
    metric(
        "avg_win",
        "pct",
        "returns",
        true,
        "Average Win",
        "Mean of positive bars.",
    ),
    metric(
        "avg_loss",
        "pct",
        "returns",
        true,
        "Average Loss",
        "Mean of negative bars (negative).",
    ),
    metric(
        "monthly_returns",
        "pct",
        "returns",
        true,
        "Monthly Returns",
        "Compounded calendar-month returns; see series.monthly_returns.",
    ),
    metric(
        "win_rate",
        "pct",
        "win_loss",
        true,
        "Win Rate",
        "Share of non-flat bars that were positive.",
    ),
    metric(
        "consecutive_wins",
        "count",
        "win_loss",
        true,
        "Consecutive Wins",
        "Longest run of positive bars.",
    ),
    metric(
        "consecutive_losses",
        "count",
        "win_loss",
        true,
        "Consecutive Losses",
        "Longest run of negative bars.",
    ),
    metric(
        "payoff_ratio",
        "ratio",
        "win_loss",
        true,
        "Payoff Ratio",
        "Average win / average loss magnitude.",
    ),
    metric(
        "win_loss_ratio",
        "ratio",
        "win_loss",
        true,
        "Win/Loss Ratio",
        "Alias of payoff ratio.",
    ),
    metric(
        "profit_ratio",
        "ratio",
        "win_loss",
        true,
        "Profit Ratio",
        "Mean win per win / mean loss per loss.",
    ),
    metric(
        "profit_factor",
        "ratio",
        "win_loss",
        true,
        "Profit Factor",
        "Sum of gains / sum of loss magnitudes.",
    ),
    metric(
        "cpc_index",
        "ratio",
        "win_loss",
        true,
        "CPC Index",
        "Profit factor × win rate × win/loss ratio.",
    ),
    metric(
        "common_sense_ratio",
        "ratio",
        "win_loss",
        true,
        "Common Sense Ratio",
        "Profit factor × tail ratio.",
    ),
    metric(
        "outlier_win_ratio",
        "ratio",
        "win_loss",
        true,
        "Outlier Win Ratio",
        "99th-percentile bar / mean win.",
    ),
    metric(
        "outlier_loss_ratio",
        "ratio",
        "win_loss",
        true,
        "Outlier Loss Ratio",
        "1st-percentile bar / mean loss.",
    ),
    metric(
        "gain_to_pain_ratio",
        "ratio",
        "win_loss",
        true,
        "Gain-to-Pain Ratio",
        "Total gains / total pain on daily resampling (Schwager).",
    ),
    metric(
        "volatility",
        "pct",
        "volatility",
        false,
        "Volatility",
        "Annualized standard deviation of bars (ddof=1).",
    ),
    metric(
        "implied_volatility",
        "pct",
        "volatility",
        false,
        "Implied Volatility",
        "Annualized log-return volatility over the trailing window (last value).",
    ),
    metric(
        "sharpe",
        "ratio",
        "risk_adjusted",
        true,
        "Sharpe Ratio",
        "Mean excess return / volatility, annualized.",
    ),
    metric(
        "smart_sharpe",
        "ratio",
        "risk_adjusted",
        true,
        "Smart Sharpe",
        "Sharpe with the autocorrelation penalty.",
    ),
    metric(
        "sortino",
        "ratio",
        "risk_adjusted",
        true,
        "Sortino Ratio",
        "Mean excess return / downside deviation, annualized.",
    ),
    metric(
        "smart_sortino",
        "ratio",
        "risk_adjusted",
        true,
        "Smart Sortino",
        "Sortino with the autocorrelation penalty.",
    ),
    metric(
        "adjusted_sortino",
        "ratio",
        "risk_adjusted",
        true,
        "Adjusted Sortino",
        "Sortino / √2 (Schwager), Sharpe-comparable.",
    ),
    metric(
        "treynor_ratio",
        "ratio",
        "risk_adjusted",
        true,
        "Treynor Ratio",
        "Cumulative excess return / beta.",
    ),
    metric(
        "omega",
        "ratio",
        "risk_adjusted",
        true,
        "Omega Ratio",
        "Gains vs losses above the required-return threshold.",
    ),
    metric(
        "rar",
        "pct",
        "risk_adjusted",
        true,
        "RAR",
        "CAGR / exposure (time invested).",
    ),
    metric(
        "calmar",
        "ratio",
        "risk_adjusted",
        true,
        "Calmar Ratio",
        "CAGR / max drawdown magnitude.",
    ),
    metric(
        "ulcer_index",
        "pct",
        "risk_adjusted",
        false,
        "Ulcer Index",
        "RMS drawdown depth over the window.",
    ),
    metric(
        "ulcer_performance_index",
        "ratio",
        "risk_adjusted",
        true,
        "Ulcer Performance Index",
        "Cumulative return / ulcer index.",
    ),
    metric(
        "serenity_index",
        "ratio",
        "risk_adjusted",
        true,
        "Serenity Index",
        "Return vs ulcer × pitfall (KeyQuant).",
    ),
    metric(
        "exposure",
        "pct",
        "risk_adjusted",
        true,
        "Exposure",
        "Share of bars with a non-zero return (rounded up).",
    ),
    metric(
        "recovery_factor",
        "ratio",
        "risk_adjusted",
        true,
        "Recovery Factor",
        "Total return / max drawdown magnitude.",
    ),
    metric(
        "autocorr_penalty",
        "ratio",
        "risk_adjusted",
        false,
        "Autocorrelation Penalty",
        "Lo (2002) penalty factor applied to smart ratios.",
    ),
    metric(
        "probabilistic_sharpe_ratio",
        "pct",
        "probabilistic",
        true,
        "Probabilistic Sharpe",
        "P(true Sharpe > 0), Bailey–López de Prado.",
    ),
    metric(
        "probabilistic_sortino_ratio",
        "pct",
        "probabilistic",
        true,
        "Probabilistic Sortino",
        "P(true Sortino > 0), skew/kurtosis-adjusted.",
    ),
    metric(
        "value_at_risk",
        "pct",
        "tail_risk",
        true,
        "Value at Risk",
        "Parametric 95% VaR (per bar).",
    ),
    metric(
        "conditional_value_at_risk",
        "pct",
        "tail_risk",
        true,
        "Conditional VaR",
        "Parametric 95% CVaR / expected shortfall.",
    ),
    metric(
        "expected_shortfall",
        "pct",
        "tail_risk",
        true,
        "Expected Shortfall",
        "Alias of conditional VaR.",
    ),
    metric(
        "tail_ratio",
        "ratio",
        "tail_risk",
        true,
        "Tail Ratio",
        "|95th percentile| / |5th percentile|.",
    ),
    metric(
        "risk_of_ruin",
        "pct",
        "tail_risk",
        false,
        "Risk of Ruin",
        "Gambler's-ruin probability from the win rate.",
    ),
    metric(
        "kelly_criterion",
        "pct",
        "risk_adjusted",
        true,
        "Kelly Criterion",
        "Fixed-odds optimal bet fraction f*.",
    ),
    metric_nil(
        "skew",
        "ratio",
        "distribution_shape",
        "Skewness",
        "Adjusted Fisher–Pearson skewness.",
    ),
    metric_nil(
        "kurtosis",
        "ratio",
        "distribution_shape",
        "Kurtosis",
        "Bias-corrected excess kurtosis.",
    ),
    metric(
        "r_squared",
        "ratio",
        "benchmark_relative",
        true,
        "R-Squared",
        "Correlation² of strategy vs benchmark.",
    ),
    metric(
        "information_ratio",
        "ratio",
        "benchmark_relative",
        true,
        "Information Ratio",
        "Active return / tracking error (not annualized).",
    ),
    metric(
        "alpha",
        "pct",
        "benchmark_relative",
        true,
        "Alpha",
        "Annualized OLS intercept vs benchmark.",
    ),
    metric_nil(
        "beta",
        "ratio",
        "benchmark_relative",
        "Beta",
        "OLS sensitivity to benchmark movements.",
    ),
    metric(
        "max_drawdown",
        "pct",
        "drawdown",
        true,
        "Max Drawdown",
        "Deepest peak-to-trough decline.",
    ),
    metric_nil(
        "drawdown_details",
        "count",
        "drawdown",
        "Drawdown Details",
        "Per-episode drawdown table; see the drawdown_details field.",
    ),
];

/// `const`-context constructor for [`MetricMeta`] entries with a definite
/// higher-is-better direction.
const fn metric(
    key: &'static str,
    fmt: &'static str,
    category: &'static str,
    higher_better: bool,
    label: &'static str,
    description: &'static str,
) -> MetricMeta {
    MetricMeta {
        key,
        fmt,
        category,
        higher_better: Some(higher_better),
        label,
        description,
    }
}

/// `const`-context constructor for metrics whose direction is not meaningful
/// (shape statistics, beta, structured tables) — `higher_better: null`.
const fn metric_nil(
    key: &'static str,
    fmt: &'static str,
    category: &'static str,
    label: &'static str,
    description: &'static str,
) -> MetricMeta {
    MetricMeta {
        key,
        fmt,
        category,
        higher_better: None,
        label,
        description,
    }
}

/// Computes the full contract bundle for a parsed request. `meta_passthrough`
/// is the request's optional `meta` object (symbol/strategy_id/currency/…)
/// merged over the computed meta defaults.
pub fn compute_bundle(
    req: &MetricsRequest,
    out: &MetricsOutput,
    meta_passthrough: &Value,
) -> Value {
    let mut metrics = serde_json::Map::new();
    for m in METRICS_META {
        let value = match out.scalars.get(m.key) {
            Some(x) if x.is_finite() => json!(x),
            _ => Value::Null,
        };
        metrics.insert(
            m.key.to_string(),
            json!({
                "value": value,
                "fmt": m.fmt,
                "category": m.category,
                "higher_better": m.higher_better,
                "label": m.label,
                "description": m.description,
            }),
        );
    }
    // Structured keys carry null in `value`; their data lives in `series`
    // (monthly_returns) and the additive `drawdown_details` field.
    for key in ["monthly_returns", "drawdown_details"] {
        if let Some(entry) = metrics.get_mut(key).and_then(Value::as_object_mut) {
            entry.insert("value".into(), Value::Null);
        }
    }

    let ts = &req.timestamps;
    let series_pairs = |vals: &[f64]| -> Vec<Value> {
        ts.iter()
            .zip(vals.iter())
            .map(|(t, v)| json!([t.raw(), v]))
            .collect()
    };
    let series = json!({
        "equity": series_pairs(&out.equity),
        "benchmark_equity": out.benchmark_equity.as_ref().map(|b| series_pairs(b)),
        "drawdown": series_pairs(&out.drawdown),
        "monthly_returns": out.monthly_returns,
        "rolling_sharpe": ts
            .iter()
            .zip(out.rolling_sharpe.iter())
            .map(|(t, v)| json!([t.raw(), v]))
            .collect::<Vec<_>>(),
    });

    json!({
        "schema_version": 1,
        "meta": build_meta(req, meta_passthrough),
        "categories": CATEGORIES
            .iter()
            .map(|(key, label, order)| json!({"key": key, "label": label, "order": order}))
            .collect::<Vec<_>>(),
        "metrics": metrics,
        "series": series,
        "drawdown_details": out
            .drawdown_details
            .iter()
            .map(|d| json!({
                "start": d.start,
                "valley": d.valley,
                "end": d.end,
                "days": d.days,
                "max_drawdown": d.max_drawdown,
                "max_drawdown_99": d.max_drawdown_99,
            }))
            .collect::<Vec<_>>(),
    })
}

fn build_meta(req: &MetricsRequest, passthrough: &Value) -> Value {
    let first = req.timestamps.first().map(|t| t.raw());
    let last = req.timestamps.last().map(|t| t.raw());
    let mut meta = json!({
        "bars": req.returns.len(),
        "periods_per_year": req.periods_per_year,
        "start": first,
        "end": last,
        "benchmark_symbol": null,
        "symbol": null,
        "strategy_id": null,
        "bar_seconds": null,
        "currency": null,
    });
    // Caller-supplied meta (symbol, strategy_id, currency, …) wins over the
    // null defaults; unknown keys pass through untouched.
    if let (Some(extra), Some(base)) = (passthrough.as_object(), meta.as_object_mut()) {
        for (k, v) in extra {
            base.insert(k.clone(), v.clone());
        }
    }
    meta
}

/// Request-JSON → contract-JSON in one call. Malformed requests produce
/// `{"error": "…"}` rather than panicking (the binding contract for the
/// Python service and the HTTP layer alike).
pub fn metrics_bundle_json(request_json: &str) -> String {
    match compute_bundle_from_json(request_json) {
        Ok(v) => v.to_string(),
        Err(e) => json!({"error": e}).to_string(),
    }
}

/// Parses a request JSON and computes the contract bundle.
pub fn compute_bundle_from_json(request_json: &str) -> Result<Value, String> {
    let raw: Value = serde_json::from_str(request_json)
        .map_err(|e| format!("request is not valid JSON: {e}"))?;
    let req = MetricsRequest::from_value(&raw)?;
    let passthrough = raw.get("meta").cloned().unwrap_or(Value::Null);
    let out = compute_metrics(&req);
    Ok(compute_bundle(&req, &out, &passthrough))
}
