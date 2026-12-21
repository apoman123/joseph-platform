// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Replays the scripts API goldens of `fixtures/v1/scripts-cases.json`,
//! recorded from the Python service on the DEMO venue
//! (`tools/market_v1_goldens.py`), against the Rust service: tenant script
//! versions, validation, library pins, imports, archiving and the refusals
//! of tenant source without the Docker runtime, the catalog, a run, a batch
//! and the NDJSON batch stream. Statuses and bodies must match; numbers are
//! compared by value, and `created_at_ms`, `etag`, `trace_id` and
//! `run_id` are left out as in the recording.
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
    scripts::{ScriptsHost, ScriptsSettings, python::WorkerSettings},
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::{Map, Value};
use sqlx::{AssertSqlSafe, Connection, Executor};
use std::{
    path::PathBuf,
    process::Command,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};
use support::{TestClock, serve};

/// The recorded goldens.
const GOLDENS: &str = include_str!("../fixtures/v1/scripts-cases.json");

/// Returns the command that starts the Market service's Python with the
/// plugin packages and the Rust built-ins (the `rust` extra), as
/// recorded, or None (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`)
/// without one.
fn python() -> Option<Vec<String>> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    let venv = project.join(".venv/bin/python");
    if venv.is_file() {
        let extension = Command::new(&venv)
            .args(["-c", "import joseph_indicators"])
            .output()
            .is_ok_and(|output| output.status.success());
        if extension {
            return Some(vec![venv.display().to_string()]);
        }
    } else if Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        // uv builds the extension when the environment lacks it.
        return Some(vec![
            "uv".to_owned(),
            "run".to_owned(),
            "--frozen".to_owned(),
            "--extra".to_owned(),
            "rust".to_owned(),
            "--project".to_owned(),
            project.display().to_string(),
            "python".to_owned(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a joseph-market-engine/.venv synced with --extra rust is required for the \
         script goldens"
    );
    eprintln!("skipping the script goldens: no Market Python environment");
    None
}

/// Returns the worker environment for the goldens: the sources for
/// `import joseph`. The pool sets them on the process itself; the `env(1)`
/// prefix they used to travel in does not exist on Windows.
fn worker_env() -> Vec<(String, String)> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    vec![(
        "PYTHONPATH".to_owned(),
        project.join("src").display().to_string(),
    )]
}

