// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python bindings for `joseph-backtest-analytics` (skeleton; the service
//! wiring lands with Phase Q3/Q6).
//!
//! The `joseph_backtest_analytics` extension module exposes the metrics-bundle
//! contract as JSON text: `metrics_bundle(request)` takes the request JSON
//! (returns, timestamps, optional benchmark, periods_per_year, rf, optional
//! meta passthrough) and returns the frozen metrics-contract JSON. Requests
//! and replies are JSON text so the binding stays thin and the Python side
//! gets exactly the bytes the Rust Market service would produce.
//!
//! The functions in this module are plain Rust and are tested without Python.
//! The PyO3 glue is behind the `python` feature, which maturin enables
//! together with `extension-module`, so `cargo test --workspace` needs
//! neither an interpreter nor libpython (crates/pine-py pattern).

/// Computes the metrics bundle for a request JSON; see
/// [`joseph_backtest_analytics::bundle::metrics_bundle_json`].
pub fn metrics_bundle(request: &str) -> String {
    joseph_backtest_analytics::bundle::metrics_bundle_json(request)
}

/// Returns the crate version string.
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[cfg(feature = "python")]
mod python;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_nonempty() {
        assert!(!version().is_empty());
    }

    #[test]
    fn metrics_bundle_round_trips_a_request() {
        let out = metrics_bundle(
            "{\"returns\": [0.01, -0.02, 0.03], \"timestamps\": [\"2024-01-01\", \"2024-01-02\", \"2024-01-03\"], \"periods_per_year\": 252}",
        );
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["schema_version"], 1);
        assert!(v["metrics"]["sharpe"]["value"].as_f64().is_some());
    }

    #[test]
    fn malformed_request_returns_error_object() {
        let out = metrics_bundle("{oops");
        assert!(out.contains("error"), "{out}");
    }
}
