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
use joseph_execution_venues::live::{LiveVenueAdapter, StreamingAdapter};
use joseph_execution_venues::mexc::Mexc;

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
