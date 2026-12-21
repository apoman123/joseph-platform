// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays the screener goldens of `fixtures/v1/screener-cases.json`,
//! recorded from the Python service on the DEMO venue with pinned job,
//! setup and watchlist IDs and a fixed clock (`tools/market_v1_goldens.py`),
//! against the Rust service: preset lists, column sources, screens of a
//! preset, a watchlist and a venue with built-in, Pine and Filter columns
//! and every kind of filter, retries, cancels, every refusal and the saved
//! setups. A `WAIT` case polls the screen until it ends. Statuses and
//! bodies must match (numbers by value); `created_at_ms`, `etag` and
//! `trace_id` are left out as in the recording. Success bodies are checked
//! against the contracts.
//!
//! The cases run on SQLite and, when `JOSEPH_TEST_POSTGRES_URL` is set, on
//! PostgreSQL in a temporary schema. The built-in scripts run in the Market
//! service's Python environment; the tests skip without one unless
//! `JOSEPH_REQUIRE_PYTHON_COMPAT=1`.

mod support;

use joseph_market_core::{BookSettings, Market};
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::StaticDirectory,
        snapshot::SnapshotPort,
    },
    app_with,
    demo::{self, DemoVenue},
    screening::Screener,
    scripts::{ScriptsHost, ScriptsSettings, python::WorkerSettings},
    watchlists::Watchlists,
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::{Contracts, TestClock, serve};

/// The recorded goldens.
const GOLDENS: &str = include_str!("../fixtures/v1/screener-cases.json");

/// Returns the command that starts the Market service's Python with the
/// Rust built-ins, or None (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`)
/// without one.
fn python() -> Option<Vec<String>> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    let venv = project.join(".venv/bin/python");
    let mut command = vec![
        "env".to_owned(),
        "JOSEPH_SCRIPT_PLUGIN_PACKAGES=none".to_owned(),
        format!("PYTHONPATH={}", project.join("src").display()),
    ];
    if venv.is_file()
        && Command::new(&venv)
            .args(["-c", "import joseph_indicators"])
            .output()
            .is_ok_and(|output| output.status.success())
    {
        command.push(venv.display().to_string());
        return Some(command);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "a joseph-market-engine/.venv synced with --extra rust is required for the screener \
         goldens"
    );
    eprintln!("skipping the screener goldens: no Market Python environment");
    None
}

/// Removes `created_at_ms`, `etag` and `trace_id` from `value` at any depth.
fn strip(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in ["created_at_ms", "etag", "trace_id"] {
                map.remove(key);
            }
            map.values_mut().for_each(strip);
        }
        Value::Array(items) => items.iter_mut().for_each(strip),
        _ => {}
    }
}

/// Returns where `left` and `right` differ, comparing numbers by value, or
/// None when they match.
fn difference(path: &str, left: &Value, right: &Value) -> Option<String> {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => {
            (a.as_f64() != b.as_f64()).then(|| format!("{path}: {a} != {b}"))
        }
        (Value::Array(a), Value::Array(b)) => {
            if a.len() != b.len() {
                return Some(format!("{path}: {} items != {}", a.len(), b.len()));
            }
            a.iter()
                .zip(b)
                .enumerate()
                .find_map(|(index, (a, b))| difference(&format!("{path}[{index}]"), a, b))
        }
        (Value::Object(a), Value::Object(b)) => {
            let keys = |map: &Map<String, Value>| {
                let mut keys: Vec<String> = map.keys().cloned().collect();
                keys.sort();
                keys
            };
            if keys(a) != keys(b) {
                return Some(format!("{path}: keys {:?} != {:?}", keys(a), keys(b)));
            }
            a.iter()
                .find_map(|(key, value)| difference(&format!("{path}.{key}"), value, &b[key]))
        }
        _ => (left != right).then(|| format!("{path}: {left} != {right}")),
    }
}

/// Returns an ID source counting from 1 through `format`.
fn counter(format: fn(u64) -> String) -> Arc<dyn Fn() -> String + Send + Sync> {
    let numbers = Arc::new(AtomicU64::new(1));
    Arc::new(move || format(numbers.fetch_add(1, Ordering::SeqCst)))
}

