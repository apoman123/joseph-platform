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
    scripts::{
        ScriptsHost, ScriptsSettings, activations, docker::DockerSettings, python::WorkerSettings,
    },
};
use joseph_market_store::{BacktestRunStore, SqlStore};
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
/// (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one; the
/// environment it runs with comes from [`worker_env`].
fn python() -> Option<Vec<String>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("joseph-market-engine");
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
        "uv or a synced joseph-market-engine/.venv is required for the scripts tests"
    );
    eprintln!("skipping the scripts API tests: no Market Python environment");
    None
}

/// Returns the worker environment for the scripts API tests: the sources
/// for `import joseph` and Python-only built-ins (`scripts_goldens` covers
/// the Rust ones). The pool sets them on the process itself; the `env(1)`
/// prefix they used to travel in does not exist on Windows. [`probe_hash`]
/// replaces the `PYTHONPATH` entry.
fn worker_env() -> Vec<(String, String)> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    vec![
        (
            "PYTHONPATH".to_owned(),
            project.join("src").display().to_string(),
        ),
        ("JOSEPH_SCRIPT_RUST_BUILTINS".to_owned(), "false".to_owned()),
    ]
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
        docker: DockerSettings::default(),
        wasm_dir: None,
        disabled: Vec::new(),
        required: Vec::new(),
    };
    let host = ScriptsHost::start(settings, Some(store.clone()))
        .await
        .unwrap();
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse(&format!("{TOKEN}:t1:u1")).unwrap()),
            required: false,
        },
        instruments: Arc::new(StaticDirectory::new(venue.listings(NOW_MS))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        scripts: Some(host),
        runs: Some(store as Arc<dyn BacktestRunStore>),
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
        json!(1)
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

    // include_open refuses each strategy study, not the whole batch.
    let (status, mixed) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "1m", "limit": 100, "include_open": true,
                "runs": [{"script_id": "builtin:ema"}, {"script_id": "builtin:ema-trend-long"}],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{mixed}");
    assert!(mixed["results"][0]["error"].is_null(), "{mixed}");
    assert_eq!(
        mixed["results"][1]["error"],
        "provisional bars are supported only for indicators"
    );

    // A run reads up to 5,000 bars whatever JOSEPH_MAX_ANCHORED_BARS says
    // (the Rust service, like Python, does not bound scripts by it).
    let (status, long) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({"instrument_id": BTC, "tf": "1m", "limit": 5_000})),
            false,
        )
        .await;
    assert_eq!(status, 200, "{long}");
    assert!(long["bars_count"].as_u64().unwrap() > 2_000, "{long}");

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
    assert!(
        run["strategy"]["report"]["equity"].is_array(),
        "the host returns the Strategy Report: {run}"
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

    // Backtest settings are refused by anything but a strategy script.
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "initial_equity": 50_000
            })),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["message"].as_str()),
        (422, Some("only strategy scripts accept backtest settings")),
        "{refused}"
    );
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m",
                "strategy_properties": {"initial_capital": 5_000}
            })),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["message"].as_str()),
        (422, Some("only strategy scripts accept backtest settings")),
        "{refused}"
    );
    // Settings left at their defaults still run a non-strategy.
    let (status, run) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "initial_equity": 10_000
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{run}");
    // A strategy still accepts non-default backtest settings.
    let (status, run) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 500,
                "inputs": {"require_flow": false}, "initial_equity": 50_000
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{run}");
    // A batch refuses backtest settings per study, not the whole batch.
    let (status, mixed) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 500,
                "initial_equity": 50_000,
                "runs": [{"script_id": "builtin:ema"},
                         {"script_id": "builtin:ema-trend-long",
                          "inputs": {"require_flow": false}}],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{mixed}");
    assert_eq!(
        mixed["results"][0]["error"],
        "only strategy scripts accept backtest settings"
    );
    assert!(mixed["results"][1]["error"].is_null(), "{mixed}");

    // A strategy declaring another account currency needs the pair's rate
    // feed reaching the window; without one, the run is refused.
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 500,
                "inputs": {"require_flow": false},
                "strategy_properties": {"currency": "EUR"}
            })),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["code"].as_str()),
        (422, Some("MISSING_DATA")),
        "{refused}"
    );
    let message = refused["message"].as_str().unwrap_or_default();
    assert!(message.contains("no USD to EUR rates"), "{message}");
    // With the feed, the same strategy runs and converts: the fills stay
    // price-based while the account-currency numbers change. The position
    // stays small (10% of equity) so the converted margin never refuses
    // the entry that the plain run fills.
    let inputs = json!({"require_flow": false, "position_pct": 10});
    let (status, converted) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 500,
                "inputs": inputs,
                "strategy_properties": {"currency": "EUR"},
                "currency_rates": [
                    [NOW_MS - 300_000_000, 1.1],
                    [NOW_MS - 100_000_000, 1.2]
                ]
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{converted}");
    contracts.assert_valid("python-scripts", "ScriptResult", &converted);
    let (status, plain) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 500,
                "inputs": inputs
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{plain}");
    assert_eq!(converted["fills"], plain["fills"], "fills are price-based");
    assert_ne!(
        converted["metrics"]["net_profit"], plain["metrics"]["net_profit"],
        "the account currency should convert the net profit"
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

/// Writes the `hashprobe` plugin distribution under `root` with `helper`
/// as `hashprobe/helpers.py`.
fn write_probe(root: &std::path::Path, helper: &str) {
    let package = root.join("hashprobe");
    let info = root.join("hashprobe-1.0.dist-info");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&info).unwrap();
    std::fs::write(
        package.join("__init__.py"),
        "import joseph_script\nfrom hashprobe import helpers\n\n\n\
         class Probe(joseph_script.Indicator):\n    \"\"\"Plots a helper value.\"\"\"\n\n    \
         ID = \"probe\"\n\n    def on_bar(self, ctx):\n        \"\"\"Plots.\"\"\"\n        \
         ctx.plot(\"Probe\", helpers.VALUE)\n",
    )
    .unwrap();
    std::fs::write(package.join("helpers.py"), helper).unwrap();
    std::fs::write(
        info.join("METADATA"),
        "Metadata-Version: 2.1\nName: hashprobe\nVersion: 1.0\n",
    )
    .unwrap();
    std::fs::write(
        info.join("RECORD"),
        "hashprobe/__init__.py,,\nhashprobe/helpers.py,,\n",
    )
    .unwrap();
    std::fs::write(
        info.join("entry_points.txt"),
        "[joseph.scripts]\nhashprobe = hashprobe:Probe\n",
    )
    .unwrap();
}

