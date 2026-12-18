// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The JSON contract: one request object in, one resolution object out,
//! mirroring the analytics request pattern. The typed API in
//! [`crate::resolver`] stays the primary surface; this layer is a thin
//! wrapper that parses, delegates and re-serializes.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::groups::GroupDef;
use crate::instrument::InstrumentInfo;
use crate::resolver::{Resolution, ResolveInput, resolve};

/// One resolved-group request: the group spec, the live instrument list and
/// the optional runtime data its rule may need.
#[derive(Clone, Debug)]
pub struct GroupRequest {
    /// The group being resolved.
    pub group: GroupDef,
    /// The live instrument list.
    pub instruments: Vec<InstrumentInfo>,
    /// Market caps keyed by instrument id or symbol (top-N groups).
    pub market_caps: Option<BTreeMap<String, f64>>,
    /// Index-constituent ids or symbols (S&P 500 group).
    pub constituents: Option<Vec<String>>,
    /// Runtime top-N parameter; falls back to the preset default.
    pub top_n: Option<usize>,
    /// Unix-millisecond resolution timestamp, stamped through unchanged.
    pub resolved_at_ms: i64,
}

impl GroupRequest {
    /// Parses the request JSON surface:
    ///
    /// ```json
    /// {
    ///   "group": { "id": "crypto-top-n", "name": "...", "rule": { ... } },
    ///   "instruments": [ { "id": "...", "venue": "...", "symbol": "...",
    ///                      "asset_class": "CRYPTO", "market_type": "spot" } ],
    ///   "market_caps": { "binance:spot:BTCUSDT": 100.0 } | null,
    ///   "constituents": ["nasdaq:stock:AAPL"] | null,
    ///   "top_n": 10 | null,
    ///   "resolved_at_ms": 1766000000000
    /// }
    /// ```
    ///
    /// ``market_caps``, ``constituents`` and ``top_n`` may be omitted or
    /// `null`; ``resolved_at_ms`` is required so every resolution is
    /// labelled deterministically.
    pub fn from_json(json: &str) -> Result<Self, String> {
        let v: Value =
            serde_json::from_str(json).map_err(|e| format!("request is not valid JSON: {e}"))?;
        Self::from_value(&v)
    }

    /// Builds a request from an already-parsed JSON value (same shape as
    /// [`GroupRequest::from_json`]).
    pub fn from_value(v: &Value) -> Result<Self, String> {
        let group = v.get("group").ok_or("request field 'group' is required")?;
        let group = GroupDef::from_value(group)?;
        let instruments_arr = v
            .get("instruments")
            .and_then(Value::as_array)
            .ok_or("request field 'instruments' must be an array")?;
        let mut instruments = Vec::with_capacity(instruments_arr.len());
        for (i, item) in instruments_arr.iter().enumerate() {
            instruments.push(
                InstrumentInfo::from_value(item)
                    .map_err(|e| format!("request field 'instruments'[{i}']: {e}"))?,
            );
        }
        let market_caps = match v.get("market_caps") {
            None | Some(Value::Null) => None,
            Some(map) => {
                let map = map
                    .as_object()
                    .ok_or("request field 'market_caps' must be an object")?;
                let mut parsed = BTreeMap::new();
                for (key, val) in map {
                    let cap = val.as_f64().ok_or_else(|| {
                        format!("request field 'market_caps'[{key:?}] must be a number")
                    })?;
                    parsed.insert(key.clone(), cap);
                }
                Some(parsed)
            }
        };
        let constituents = match v.get("constituents") {
            None | Some(Value::Null) => None,
            Some(arr) => {
                let arr = arr
                    .as_array()
                    .ok_or("request field 'constituents' must be an array")?;
                let mut parsed = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    let s = item.as_str().ok_or_else(|| {
                        format!("request field 'constituents'[{i}] must be a string")
                    })?;
                    parsed.push(s.to_string());
                }
                Some(parsed)
            }
        };
        let top_n = match v.get("top_n") {
            None | Some(Value::Null) => None,
            Some(n) => {
                let n = n
                    .as_u64()
                    .ok_or("request field 'top_n' must be a non-negative integer")?;
                Some(n as usize)
            }
        };
        let resolved_at_ms = require_strless_i64(v, "resolved_at_ms")?;
        Ok(Self {
            group,
            instruments,
            market_caps,
            constituents,
            top_n,
            resolved_at_ms,
        })
    }

    /// Adapts the parsed request to the resolver's typed input.
    pub fn to_resolve_input(&self) -> ResolveInput {
        ResolveInput {
            group: self.group.clone(),
            instruments: self.instruments.clone(),
            market_caps: self.market_caps.clone(),
            constituents: self.constituents.clone(),
            top_n: self.top_n,
            resolved_at_ms: self.resolved_at_ms,
        }
    }
}