/// Serves the DEMO venue with the scripts, watchlist and screener APIs on
/// `store` at the recorded clock with pinned IDs; returns the base URL.
async fn start(command: Vec<String>, store: Arc<SqlStore>, goldens: &Value) -> String {
    let now_ms = goldens["now_ms"].as_u64().unwrap();
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let settings = ScriptsSettings::with_worker(WorkerSettings {
        command,
        env: Vec::new(),
        processes: 2,
        timeout: Duration::from_secs(120),
        startup: Duration::from_secs(300),
    });
    let host = ScriptsHost::start(settings, Some(store.clone()))
        .await
        .unwrap();
    let tokens = goldens["tokens"].as_str().unwrap();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse(tokens).unwrap()),
            required: true,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(now_ms))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        scripts: Some(host),
        watchlists: Some(Arc::new(Watchlists::with_ids(
            store.clone(),
            clock.clone(),
            counter(|n| format!("wl_{n:016}")),
        ))),
        screener: Some(Arc::new(Screener::with_ids(
            store,
            clock.clone(),
            counter(|n| format!("{n:032}")),
            counter(|n| format!("ss_{n:016}")),
        ))),
        ..V1Options::default()
    };
    let market =
        Market::new(venue.clone(), clock.clone()).with_books(venue, BookSettings::default());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Returns the screener contract definition of a success `body`.
fn definition(path: &str, body: &Value) -> &'static str {
    if path.starts_with("/v1/screens") {
        "ScreenJob"
    } else if path.starts_with("/v1/screener/presets") {
        "ScreenPresetList"
    } else if path.starts_with("/v1/screener/outputs") {
        "ScreenSourceOutputs"
    } else if body.get("setups").is_some() {
        "ScreenerSetupList"
    } else {
        "ScreenerSetup"
    }
}

/// Sends every recorded request in order and compares the answers.
async fn replay(base: &str, goldens: &Value) {
    let contracts = Contracts::load();
    let http = Client::new();
    for (index, case) in goldens["cases"].as_array().unwrap().iter().enumerate() {
        let recorded = case["method"].as_str().unwrap();
        let wait = recorded == "WAIT";
        let method: Method = if wait {
            Method::GET
        } else {
            recorded.parse().unwrap()
        };
        let path = case["path"].as_str().unwrap();
        let label = format!("case {index}: {recorded} {path}");
        let mut polls = 0;
        let (status, text) = loop {
            let mut request = http.request(method.clone(), format!("{base}{path}"));
            if let Some(token) = case["token"].as_str() {
                request = request.bearer_auth(token);
            }
            if !case["request"].is_null() {
                request = request.json(&case["request"]);
            }
            let response = request.send().await.unwrap();
            let status = response.status().as_u16();
            let text = response.text().await.unwrap();
            let running = serde_json::from_str::<Value>(&text)
                .is_ok_and(|body| matches!(body["status"].as_str(), Some("pending" | "running")));
            if !wait || !running {
                break (status, text);
            }
            polls += 1;
            assert!(polls < 6000, "{label}: the screen did not end: {text}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        };
        assert_eq!(
            Some(u64::from(status)),
            case["status"].as_u64(),
            "{label}: {text}"
        );
        match case.get("body") {
            None => assert!(text.is_empty(), "{label}: {text}"),
            Some(expected) => {
                let mut body: Value = serde_json::from_str(&text).unwrap();
                if (200..300).contains(&status) && path.contains("screen") {
                    contracts.assert_valid("screener", definition(path, &body), &body);
                }
                strip(&mut body);
                if let Some(found) = difference("body", &body, expected) {
                    panic!("{label}: {found}");
                }
            }
        }
    }
}

/// Replays the goldens on SQLite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn screener_matches_python_goldens_on_sqlite() {
    let Some(command) = python() else { return };
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(command, store, &goldens).await;
    replay(&base, &goldens).await;
}

/// Replays the goldens on PostgreSQL in a temporary schema when
/// `JOSEPH_TEST_POSTGRES_URL` is set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn screener_matches_python_goldens_on_postgres() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL goldens: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let Some(command) = python() else { return };
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let schema = format!("joseph_screener_goldens_{}", std::process::id());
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
        let base = start(command, store, &goldens).await;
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
