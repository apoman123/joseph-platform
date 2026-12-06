// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Prometheus text metrics of the Market service: a port of the Python
//! `platform/metrics.py` registry with the same metric names, help texts,
//! sorting and formatting, served at `GET /metrics`.

use axum::{
    extract::{MatchedPath, Request, State},
    http::header,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Sorted `(name, value)` label pairs.
type Labels = Vec<(String, String)>;

/// Histogram bounds of the Python registry, ascending.
const DEFAULT_BUCKETS: [f64; 11] = [
    0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0,
];

/// HTTP request counter, labeled by route template and status.
pub const HTTP_REQUESTS: &str = "joseph_http_requests_total";
/// Strategy evaluation lag histogram.
pub const STRATEGY_EVAL_LAG: &str = "joseph_strategy_eval_lag_seconds";

/// Values of one metric.
enum Series {
    /// Counter or gauge values by label set.
    Scalar(BTreeMap<Labels, f64>),
    /// Histogram bucket counts (one more than the bounds) and sums.
    Histogram(BTreeMap<Labels, (Vec<u64>, f64)>),
}

/// One registered metric.
struct Metric {
    /// Prometheus type: `counter`, `gauge` or `histogram`.
    kind: &'static str,
    /// `# HELP` text.
    help: &'static str,
    /// Samples.
    series: Series,
}

/// Counters, gauges and histograms rendered in the Prometheus text format.
#[derive(Default)]
pub struct MetricsRegistry {
    /// Metrics by name.
    metrics: Mutex<BTreeMap<&'static str, Metric>>,
}

/// Sorts `labels` into a key.
fn key(labels: &[(&str, &str)]) -> Labels {
    let mut sorted: Labels = labels
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    sorted.sort();
    sorted
}

/// Formats `labels` plus `extra` as `{a="1",b="2"}`, or nothing: a
/// backslash is doubled and a double quote dropped, as in Python.
fn format_labels(labels: &Labels, extra: Option<(&str, &str)>) -> String {
    let pairs: Vec<String> = labels
        .iter()
        .map(|(name, value)| (name.as_str(), value.as_str()))
        .chain(extra)
        .map(|(name, value)| {
            format!(
                "{name}=\"{}\"",
                value.replace('\\', "\\\\").replace('"', "")
            )
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", pairs.join(","))
    }
}

/// Formats `value` like Python's `repr(float)` for the values metrics hold.
fn float_text(value: f64) -> String {
    format!("{value:?}")
}

impl MetricsRegistry {
    /// Returns the registry with the Python service's standard metrics.
    pub fn standard() -> Self {
        let registry = Self::default();
        registry.register("joseph_feed_gap_total", "counter", "Detected candle gaps.");
        registry.register(
            "joseph_ws_reconnect_total",
            "counter",
            "WebSocket reconnects.",
        );
        registry.register(
            "joseph_venue_errors_total",
            "counter",
            "Venue request failures.",
        );
        registry.register("joseph_feed_lag_ms", "gauge", "Last message age per feed.");
        registry.register(
            STRATEGY_EVAL_LAG,
            "histogram",
            "Delay from bar close to strategy evaluation.",
        );
        registry.register(HTTP_REQUESTS, "counter", "HTTP requests served.");
        registry.register(
            "joseph_feed_reconnects",
            "gauge",
            "Reconnects of the venue's worst feed.",
        );
        registry.register(
            "joseph_candle_revisions_total",
            "counter",
            "Final candles revised by the venue.",
        );
        registry
    }

    /// Registers `name` as a `kind` metric with `help`, keeping an existing one.
    fn register(&self, name: &'static str, kind: &'static str, help: &'static str) {
        let series = if kind == "histogram" {
            Series::Histogram(BTreeMap::new())
        } else {
            Series::Scalar(BTreeMap::new())
        };
        self.lock()
            .entry(name)
            .or_insert(Metric { kind, help, series });
    }

    /// Locks the metrics.
    fn lock(&self) -> std::sync::MutexGuard<'_, BTreeMap<&'static str, Metric>> {
        self.metrics.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Adds `amount` to counter `name` with `labels`.
    pub fn inc(&self, name: &'static str, amount: f64, labels: &[(&str, &str)]) {
        if let Some(Metric {
            series: Series::Scalar(values),
            ..
        }) = self.lock().get_mut(name)
        {
            *values.entry(key(labels)).or_default() += amount;
        }
    }

    /// Sets gauge `name` with `labels` to `value`.
    pub fn set(&self, name: &'static str, value: f64, labels: &[(&str, &str)]) {
        if let Some(Metric {
            series: Series::Scalar(values),
            ..
        }) = self.lock().get_mut(name)
        {
            values.insert(key(labels), value);
        }
    }

    /// Records `value` in histogram `name` with `labels`.
    pub fn observe(&self, name: &'static str, value: f64, labels: &[(&str, &str)]) {
        if let Some(Metric {
            series: Series::Histogram(values),
            ..
        }) = self.lock().get_mut(name)
        {
            let (counts, sum) = values
                .entry(key(labels))
                .or_insert_with(|| (vec![0; DEFAULT_BUCKETS.len() + 1], 0.0));
            // A value equal to a bound falls in that bound's bucket.
            let slot = DEFAULT_BUCKETS.partition_point(|bound| *bound < value);
            counts[slot] += 1;
            *sum += value;
        }
    }

    /// Returns the value of counter or gauge `name` with `labels` (0 unset).
    pub fn value(&self, name: &str, labels: &[(&str, &str)]) -> f64 {
        match self.lock().get(name) {
            Some(Metric {
                series: Series::Scalar(values),
                ..
            }) => values.get(&key(labels)).copied().unwrap_or(0.0),
            _ => 0.0,
        }
    }

    /// Renders every metric by name, ending with a newline.
    pub fn render(&self) -> String {
        let mut lines = Vec::new();
        for (name, metric) in self.lock().iter() {
            lines.push(format!("# HELP {name} {}", metric.help));
            lines.push(format!("# TYPE {name} {}", metric.kind));
            match &metric.series {
                Series::Scalar(values) => {
                    for (labels, value) in values {
                        lines.push(format!(
                            "{name}{} {}",
                            format_labels(labels, None),
                            float_text(*value)
                        ));
                    }
                }
                Series::Histogram(values) => {
                    for (labels, (counts, sum)) in values {
                        let mut running = 0;
                        for (bound, count) in DEFAULT_BUCKETS.iter().zip(counts) {
                            running += count;
                            let le = float_text(*bound);
                            lines.push(format!(
                                "{name}_bucket{} {running}",
                                format_labels(labels, Some(("le", &le)))
                            ));
                        }
                        running += counts.last().copied().unwrap_or(0);
                        lines.push(format!(
                            "{name}_bucket{} {running}",
                            format_labels(labels, Some(("le", "+Inf")))
                        ));
                        lines.push(format!(
                            "{name}_sum{} {}",
                            format_labels(labels, None),
                            float_text(*sum)
                        ));
                        lines.push(format!(
                            "{name}_count{} {running}",
                            format_labels(labels, None)
                        ));
                    }
                }
            }
        }
        lines.join("\n") + "\n"
    }
}

/// Serves `GET /metrics` (public) as Prometheus text.
pub async fn endpoint(State(metrics): State<Arc<MetricsRegistry>>) -> Response {
    (
        [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
        metrics.render(),
    )
        .into_response()
}

/// Counts each request by route template (`unmatched` for unknown paths)
/// and response status, as the Python middleware does.
pub async fn count_requests(
    State(metrics): State<Arc<MetricsRegistry>>,
    request: Request,
    next: Next,
) -> Response {
    let path = request
        .extensions()
        .get::<MatchedPath>()
        .map_or_else(|| "unmatched".to_owned(), |path| path.as_str().to_owned());
    let response = next.run(request).await;
    let status = response.status().as_u16().to_string();
    metrics.inc(HTTP_REQUESTS, 1.0, &[("path", &path), ("status", &status)]);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders like the Python registry: sorted names, help and type
    /// lines, float values and cumulative buckets.
    #[test]
    fn renders_like_python() {
        let metrics = MetricsRegistry::standard();
        metrics.inc(
            HTTP_REQUESTS,
            1.0,
            &[("status", "200"), ("path", "/health")],
        );
        metrics.inc(
            HTTP_REQUESTS,
            1.0,
            &[("path", "/health"), ("status", "200")],
        );
        metrics.observe(STRATEGY_EVAL_LAG, 0.01, &[]);
        let text = metrics.render();
        assert!(text.starts_with(
            "# HELP joseph_candle_revisions_total Final candles revised by the venue.\n"
        ));
        assert!(text.contains("joseph_http_requests_total{path=\"/health\",status=\"200\"} 2.0\n"));
        assert!(text.contains("joseph_strategy_eval_lag_seconds_bucket{le=\"0.005\"} 0\n"));
        assert!(text.contains("joseph_strategy_eval_lag_seconds_bucket{le=\"0.01\"} 1\n"));
        assert!(text.contains("joseph_strategy_eval_lag_seconds_bucket{le=\"+Inf\"} 1\n"));
        assert!(text.contains("joseph_strategy_eval_lag_seconds_count 1\n"));
        assert_eq!(
            metrics.value(HTTP_REQUESTS, &[("path", "/health"), ("status", "200")]),
            2.0
        );
    }
}
