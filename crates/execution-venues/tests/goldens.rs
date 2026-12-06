// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays the Python adapters' request goldens
//! (`tools/execution_venue_goldens.py`) against the Rust adapters and a
//! local mock venue: every request (method, path, signed query, headers,
//! body), every WebSocket frame sent and every port outcome must match
//! byte for byte.

mod support;

use std::sync::Arc;

use joseph_execution_venues::binance::Binance;
use joseph_execution_venues::bitget::Bitget;
use joseph_execution_venues::hyperliquid::Hyperliquid;
use joseph_execution_venues::lighter::Lighter;
use joseph_execution_venues::lighter_crypto::{self, Fp5};
use joseph_execution_venues::lighter_signer::{
    self, ApiKey, CreateOrder, ModifyOrder, ORDER_EXPIRY_MS, TX_EXPIRY_MS, Tx, TxBody,
};
use joseph_execution_venues::live::{LiveVenueAdapter, StreamingAdapter};
use joseph_execution_venues::mexc::Mexc;
use serde_json::Value;

/// Binance requests, signatures, mappings and stream events match Python.
#[test]
fn binance_matches_python() {
    let cases = support::replay(
        "binance",
        &["rest_url", "testnet_rest_url", "sapi_url"],
        |deps| Arc::new(LiveVenueAdapter::new(Binance::new(deps))) as Arc<dyn StreamingAdapter>,
    );
    assert!(cases >= 30, "only {cases} binance cases");
}

/// Bitget requests, signatures, mappings and stream events match Python.
#[test]
fn bitget_matches_python() {
    support::replay("bitget", &["rest_url"], |deps| {
        Arc::new(LiveVenueAdapter::new(Bitget::new(deps))) as Arc<dyn StreamingAdapter>
    });
}

/// Hyperliquid requests (agent-signed EIP-712 actions, nonces, expiries),
/// mappings and stream events match Python. The stream keeps Python's
/// default URLs while REST goes to the mock venue.
#[test]
fn hyperliquid_matches_python() {
    let cases = support::replay(
        "hyperliquid",
        &["rest_url", "testnet_rest_url"],
        |mut deps| {
            deps.urls.insert(
                "ws_url".to_owned(),
                "wss://api.hyperliquid.xyz/ws".to_owned(),
            );
            deps.urls.insert(
                "testnet_ws_url".to_owned(),
                "wss://api.hyperliquid-testnet.xyz/ws".to_owned(),
            );
            Arc::new(LiveVenueAdapter::new(Hyperliquid::new(deps))) as Arc<dyn StreamingAdapter>
        },
    );
    assert!(cases >= 25, "only {cases} hyperliquid cases");
}

/// MEXC requests, signatures, mappings and stream events match Python.
#[test]
fn mexc_matches_python() {
    support::replay("mexc", &["rest_url"], |deps| {
        Arc::new(LiveVenueAdapter::new(Mexc::new(deps))) as Arc<dyn StreamingAdapter>
    });
}

/// Lighter requests, transactions, auth tokens, mappings and stream events
/// match Python (signed with the SDK's native signer). Schnorr signatures
/// are randomized and the native signer stamps `ExpiredAt` from its own
/// clock, so both sides' signatures are verified and replaced by a marker
/// and the time fields are checked and masked; everything else must match
/// byte for byte (`tests/lighter_signer.rs` proves the signatures
/// themselves byte for byte). The signer's own `/api/v1/apikeys` request
/// carries Go's `User-Agent`, which is dropped.
#[test]
fn lighter_matches_python() {
    let cases = support::replay_with(
        "lighter",
        &["rest_url", "testnet_rest_url"],
        |mut deps| {
            deps.urls.insert(
                "ws_url".to_owned(),
                "wss://mainnet.zklighter.elliot.ai/stream".to_owned(),
            );
            deps.urls.insert(
                "testnet_ws_url".to_owned(),
                "wss://api.testnet.lighter.xyz/stream".to_owned(),
            );
            Arc::new(LiveVenueAdapter::new(Lighter::new(deps))) as Arc<dyn StreamingAdapter>
        },
        lighter_request,
        lighter_frame,
    );
    assert!(cases >= 30, "only {cases} lighter cases");
}

