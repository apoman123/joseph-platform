// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Python bindings for `joseph-instrument-groups`: the group-resolution
//! contract as JSON text, for the Python Market service.
//!
//! The `joseph_instrument_groups_py` extension module exposes the resolver
//! contract: `resolve_group(request)` takes one group request JSON (group
//! definition, live instrument list, optional runtime data and the
//! caller-supplied resolution timestamp) and returns the resolution JSON
//! (group id, member ids, the stamped timestamp and the rule snapshot).
//! Requests and replies are JSON text so the binding stays thin and the
//! Python side gets exactly the bytes the Rust Market service would produce.
//!
//! The functions in this module are plain Rust and are tested without Python.
//! The PyO3 glue is behind the `python` feature, which maturin enables
//! together with `extension-module`, so `cargo test --workspace` needs
//! neither an interpreter nor libpython (crates/pine-py pattern).

/// Resolves one group request JSON; see
/// [`joseph_instrument_groups::request::resolve_group_from_json`]. Malformed
/// requests and missing runtime data are answered as `{"error": "…"}`, the
/// error contract the analytics binding pins.
pub fn resolve_group(request: &str) -> String {
    joseph_instrument_groups::request::resolve_group_from_json(request)
        .unwrap_or_else(|e| serde_json::json!({"error": e}).to_string())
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
    use serde_json::json;

    #[test]
    fn version_is_nonempty() {
        assert!(!version().is_empty());
    }

    #[test]
    fn resolve_group_round_trips_a_request() {
        let out = resolve_group(
            "{\"group\": {\"id\": \"crypto-majors\", \"name\": \"Crypto majors\", \"rule\": {\"kind\": \"static_ids\", \"ids\": [\"binance:spot:BTCUSDT\", \"binance:spot:ETHUSDT\"]}}, \"instruments\": [{\"id\": \"binance:spot:BTCUSDT\", \"venue\": \"binance\", \"symbol\": \"BTCUSDT\", \"asset_class\": \"CRYPTO\", \"market_type\": \"spot\"}, {\"id\": \"binance:spot:ETHUSDT\", \"venue\": \"binance\", \"symbol\": \"ETHUSDT\", \"asset_class\": \"CRYPTO\", \"market_type\": \"spot\"}], \"resolved_at_ms\": 1766000000000}",
        );
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["group_id"], json!("crypto-majors"));
        assert_eq!(
            v["members"],
            json!(["binance:spot:BTCUSDT", "binance:spot:ETHUSDT"])
        );
        assert_eq!(v["resolved_at_ms"], json!(1766000000000_i64));
    }

    #[test]
    fn malformed_request_returns_error_object() {
        let out = resolve_group("{oops");
        assert!(out.contains("error"), "{out}");
    }
}
