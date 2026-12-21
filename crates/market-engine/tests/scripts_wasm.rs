// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Wasm catalog scripts: Rust guests of `crates/script-sdk/guests`, built
//! offline for `wasm32-unknown-unknown`, installed from
//! `JOSEPH_SCRIPT_WASM_DIR` next to the Python catalog and run through the
//! scripts API on the DEMO venue: listing, runs of each role, a filter
//! scan, failures, the module hash, disabled and required ids.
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
    scripts::{ScriptsHost, ScriptsSettings, python::WorkerSettings},
};
use joseph_market_store::SqlStore;
use joseph_script_runner::guest_build::{GuestBuild, Toolchain, build_guests};
use reqwest::Client;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, OnceLock},
    time::Duration,
};
use support::{Contracts, TestClock, serve};

/// Tuesday 24 Nov 2026 11:47:13.250 ET, inside the XNYS session.
const NOW_MS: u64 = 1_795_538_833_250;
/// The DEMO perpetual.
const BTC: &str = "mock:perp:BTCUSD";

/// Returns the built guest modules by library name, building them once.
fn guests() -> &'static BTreeMap<String, Vec<u8>> {
    static GUESTS: OnceLock<BTreeMap<String, Vec<u8>>> = OnceLock::new();
    GUESTS.get_or_init(|| {
        let manifest =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk/guests/Cargo.toml");
        let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("script-guests");
        let request = GuestBuild::new(manifest, target).toolchain(Toolchain::Current);
        build_guests(&request)
            .unwrap_or_else(|error| panic!("building the guests failed: {error}"))
            .into_iter()
            .map(|artifact| (artifact.name, std::fs::read(&artifact.path).unwrap()))
            .collect()
    })
}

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
        "uv or a synced joseph-market-engine/.venv is required for the Wasm script tests"
    );
    eprintln!("skipping the Wasm script tests: no Market Python environment");
    None
}

/// Returns the worker environment for the Wasm tests: no plugin packages,
/// the Python built-ins only, and the sources for `import joseph`. The
/// pool sets them on the process itself; the `env(1)` prefix they used to
/// travel in does not exist on Windows.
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

/// Writes the indicator, filter and strategy guests and a broken module
/// into a fresh directory named `label`; returns it.
fn module_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("joseph-wasm-{label}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let modules = guests();
    for (name, file) in [
        ("guest_indicator_ema", "ema.wasm"),
        ("guest_indicator_correlation", "correlation.wasm"),
        ("guest_filter_trend", "trend.wasm"),
        ("guest_strategy_cross", "cross.wasm"),
        ("guest_strategy_htf", "htf.wasm"),
        ("guest_limits_probe", "probe.wasm"),
    ] {
        std::fs::write(dir.join(file), &modules[name]).unwrap();
    }
    std::fs::write(dir.join("broken.wasm"), b"not wasm").unwrap();
    std::fs::write(dir.join("notes.txt"), b"ignored").unwrap();
    dir
}