/// Returns the source hash the catalog reports for the probe plugin when
/// the worker `command` also imports from `root`.
async fn probe_hash(command: &[String], root: &std::path::Path) -> String {
    let src = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine/src");
    // PYTHONPATH entries separate per platform (`:` on Unix, `;` on
    // Windows); `std::env::join_paths` applies the right rule.
    let probe = std::env::join_paths([root.as_os_str(), src.as_os_str()])
        .expect("the probe paths join")
        .to_string_lossy()
        .to_string();
    let with_path: Vec<(String, String)> = worker_env()
        .into_iter()
        .map(|(key, value)| {
            if key == "PYTHONPATH" {
                (key, probe.clone())
            } else {
                (key, value)
            }
        })
        .collect();
    let settings = ScriptsSettings {
        worker: WorkerSettings {
            command: command.to_vec(),
            env: with_path,
            processes: 1,
            timeout: Duration::from_secs(120),
            startup: Duration::from_secs(300),
        },
        strategy_interval: Duration::from_secs(3_600),
        activations_enabled: false,
        alert_interval: Duration::from_secs(3_600),
        execution_url: None,
        service_token: None,
        forward_signals: false,
        docker: DockerSettings::default(),
        wasm_dir: None,
        disabled: Vec::new(),
        required: Vec::new(),
    };
    let host = ScriptsHost::start(settings, None).await.unwrap();
    let entry = host.catalog.get("plugin:hashprobe:probe").unwrap();
    assert_eq!(entry.origin, "plugin");
    entry.source_hash.clone()
}

