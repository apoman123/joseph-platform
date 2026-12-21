// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant scripts in the isolated Docker runtime, end to end through the
//! scripts API on the DEMO venue: runs with library pins, declared scripts,
//! imports, the NDJSON stream, a tenant strategy activation and a tenant
//! filter scan.
//!
//! Like the Python service's Docker tests these need Docker and the runner
//! image (`make script-runner`), so they run only with
//! `JOSEPH_SCRIPT_TESTS=1`; they also need the Market service's Python
//! environment.

mod support;

use joseph_market_core::{BookSettings, Market};
use joseph_market_engine::{
    api::{
        V1, V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::StaticDirectory,
        snapshot::SnapshotPort,
    },
    app_with,
    demo::{self, DemoVenue},
    scripts::{
        ScriptsHost, ScriptsSettings, activations, docker::DockerSettings, python::WorkerSettings,
    },
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::{Contracts, TestClock, serve};

/// Tuesday 24 Nov 2026 11:47:13.250 ET, inside the XNYS session.
const NOW_MS: u64 = 1_795_538_833_250;
/// The DEMO perpetual.
const BTC: &str = "mock:perp:BTCUSD";

/// A tenant indicator that plots twice the close with a pinned library.
const USES_LIBRARY: &str = "from joseph_script import Indicator\nfrom libraries import helpers\n\n\n\
class Doubled(Indicator):\n    def on_bar(self, ctx):\n        \
ctx.plot('Doubled', helpers.double(ctx.bar['close']))\n";
/// A tenant library.
const LIBRARY: &str = "from joseph_script import Library\n\n\n\
class Helpers(Library):\n    def exports(self):\n        \
return {'double': lambda value: 2 * value}\n";
/// A declared indicator whose class names its title and inputs.
const DECLARED: &str = "import joseph_script\n\n\n\
class Declared(joseph_script.Indicator):\n    ID = 'declared_close'\n    \
TITLE = 'Declared close'\n    INPUTS = {'scale': joseph_script.Input(2.0, minimum=0)}\n\n    \
def on_bar(self, ctx):\n        ctx.plot('Close', ctx.bar['close'] * ctx.input('scale'))\n";
/// A tenant strategy entering long on the newest bar.
const STRATEGY: &str = "from joseph_script import Strategy\n\n\n\
class Always(Strategy):\n    def on_bar(self, ctx):\n        \
if ctx.is_last:\n            ctx.entry('long')\n";
/// A tenant filter keeping instruments with a last price.
const FILTER: &str = "from joseph_script import Filter\n\n\n\
class Priced(Filter):\n    def matches(self, ctx):\n        \
return float(ctx.snapshot.get('last') or 0) > 0\n";

/// A served DEMO market with the Docker runtime.
struct Served {
    /// Base URL.
    base: String,
    /// Services, for the activation pass.
    v1: Arc<V1>,
}

impl Served {
    /// Sends `method` `path` with `body` as tenant `t1`; returns status and
    /// body text.
    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> (u16, String) {
        let mut request = Client::new()
            .request(method, format!("{}{path}", self.base))
            .bearer_auth("token-1");
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        (
            response.status().as_u16(),
            response.text().await.unwrap_or_default(),
        )
    }

    /// Sends a request and parses its JSON body.
    async fn json(&self, method: Method, path: &str, body: Option<Value>) -> (u16, Value) {
        let (status, text) = self.call(method, path, body).await;
        (status, serde_json::from_str(&text).unwrap_or(Value::Null))
    }
}

/// Starts the DEMO market with the scripts API and the Docker runtime, or
/// None without `JOSEPH_SCRIPT_TESTS=1`.
async fn start() -> Option<Served> {
    if std::env::var("JOSEPH_SCRIPT_TESTS").as_deref() != Ok("1") {
        eprintln!("skipping: set JOSEPH_SCRIPT_TESTS=1 after building the runner image");
        return None;
    }
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    let command = vec![
        "env".to_owned(),
        "JOSEPH_SCRIPT_PLUGIN_PACKAGES=none".to_owned(),
        format!("PYTHONPATH={}", project.join("src").display()),
        project.join(".venv/bin/python").display().to_string(),
    ];
    let mut settings = ScriptsSettings::with_worker(WorkerSettings {
        command,
        env: Vec::new(),
        processes: 2,
        timeout: Duration::from_secs(120),
        startup: Duration::from_secs(300),
    });
    settings.docker = DockerSettings::from_lookup(|name| match name {
        "JOSEPH_SCRIPT_RUNTIME" => Some("docker".into()),
        "JOSEPH_SCRIPT_TIMEOUT_S" => Some("30".into()),
        other => std::env::var(other).ok(),
    })
    .unwrap();
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let host = ScriptsHost::start(settings, Some(store)).await.unwrap();
    let clock = TestClock::at(NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse("token-1:t1:u1").unwrap()),
            required: true,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(NOW_MS))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        scripts: Some(host),
        ..V1Options::default()
    };
    let market =
        Market::new(venue.clone(), clock.clone()).with_books(venue, BookSettings::default());
    let (app, v1) = app_with(market, clock, PathBuf::new(), true, options);
    let base = format!("http://{}", serve(app).await.0);
    Some(Served { base, v1 })
}

/// Returns a `ScriptInput` body.
fn script(script_id: &str, kind: &str, source: &str) -> Value {
    json!({"script_id": script_id, "kind": kind, "name": script_id, "source": source})
}