/// Returns the fake API key and chain id of a Lighter golden `case`.
fn lighter_key(case: &Value) -> (ApiKey, u32) {
    let fields = &case["credentials"];
    let key = ApiKey::parse(fields["api_private_key"].as_str().unwrap_or_default())
        .expect("cases that sign have a valid fake key");
    let testnet = fields["environment"].as_str() == Some("testnet");
    (key, if testnet { 300 } else { 304 })
}

/// Verifies the auth `token` of `case` and replaces its signature by a
/// marker.
fn mask_token(case: &Value, token: &str) -> String {
    let (key, _) = lighter_key(case);
    let (message, sig_hex) = token.rsplit_once(':').expect("tokens are signed");
    let hash = lighter_signer::auth_message_hash(message).expect("ASCII hashes");
    let sig: [u8; 80] = data_encoding::HEXLOWER
        .decode(sig_hex.as_bytes())
        .ok()
        .and_then(|s| s.try_into().ok())
        .expect("token signatures are 80 hex bytes");
    assert!(
        lighter_crypto::verify(key.public_key(), Fp5::from_le_bytes(&hash), &sig),
        "the token {token} does not verify"
    );
    format!("{message}:<verified signature>")
}

/// Decodes one `application/x-www-form-urlencoded` component `text`.
fn form_decode(text: &str) -> String {
    let bytes = text.replace('+', " ").into_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).expect("ASCII escapes");
            out.push(u8::from_str_radix(hex, 16).expect("hex escapes"));
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).expect("UTF-8 forms")
}

/// Decodes the form `body` into its fields.
fn form_fields(body: &str) -> Vec<(String, String)> {
    body.split('&')
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (form_decode(k), form_decode(v))
        })
        .collect()
}

/// Returns the integer field `name` of the transaction `fields`.
fn tx_int(fields: &Value, name: &str) -> i64 {
    fields[name]
        .as_i64()
        .unwrap_or_else(|| panic!("{name} is an integer"))
}

/// Returns the small integer field `name` of the transaction `fields`.
fn tx_u8(fields: &Value, name: &str) -> u8 {
    u8::try_from(tx_int(fields, name)).expect("a u8 field")
}

/// Returns the 32-bit field `name` of the transaction `fields`.
fn tx_u32(fields: &Value, name: &str) -> u32 {
    u32::try_from(tx_int(fields, name)).expect("a u32 field")
}

/// Rebuilds the transaction of type `tx_type` from its `tx_info` `fields`.
fn tx_of(tx_type: &str, fields: &Value) -> Tx {
    let body = match tx_type {
        "14" => TxBody::Create(CreateOrder {
            market_index: tx_int(fields, "MarketIndex"),
            client_order_index: tx_int(fields, "ClientOrderIndex"),
            base_amount: tx_int(fields, "BaseAmount"),
            price: tx_u32(fields, "Price"),
            is_ask: tx_u8(fields, "IsAsk"),
            order_type: tx_u8(fields, "Type"),
            time_in_force: tx_u8(fields, "TimeInForce"),
            reduce_only: tx_u8(fields, "ReduceOnly"),
            trigger_price: tx_u32(fields, "TriggerPrice"),
            order_expiry: tx_int(fields, "OrderExpiry"),
        }),
        "15" => TxBody::Cancel {
            market_index: tx_int(fields, "MarketIndex"),
            index: tx_int(fields, "Index"),
        },
        "17" => TxBody::Modify(ModifyOrder {
            market_index: tx_int(fields, "MarketIndex"),
            index: tx_int(fields, "Index"),
            base_amount: tx_int(fields, "BaseAmount"),
            price: tx_u32(fields, "Price"),
            trigger_price: tx_u32(fields, "TriggerPrice"),
        }),
        other => panic!("unexpected tx_type {other}"),
    };
    Tx {
        account_index: tx_int(fields, "AccountIndex"),
        api_key_index: tx_u8(fields, "ApiKeyIndex"),
        body,
        expired_at: tx_int(fields, "ExpiredAt"),
        nonce: tx_int(fields, "Nonce"),
    }
}

