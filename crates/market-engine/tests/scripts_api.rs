// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Contract tests of the scripts API on the DEMO venue: the catalog, runs,
//! batches, strategy activations, the activation pass, signals and filter
//! scans, with the built-in scripts run by the Market service's Python
//! environment.
//!
//! The Python worker runs `joseph-market-engine/.venv` (or `uv run`); the
//! tests skip without one unless `JOSEPH_REQUIRE_PYTHON_COMPAT=1`.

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
    scripts::{ScriptsHost, ScriptsSettings, activations, python::WorkerSettings},
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{path::PathBuf, process::Command, sync::Arc, time::Duration};
use support::{Contracts, TestClock, serve};

/// Tuesday 24 Nov 2026 11:47:13.250 ET, inside the XNYS session.
const NOW_MS: u64 = 1_795_538_833_250;
/// Token of tenant `t1`.
const TOKEN: &str = "token-1";
/// The DEMO perpetual.
const BTC: &str = "mock:perp:BTCUSD";

/// Returns the command that starts the Market service's Python, or None
/// (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one.
fn python() -> Option<Vec<String>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("joseph-market-engine");
    let venv = project.join(".venv/bin/python");
    if venv.is_file() {
        return Some(vec![
            "env".into(),
            format!("PYTHONPATH={}", project.join("src").display()),
            venv.display().to_string(),
        ]);
    }
    if Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return Some(vec![
            "uv".into(),
            "run".into(),
            "--frozen".into(),
            "--project".into(),
            project.display().to_string(),
            "python".into(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the scripts tests"
    );
    eprintln!("skipping the scripts API tests: no Market Python environment");
    None
}

/// A served DEMO market with the scripts API.
struct Served {
    /// Base URL.
    base: String,
    /// v1 services, for the activation pass.
    v1: Arc<joseph_market_engine::api::V1>,
    /// HTTP client.
    http: Client,
}

impl Served {
    /// Sends `method` to `path` with `body`, as tenant `t1` unless
    /// `anonymous`, and returns the status and JSON body.
    async fn call(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        anonymous: bool,
    ) -> (u16, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if !anonymous {
            request = request.bearer_auth(TOKEN);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

/// Starts the DEMO market with the scripts API on an in-memory store.
async fn start(command: Vec<String>) -> Served {
    let clock = TestClock::at(NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let settings = ScriptsSettings {
        worker: WorkerSettings {
            command,
            processes: 2,
            timeout: Duration::from_secs(120),
            startup: Duration::from_secs(300),
        },
        strategy_interval: Duration::from_secs(3_600),
        activations_enabled: false,
        alert_interval: Duration::from_secs(3_600),
        execution_url: None,
        service_token: None,
        forward_signals: true,
    };
    let host = ScriptsHost::start(settings, Some(store)).await.unwrap();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse(&format!("{TOKEN}:t1:u1")).unwrap()),
            required: false,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(NOW_MS))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        scripts: Some(host),
        ..V1Options::default()
    };
    let market =
        Market::new(venue.clone(), clock.clone()).with_books(venue, BookSettings::default());
    let (app, v1) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    Served {
        base: format!("http://{addr}"),
        v1,
        http: Client::new(),
    }
}

/// Runs the catalog, runs, activations, signals and scans end to end.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scripts_api_matches_the_python_contracts() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let contracts = Contracts::load();

    // Every private route requires a token, before the body is read.
    for (method, path) in [
        (Method::GET, "/v1/scripts/catalog"),
        (Method::POST, "/v1/strategy-activations"),
        (Method::GET, "/v1/signals"),
        (Method::POST, "/v1/script-scans"),
    ] {
        let (status, body) = served.call(method, path, Some(json!({})), true).await;
        assert_eq!(
            (status, body["code"].as_str()),
            (401, Some("UNAUTHENTICATED")),
            "{path}"
        );
    }

    // The catalog lists the built-ins first, in their fixed order.
    let (status, catalog) = served
        .call(
            Method::GET,
            "/v1/scripts/catalog?kind=indicator",
            None,
            false,
        )
        .await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "CatalogList", &catalog);
    assert_eq!(catalog["scripts"][0]["script_id"], "builtin:sma");
    assert_eq!(
        catalog["scripts"][0]["inputs"]["length"]["minimum"],
        json!(1.0)
    );
    let (status, detail) = served
        .call(Method::GET, "/v1/scripts/catalog/builtin:ema", None, false)
        .await;
    assert_eq!(status, 200);
    assert!(
        detail["source"]
            .as_str()
            .is_some_and(|source| source.contains("class"))
    );

    // A batch runs studies over one fetch; an unknown study fails alone.
    let (status, batch) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 300, "include_open": true,
                "runs": [{"script_id": "builtin:ema"}, {"script_id": "builtin:pivot_points"},
                         {"script_id": "builtin:nothing"}],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{batch}");
    contracts.assert_valid("python-scripts", "ScriptBatchResult", &batch);
    assert!(batch["results"][0]["error"].is_null(), "{batch}");
    assert_eq!(batch["results"][0]["etag"].as_str().map(str::len), Some(32));
    assert_eq!(
        batch["results"][2]["error"],
        "script builtin:nothing is not installed"
    );

    // A backtest reconciles its fills on the host.
    let (status, run) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({"instrument_id": BTC, "tf": "5m", "limit": 500,
                        "inputs": {"require_flow": false}})),
            false,
        )
        .await;
    assert_eq!(status, 200, "{run}");
    contracts.assert_valid("python-scripts", "ScriptResult", &run);
    assert_eq!(
        (run["kind"].as_str(), run["version"].as_i64()),
        (Some("strategy"), Some(0))
    );
    assert_eq!(
        run["metrics"]["fill_count"].as_f64(),
        Some(run["fills"].as_array().unwrap().len() as f64)
    );
    let (status, error) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({"instrument_id": BTC, "tf": "5m", "surprise": 1})),
            false,
        )
        .await;
    assert_eq!(
        (status, error["code"].as_str()),
        (422, Some("VALIDATION_FAILED"))
    );

    // Activations: refusals, lifecycle and one evaluation pass.
    let activate = |mode: &str, instrument: &str| {
        json!({"script_id": "builtin:ema-trend-long", "instrument_ids": [instrument],
               "tf": "5m", "mode": mode, "history_bars": 200})
    };
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/strategy-activations",
            Some(activate("AUTO_LIVE", BTC)),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (409, Some("TRADE_MODE_DISABLED"))
    );
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/strategy-activations",
            Some(activate("PAPER", "treasury:rate:UST10Y")),
            false,
        )
        .await;
    assert_eq!(status, 422);
    assert!(refused["message"].as_str().unwrap().contains("bond ETF"));
    let (status, activation) = served
        .call(
            Method::POST,
            "/v1/strategy-activations",
            Some(activate("PAPER", BTC)),
            false,
        )
        .await;
    assert_eq!(status, 201, "{activation}");
    contracts.assert_valid("python-scripts", "StrategyActivation", &activation);
    let id = activation["activation_id"].as_str().unwrap().to_owned();
    assert!(id.starts_with("act-") && id.len() == 24);
    assert!(
        activation["strategy_version_id"]
            .as_str()
            .unwrap()
            .starts_with("builtin:ema-trend-long:v")
    );
    activations::run_once(&served.v1).await;
    let (status, checked) = served
        .call(
            Method::GET,
            &format!("/v1/strategy-activations/{id}"),
            None,
            false,
        )
        .await;
    assert_eq!(status, 200);
    assert_eq!(checked["last_checked_ms"].as_u64(), Some(NOW_MS));
    assert!(
        checked["instruments"][BTC]["last_error"].is_null(),
        "{checked}"
    );
    for (action, state) in [("pause", "PAUSED"), ("resume", "ACTIVE")] {
        let (status, body) = served
            .call(
                Method::POST,
                &format!("/v1/strategy-activations/{id}/{action}"),
                None,
                false,
            )
            .await;
        assert_eq!((status, body["state"].as_str()), (200, Some(state)));
    }
    let (status, listing) = served
        .call(Method::GET, "/v1/strategy-activations", None, false)
        .await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "StrategyActivationList", &listing);
    assert_eq!(listing["forwarding_enabled"], false);
    let (status, _) = served
        .call(
            Method::DELETE,
            &format!("/v1/strategy-activations/{id}"),
            None,
            false,
        )
        .await;
    assert_eq!(status, 204);
    let (status, _) = served
        .call(
            Method::GET,
            &format!("/v1/strategy-activations/{id}"),
            None,
            false,
        )
        .await;
    assert_eq!(status, 404);

    // Signals are tenant scoped and validate.
    let (status, signals) = served
        .call(Method::GET, "/v1/signals?limit=5", None, false)
        .await;
    assert_eq!(status, 200);
    contracts.assert_valid("signal", "SignalList", &signals);
    let (status, _) = served
        .call(Method::GET, "/v1/signals?from_ms=5&to_ms=5", None, false)
        .await;
    assert_eq!(status, 422);

    // A filter scan completes with the DEMO perpetuals that pass.
    let (status, job) = served
        .call(
            Method::POST,
            "/v1/script-scans",
            Some(
                json!({"venue": "mock", "market_type": "perp", "conditions": [
                    {"script_id": "builtin:liquidity-qualification"},
                    {"script_id": "builtin:price", "inputs": {"operator": "above", "value": 0}},
                ]}),
            ),
            false,
        )
        .await;
    assert_eq!(status, 202, "{job}");
    contracts.assert_valid("python-scripts", "ScanJob", &job);
    let path = format!("/v1/script-scans/{}", job["job_id"].as_str().unwrap());
    let mut job = job;
    for _ in 0..600 {
        if !matches!(job["status"].as_str(), Some("pending" | "running")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        job = served.call(Method::GET, &path, None, false).await.1;
    }
    assert_eq!(job["status"], "complete", "{job}");
    contracts.assert_valid("python-scripts", "ScanJob", &job);
    assert_eq!(job["total"], 3);
    let matched: Vec<&str> = job["matches"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|row| row["instrument_id"].as_str())
        .collect();
    assert!(matched.contains(&BTC), "{job}");
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/script-scans",
            Some(json!({"venue": "mock", "conditions": [
                {"script_id": "builtin:price", "inputs": {"nothing": 1}}]})),
            false,
        )
        .await;
    assert_eq!(status, 422);
    assert_eq!(refused["message"], "builtin:price has no input nothing");
}