/// Resolves a group request end to end and returns the typed resolution.
pub fn resolve_group(request: &GroupRequest) -> Result<Resolution, String> {
    resolve(&request.to_resolve_input())
}

/// Parses one request JSON string, resolves it and serializes the result.
/// ``Err(String)`` on any malformed input or missing runtime data.
pub fn resolve_group_from_json(json: &str) -> Result<String, String> {
    let request = GroupRequest::from_json(json)?;
    let resolution = resolve_group(&request)?;
    serde_json::to_string(&resolution.to_json()).map_err(|e| format!("serialization failed: {e}"))
}

/// Reads a required integer field; ``Err`` names the field.
fn require_strless_i64(v: &Value, field: &str) -> Result<i64, String> {
    v.get(field)
        .and_then(Value::as_i64)
        .ok_or_else(|| format!("request field {field:?} must be an integer"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn request_json() -> Value {
        json!({
            "group": {
                "id": "crypto-top-n",
                "name": "Crypto top N",
                "description": "test",
                "rule": { "kind": "top_n_by_market_cap", "default_n": 50 }
            },
            "instruments": [
                { "id": "binance:spot:BTCUSDT", "venue": "binance", "symbol": "BTCUSDT",
                  "asset_class": "CRYPTO", "market_type": "spot" },
                { "id": "okx:spot:ETHUSDT", "venue": "okx", "symbol": "ETHUSDT",
                  "asset_class": "CRYPTO", "market_type": "spot" }
            ],
            "market_caps": { "binance:spot:BTCUSDT": 100.0, "okx:spot:ETHUSDT": 50.0 },
            "top_n": 1,
            "resolved_at_ms": 1766000000000_i64
        })
    }

    #[test]
    fn parses_resolves_and_serializes_the_full_round_trip() {
        let out = resolve_group_from_json(&request_json().to_string()).unwrap();
        let parsed: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(parsed["group_id"], json!("crypto-top-n"));
        assert_eq!(parsed["members"], json!(["binance:spot:BTCUSDT"]));
        assert_eq!(parsed["resolved_at_ms"], json!(1766000000000_i64));
        assert_eq!(
            parsed["rule"],
            json!({ "kind": "top_n_by_market_cap", "effective_n": 1 })
        );
    }

    #[test]
    fn omittable_fields_default_to_none() {
        let v = json!({
            "group": { "id": "perps", "name": "Perps", "rule": { "kind": "asset_class_filter", "market_types": ["perp"] } },
            "instruments": [],
            "resolved_at_ms": 1_i64
        });
        let req = GroupRequest::from_value(&v).unwrap();
        assert!(req.market_caps.is_none());
        assert!(req.constituents.is_none());
        assert!(req.top_n.is_none());
    }

    #[test]
    fn malformed_requests_fail_with_field_names() {
        let bad = json!({ "instruments": [], "resolved_at_ms": 1_i64 });
        assert!(
            GroupRequest::from_value(&bad)
                .unwrap_err()
                .contains("group")
        );
        let not_json = "{not json";
        assert!(
            GroupRequest::from_json(not_json)
                .unwrap_err()
                .contains("not valid JSON")
        );
        let mut v = request_json();
        v["instruments"][0]["asset_class"] = json!("STOCK");
        let err = GroupRequest::from_value(&v).unwrap_err();
        assert!(err.contains("asset_class"), "{err}");
        v = request_json();
        v.as_object_mut().unwrap().remove("resolved_at_ms");
        assert!(
            GroupRequest::from_value(&v)
                .unwrap_err()
                .contains("resolved_at_ms")
        );
    }

    #[test]
    fn missing_runtime_data_surfaces_from_the_json_layer() {
        let mut v = request_json();
        v.as_object_mut().unwrap().remove("market_caps");
        let err = GroupRequest::from_value(&v)
            .and_then(|r| resolve_group(&r))
            .unwrap_err();
        assert!(err.contains("market-cap map"), "{err}");
    }
}
