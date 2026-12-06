// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Cross-language unit vectors of the signing and wire helpers, recorded
//! from the Python package by `tools/execution_venue_goldens.py`.

mod support;

use joseph_execution_venues::{bitget, signing, wire};
use serde_json::Value;

/// Returns the `(name, value)` pairs of a vector's `params`.
fn params(vector: &Value) -> Vec<(String, String)> {
    vector["params"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|pair| {
            (
                pair[0].as_str().unwrap_or_default().to_owned(),
                pair[1].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect()
}

/// HMAC digests (hex and Base64) and Bitget signatures match Python.
#[test]
fn signatures_match_python() {
    let vectors = support::fixture("venue-vectors.json");
    for v in vectors["hmac"].as_array().unwrap() {
        let (secret, payload) = (
            v["secret"].as_str().unwrap(),
            v["payload"].as_str().unwrap(),
        );
        assert_eq!(
            signing::hmac_sha256_hex(secret, payload),
            v["hex"],
            "{payload}"
        );
        assert_eq!(
            signing::hmac_sha256_b64(secret, payload),
            v["b64"],
            "{payload}"
        );
    }
    let secret = vectors["hmac"][0]["secret"].as_str().unwrap();
    for v in vectors["bitget_sign"].as_array().unwrap() {
        let field = |k: &str| v[k].as_str().unwrap();
        assert_eq!(
            bitget::sign(
                secret,
                field("timestamp"),
                field("method"),
                field("path"),
                field("body")
            ),
            v["sign"]
        );
    }
}

/// Encoded and plain queries (and their refusals) match Python.
#[test]
fn queries_match_python() {
    let vectors = support::fixture("venue-vectors.json");
    for v in vectors["encode_query"].as_array().unwrap() {
        assert_eq!(signing::encode_query(&params(v)), v["query"]);
    }
    for v in vectors["plain_query"].as_array().unwrap() {
        match signing::plain_query("mexc", &params(v)) {
            Ok(query) => assert_eq!(query, v["query"]),
            Err(err) => assert_eq!(support::error_json(&err), v["error"]),
        }
    }
}

/// Client id codecs, Lighter indexes and wire decimals match Python.
#[test]
fn wire_codecs_match_python() {
    let vectors = support::fixture("venue-vectors.json");
    for v in vectors["ids"].as_array().unwrap() {
        let cid = v["client_order_id"].as_str().unwrap();
        assert_eq!(wire::cloid_of(cid), v["cloid"], "{cid}");
        assert_eq!(
            wire::client_id_of_cloid(&wire::cloid_of(cid)).map_or(Value::Null, Value::from),
            v["from_cloid"],
            "{cid}"
        );
        assert_eq!(wire::compact_id_of(cid), v["compact"], "{cid}");
        assert_eq!(
            wire::client_id_of_compact(&wire::compact_id_of(cid)).map_or(Value::Null, Value::from),
            v["from_compact"],
            "{cid}"
        );
        assert_eq!(Value::from(wire::index_of(cid, 48)), v["index48"], "{cid}");
    }
    for v in vectors["decimals"].as_array().unwrap() {
        let parsed = wire::dec(Some(&v["text"])).unwrap();
        assert_eq!(wire::text(parsed), v["wire"]);
    }
}
