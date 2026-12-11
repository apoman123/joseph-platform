// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Contract tests of `/v1/terminal/workspaces`: the Rust service replays
//! the requests `tools/market_workspaces_goldens.py` recorded against the
//! Python service (`fixtures/v1/workspaces-cases.json`) and must answer the
//! same statuses and bodies, and the same text for every success, so the
//! stored sets keep their member order and spelling in both services.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::StaticDirectory,
        snapshot::SnapshotPort,
    },
    app_with,
    demo::{self, DemoVenue},
};
use joseph_market_store::{SqlStore, WorkspaceStore};
use reqwest::{Client, Method};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, sync::atomic::Ordering};
use support::{TestClock, serve};

/// The recorded Python responses.
const CASES: &str = include_str!("../fixtures/v1/workspaces-cases.json");

/// Returns `value` without its `trace_id` member.
fn without_trace(value: &Value) -> Value {
    let mut value = value.clone();
    if let Some(map) = value.as_object_mut() {
        map.remove("trace_id");
    }
    value
}

/// Replays the Python goldens against the Rust service.
#[tokio::test]
async fn workspace_routes_match_the_python_goldens() {
    let golden: Value = serde_json::from_str(CASES).unwrap();
    let now_ms = golden["now_ms"].as_u64().unwrap();
    let step_ms = golden["step_ms"].as_u64().unwrap();
    let users = golden["users"].as_object().unwrap();
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let store = SqlStore::connect("sqlite://").await.unwrap();
    store.migrate().await.unwrap();
    let tokens: Vec<String> = users
        .values()
        .map(|user| {
            format!(
                "{}:{}:{}",
                user["token"].as_str().unwrap(),
                user["tenant"].as_str().unwrap(),
                user["user"].as_str().unwrap()
            )
        })
        .collect();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse(&tokens.join(",")).unwrap()),
            required: false,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(now_ms))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        workspaces: Some(Arc::new(store) as Arc<dyn WorkspaceStore>),
        ..V1Options::default()
    };
    let (app, _) = app_with(
        Market::new(venue, clock.clone()),
        clock.clone(),
        PathBuf::new(),
        true,
        options,
    );
    let (addr, _) = serve(app).await;
    let http = Client::new();
    for case in golden["cases"].as_array().unwrap() {
        clock.0.fetch_add(step_ms, Ordering::SeqCst);
        let method: Method = case["method"].as_str().unwrap().parse().unwrap();
        let mut request = http
            .request(
                method.clone(),
                format!("http://{addr}/v1/terminal/workspaces"),
            )
            .header("content-type", "application/json");
        if let Some(user) = case["user"].as_str() {
            request = request.bearer_auth(users[user]["token"].as_str().unwrap());
        }
        if let Some(body) = case["body"].as_str() {
            let mut raw = body.as_bytes().to_vec();
            if let Some(length) = case["pad_to"].as_u64() {
                raw.resize(usize::try_from(length).unwrap(), b' ');
            }
            request = request.body(raw);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let label = format!("{method} {} {}: {text:.300}", case["user"], case["body"]);
        assert_eq!(status, case["status"].as_u64().unwrap() as u16, "{label}");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(without_trace(&body), case["response"], "{label}");
        if let Some(expected) = case["text"].as_str() {
            assert_eq!(text, expected, "{label}");
        }
    }
}

/// Answers 422 `UNSUPPORTED` without a database, after authentication.
#[tokio::test]
async fn workspace_routes_need_a_database() {
    let clock = TestClock::at(support::NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let options = V1Options {
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse("tok:t1:u1").unwrap()),
            required: false,
        },
        ..V1Options::default()
    };
    let (app, _) = app_with(
        Market::new(venue, clock.clone()),
        clock,
        PathBuf::new(),
        true,
        options,
    );
    let (addr, _) = serve(app).await;
    let url = format!("http://{addr}/v1/terminal/workspaces");
    let http = Client::new();
    assert_eq!(http.get(&url).send().await.unwrap().status(), 401);
    let response = http.get(&url).bearer_auth("tok").send().await.unwrap();
    assert_eq!(response.status(), 422);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "UNSUPPORTED");
}
