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
//! `presets()` returns the crate's preset group definitions as one JSON
//! array, so the Python side never duplicates the preset metadata.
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

/// Returns every preset group definition as one JSON array of
/// `{id, name, description, rule}` objects, in the crate's declaration
/// order. Serializing built JSON values cannot fail, so this reply is
/// always the array itself.
pub fn presets() -> String {
    let defs: Vec<serde_json::Value> = joseph_instrument_groups::groups::presets()
        .iter()
        .map(|preset| preset.to_json())
        .collect();
    serde_json::Value::Array(defs).to_string()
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

    #[test]
    fn presets_lists_every_definition_once() {
        let out = presets();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let arr = v.as_array().expect("presets are a JSON array");
        assert_eq!(arr.len(), 7);
        let mut ids: Vec<String> = arr
            .iter()
            .map(|preset| {
                assert!(preset["name"].as_str().is_some());
                assert!(preset["description"].is_string());
                assert!(preset["rule"]["kind"].as_str().is_some());
                preset["id"].as_str().expect("preset id").to_string()
            })
            .collect();
        ids.sort();
        let mut unique = ids.clone();
        unique.dedup();
        assert_eq!(unique.len(), ids.len(), "preset ids are unique");
        assert_eq!(
            ids,
            vec![
                "crypto-majors",
                "crypto-top-n",
                "perps",
                "sp500",
                "treasury-rates",
                "tw-equities",
                "us-equities",
            ]
        );
    }

    #[test]
    fn presets_carry_the_rule_parameters() {
        let out = presets();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let arr = v.as_array().unwrap();
        let top = arr
            .iter()
            .find(|preset| preset["id"] == json!("crypto-top-n"))
            .expect("crypto-top-n preset");
        assert_eq!(top["rule"]["kind"], json!("top_n_by_market_cap"));
        assert_eq!(top["rule"]["default_n"], json!(50));
        let majors = arr
            .iter()
            .find(|preset| preset["id"] == json!("crypto-majors"))
            .expect("crypto-majors preset");
        assert_eq!(majors["rule"]["kind"], json!("static_ids"));
        assert_eq!(
            majors["rule"]["ids"],
            json!([
                "binance:spot:BTCUSDT",
                "binance:spot:ETHUSDT",
                "binance:spot:SOLUSDT"
            ])
        );
    }
}