/// Detects a plugin code change without a version bump (the hash covers
/// the distribution's source, not only its version).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_hash_follows_its_source() {
    let Some(command) = python() else { return };
    let root = std::env::temp_dir().join(format!("joseph-hashprobe-{}", std::process::id()));
    write_probe(&root, "VALUE = 1.0\n");
    let first = probe_hash(&command, &root).await;
    let same = probe_hash(&command, &root).await;
    write_probe(&root, "VALUE = 2.0\n");
    let changed = probe_hash(&command, &root).await;
    let _ = std::fs::remove_dir_all(&root);
    assert_eq!(first, same);
    assert_ne!(first, changed);
}

/// Returns `count` synthetic one-minute bar records.
fn synthetic_bars(count: i64) -> Vec<Value> {
    (0..count)
        .map(|index| {
            let close = 100.0 + (index as f64 * 0.37).sin() * 5.0 + index as f64 * 0.01;
            json!({
                "time_ms": index * 60_000, "end_ms": (index + 1) * 60_000, "is_final": true,
                "open": close - 0.5, "high": close + 1.0, "low": close - 1.0, "close": close,
                "volume": 10.0 + index as f64, "quote_turnover": null, "trade_count": null,
                "taker_buy_volume": null, "taker_buy_method": null,
            })
        })
        .collect()
}

/// A run bundle of the built-in EMA over `bars`.
fn ema_bundle(bars: &[Value], defaults: &serde_json::Map<String, Value>) -> Value {
    let mut inputs = defaults.clone();
    inputs.insert("length".into(), json!(20));
    json!({
        "kind": "indicator", "instrument": {"instrument_id": BTC, "as_of_ms": 1},
        "bars": bars, "instrument_id": BTC, "timeframe": "1m", "extra_series": {},
        "inputs": inputs, "initial_equity": 10_000.0, "commission_bps": 0.0,
        "slippage_bps": 0.0, "overlay": true,
    })
}

/// INCREMENTAL catalog indicators resume from the worker's snapshot (sent
/// to the host and back as base64 of its raw pickle) and match a complete
/// run; exact repeats are cache hits, and a revised closed bar runs from
/// the first bar.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incremental_catalog_runs_resume_exactly() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let host = served.v1.scripts.clone().unwrap();
    let entry = host.resolve("t1", "builtin:ema", None).await.unwrap();
    let bars = synthetic_bars(400);
    let run = |bars: &[Value], cache: bool| {
        let (host, entry, bundle) = (&host, &entry, ema_bundle(bars, &entry.defaults));
        async move { host.execute("t1", entry, bundle, cache).await.unwrap() }
    };
    let evaluated = || host.catalog_cache.stats().evaluated_bars;
    let first = run(&bars[..300], true).await;
    assert!(first.get("_checkpoint").is_none());
    assert!(first.get("_evaluated_bars").is_none());
    assert_eq!(evaluated(), 300);
    assert_eq!(run(&bars[..300], true).await, first);
    assert_eq!(host.catalog_cache.stats().hits, 1);
    // Two appended bars replay the last old bar and the two new ones.
    let resumed = run(&bars[..302], true).await;
    assert_eq!(evaluated(), 303);
    assert_eq!(resumed, run(&bars[..302], false).await);
    // A changed provisional bar replays one bar.
    let mut revised = bars.clone();
    revised[301]["close"] = json!(150.0);
    let provisional = run(&revised[..302], true).await;
    assert_eq!(evaluated(), 304);
    assert_eq!(provisional, run(&revised[..302], false).await);
    // A revised closed bar runs every bar again.
    revised[10]["close"] = json!(1.0);
    let full = run(&revised[..303], true).await;
    assert_eq!(evaluated(), 304 + 303);
    assert_eq!(full, run(&revised[..303], false).await);
}

