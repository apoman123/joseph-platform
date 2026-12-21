// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant Rust scripts on the scripts API: a Rust source version is
//! accepted on `/v1/scripts`, compiled by the build sandbox, declared from
//! its module and run like a catalog Wasm module. The versions, the
//! declaration, the artifact store, the run and the refusal shapes are
//! checked on the DEMO venue.
//!
//! The Python catalog runs in the Market service's Python environment; the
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
    scripts::{ScriptsHost, ScriptsSettings, python::WorkerSettings, rust},
};
use joseph_market_store::SqlStore;
use reqwest::Client;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};
use support::{Contracts, TestClock, serve};

/// Tuesday 24 Nov 2026 11:47:13.250 ET, inside the XNYS session.
const NOW_MS: u64 = 1_795_538_833_250;
/// The DEMO perpetual.
const BTC: &str = "mock:perp:BTCUSD";

/// A minimal tenant indicator, as the docs' minimal example: it plots the
/// close minus the close `length` bars ago.
const SOURCE: &str = r#"use joseph_script_sdk::{Context, Declaration, Indicator, Input, Script, ScriptError, export_script};

/// Plots the close minus the close `length` bars ago.
#[derive(Default)]
pub struct Momentum;

impl Script for Momentum {
    fn declaration() -> Declaration {
        Declaration::new("")
            .title("Momentum")
            .input("length", Input::new(2).title("Length").minimum(1.0).maximum(500.0))
    }
}

impl Indicator for Momentum {
    fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {
        let length = ctx.inputs().length("length")?;
        let history = ctx.history();
        let value = (history.len() > length)
            .then(|| history[history.len() - 1].close - history[history.len() - 1 - length].close);
        ctx.plot("Momentum", value)
    }
}

export_script!(indicator: Momentum);
"#;

/// Serializes the sandbox settings reads of `ScriptsHost::start` across
/// the tests of this binary: the settings travel in the environment, as
/// they do in the service.
static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Returns the Market service's Python, or None (failing under
/// `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one.
fn python() -> Option<Vec<String>> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    let venv = project.join(".venv/bin/python");
    if venv.is_file() {
        return Some(vec![venv.display().to_string()]);
    }
    if Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        let project = project.display().to_string();
        return Some(vec![
            "uv".to_owned(),
            "run".to_owned(),
            "--frozen".to_owned(),
            "--project".to_owned(),
            project,
            "python".to_owned(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the Rust script tests"
    );
    eprintln!("skipping the Rust script tests: no Market Python environment");
    None
}

/// Returns the worker environment: no plugin packages, the Python
/// built-ins only, and the sources for `import joseph`.
fn worker_env() -> Vec<(String, String)> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    vec![
        (
            "JOSEPH_SCRIPT_PLUGIN_PACKAGES".to_owned(),
            "none".to_owned(),
        ),
        ("JOSEPH_SCRIPT_RUST_BUILTINS".to_owned(), "false".to_owned()),
        (
            "PYTHONPATH".to_owned(),
            project.join("src").display().to_string(),
        ),
    ]
}