/// Verifies a `sendTx` `body` of `case` and masks its signature and time
/// fields; on the Rust side (`ours`) `ExpiredAt` must follow the manual
/// clock and the 28-day expiry must be exact.
fn mask_send_tx(case: &Value, body: &str, ours: bool) -> String {
    let (key, chain) = lighter_key(case);
    let form = form_fields(body);
    assert_eq!(form.len(), 2, "sendTx has tx_type and tx_info");
    assert_eq!(
        (form[0].0.as_str(), form[1].0.as_str()),
        ("tx_type", "tx_info")
    );
    let (tx_type, info) = (&form[0].1, &form[1].1);
    let fields: Value = serde_json::from_str(info).expect("tx_info is JSON");
    let tx = tx_of(tx_type, &fields);
    let sig_text = fields["Sig"].as_str().expect("Sig");
    let sig: [u8; 80] = data_encoding::BASE64
        .decode(sig_text.as_bytes())
        .ok()
        .and_then(|s| s.try_into().ok())
        .expect("Sig is 80 Base64 bytes");
    let hash = tx.hash(chain);
    assert!(
        lighter_crypto::verify(key.public_key(), Fp5::from_le_bytes(&hash), &sig),
        "the transaction {info} does not verify"
    );
    assert_eq!(tx.to_json(&sig), *info, "tx_info is Go's JSON");
    if ours {
        let signed_at = tx.expired_at - TX_EXPIRY_MS;
        assert!(
            (1_795_000_000_000..1_795_000_000_000 + 86_400_000).contains(&signed_at),
            "ExpiredAt {} does not follow the manual clock",
            tx.expired_at
        );
    }
    let mut masked = info.replace(
        &format!("\"ExpiredAt\":{}", tx.expired_at),
        "\"ExpiredAt\":\"<signing time + 599 s>\"",
    );
    masked = masked.replace(sig_text, "<verified signature>");
    if let TxBody::Create(order) = tx.body
        && order.order_expiry != 0
    {
        let gap = order.order_expiry - tx.expired_at - (ORDER_EXPIRY_MS - TX_EXPIRY_MS);
        let slack = if ours { 0..=0 } else { 0..=50 };
        assert!(slack.contains(&gap), "OrderExpiry is not 28 days ({gap})");
        masked = masked.replace(
            &format!("\"OrderExpiry\":{}", order.order_expiry),
            "\"OrderExpiry\":\"<signing time + 28 days>\"",
        );
    }
    format!("tx_type={tx_type}&tx_info={masked}")
}

/// Normalizes one Lighter `request` of `case` (see
/// [`lighter_matches_python`]); `ours` marks the Rust adapter's.
fn lighter_request(case: &Value, mut request: support::Received, ours: bool) -> support::Received {
    if request.path == "/api/v1/apikeys" {
        request.headers.remove("user-agent");
    }
    if let Some(token) = request.headers.get("authorization").cloned() {
        request
            .headers
            .insert("authorization".to_owned(), mask_token(case, &token));
    }
    if request.path == "/api/v1/sendTx"
        && let Some(body) = request.body.take()
    {
        request.body = Some(mask_send_tx(case, &body, ours));
    }
    request
}

/// Normalizes one sent Lighter stream `frame` of `case`: the auth token's
/// signature is verified and masked.
fn lighter_frame(case: &Value, frame: String, _ours: bool) -> String {
    let parsed: Value = serde_json::from_str(&frame).expect("frames are JSON");
    match parsed["auth"].as_str() {
        Some(token) => frame.replace(token, &mask_token(case, token)),
        None => frame,
    }
}