/// A batch study naming the etag its client holds gets a patch that
/// rebuilds the new result, or `{}` when unchanged; another tenant's etag,
/// or an unknown one, gets the whole result (Python `_delivery`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn batch_studies_patch_the_result_the_client_holds() {
    use joseph_market_engine::scripts::{
        delta,
        models::{ScriptBatchItem, ScriptResult},
    };
    let Some(command) = python() else { return };
    let served = start(command).await;
    let host = served.v1.scripts.clone().unwrap();
    let (status, batch) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 200, "include_open": true,
                "runs": [{"script_id": "builtin:ema"}],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{batch}");
    let held = batch["results"][0]["result"].clone();
    let tag = batch["results"][0]["etag"].as_str().unwrap().to_owned();
    let item = |base: &str| ScriptBatchItem {
        script_id: "builtin:ema".into(),
        version: None,
        inputs: serde_json::Map::new(),
        base_etag: Some(base.to_owned()),
    };
    let same: ScriptResult = serde_json::from_value(held.clone()).unwrap();
    let unchanged = host.delivery("t1", &item(&tag), same.clone());
    assert_eq!(unchanged.patch, Some(serde_json::Map::new()));
    assert!(unchanged.result.is_none());
    assert_eq!(unchanged.etag.as_deref(), Some(tag.as_str()));
    // The provisional bar moves: a small patch rebuilds the result.
    let mut moved = held.clone();
    let points = moved["plots"][0]["points"].as_array_mut().unwrap();
    let last = points.len() - 1;
    points[last]["value"] = json!(12_345.5);
    let moved: ScriptResult = serde_json::from_value(moved).unwrap();
    let patched = host.delivery("t1", &item(&tag), moved.clone());
    let patch = patched.patch.expect("a patch");
    assert!(patched.result.is_none());
    let rebuilt = delta::apply(&held, &patch).unwrap();
    assert!(delta::same(
        &rebuilt,
        &serde_json::to_value(&moved).unwrap()
    ));
    assert_ne!(patched.etag.as_deref(), Some(tag.as_str()));
    // Another tenant's etag and an unknown one get the whole result.
    let foreign = host.delivery("t2", &item(&tag), moved);
    assert!(foreign.patch.is_none() && foreign.result.is_some());
    let unknown = host.delivery("t1", &item(&"0".repeat(32)), same);
    assert!(unknown.patch.is_none() && unknown.result.is_some());
}

/// A persisted strategy run keeps its history row: the run answers with
/// its id, the history routes read, scope and delete it, and anything
/// that is not a strategy refuses persistence.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn persisted_strategy_runs_read_back_from_the_history() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let contracts = Contracts::load();

    // An indicator that asks to persist is refused.
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({"instrument_id": BTC, "tf": "5m", "persist": true})),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["message"].as_str()),
        (422, Some("only strategy scripts accept run persistence")),
        "{refused}"
    );

    // A persisted strategy run answers with its history id.
    let (status, run) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({"instrument_id": BTC, "tf": "5m", "limit": 300,
                        "inputs": {"require_flow": false}, "persist": true})),
            false,
        )
        .await;
    assert_eq!(status, 200, "{run}");
    let run_id = run["run_id"].as_str().unwrap().to_owned();
    assert!(run_id.starts_with("run_") && run_id.len() == 20, "{run_id}");

    // The history lists the run newest first.
    let (status, listing) = served.call(Method::GET, "/v1/backtests", None, false).await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "BacktestRunList", &listing);
    let [item] = listing["runs"].as_array().unwrap().as_slice() else {
        panic!("{listing}")
    };
    assert_eq!(item["run_id"], json!(run_id));
    assert_eq!(item["script_id"], json!("builtin:ema-trend-long"));
    assert_eq!(item["language"], json!("python"));
    assert_eq!(item["instrument_id"], json!(BTC));
    assert_eq!(item["timeframe"], json!("5m"));

    // The full run keeps its settings, inputs, summary and report.
    let path = format!("/v1/backtests/{run_id}");
    let (status, stored) = served.call(Method::GET, &path, None, false).await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "BacktestRun", &stored);
    assert_eq!(stored["settings"]["limit"], json!(300));
    assert_eq!(stored["settings"]["initial_equity"], json!(10_000.0));
    assert_eq!(stored["inputs"], json!({"require_flow": false}));
    assert!(!stored["summary"].as_object().unwrap().is_empty());
    assert!(
        stored["report"]["report"]["equity"].is_array(),
        "the stored report is the Strategy Report: {stored}"
    );

    // An unknown id is a 404, and deleting removes the row once.
    let (status, _) = served
        .call(Method::GET, "/v1/backtests/run_missing", None, false)
        .await;
    assert_eq!(status, 404);
    let (status, _) = served.call(Method::DELETE, &path, None, false).await;
    assert_eq!(status, 204);
    let (status, _) = served.call(Method::GET, &path, None, false).await;
    assert_eq!(status, 404);
}

