// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays the watchlist API goldens of `fixtures/v1/watchlists-cases.json`,
//! recorded from the Python service with pinned list IDs and a fixed clock
//! (`tools/market_v1_goldens.py`), against the Rust service: lists per
//! tenant and user, sections, items, revisions and every refusal. Statuses
//! and bodies must match; `created_at_ms` and `trace_id` are left out as in
//! the recording. Success bodies are checked against the contracts.
//!
//! The cases run on SQLite and, when `JOSEPH_TEST_POSTGRES_URL` is set, on
//! PostgreSQL in a temporary schema.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
    },
    app_with,
    demo::{self, DemoVenue},
    watchlists::Watchlists,
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::Value;
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use support::{Contracts, TestClock, serve};

/// The recorded goldens.
const GOLDENS: &str = include_str!("../fixtures/v1/watchlists-cases.json");

/// Removes `created_at_ms` and `trace_id` from `value` at any depth.
fn strip(value: &mut Value) {
    match value {
        Value::Object(map) => {
            map.remove("created_at_ms");
            map.remove("trace_id");
            map.values_mut().for_each(strip);
        }
        Value::Array(items) => items.iter_mut().for_each(strip),
        _ => {}
    }
}

/// Serves the DEMO venue with the watchlist API on `store` at the recorded
/// clock with the recorded tokens and pinned IDs; returns the base URL.
async fn start(store: Arc<SqlStore>, goldens: &Value) -> String {
    let now_ms = goldens["now_ms"].as_u64().unwrap();
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let numbers = Arc::new(AtomicU64::new(1));
    let watchlists = Watchlists::with_ids(
        store,
        clock.clone(),
        Arc::new(move || format!("wl_{:016}", numbers.fetch_add(1, Ordering::SeqCst))),
    );
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(
                StaticTokens::parse(goldens["tokens"].as_str().unwrap()).unwrap(),
            ),
            required: false,
        },
        watchlists: Some(Arc::new(watchlists)),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Sends every recorded request in order and compares the answers.
async fn replay(base: &str, goldens: &Value) {
    let contracts = Contracts::load();
    let http = Client::new();
    for (index, case) in goldens["cases"].as_array().unwrap().iter().enumerate() {
        let method: Method = case["method"].as_str().unwrap().parse().unwrap();
        let path = case["path"].as_str().unwrap();
        let mut request = http.request(method.clone(), format!("{base}{path}"));
        if let Some(token) = case["token"].as_str() {
            request = request.bearer_auth(token);
        }
        if !case["request"].is_null() {
            request = request.json(&case["request"]);
        }
        let response = request.send().await.unwrap();
        let status = response.status();
        let label = format!("case {index}: {method} {path}");
        assert_eq!(
            Some(u64::from(status.as_u16())),
            case["status"].as_u64(),
            "{label}"
        );
        let text = response.text().await.unwrap();
        match case.get("body") {
            None => assert!(text.is_empty(), "{label}: {text}"),
            Some(expected) => {
                let mut body: Value = serde_json::from_str(&text).unwrap();
                if status.is_success() {
                    let definition = if body.get("watchlists").is_some() {
                        "WatchlistList"
                    } else {
                        "Watchlist"
                    };
                    contracts.assert_valid("watchlist", definition, &body);
                }
                strip(&mut body);
                assert_eq!(&body, expected, "{label}");
            }
        }
    }
}

/// Replays the goldens on SQLite.
#[tokio::test]
async fn watchlists_match_python_goldens_on_sqlite() {
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store, &goldens).await;
    replay(&base, &goldens).await;
}

/// Replays the goldens on PostgreSQL in a temporary schema when
/// `JOSEPH_TEST_POSTGRES_URL` is set.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn watchlists_match_python_goldens_on_postgres() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL goldens: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let schema = format!("joseph_watchlist_goldens_{}", std::process::id());
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
        .await
        .unwrap();
    let separator = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{separator}options=-csearch_path%3D{schema}");
    let outcome = tokio::spawn(async move {
        let store = Arc::new(SqlStore::connect(&scoped).await.unwrap());
        store.migrate().await.unwrap();
        let base = start(store, &goldens).await;
        replay(&base, &goldens).await;
    })
    .await;
    admin
        .execute(AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
        .await
        .unwrap();
    admin.close().await.unwrap();
    if let Err(err) = outcome {
        std::panic::resume_unwind(err.into_panic());
    }
}