/// Returns scripts settings with `command`, the modules of `dir`, and the
/// `disabled` and `required` ids.
fn settings(
    command: Vec<String>,
    dir: &Path,
    disabled: &[&str],
    required: &[&str],
) -> ScriptsSettings {
    let mut settings = ScriptsSettings::with_worker(WorkerSettings {
        command,
        env: worker_env(),
        processes: 2,
        timeout: Duration::from_secs(120),
        startup: Duration::from_secs(300),
    });
    settings.wasm_dir = Some(dir.to_owned());
    settings.disabled = disabled.iter().map(|id| (*id).to_owned()).collect();
    settings.required = required.iter().map(|id| (*id).to_owned()).collect();
    settings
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

/// Lists, runs and scans with Wasm catalog scripts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wasm_scripts_join_the_catalog_and_run() {
    let Some(command) = python() else { return };
    let dir = module_dir("run");
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let host = ScriptsHost::start(
        settings(command, &dir, &["plugin:wasm:rust_sma_cross_strategy"], &[]),
        Some(store),
    )
    .await
    .unwrap();
    let ema = host.catalog.get("plugin:wasm:rust_ema").unwrap();
    let digest: String = Sha256::digest(&guests()["guest_indicator_ema"])
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(ema.source_hash, digest);
    let base = serve_demo(host).await;
    let contracts = Contracts::load();

    let catalog: Value = Client::new()
        .get(format!("{base}/v1/scripts/catalog"))
        .bearer_auth("token-1")
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    contracts.assert_valid("python-scripts", "CatalogList", &catalog);
    let listed = catalog["scripts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["script_id"] == "plugin:wasm:rust_ema")
        .unwrap();
    assert_eq!(
        (
            &listed["origin"],
            &listed["package"],
            &listed["source_available"]
        ),
        (&json!("plugin"), &json!("ema.wasm"), &json!(false))
    );
    assert_eq!(listed["inputs"]["length"]["minimum"], json!(1));
    let failure = &catalog["failures"][0];
    assert_eq!(
        (&failure["entry_point"], &failure["distribution"]),
        (&json!("wasm"), &json!("broken.wasm"))
    );
    assert_eq!(catalog["failures"].as_array().map(Vec::len), Some(1));

    let run = json!({"instrument_id": BTC, "tf": "5m", "limit": 100});
    let (status, result) = post(&base, "/v1/scripts/plugin:wasm:rust_ema/run", &run).await;
    assert_eq!(status, 200, "{result}");
    contracts.assert_valid("python-scripts", "ScriptResult", &result);
    assert_eq!(result["source_hash"], json!(digest));
    assert_eq!(
        result["plots"][0]["points"].as_array().map(Vec::len),
        Some(99)
    );

    let (status, refused) = post(
        &base,
        "/v1/scripts/plugin:wasm:rust_sma_cross_strategy/run",
        &run,
    )
    .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (422, Some("UNSUPPORTED"))
    );

    let (status, failed) = post(
        &base,
        "/v1/scripts/plugin:wasm:rust_ema/run",
        &json!({"instrument_id": BTC, "tf": "5m", "limit": 100, "inputs": {"length": 0}}),
    )
    .await;
    assert_eq!(status, 422, "{failed}");
    assert!(
        failed["message"]
            .as_str()
            .unwrap()
            .starts_with("plugin:wasm:rust_ema failed: "),
        "{failed}"
    );

    let (status, panicked) = post(
        &base,
        "/v1/scripts/plugin:wasm:limits_probe/run",
        &json!({"instrument_id": BTC, "tf": "5m", "limit": 5, "inputs": {"mode": "panic"}}),
    )
    .await;
    assert_eq!(status, 422, "{panicked}");
    contracts.assert_valid("common", "ErrorResponse", &panicked);
    let diagnostic = &panicked["diagnostics"][0];
    let source = include_str!("../../script-sdk/guests/limits-probe/src/lib.rs");
    let line = source
        .lines()
        .position(|text| text.contains("probe panic requested"))
        .unwrap()
        + 1;
    assert_eq!(
        (
            &diagnostic["line"],
            &diagnostic["code"],
            &panicked["console"]
        ),
        (&json!(line), &json!("GuestPanic"), &Value::Null),
        "{panicked}"
    );
    assert_eq!(diagnostic["message"], panicked["message"]);

    let (status, job) = post(
        &base,
        "/v1/script-scans",
        &json!({"venue": "mock", "market_type": "perp", "history_bars": 50, "tf": "5m",
                "conditions": [{"script_id": "plugin:wasm:rust_above_average",
                                "inputs": {"length": 10}}]}),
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
        job = Client::new()
            .get(format!("{base}{path}"))
            .bearer_auth("token-1")
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
    }
    assert_eq!(job["status"], "complete", "{job}");
    contracts.assert_valid("python-scripts", "ScanJob", &job);
    assert_eq!(job["total"], 3);
    assert!(job["errors"].as_array().unwrap().is_empty(), "{job}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs a Wasm strategy and refuses a host whose required id did not load.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wasm_strategies_simulate_and_required_ids_must_load() {
    let Some(command) = python() else { return };
    let dir = module_dir("required");
    let missing = ScriptsHost::start(
        settings(command.clone(), &dir, &[], &["plugin:wasm:rust_nothing"]),
        None,
    )
    .await;
    assert!(
        missing
            .err()
            .is_some_and(|err| err.to_string().contains("plugin:wasm:rust_nothing"))
    );
    let host = ScriptsHost::start(
        settings(command, &dir, &[], &["plugin:wasm:rust_sma_cross_strategy"]),
        None,
    )
    .await
    .unwrap();
    let base = serve_demo(host).await;
    let (status, result) = post(
        &base,
        "/v1/scripts/plugin:wasm:rust_sma_cross_strategy/run",
        &json!({"instrument_id": BTC, "tf": "5m", "limit": 300}),
    )
    .await;
    assert_eq!(status, 200, "{result}");
    Contracts::load().assert_valid("python-scripts", "ScriptResult", &result);
    assert_eq!(result["kind"], "strategy");
    assert_eq!(
        result["metrics"]["fill_count"].as_f64(),
        result["fills"].as_array().map(|fills| fills.len() as f64)
    );
    assert!(
        result["strategy"]["report"]["all"]["total_trades"].is_u64(),
        "the host returns the Strategy Report: {result}"
    );
    assert!(
        result.get("backtest").is_none(),
        "the record stays internal"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Checks that a Wasm strategy declaring a request has the series fetched
/// by the host and consumed: the catalog lists the request, and the run
/// fills on the higher timeframe's direction.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wasm_strategies_read_declared_requests() {
    let Some(command) = python() else { return };
    let dir = module_dir("htf");
    let host = ScriptsHost::start(
        settings(
            command,
            &dir,
            &[],
            &["plugin:wasm:rust_htf_filter_strategy"],
        ),
        None,
    )
    .await
    .unwrap();
    let entry = host
        .catalog
        .get("plugin:wasm:rust_htf_filter_strategy")
        .expect("the HTF strategy is in the catalog");
    assert_eq!(
        entry
            .requests
            .get("htf")
            .and_then(|request| request.get("tf")),
        Some(&json!("4h"))
    );
    let base = serve_demo(host).await;
    let (status, result) = post(
        &base,
        "/v1/scripts/plugin:wasm:rust_htf_filter_strategy/run",
        &json!({"instrument_id": BTC, "tf": "1h", "limit": 200, "initial_equity": 1_000_000}),
    )
    .await;
    assert_eq!(status, 200, "{result}");
    Contracts::load().assert_valid("python-scripts", "ScriptResult", &result);
    assert_eq!(result["kind"], "strategy");
    let fills = result["metrics"]["fill_count"].as_f64().unwrap_or(0.0);
    assert!(
        fills >= 1.0,
        "the 4h request should drive an entry: {result}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Checks that an indicator guest declaring a peer-symbol request has the
/// second symbol fetched by the host and paired bar by bar: the catalog
/// lists the request, the run feeds the `correlation` built-in the chart's
/// and the peer's aligned closes, the warm-up stays missing and every value
/// stays within [-1, 1].
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn wasm_indicators_pair_a_second_symbol() {
    let Some(command) = python() else { return };
    let dir = module_dir("peer");
    let host = ScriptsHost::start(
        settings(command, &dir, &[], &["plugin:wasm:rust_correlation"]),
        None,
    )
    .await
    .unwrap();
    let entry = host
        .catalog
        .get("plugin:wasm:rust_correlation")
        .expect("the correlation guest is in the catalog");
    let peer = entry
        .requests
        .get("peer")
        .expect("the guest declares the peer request");
    assert_eq!(
        peer.get("instrument_id"),
        Some(&json!("mock:perp:ETHUSD")),
        "the catalog lists the peer symbol: {peer}"
    );
    assert_eq!(
        peer.get("tf"),
        Some(&json!("1h")),
        "the peer request runs at the chart's resolution: {peer}"
    );
    assert_eq!(
        peer.get("limit").and_then(Value::as_u64),
        Some(500),
        "the request bounds itself to five hundred bars: {peer}"
    );
    let base = serve_demo(host).await;
    let (status, result) = post(
        &base,
        "/v1/scripts/plugin:wasm:rust_correlation/run",
        &json!({"instrument_id": BTC, "tf": "1h", "limit": 200}),
    )
    .await;
    assert_eq!(status, 200, "{result}");
    Contracts::load().assert_valid("python-scripts", "ScriptResult", &result);
    let plots = result["plots"].as_array().expect("one plot");
    assert_eq!(plots.len(), 1, "{result}");
    assert_eq!(plots[0]["name"], json!("Correlation"));
    let points = plots[0]["points"].as_array().expect("the points");
    // The 200 fetched hourly bars, the one holding the clock's minute still
    // forming and left out.
    assert_eq!(points.len(), 199, "{result}");
    // The length-20 warm-up is missing; every window after it computes.
    assert!(
        points[..19].iter().all(|point| point["value"].is_null()),
        "the warm-up stays missing: {result}"
    );
    let values: Vec<f64> = points[19..]
        .iter()
        .map(|point| {
            point["value"]
                .as_f64()
                .expect("a value once the window is full")
        })
        .collect();
    assert!(
        values.iter().all(|value| (-1.0..=1.0).contains(value)),
        "a correlation stays within [-1, 1]: {result}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}
