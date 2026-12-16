// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The input contract: one [`MetricsRequest`] per analytics computation.

use serde_json::Value;

use crate::series::Timestamp;

/// Everything the metric suite consumes for one computation.
///
/// * `returns` / `timestamps` must be the same length; timestamps parse as
///   `YYYY-MM-DD` or `YYYY-MM-DD[ |T]HH:MM:SS[.frac]`.
/// * `benchmark` / `benchmark_timestamps` are both `None` (no benchmark) or
///   both present with equal lengths; their length need not match the
///   strategy series (joint metrics inner-join on timestamps).
/// * `periods_per_year` is the bar-frequency annualization factor (252 daily,
///   105120 for continuous 5-minute).
/// * `rf` is an annualized risk-free rate; `0.0` disables excess-return
///   adjustments everywhere.
#[derive(Clone, Debug)]
pub struct MetricsRequest {
    /// Simple per-bar returns (never prices).
    pub returns: Vec<f64>,
    /// Bar timestamps, aligned with `returns`.
    pub timestamps: Vec<Timestamp>,
    /// Benchmark simple returns, when a benchmark exists.
    pub benchmark: Option<Vec<f64>>,
    /// Benchmark timestamps, aligned with `benchmark`.
    pub benchmark_timestamps: Option<Vec<Timestamp>>,
    /// Annualization factor for the bar frequency.
    pub periods_per_year: f64,
    /// Annualized risk-free rate.
    pub rf: f64,
}

impl MetricsRequest {
    /// Builds a request, validating alignment; `Err` carries the reason.
    pub fn new(
        returns: Vec<f64>,
        timestamps: Vec<Timestamp>,
        benchmark: Option<Vec<f64>>,
        benchmark_timestamps: Option<Vec<Timestamp>>,
        periods_per_year: f64,
        rf: f64,
    ) -> Result<MetricsRequest, String> {
        if returns.len() != timestamps.len() {
            return Err(format!(
                "returns/timestamps length mismatch: {} vs {}",
                returns.len(),
                timestamps.len()
            ));
        }
        match (&benchmark, &benchmark_timestamps) {
            (None, None) | (Some(_), Some(_)) => {}
            _ => return Err("benchmark and benchmark_timestamps must both be set".into()),
        }
        let bench_len_mismatch = match (&benchmark, &benchmark_timestamps) {
            (Some(b), Some(bt)) => b.len() != bt.len(),
            _ => false,
        };
        if bench_len_mismatch {
            let (b, bt) = (
                benchmark.as_ref().expect("checked above"),
                benchmark_timestamps.as_ref().expect("checked above"),
            );
            return Err(format!(
                "benchmark/timestamps length mismatch: {} vs {}",
                b.len(),
                bt.len()
            ));
        }
        if returns.is_empty() {
            return Err("returns must not be empty".into());
        }
        // quantstats `_prepare_returns` replaces ±inf with NaN before any
        // statistic runs; do the same at the boundary so every metric sees
        // the same guard.
        let sanitize = |xs: Vec<f64>| -> Vec<f64> {
            xs.into_iter()
                .map(|x| if x.is_finite() { x } else { f64::NAN })
                .collect()
        };
        Ok(MetricsRequest {
            returns: sanitize(returns),
            timestamps,
            benchmark: benchmark.map(sanitize),
            benchmark_timestamps,
            periods_per_year,
            rf,
        })
    }

    /// Whether a benchmark series was supplied.
    pub fn has_benchmark(&self) -> bool {
        self.benchmark.is_some()
    }

    /// Parses the request JSON surface:
    ///
    /// ```json
    /// {
    ///   "returns": [0.01, -0.02, ...],
    ///   "timestamps": ["2024-01-02", "2024-01-03", ...],
    ///   "benchmark": [...] | null,
    ///   "benchmark_timestamps": [...] | null,
    ///   "periods_per_year": 252,
    ///   "rf": 0.0
    /// }
    /// ```
    ///
    /// `periods_per_year` defaults to 252 and `rf` to 0 when omitted; a
    /// `meta` object is accepted and ignored here (the bundle layer reads it).
    pub fn from_json(json: &str) -> Result<MetricsRequest, String> {
        let v: Value =
            serde_json::from_str(json).map_err(|e| format!("request is not valid JSON: {e}"))?;
        MetricsRequest::from_value(&v)
    }

    /// Builds a request from an already-parsed JSON value (same shape as
    /// [`MetricsRequest::from_json`]).
    pub fn from_value(v: &Value) -> Result<MetricsRequest, String> {
        let returns = number_array(v, "returns")?;
        let timestamps = timestamp_array(v, "timestamps")?;
        let benchmark = match v.get("benchmark") {
            None | Some(Value::Null) => None,
            Some(_) => Some(number_array(v, "benchmark")?),
        };
        let benchmark_timestamps = match v.get("benchmark_timestamps") {
            None | Some(Value::Null) => None,
            Some(_) => Some(timestamp_array(v, "benchmark_timestamps")?),
        };
        let periods_per_year = v
            .get("periods_per_year")
            .and_then(Value::as_f64)
            .unwrap_or(252.0);
        let rf = v.get("rf").and_then(Value::as_f64).unwrap_or(0.0);
        MetricsRequest::new(
            returns,
            timestamps,
            benchmark,
            benchmark_timestamps,
            periods_per_year,
            rf,
        )
    }
}

fn number_array(v: &Value, field: &str) -> Result<Vec<f64>, String> {
    let arr = v
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request field {field:?} must be an array of numbers"))?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let x = item
            .as_f64()
            .ok_or_else(|| format!("request field {field:?}[{i}] is not a number"))?;
        out.push(x);
    }
    Ok(out)
}

fn timestamp_array(v: &Value, field: &str) -> Result<Vec<Timestamp>, String> {
    let arr = v
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| format!("request field {field:?} must be an array of strings"))?;
    let mut out = Vec::with_capacity(arr.len());
    for (i, item) in arr.iter().enumerate() {
        let s = item
            .as_str()
            .ok_or_else(|| format!("request field {field:?}[{i}] is not a string"))?;
        out.push(Timestamp::parse(s).map_err(|e| format!("request field {field:?}[{i}]: {e}"))?);
    }
    Ok(out)
}