/// Removes `created_at_ms`, `etag`, `trace_id`, `run_id` and
/// `rust_enabled` from `value` at any depth; `run_id` is freshly generated
/// per persisted run, and `rust_enabled` is the Rust engine's additive
/// runtime report (`dfc11ee4`) that the Python golden cannot emit.
fn strip(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for key in [
                "created_at_ms",
                "etag",
                "trace_id",
                "run_id",
                "rust_enabled",
            ] {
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

/// Serves the DEMO venue with the scripts API on `store` at the recorded
/// clock; returns the base URL and the clock.
async fn start(
    command: Vec<String>,
    store: Arc<SqlStore>,
    goldens: &Value,
) -> (String, Arc<TestClock>) {
    let now_ms = goldens["now_ms"].as_u64().unwrap();
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let settings = ScriptsSettings::with_worker(WorkerSettings {
        command,
        env: worker_env(),
        processes: 2,
        timeout: Duration::from_secs(120),
        startup: Duration::from_secs(300),
    });
    let host = ScriptsHost::start(settings, Some(store)).await.unwrap();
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
        ..V1Options::default()
    };
    let market =
        Market::new(venue.clone(), clock.clone()).with_books(venue, BookSettings::default());
    let (app, _) = app_with(market, clock.clone(), PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    (format!("http://{addr}"), clock)
}

/// Replays the batch patch steps: advances `clock`, fills each
/// `base_etag` placeholder with the etag this service sent at that step and
/// study, and compares statuses and bodies (or stream frames) without
/// etags.
async fn replay_patches(base: &str, clock: &TestClock, goldens: &Value) {
    let http = Client::new();
    let mut etags: Vec<Vec<Value>> = Vec::new();
    for (index, step) in goldens["patches"].as_array().unwrap().iter().enumerate() {
        clock
            .0
            .fetch_add(step["advance_ms"].as_u64().unwrap(), Ordering::SeqCst);
        let path = step["path"].as_str().unwrap();
        let mut request = step["request"].clone();
        for run in request["runs"].as_array_mut().unwrap() {
            if let Some(held) = run.get("base_etag").filter(|held| held.is_object()) {
                let step = held["step"].as_u64().unwrap() as usize;
                let study = held["index"].as_u64().unwrap() as usize;
                run["base_etag"] = etags[step][study].clone();
            }
        }
        let response = http
            .post(format!("{base}{path}"))
            .bearer_auth(step["token"].as_str().unwrap())
            .json(&request)
            .send()
            .await
            .unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let label = format!("patch step {index}: {path}");
        assert_eq!(
            Some(u64::from(status)),
            step["status"].as_u64(),
            "{label}: {text}"
        );
        let (mut found, expected, entries) = if path.ends_with("/stream") {
            let mut frames: Vec<Value> = text
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            frames.sort_by_key(|frame| frame["index"].as_u64());
            let entries = frames.iter().map(|frame| frame["entry"].clone()).collect();
            (Value::Array(frames), &step["frames"], entries)
        } else {
            let body: Value = serde_json::from_str(&text).unwrap();
            let entries = body["results"].as_array().cloned().unwrap_or_default();
            (body, &step["body"], entries)
        };
        etags.push(entries.iter().map(|entry| entry["etag"].clone()).collect());
        strip(&mut found);
        if let Some(difference) = difference("body", &found, expected) {
            panic!("{label}: {difference}");
        }
    }
}

/// Replays every case, the catalog and the stream against `base`.
async fn replay(base: &str, goldens: &Value) {
    let http = Client::new();
    for (index, case) in goldens["cases"].as_array().unwrap().iter().enumerate() {
        let method: Method = case["method"].as_str().unwrap().parse().unwrap();
        let path = case["path"].as_str().unwrap();
        let mut request = http
            .request(method.clone(), format!("{base}{path}"))
            .bearer_auth(case["token"].as_str().unwrap());
        if !case["request"].is_null() {
            request = request.json(&case["request"]);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let label = format!("case {index}: {method} {path}");
        assert_eq!(
            Some(u64::from(status)),
            case["status"].as_u64(),
            "{label}: {text}"
        );
        if let Some(expected) = case.get("body") {
            let mut body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            strip(&mut body);
            if let Some(found) = difference("body", &body, expected) {
                panic!("{label}: {found}");
            }
        } else {
            assert!(text.is_empty(), "{label}: {text}");
        }
    }
    let owner = goldens["cases"][0]["token"].as_str().unwrap();
    let catalog: Value = http
        .get(format!("{base}/v1/scripts/catalog"))
        .bearer_auth(owner)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    if let Some(found) = difference("catalog", &catalog, &goldens["catalog"]) {
        panic!("{found}");
    }
    let stream = http
        .post(format!("{base}/v1/scripts/run-batch/stream"))
        .bearer_auth(owner)
        .json(&goldens["stream"]["request"])
        .send()
        .await
        .unwrap();
    assert_eq!(
        stream.headers()["content-type"],
        goldens["stream"]["content_type"].as_str().unwrap()
    );
    assert_eq!(stream.headers()["cache-control"], "no-store");
    let text = stream.text().await.unwrap();
    let mut frames: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    frames.sort_by_key(|frame| frame["index"].as_u64());
    let mut frames = Value::Array(frames);
    strip(&mut frames);
    if let Some(found) = difference("stream", &frames, &goldens["stream"]["frames"]) {
        panic!("{found}");
    }
}

/// Replays the goldens on SQLite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scripts_api_matches_python_goldens_on_sqlite() {
    let Some(command) = python() else { return };
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let (base, clock) = start(command, store, &goldens).await;
    replay(&base, &goldens).await;
    replay_patches(&base, &clock, &goldens).await;
}

/// Replays the goldens on PostgreSQL in a temporary schema when
/// `JOSEPH_TEST_POSTGRES_URL` is set.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scripts_api_matches_python_goldens_on_postgres() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL goldens: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let Some(command) = python() else { return };
    let goldens: Value = serde_json::from_str(GOLDENS).unwrap();
    let schema = format!("joseph_script_goldens_{}", std::process::id());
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
        let (base, clock) = start(command, store, &goldens).await;
        replay(&base, &goldens).await;
        replay_patches(&base, &clock, &goldens).await;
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

/// Checks that the comparison sees differences and ignores how a number is
/// spelled.
#[test]
fn comparison_sees_differences() {
    use serde_json::json;
    assert!(difference("x", &json!({"a": 1}), &json!({"a": 2})).is_some());
    assert!(difference("x", &json!({"a": 1}), &json!({"b": 1})).is_some());
    assert!(difference("x", &json!([1.0, "s"]), &json!([1, "s"])).is_none());
}
