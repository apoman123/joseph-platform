// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Contract tests of `/v1/alerts/*` and `/v1/script-alerts`: the Rust
//! service replays the requests `tools/market_alerts_goldens.py` recorded
//! against the Python service (`fixtures/v1/alerts-cases.json`) and must
//! answer the same statuses and bodies; every success body also validates
//! against the contract schemas. Alert jobs pin catalog scripts listed by
//! the Market service's Python environment (skipped without one unless
//! `JOSEPH_REQUIRE_PYTHON_COMPAT=1`).

mod alerts_support;
mod support;

use alerts_support::{memory_store, python_worker};
use joseph_market_core::Market;
use joseph_market_engine::{
    alerts::{
        AlertsHost, Senders,
        channels::{Telegram, Webhook},
        jobs,
        settings::AlertSettings,
    },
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
use reqwest::{Client, Method};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, sync::atomic::Ordering, time::Duration};
use support::{Contracts, TestClock, serve};

/// The recorded Python responses.
const CASES: &str = include_str!("../fixtures/v1/alerts-cases.json");

/// Collects new random ids of `value` as `(kind, id)` pairs, like the
/// goldens tool.
fn collect_ids(value: &Value, found: &mut Vec<(String, String)>) {
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_ids(item, found)),
        Value::Object(map) => {
            if let Some(id) = map.get("job_id").and_then(Value::as_str) {
                let pair = ("job".to_owned(), id.to_owned());
                if !found.contains(&pair) {
                    found.push(pair);
                }
            }
            if let Some(id) = map
                .get("delivery_id")
                .and_then(Value::as_str)
                .filter(|id| id.starts_with("test-"))
            {
                let pair = ("delivery".to_owned(), id.to_owned());
                if !found.contains(&pair) {
                    found.push(pair);
                }
            }
        }
        _ => {}
    }
}

/// Names collected ids `{job:N}` and `{delivery:N}` by kind order.
fn placeholders(found: &[(String, String)]) -> Vec<(String, String)> {
    let (mut jobs, mut deliveries) = (0, 0);
    found
        .iter()
        .map(|(kind, id)| {
            let counter = if kind == "job" {
                &mut jobs
            } else {
                &mut deliveries
            };
            let name = format!("{{{kind}:{counter}}}");
            *counter += 1;
            (id.clone(), name)
        })
        .collect()
}

/// Replaces actual ids by placeholders and drops trace ids.
fn normalize(value: &Value, names: &[(String, String)]) -> Value {
    match value {
        Value::Array(items) => {
            Value::Array(items.iter().map(|item| normalize(item, names)).collect())
        }
        Value::Object(map) => Value::Object(
            map.iter()
                .filter(|(key, _)| *key != "trace_id")
                .map(|(key, item)| (key.clone(), normalize(item, names)))
                .collect(),
        ),
        Value::String(text) => names
            .iter()
            .find(|(id, _)| id == text)
            .map_or_else(|| value.clone(), |(_, name)| Value::String(name.clone())),
        _ => value.clone(),
    }
}

/// Replays the Python goldens against the Rust service.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn alert_routes_match_the_python_goldens() {
    let Some(command) = python_worker() else {
        return;
    };
    let golden: Value = serde_json::from_str(CASES).unwrap();
    let now_ms = golden["now_ms"].as_u64().unwrap();
    let step_ms = golden["step_ms"].as_u64().unwrap();
    let tokens = golden["tokens"].as_object().unwrap();
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let store = memory_store().await;
    let settings = ScriptsSettings {
        worker: WorkerSettings {
            command,
            env: Vec::new(),
            processes: 1,
            timeout: Duration::from_secs(120),
            startup: Duration::from_secs(300),
        },
        strategy_interval: Duration::from_secs(3_600),
        activations_enabled: false,
        alert_interval: Duration::from_secs(3_600),
        execution_url: None,
        service_token: None,
        forward_signals: true,
        docker: Default::default(),
        wasm_dir: None,
        disabled: Vec::new(),
        required: Vec::new(),
    };
    let scripts = ScriptsHost::start(settings, Some(store.clone()))
        .await
        .unwrap();
    let senders = Senders {
        telegram: Some(Telegram {
            token: "000000:fake".into(),
            base_url: "http://127.0.0.1:9".into(),
        }),
        webhook: Some(Webhook {
            secret: "fake".into(),
            allow_insecure_localhost: false,
        }),
        ..Senders::default()
    };
    let alerts = AlertsHost::with_senders(AlertSettings::default(), store, senders).unwrap();
    let token_list: Vec<String> = tokens
        .iter()
        .map(|(tenant, token)| format!("{}:{tenant}:u", token.as_str().unwrap()))
        .collect();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse(&token_list.join(",")).unwrap()),
            required: false,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(now_ms))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        scripts: Some(scripts),
        alerts: Some(alerts),
        ..V1Options::default()
    };
    let (app, v1) = app_with(
        Market::new(venue, clock.clone()),
        clock.clone(),
        PathBuf::new(),
        true,
        options,
    );
    let (addr, _) = serve(app).await;
    let http = Client::new();
    let contracts = Contracts::load();
    let mut found = Vec::new();
    for case in golden["cases"].as_array().unwrap() {
        clock.0.fetch_add(step_ms, Ordering::SeqCst);
        let names = placeholders(&found);
        let mut path = case["path"].as_str().unwrap().to_owned();
        for (id, name) in &names {
            path = path.replace(name, id);
        }
        let method: Method = case["method"].as_str().unwrap().parse().unwrap();
        let mut request = http.request(method.clone(), format!("http://{addr}{path}"));
        if let Some(tenant) = case["tenant"].as_str() {
            request = request.bearer_auth(tokens[tenant].as_str().unwrap());
        }
        if !case["body"].is_null() {
            request = request.json(&case["body"]);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let body: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        collect_ids(&body, &mut found);
        let actual = normalize(&body, &placeholders(&found));
        let expected = &case["response"];
        let label = format!("{method} {}: {text}", case["path"]);
        assert_eq!(status, case["status"].as_u64().unwrap() as u16, "{label}");
        if expected["message"] == "The request is invalid." {
            // Field messages of request validation are FastAPI's wording.
            assert_eq!(actual["code"], expected["code"], "{label}");
            assert_eq!(actual["message"], expected["message"], "{label}");
            continue;
        }
        assert_eq!(&actual, expected, "{label}");
        let path = case["path"].as_str().unwrap();
        match (status, method.as_str()) {
            (200, "GET") if path == "/v1/alerts/subscriptions" => {
                contracts.assert_valid("signal", "AlertSubscriptionList", &body);
            }
            (200, "PUT") if path.starts_with("/v1/alerts/subscriptions/") => {
                contracts.assert_valid("signal", "AlertSubscription", &body);
            }
            (200 | 202, _) if path.starts_with("/v1/alerts/") => {
                contracts.assert_valid("signal", "AlertDelivery", &body);
            }
            (200 | 201, "POST" | "PUT") if path.starts_with("/v1/script-alerts") => {
                contracts.assert_valid("python-scripts", "AlertJob", &body);
            }
            (200, "GET") if path == "/v1/script-alerts" => {
                for job in body.as_array().unwrap() {
                    contracts.assert_valid("python-scripts", "AlertJob", job);
                }
            }
            _ => {}
        }
    }
    // A pass leaves disabled jobs alone.
    assert_eq!(jobs::run_once(&v1).await, 0);
}
