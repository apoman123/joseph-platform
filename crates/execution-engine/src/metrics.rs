// SPDX-License-Identifier: AGPL-3.0-only
//! Prometheus text metrics (port of `platform/metrics.py`).

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};

use joseph_execution_core::ports::Metrics;

/// Metric key: name and sorted labels.
type Key = (String, Vec<(String, String)>);

/// Counters and gauges, rendered in the Prometheus text format.
#[derive(Debug, Default)]
pub struct MetricsRegistry {
    /// Counters by key.
    counters: Mutex<BTreeMap<Key, f64>>,
    /// Gauges by key.
    gauges: Mutex<BTreeMap<Key, f64>>,
}

/// Builds the key of `name` with `labels`.
fn key(name: &str, labels: &[(&str, &str)]) -> Key {
    let mut sorted: Vec<(String, String)> = labels
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
    sorted.sort();
    (name.to_owned(), sorted)
}

/// Formats `value` like Python's `repr(float)` for whole and simple values.
fn float_text(value: f64) -> String {
    format!("{value:?}")
}

impl MetricsRegistry {
    /// Returns an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets gauge `name` with `labels` to `value`.
    pub fn gauge_with(&self, name: &str, value: f64, labels: &[(&str, &str)]) {
        self.gauges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key(name, labels), value);
    }

    /// Returns the counter or gauge `name` with `labels` (0 when unset).
    pub fn value(&self, name: &str, labels: &[(&str, &str)]) -> f64 {
        let k = key(name, labels);
        if let Some(v) = self
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&k)
        {
            return *v;
        }
        self.gauges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&k)
            .copied()
            .unwrap_or(0.0)
    }

    /// Renders every metric with a `joseph_` prefix; the three SLO series
    /// are always present (0 until set).
    pub fn render(&self) -> String {
        let mut lines: Vec<String> = Vec::new();
        let counters = self
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let gauges = self
            .gauges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        for (kind, store) in [("counter", &counters), ("gauge", &gauges)] {
            let mut names: Vec<&String> = store.keys().map(|(name, _)| name).collect();
            names.dedup();
            for name in names {
                lines.push(format!("# TYPE joseph_{name} {kind}"));
                for ((metric, labels), value) in store.iter() {
                    if metric != name {
                        continue;
                    }
                    let text = labels
                        .iter()
                        .map(|(k, v)| format!("{k}=\"{v}\""))
                        .collect::<Vec<_>>()
                        .join(",");
                    let suffix = if text.is_empty() {
                        String::new()
                    } else {
                        format!("{{{text}}}")
                    };
                    lines.push(format!("joseph_{name}{suffix} {}", float_text(*value)));
                }
            }
        }
        for base in [
            "order_unknown_total",
            "risk_block_total",
            "reconcile_lag_ms",
        ] {
            let prefix = format!("joseph_{base}");
            if !lines.iter().any(|line| line.starts_with(&prefix)) {
                let kind = if base.ends_with("_ms") {
                    "gauge"
                } else {
                    "counter"
                };
                lines.push(format!("# TYPE {prefix} {kind}"));
                lines.push(format!("{prefix} 0"));
            }
        }
        let mut text = lines.join("\n");
        text.push('\n');
        text
    }
}

impl Metrics for MetricsRegistry {
    /// Increments counter `name` with `labels`.
    fn increment(&self, name: &str, labels: &[(&str, &str)]) {
        *self
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(key(name, labels))
            .or_insert(0.0) += 1.0;
    }

    /// Sets gauge `name` to `value`.
    fn gauge(&self, name: &str, value: f64) {
        self.gauge_with(name, value, &[]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the rendered text against the Python format.
    #[test]
    fn renders_like_python() {
        let registry = MetricsRegistry::new();
        registry.increment("orders_total", &[("mode", "PAPER")]);
        registry.increment("orders_total", &[("mode", "PAPER")]);
        registry.gauge("reconcile_lag_ms", 12.0);
        assert_eq!(
            registry.render(),
            "# TYPE joseph_orders_total counter\n\
             joseph_orders_total{mode=\"PAPER\"} 2.0\n\
             # TYPE joseph_reconcile_lag_ms gauge\n\
             joseph_reconcile_lag_ms 12.0\n\
             # TYPE joseph_order_unknown_total counter\n\
             joseph_order_unknown_total 0\n\
             # TYPE joseph_risk_block_total counter\n\
             joseph_risk_block_total 0\n"
        );
        assert!((registry.value("orders_total", &[("mode", "PAPER")]) - 2.0).abs() < f64::EPSILON);
    }
}
