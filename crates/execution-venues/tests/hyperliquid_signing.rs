// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays the Hyperliquid signing vectors recorded from `hyperliquid.py`
//! (`msgpack` and `eth-account`, under `vectors` in
//! `hyperliquid-goldens.json`): key parsing and addresses, msgpack bytes,
//! action hashes, EIP-712 digests, RFC 6979 signatures, the price rule and
//! the error mapping must match byte for byte. Every key is fake.

mod support;

use joseph_execution_venues::hyperliquid::map_error;
use joseph_execution_venues::hyperliquid_signing::{
    AgentKey, L1Signature, action_hash, msgpack, price_wire, typed_data_digest, valid_price,
};
use joseph_execution_venues::pyjson::Json;
use joseph_execution_venues::wire;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;

/// Returns the recorded vectors.
fn vectors() -> Value {
    support::fixture("hyperliquid-goldens.json")["vectors"].clone()
}

/// Rebuilds an action from its tagged form (`obj` pairs keep the key
/// order, `arr` lists, `rep` runs of one character).
fn untag(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => Json::Int(n.as_i64().expect("integers fit i64")),
        Value::String(s) => Json::str(s.clone()),
        Value::Object(map) => {
            if let Some(pairs) = map.get("obj") {
                Json::Obj(
                    pairs
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|p| (p[0].as_str().unwrap().to_owned(), untag(&p[1])))
                        .collect(),
                )
            } else if let Some(items) = map.get("arr") {
                Json::Arr(items.as_array().unwrap().iter().map(untag).collect())
            } else {
                let run = &map["rep"];
                let count = usize::try_from(run[1].as_u64().unwrap()).unwrap();
                Json::str(run[0].as_str().unwrap().repeat(count))
            }
        }
        Value::Array(_) => panic!("untagged list"),
    }
}

/// Reads a recorded `{"r", "s", "v"}` signature.
fn signature(value: &Value) -> L1Signature {
    L1Signature {
        r: value["r"].as_str().unwrap().to_owned(),
        s: value["s"].as_str().unwrap().to_owned(),
        v: u8::try_from(value["v"].as_u64().unwrap()).unwrap(),
    }
}

/// Returns the fake signing keys of the vectors, in recorded order (two
/// repeated-byte keys and the official SDK's published test key).
fn keys() -> Vec<AgentKey> {
    let sdk = format!("0x{}0123", "0123456789".repeat(6));
    [
        format!("0x{}", "11".repeat(32)),
        sdk,
        format!("0x{}", "22".repeat(32)),
    ]
    .iter()
    .map(|k| AgentKey::parse(k).unwrap())
    .collect()
}

/// Keys parse (or fail) and derive addresses like `eth-account`.
#[test]
fn keys_and_addresses_match_eth_account() {
    let vectors = vectors();
    let rows = vectors["keys"].as_array().unwrap();
    assert!(rows.len() >= 10);
    for row in rows {
        let text = row["key"].as_str().unwrap();
        let address = AgentKey::parse(text).ok().map(|k| k.address());
        assert_eq!(
            address.as_deref(),
            row["address"].as_str(),
            "key of {} characters",
            text.len()
        );
    }
}

/// Msgpack bytes, action hashes, EIP-712 digests and signatures match
/// for every action, vault, nonce, expiry, environment and key.
#[test]
fn actions_sign_like_python() {
    let vectors = vectors();
    let keys = keys();
    let mut signatures = 0;
    for row in vectors["actions"].as_array().unwrap() {
        let action = untag(&row["action"]);
        let packed = msgpack(&action);
        assert_eq!(
            u64::try_from(packed.len()).unwrap(),
            row["msgpack_len"].as_u64().unwrap()
        );
        if let Some(hex) = row["msgpack"].as_str() {
            assert_eq!(data_encoding::HEXLOWER.encode(&packed), hex);
        }
        let vault = row["vault"].as_str();
        let nonce = row["nonce"].as_u64().unwrap();
        let expires = row["expires_after"].as_u64();
        let hash = action_hash(&action, vault, nonce, expires);
        assert_eq!(
            data_encoding::HEXLOWER.encode(&hash),
            row["hash"].as_str().unwrap()
        );
        for (net, mainnet) in [("mainnet", true), ("testnet", false)] {
            assert_eq!(
                data_encoding::HEXLOWER.encode(&typed_data_digest(&hash, mainnet)),
                row[net]["digest"].as_str().unwrap()
            );
            let expected = row[net]["signatures"].as_array().unwrap();
            assert_eq!(expected.len(), keys.len());
            for (key, want) in keys.iter().zip(expected) {
                assert_eq!(
                    key.sign_l1_action(&action, vault, nonce, expires, mainnet),
                    signature(want)
                );
                signatures += 1;
            }
        }
    }
    assert!(signatures >= 36, "{signatures}");
}

/// A sweep of 512 nonces (both environments) reproduces every signature,
/// including `r`/`s` values whose hex has leading zeros dropped.
#[test]
fn signature_sweep_matches() {
    let vectors = vectors();
    let action = untag(&vectors["sweep"]["action"]);
    let key = &keys()[0];
    let expected = vectors["sweep"]["signatures"].as_array().unwrap();
    assert_eq!(expected.len(), 512);
    let mut short = 0;
    for (nonce, want) in expected.iter().enumerate() {
        let nonce = u64::try_from(nonce).unwrap();
        let got = key.sign_l1_action(&action, None, nonce, None, nonce % 2 == 0);
        if got.r.len() < 66 || got.s.len() < 66 {
            short += 1;
        }
        assert_eq!(got, signature(want), "nonce {nonce}");
    }
    assert!(short > 0, "the sweep covers hex without leading zeros");
}

/// The price rule rounds and validates like Python's `decimal`.
#[test]
fn price_rule_matches_python() {
    let vectors = vectors();
    for row in vectors["prices"].as_array().unwrap() {
        let price: Decimal = row["price"].as_str().unwrap().parse().unwrap();
        let sz = row["sz_decimals"].as_i64().unwrap();
        for (key, strategy) in [
            ("up", RoundingStrategy::AwayFromZero),
            ("down", RoundingStrategy::ToZero),
            ("even", RoundingStrategy::MidpointNearestEven),
        ] {
            assert_eq!(
                wire::text(price_wire(price, sz, strategy)),
                row[key].as_str().unwrap(),
                "{price} {sz} {key}"
            );
        }
        assert_eq!(
            valid_price(price, sz),
            row["valid"].as_bool().unwrap(),
            "{price} {sz}"
        );
    }
}

/// Venue error strings map to Python's classes, codes and messages.
#[test]
fn errors_map_like_python() {
    let vectors = vectors();
    for row in vectors["errors"].as_array().unwrap() {
        let err = map_error(row["text"].as_str().unwrap());
        assert_eq!(err.class_name(), row["class"].as_str().unwrap());
        assert_eq!(err.code.as_str(), row["code"].as_str().unwrap());
        assert_eq!(err.message, row["message"].as_str().unwrap());
    }
}