/// A persisted batch keeps every strategy study in the history: the
/// sweep's runs answer with their ids, the history lists them, and a
/// study that is not a strategy refuses persistence on its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persisted_batch_keeps_every_study_in_the_history() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let contracts = Contracts::load();

    // The sweep: the same strategy over two input grids, persisted.
    let (status, batch) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 300, "persist": true,
                "runs": [
                    {"script_id": "builtin:ema-trend-long",
                     "inputs": {"require_flow": false}},
                    {"script_id": "builtin:ema-trend-long",
                     "inputs": {"require_flow": true}},
                ],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{batch}");
    contracts.assert_valid("python-scripts", "ScriptBatchResult", &batch);
    let results = batch["results"].as_array().unwrap();
    assert_eq!(results.len(), 2);
    let mut ids = Vec::new();
    for entry in results {
        assert!(entry["error"].is_null(), "{entry}");
        let run_id = entry["result"]["run_id"]
            .as_str()
            .unwrap_or_else(|| panic!("the study answers with its id: {entry}"))
            .to_owned();
        assert!(run_id.starts_with("run_") && run_id.len() == 20, "{run_id}");
        ids.push(run_id);
    }
    assert_ne!(ids[0], ids[1], "each study keeps its own row");

    // The history lists both runs, newest first.
    let (status, listing) = served.call(Method::GET, "/v1/backtests", None, false).await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "BacktestRunList", &listing);
    let runs = listing["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2, "{listing}");
    let listed: Vec<&str> = runs
        .iter()
        .map(|run| run["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(listed.len(), 2);
    for id in &ids {
        assert!(listed.contains(&id.as_str()), "{id} missing: {listing}");
    }

    // A study that is not a strategy refuses persistence on its own.
    let (status, mixed) = served
        .call(
            Method::POST,
            "/v1/scripts/run-batch",
            Some(json!({
                "instrument_id": BTC, "tf": "5m", "limit": 300, "persist": true,
                "runs": [{"script_id": "builtin:ema"},
                         {"script_id": "builtin:ema-trend-long"}],
            })),
            false,
        )
        .await;
    assert_eq!(status, 200, "{mixed}");
    assert!(
        mixed["results"][0]["error"] == json!("only strategy scripts accept run persistence"),
        "{mixed}"
    );
    assert!(
        mixed["results"][1]["error"].is_null(),
        "the strategy study still runs: {mixed}"
    );
}

/// A strategy run naming a benchmark carries the comparison analytics,
/// and anything that is not a strategy refuses a benchmark.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_benchmark_run_compares_against_its_symbol() {
    let Some(command) = python() else { return };
    let served = start(command).await;

    // An indicator that names a benchmark is refused.
    let (status, refused) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema/run",
            Some(json!({"instrument_id": BTC, "tf": "5m",
                        "benchmark_instrument": "mock:perp:ETHUSD"})),
            false,
        )
        .await;
    assert_eq!(
        (status, refused["message"].as_str()),
        (422, Some("only strategy scripts accept backtest settings")),
        "{refused}"
    );

    // A strategy run against a benchmark carries its analytics.
    let (status, run) = served
        .call(
            Method::POST,
            "/v1/scripts/builtin:ema-trend-long/run",
            Some(json!({"instrument_id": BTC, "tf": "5m", "limit": 300,
                        "inputs": {"require_flow": false},
                        "benchmark_instrument": "mock:perp:ETHUSD"})),
            false,
        )
        .await;
    assert_eq!(status, 200, "{run}");
    let bench = &run["strategy"]["report"]["benchmark"];
    assert_eq!(bench["instrument"], json!("mock:perp:ETHUSD"));
    let report = &run["strategy"]["report"];
    assert_eq!(
        bench["equity"].as_array().map(Vec::len),
        report["equity"].as_array().map(Vec::len),
        "the benchmark tracks the run's closed bars"
    );
    assert!(bench["beta"].is_f64(), "the benchmark moves: {bench}");
}