/// Starts the DEMO market with `dir` as the Rust script sandbox.
async fn start(command: Vec<String>, dir: &Path) -> Arc<ScriptsHost> {
    let _guard = ENV_LOCK.lock().await;
    let sdk = Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk");
    // SAFETY: edition 2024 marks the environment mutable; `ENV_LOCK`
    // serializes every read `ScriptsHost::start` performs in this binary.
    unsafe {
        std::env::set_var(rust::DIR_ENV, dir);
        std::env::set_var(rust::SDK_ENV, sdk);
    }
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let settings = ScriptsSettings {
        worker: WorkerSettings {
            command,
            env: worker_env(),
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
        docker: Default::default(),
        wasm_dir: None,
        disabled: Vec::new(),
        required: Vec::new(),
    };
    let host = ScriptsHost::start(settings, Some(store)).await.unwrap();
    unsafe {
        std::env::remove_var(rust::DIR_ENV);
        std::env::remove_var(rust::SDK_ENV);
    }
    host
}

/// Serves the DEMO venue with `host`; returns the base URL.
async fn serve_demo(host: Arc<ScriptsHost>) -> String {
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
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    format!("http://{}", serve(app).await.0)
}

/// Posts `body` to `path` of `base` as tenant `t1`; returns status and JSON.
async fn post(base: &str, path: &str, body: &Value) -> (u16, Value) {
    let response = Client::new()
        .post(format!("{base}{path}"))
        .bearer_auth("token-1")
        .json(body)
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

/// Gets `path` of `base` as tenant `t1`; returns status and JSON.
async fn get(base: &str, path: &str) -> (u16, Value) {
    let response = Client::new()
        .get(format!("{base}{path}"))
        .bearer_auth("token-1")
        .send()
        .await
        .unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

/// Returns a fresh sandbox directory named `label`.
fn sandbox_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "joseph-scripts-rust-{label}-{}-{:?}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| elapsed.as_nanos())
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Returns the artifact path of the version whose stored hash is `hash`.
fn artifact(dir: &Path, hash: &str) -> PathBuf {
    dir.join("modules")
        .join(format!("{}.wasm", hash.trim_start_matches("sha256:")))
}

/// Accepts, validates, runs and versions a tenant Rust script: the stored
/// version carries the module's declaration, the artifact feeds the run
/// like a catalog module, and a removed artifact is rebuilt from source.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rust_scripts_join_the_scripts_api() {
    let Some(command) = python() else { return };
    let dir = sandbox_dir("run");
    let host = start(command, &dir).await;
    assert!(host.rust.enabled());
    let base = serve_demo(host).await;
    let contracts = Contracts::load();
    let body = json!({
        "script_id": "momentum-probe", "kind": "indicator", "name": "Momentum",
        "language": "rust", "source": SOURCE,
    });

    // Create: the version carries the module's declaration.
    let (status, saved) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 201, "{saved}");
    assert_eq!(saved["language"], json!("rust"));
    assert_eq!(saved["kind"], json!("indicator"));
    assert_eq!(saved["version"], json!(1));
    assert_eq!(saved["name"], json!("Momentum"), "the declaration names it");
    assert_eq!(saved["declared"], json!(true));
    assert_eq!(saved["inputs"]["length"]["default"], json!(2));
    assert_eq!(saved["defaults"]["length"], json!(2));
    assert_eq!(saved["overlay"], json!(true));
    let hash = saved["source_hash"].as_str().unwrap().to_owned();
    assert!(hash.starts_with("sha256:"), "{hash}");
    assert!(artifact(&dir, &hash).is_file(), "the artifact is stored");

    // Read it back, source and all.
    let (status, got) = get(&base, "/v1/scripts/momentum-probe").await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got["source"], json!(SOURCE));
    assert_eq!(got["source_hash"], json!(hash));
    let (status, listed) = get(&base, "/v1/scripts").await;
    assert_eq!(status, 200);
    assert!(
        listed["scripts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["script_id"] == "momentum-probe"),
        "{listed}"
    );

    // Validate compiles without saving.
    let (status, validated) = post(&base, "/v1/scripts/validate", &body).await;
    assert_eq!(status, 200, "{validated}");
    assert_eq!(validated["valid"], json!(true));
    assert_eq!(validated["kind"], json!("indicator"));
    assert_eq!(validated["executed"], json!(false));
    assert_eq!(validated["language"], json!("rust"));
    assert_eq!(validated["declaration"]["title"], json!("Momentum"));
    assert_eq!(validated["inputs"]["length"]["minimum"], json!(1));

    // Run: the compiled module plots like a catalog Wasm module.
    let run = json!({"instrument_id": BTC, "tf": "5m", "limit": 100});
    let (status, result) = post(&base, "/v1/scripts/momentum-probe/run", &run).await;
    assert_eq!(status, 200, "{result}");
    contracts.assert_valid("python-scripts", "ScriptResult", &result);
    assert_eq!(result["source_hash"], json!(hash));
    assert_eq!(result["plots"][0]["name"], json!("Momentum"));
    assert_eq!(
        result["plots"][0]["points"].as_array().map(Vec::len),
        Some(99),
        "one point per closed bar"
    );
    // A broken input fails in the guest, as the catalog modules do.
    let (status, failed) = post(
        &base,
        "/v1/scripts/momentum-probe/run",
        &json!({"instrument_id": BTC, "tf": "5m", "limit": 10, "inputs": {"length": 0}}),
    )
    .await;
    assert_eq!(status, 422, "{failed}");
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .starts_with("momentum-probe failed: "),
        "{failed}"
    );

    // A new version under its lock.
    let second = json!({
        "script_id": "momentum-probe", "kind": "indicator", "name": "Momentum",
        "language": "rust", "source": format!("{SOURCE}\n// tuned"),
        "expected_version": 1,
    });
    let (status, updated) = post(&base, "/v1/scripts/momentum-probe/versions", &second).await;
    assert_eq!(status, 201, "{updated}");
    assert_eq!(updated["version"], json!(2));
    let hash2 = updated["source_hash"].as_str().unwrap().to_owned();
    assert_ne!(hash2, hash, "the changed source is a new identity");
    // The stale lock conflicts.
    let (status, conflict) = post(&base, "/v1/scripts/momentum-probe/versions", &second).await;
    assert_eq!(status, 409, "{conflict}");
    assert_eq!(conflict["code"], json!("CONFLICT"));

    // A removed artifact is rebuilt from the stored source: a changed
    // input misses the result cache and loads the module again.
    std::fs::remove_file(artifact(&dir, &hash2)).unwrap();
    let (status, rebuilt) = post(
        &base,
        "/v1/scripts/momentum-probe/run",
        &json!({"instrument_id": BTC, "tf": "5m", "limit": 20, "inputs": {"length": 3}}),
    )
    .await;
    assert_eq!(status, 200, "{rebuilt}");
    assert!(
        artifact(&dir, &hash2).is_file(),
        "the rebuild stored it back"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Refuses the requests a Rust version may not carry, in the API's shapes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rust_scripts_refuse_bad_requests() {
    let Some(command) = python() else { return };
    let dir = sandbox_dir("refuse");
    let host = start(command, &dir).await;
    let base = serve_demo(host).await;
    let mut body = json!({
        "script_id": "probe", "kind": "indicator", "name": "Probe",
        "language": "rust", "source": SOURCE,
    });

    // The module's role must match the kind.
    body["kind"] = json!("strategy");
    let (status, mismatched) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{mismatched}");
    assert!(
        mismatched["message"]
            .as_str()
            .unwrap()
            .contains("strategy scripts must export the indicator role"),
        "{mismatched}"
    );

    // The Rust SDK has no library role.
    body["kind"] = json!("library");
    body["script_id"] = json!("lib-probe");
    let (status, library) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{library}");
    assert!(
        library["message"]
            .as_str()
            .unwrap()
            .starts_with("Rust scripts have no library role"),
        "{library}"
    );

    // A source that does not compile reports the compiler.
    body["kind"] = json!("indicator");
    body["script_id"] = json!("broken-probe");
    body["source"] = json!("fn main() { syntax error");
    let (status, broken) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{broken}");
    assert!(
        broken["message"]
            .as_str()
            .unwrap()
            .contains("the Rust script failed to build"),
        "{broken}"
    );

    // Unknown fields and the fields Rust cannot use.
    body["script_id"] = json!("probe");
    body["source"] = json!(SOURCE);
    body["bogus"] = json!(1);
    let (status, extra) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{extra}");
    assert!(
        extra["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["field"] == "body.bogus"
                && field["message"] == "Extra inputs are not permitted"),
        "{extra}"
    );
    body["bogus"] = Value::Null;
    body.as_object_mut().unwrap().remove("bogus");
    body["requests"] = json!({"htf": {}});
    let (status, requests) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{requests}");
    assert!(
        requests["message"]
            .as_str()
            .unwrap()
            .starts_with("Rust scripts read other series with Declaration::request"),
        "{requests}"
    );
    body.as_object_mut().unwrap().remove("requests");

    // The slug pattern, as FastAPI reports it.
    body["script_id"] = json!("Bad Id");
    let (status, slug) = post(&base, "/v1/scripts", &body).await;
    assert_eq!(status, 422, "{slug}");
    assert!(
        slug["field_errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|field| field["field"] == "body.script_id"),
        "{slug}"
    );

    // A language cannot change: a Python save onto a Rust script.
    let created = json!({
        "script_id": "momentum-probe", "kind": "indicator", "name": "Momentum",
        "language": "rust", "source": SOURCE,
    });
    let (status, _) = post(&base, "/v1/scripts", &created).await;
    assert_eq!(status, 201);
    let python_version = json!({
        "script_id": "momentum-probe", "kind": "indicator", "name": "Probe",
        "source": "import joseph_script\n\n\nclass Probe(joseph_script.Indicator):\n    \
                   ID = 'probe'\n\n    def on_bar(self, ctx):\n        \
                   ctx.plot('Close', ctx.bar['close'])\n",
        "expected_version": 1,
    });
    let (status, switched) = post(
        &base,
        "/v1/scripts/momentum-probe/versions",
        &python_version,
    )
    .await;
    assert_eq!(status, 422, "{switched}");
    assert!(
        switched["message"]
            .as_str()
            .unwrap()
            .contains("a script's language cannot change"),
        "{switched}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
