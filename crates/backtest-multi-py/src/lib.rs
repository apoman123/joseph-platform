// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python bindings for `joseph-backtest-multi`: the cross-instrument
//! aggregate-report contract as JSON text, for the Python Market service.
//!
//! The `joseph_backtest_multi_py` extension module exposes the aggregate
//! contract: `multi_bundle(request)` takes the multi-run request JSON
//! (window bounds, annualisation factor, risk-free rate, account currency
//! and one entry per instrument — equity curve plus trades) and returns the
//! frozen aggregate-bundle JSON. Requests and replies are JSON text so the
//! binding stays thin and the Python side gets exactly the bytes the Rust
//! Market service would produce.
//!
//! The functions in this module are plain Rust and are tested without Python.
//! The PyO3 glue is behind the `python` feature, which maturin enables
//! together with `extension-module`, so `cargo test --workspace` needs
//! neither an interpreter nor libpython (crates/pine-py pattern).

/// Computes the aggregate report bundle for a request JSON; see
/// [`joseph_backtest_multi::bundle::multi_bundle_json`].
pub fn multi_bundle(request: &str) -> String {
    joseph_backtest_multi::bundle::multi_bundle_json(request)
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
    fn multi_bundle_round_trips_a_request() {
        let out = multi_bundle(
            "{\"from_ms\": 1704067200000, \"to_ms\": 1704240000000, \"periods_per_year\": 252, \"rf\": 0.0, \"account_currency\": \"USD\", \"instruments\": [{\"instrument_id\": \"binance:spot:BTCUSDT\", \"venue\": \"binance\", \"asset_class\": \"CRYPTO\", \"market_type\": \"spot\", \"initial_equity\": 10000.0, \"equity_curve\": [[1704067200000, 10000.0], [1704153600000, 10250.0]], \"trades\": []}, {\"instrument_id\": \"binance:spot:ETHUSDT\", \"venue\": \"binance\", \"asset_class\": \"CRYPTO\", \"market_type\": \"spot\", \"initial_equity\": 10000.0, \"equity_curve\": [[1704067200000, 10000.0], [1704153600000, 9750.0]], \"trades\": []}]}",
        );
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v.get("error").is_none(), "{out}");
        assert!(v["headline"].is_object(), "{out}");
        assert_eq!(v["per_symbol"].as_array().map(Vec::len), Some(2));
    }

    #[test]
    fn malformed_request_returns_error_object() {
        let out = multi_bundle("{oops");
        assert!(out.contains("error"), "{out}");
    }
}