/// Authors, runs, imports, streams, activates and scans tenant scripts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenant_scripts_run_in_the_isolated_runtime() {
    let Some(served) = start().await else { return };
    let contracts = Contracts::load();
    let run = json!({"instrument_id": BTC, "tf": "5m", "limit": 50});

    let (status, _) = served
        .json(
            Method::POST,
            "/v1/scripts",
            Some(script("my-lib", "library", LIBRARY)),
        )
        .await;
    assert_eq!(status, 201);
    let mut doubled = script("doubled", "indicator", USES_LIBRARY);
    doubled["libraries"] = json!({"helpers": {"script_id": "my-lib", "version": 1}});
    let (status, saved) = served
        .json(Method::POST, "/v1/scripts", Some(doubled))
        .await;
    assert_eq!(status, 201, "{saved}");
    contracts.assert_valid("python-scripts", "ScriptVersion", &saved);
    let (status, result) = served
        .json(Method::POST, "/v1/scripts/doubled/run", Some(run.clone()))
        .await;
    assert_eq!(status, 200, "{result}");
    contracts.assert_valid("python-scripts", "ScriptResult", &result);
    assert_eq!(
        (result["version"].as_i64(), result["kind"].as_str()),
        (Some(1), Some("indicator"))
    );
    let point = &result["plots"][0]["points"][0];
    assert!(point["value"].as_f64().unwrap() > 0.0);

    let mut declared = script("declared", "indicator", DECLARED);
    declared["declared"] = json!(true);
    let (status, saved) = served
        .json(Method::POST, "/v1/scripts", Some(declared))
        .await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(saved["name"], "Declared close");
    assert_eq!(saved["defaults"]["scale"], json!(2.0));

    let files = json!({"files": [
        {"path": "pkg/__init__.py", "source": ""},
        {"path": "pkg/helpers.py", "source": "SCALE = 3.0\n"},
        {"path": "pkg/tripled.py", "source": "import joseph_script\nfrom pkg import helpers\n\n\n\
    class Tripled(joseph_script.Indicator):\n    ID = 'tripled'\n\n    def on_bar(self, ctx):\n        \
    ctx.plot('Tripled', ctx.bar['close'] * helpers.SCALE)\n"},
    ]});
    let (status, imported) = served
        .json(Method::POST, "/v1/scripts/import", Some(files.clone()))
        .await;
    assert_eq!(status, 200, "{imported}");
    contracts.assert_valid("python-scripts", "ScriptImportResult", &imported);
    assert_eq!(imported["scripts"][0]["status"], "created", "{imported}");
    assert_eq!(imported["scripts"][0]["script_id"], "tripled");
    let (_, again) = served
        .json(Method::POST, "/v1/scripts/import", Some(files))
        .await;
    assert_eq!(again["scripts"][0]["status"], "unchanged", "{again}");
    let (status, tripled) = served
        .json(Method::POST, "/v1/scripts/tripled/run", Some(run.clone()))
        .await;
    assert_eq!(status, 200, "{tripled}");

    let mut batch = run.clone();
    batch["runs"] = json!([{"script_id": "doubled"}, {"script_id": "builtin:ema"}]);
    let (status, text) = served
        .call(Method::POST, "/v1/scripts/run-batch/stream", Some(batch))
        .await;
    assert_eq!(status, 200, "{text}");
    let frames: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(frames.len(), 2);
    for frame in &frames {
        contracts.assert_valid("python-scripts", "ScriptBatchFrame", frame);
        assert!(frame["entry"]["error"].is_null(), "{frame}");
    }

    let (status, _) = served
        .json(
            Method::POST,
            "/v1/scripts",
            Some(script("always", "strategy", STRATEGY)),
        )
        .await;
    assert_eq!(status, 201);
    let (status, activation) = served
        .json(
            Method::POST,
            "/v1/strategy-activations",
            Some(
                json!({"script_id": "always", "instrument_ids": [BTC], "tf": "5m",
                        "mode": "ALERT_ONLY", "history_bars": 50}),
            ),
        )
        .await;
    assert_eq!(status, 201, "{activation}");
    assert_eq!(
        (
            activation["version"].as_i64(),
            activation["strategy_version_id"].as_str()
        ),
        (Some(1), Some("always:v1"))
    );
    activations::run_once(&served.v1).await;
    let id = activation["activation_id"].as_str().unwrap();
    let (_, checked) = served
        .json(Method::GET, &format!("/v1/strategy-activations/{id}"), None)
        .await;
    assert!(
        checked["instruments"][BTC]["last_error"].is_null(),
        "{checked}"
    );
    let (_, listing) = served
        .json(Method::GET, "/v1/strategy-activations", None)
        .await;
    assert_eq!(listing["runtime_enabled"], true);

    let (status, _) = served
        .json(
            Method::POST,
            "/v1/scripts",
            Some(script("priced", "filter", FILTER)),
        )
        .await;
    assert_eq!(status, 201);
    let (status, job) = served
        .json(
            Method::POST,
            "/v1/scripts/priced/scan",
            Some(json!({"venue": "mock", "market_type": "perp"})),
        )
        .await;
    assert_eq!(status, 202, "{job}");
    let path = format!("/v1/script-scans/{}", job["job_id"].as_str().unwrap());
    let mut job = job;
    for _ in 0..600 {
        if !matches!(job["status"].as_str(), Some("pending" | "running")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        job = served.json(Method::GET, &path, None).await.1;
    }
    assert_eq!(job["status"], "complete", "{job}");
    assert_eq!(job["version"], 1);
    assert_eq!(job["matches"].as_array().map(Vec::len), Some(3), "{job}");
    if let Some(host) = served.v1.scripts.as_ref() {
        host.docker.close().await;
    }
}
