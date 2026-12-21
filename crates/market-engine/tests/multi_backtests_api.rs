// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The multi-backtest API (`/v1/backtests/multi`) on the DEMO app,
//! replaying the Python service's
//! `tests/integration/api/test_multi_backtests_api.py` case for case
//! and the store-level `tests/unit/scripts/test_multi_runs.py` rules:
//! the batch runs as a background job on the app's runtime; the tests
//! poll the run until it leaves pending or running. DEMO builds no
//! CoinGecko or licensed S&P 500 source, so a dynamic preset fails the
//! job with its error entry instead of the HTTP call.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::StaticDirectory,
        multi_backtests::{
            MultiRunRow, MultiRunStore, MultiRuns, SqlMultiRuns, sequential_id_source,
        },
    },
    app_with,
    demo::{self, DemoVenue},
    groups::{GroupResolver, Groups},
    scripts::{ScriptsHost, ScriptsSettings, docker::DockerSettings, python::WorkerSettings},
    watchlists::Watchlists,
};
use joseph_market_store::{BacktestRunStore, SqlStore};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use support::{TestClock, serve};

/// Tuesday 24 Nov 2026 11:47:13.250 ET, the fixed DEMO clock.
const NOW_MS: u64 = 1_795_277_530_000;
/// The mock perp instruments the DEMO registry lists.
const BTC: &str = "mock:perp:BTCUSD";
/// The second mock perp instrument.
const ETH: &str = "mock:perp:ETHUSD";
/// A DEMO id no instrument carries.
const MISSING: &str = "mock:perp:NOSUCHINSTRUMENT";
/// The catalog strategy the tests pin.
const SCRIPT: &str = "builtin:ema-trend-long";
/// Distinct database file names, so parallel tests do not collide.
static DATABASES: AtomicU64 = AtomicU64::new(0);

/// Returns the command that starts the Market service's Python, or None
/// (failing under `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one.
fn python() -> Option<Vec<String>> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let project = root.join("joseph-market-engine");
    for venv in [
        project.join(".venv/Scripts/python.exe"),
        project.join(".venv/bin/python"),
    ] {
        if venv.is_file() {
            return Some(vec![venv.display().to_string()]);
        }
    }
    if Command::new("uv")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
    {
        return Some(vec![
            "uv".to_owned(),
            "run".to_owned(),
            "--frozen".to_owned(),
            "--project".to_owned(),
            project.display().to_string(),
            "python".to_owned(),
        ]);
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "uv or a synced joseph-market-engine/.venv is required for the multi-backtest tests"
    );
    eprintln!("skipping the multi-backtest tests: no Market Python environment");
    None
}

/// Returns the worker environment for the scripts tests: the sources
/// for `import joseph` and Python-only built-ins.
fn worker_env() -> Vec<(String, String)> {
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../joseph-market-engine");
    vec![(
        "PYTHONPATH".to_owned(),
        project.join("src").display().to_string(),
    )]
}

/// Connects one migrated file database shared by the engine store and
/// the multi-run pool, and returns both handles plus the URL.
async fn database() -> (Arc<SqlStore>, Arc<SqlMultiRuns>, String) {
    let unique = DATABASES.fetch_add(1, Ordering::SeqCst);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let path = std::env::temp_dir().join(format!(
        "joseph_multi_api_{}_{}_{}.db",
        std::process::id(),
        stamp,
        unique
    ));
    let url = format!("sqlite:///{}", path.display());
    let store = Arc::new(SqlStore::connect(&url).await.unwrap());
    store.migrate().await.unwrap();
    let multi = Arc::new(
        SqlMultiRuns::connect(&url, i64::try_from(NOW_MS).unwrap())
            .await
            .unwrap(),
    );
    (store, multi, url)
}

/// A served DEMO market with the multi-backtest API on it.
struct Served {
    /// Base URL.
    base: String,
    /// HTTP client.
    http: Client,
}

impl Served {
    /// Sends `method path` with the optional token and JSON body.
    async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> (u16, Value) {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if let Some(body) = body {
            request = request.json(&body);
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        let parsed = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap()
        };
        (status, parsed)
    }

    /// Launches a multi-run and checks the 202.
    async fn launch(&self, token: &str, body: Value) -> Value {
        let (status, launch) = self
            .send(Method::POST, "/v1/backtests/multi", Some(token), Some(body))
            .await;
        assert_eq!(status, 202, "{launch}");
        assert!(launch["run_id"].as_str().unwrap().starts_with("mrun_"));
        assert_eq!(launch["status"], json!("pending"));
        launch
    }

    /// Polls a multi-run until it leaves pending or running.
    async fn wait(&self, token: &str, run_id: &str) -> Value {
        let path = format!("/v1/backtests/multi/{run_id}");
        let mut run = Value::Null;
        for _ in 0..4000 {
            let (status, read) = self.send(Method::GET, &path, Some(token), None).await;
            assert_eq!(status, 200);
            run = read;
            let status = run["status"].as_str().unwrap_or_default();
            if status != "pending" && status != "running" {
                return run;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the multi-run never finished: {run}");
    }
}

/// Starts the DEMO market with the scripts API and the multi-backtest
/// routes on one file database.
async fn start(command: Vec<String>) -> Served {
    let clock = TestClock::at(NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let (store, multi_store, _url) = database().await;
    let directory = Arc::new(StaticDirectory::new(venue.listings(NOW_MS)));
    let groups = Arc::new(Groups::new(
        store.clone(),
        clock.clone(),
        directory.clone(),
        None,
        None,
    ));
    let watchlists = Arc::new(Watchlists::new(store.clone(), clock.clone()));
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
    let multi = Arc::new(MultiRuns::with_ids(
        multi_store,
        clock.clone(),
        Some(groups.clone() as Arc<dyn GroupResolver>),
        Some(watchlists.clone()),
        sequential_id_source(),
    ));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(
                StaticTokens::parse("alpha:tenant-01:user-01,beta:tenant-02:user-02").unwrap(),
            ),
            required: false,
        },
        instruments: directory,
        scripts: Some(host),
        runs: Some(store.clone() as Arc<dyn BacktestRunStore>),
        groups: Some(groups),
        watchlists: Some(watchlists),
        multi_runs: Some(multi),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    // The lib.rs router merge already serves this module's routes over
    // the v1 services; the test app is the merged router itself.
    let (app, _v1) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    Served {
        base: format!("http://{addr}"),
        http: Client::new(),
    }
}

/// One bad instrument yields a partial batch, never a 5xx (Python
/// `test_a_failing_instrument_stays_an_error_entry`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failing_instrument_stays_an_error_entry() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "instrument_ids": [BTC, ETH, MISSING]}),
        )
        .await;
    let run_id = launch["run_id"].as_str().unwrap().to_owned();
    let run = served.wait("alpha", &run_id).await;
    assert_eq!(run["status"], json!("complete"), "{:?}", run.get("error"));
    let outcomes = run["outcomes"].as_array().unwrap();
    let ids: Vec<&str> = outcomes
        .iter()
        .map(|item| item["instrument_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [BTC, ETH, MISSING]);
    let failed = &outcomes[2];
    assert!(failed["result"].is_null());
    assert!(
        failed["error"]
            .as_str()
            .is_some_and(|text| !text.is_empty())
    );
    assert!(failed["run_id"].is_null());
    let kept: Vec<&Value> = outcomes
        .iter()
        .filter(|item| !item["result"].is_null())
        .collect();
    assert_eq!(kept.len(), 2);
    assert!(!run["aggregate"].is_null());
    assert_eq!(run["resolution"]["selected"], json!([BTC, ETH, MISSING]));
    for item in &kept {
        let kept_id = item["run_id"].as_str().unwrap();
        let (status, single) = served
            .send(
                Method::GET,
                &format!("/v1/backtests/{kept_id}"),
                Some("alpha"),
                None,
            )
            .await;
        assert_eq!(status, 200);
        assert_eq!(single["instrument_id"], item["instrument_id"]);
    }
}

/// A user group and a watchlist resolve within the caller's tenant
/// (Python `test_groups_and_watchlists_expand_the_selection`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn groups_and_watchlists_expand_the_selection() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let (status, group) = served
        .send(
            Method::POST,
            "/v1/instrument-groups",
            Some("alpha"),
            Some(json!({"name": "Perp pair", "instrument_ids": [BTC, ETH]})),
        )
        .await;
    assert_eq!(status, 201, "{group}");
    let group_id = group["group_id"].as_str().unwrap().to_owned();
    let (status, watchlist) = served
        .send(
            Method::POST,
            "/v1/watchlists",
            Some("alpha"),
            Some(json!({"name": "Perps", "sections": [{"title": "", "instrument_ids": [ETH]}]})),
        )
        .await;
    assert_eq!(status, 201, "{watchlist}");
    let watchlist_id = watchlist["watchlist_id"].as_str().unwrap().to_owned();
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "group_ids": [group_id], "watchlist_ids": [watchlist_id]}),
        )
        .await;
    let run = served
        .wait("alpha", launch["run_id"].as_str().unwrap())
        .await;
    assert_eq!(run["status"], json!("complete"), "{:?}", run.get("error"));
    let resolution = &run["resolution"];
    assert_eq!(resolution["selected"], json!([BTC, ETH]));
    assert_eq!(resolution["groups"][0]["group_id"], json!(group_id));
    assert_eq!(resolution["groups"][0]["instrument_ids"], json!([BTC, ETH]));
    assert!(resolution["groups"][0]["resolved_at_ms"].is_number());
    assert_eq!(resolution["watchlists"][0]["instrument_ids"], json!([ETH]));
    assert!(resolution["watchlists"][0]["resolved_at_ms"].is_number());
}

/// DEMO has no market-cap source: the job fails, HTTP does not (Python
/// `test_a_dynamic_group_without_runtime_data_fails_the_job`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_dynamic_group_without_runtime_data_fails_the_job() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "group_ids": ["crypto-top-n"]}),
        )
        .await;
    let run = served
        .wait("alpha", launch["run_id"].as_str().unwrap())
        .await;
    assert_eq!(run["status"], json!("failed"));
    assert!(run["error"].as_str().is_some_and(|text| !text.is_empty()));
}

/// Runs belong to the launching tenant and delete with it (Python
/// `test_tenant_isolation_and_delete`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn tenant_isolation_and_delete() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "instrument_ids": [BTC]}),
        )
        .await;
    let run = served
        .wait("alpha", launch["run_id"].as_str().unwrap())
        .await;
    assert_eq!(run["status"], json!("complete"), "{:?}", run.get("error"));
    let run_id = run["run_id"].as_str().unwrap();
    let (_, other) = served
        .send(Method::GET, "/v1/backtests/multi", Some("beta"), None)
        .await;
    assert_eq!(other["runs"], json!([]));
    let (status, _) = served
        .send(
            Method::GET,
            &format!("/v1/backtests/multi/{run_id}"),
            Some("beta"),
            None,
        )
        .await;
    assert_eq!(status, 404);
    let (status, _) = served
        .send(
            Method::DELETE,
            &format!("/v1/backtests/multi/{run_id}"),
            Some("beta"),
            None,
        )
        .await;
    assert_eq!(status, 404);
    let (status, _) = served
        .send(
            Method::DELETE,
            &format!("/v1/backtests/multi/{run_id}"),
            Some("alpha"),
            None,
        )
        .await;
    assert_eq!(status, 204);
    let (status, _) = served
        .send(
            Method::GET,
            &format!("/v1/backtests/multi/{run_id}"),
            Some("alpha"),
            None,
        )
        .await;
    assert_eq!(status, 404);
}

/// The launch route refuses anonymous, empty and non-strategy bodies
/// (Python `test_launch_needs_auth_a_selection_and_a_strategy`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn launch_needs_auth_a_selection_and_a_strategy() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let body = json!({"script_id": SCRIPT, "tf": "5m", "limit": 120});
    let (status, _) = served
        .send(
            Method::POST,
            "/v1/backtests/multi",
            None,
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, 401);
    let (status, refusal) = served
        .send(
            Method::POST,
            "/v1/backtests/multi",
            Some("alpha"),
            Some(body.clone()),
        )
        .await;
    assert_eq!(status, 422, "{refusal}");
    let (status, _) = served
        .send(
            Method::POST,
            "/v1/backtests/multi",
            Some("alpha"),
            Some(json!({"script_id": "builtin:ema", "tf": "5m", "limit": 120,
                        "instrument_ids": [BTC]})),
        )
        .await;
    assert_eq!(status, 422);
    let (status, _) = served
        .send(
            Method::POST,
            "/v1/backtests/multi",
            Some("alpha"),
            Some(json!({"script_id": "builtin:no-such-strategy", "tf": "5m",
                        "limit": 120, "instrument_ids": [BTC]})),
        )
        .await;
    assert_eq!(status, 404);
}

/// A finished multi-run lists with its selection and outcome counts
/// (Python `test_the_list_counts_every_outcome`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_list_counts_every_outcome() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "instrument_ids": [BTC, MISSING]}),
        )
        .await;
    let run = served
        .wait("alpha", launch["run_id"].as_str().unwrap())
        .await;
    assert_eq!(run["status"], json!("complete"), "{:?}", run.get("error"));
    let (_, listed) = served
        .send(Method::GET, "/v1/backtests/multi", Some("alpha"), None)
        .await;
    let run_id = run["run_id"].as_str().unwrap();
    let item = listed["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["run_id"] == run_id)
        .unwrap();
    assert_eq!(item["status"], json!("complete"));
    assert_eq!(item["instruments"], json!(2));
    assert_eq!(item["completed"], json!(1));
    assert_eq!(item["failed"], json!(1));
    assert_eq!(item["script_id"], json!(SCRIPT));
    assert_eq!(item["version"], json!(0));
}

/// The cancel route answers the run; a finished batch stays finished
/// (Python `test_cancel_an_in_flight_run`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_an_in_flight_run() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "instrument_ids": [BTC, ETH]}),
        )
        .await;
    let run_id = launch["run_id"].as_str().unwrap().to_owned();
    let (status, cancelled) = served
        .send(
            Method::POST,
            &format!("/v1/backtests/multi/{run_id}/cancel"),
            Some("alpha"),
            None,
        )
        .await;
    assert_eq!(status, 200, "{cancelled}");
    let run_status = cancelled["status"].as_str().unwrap().to_owned();
    // The batch either stopped mid-flight or had already finished.
    assert!(
        run_status == "cancelled" || run_status == "complete",
        "{run_status}"
    );
    let final_run = served.wait("alpha", &run_id).await;
    assert_eq!(final_run["status"], json!(run_status));
    // Cancelling the finished run answers it unchanged.
    let (status, again) = served
        .send(
            Method::POST,
            &format!("/v1/backtests/multi/{run_id}/cancel"),
            Some("alpha"),
            None,
        )
        .await;
    assert_eq!(status, 200, "{again}");
    assert_eq!(again["status"], json!(run_status));
    let (_, listed) = served
        .send(Method::GET, "/v1/backtests/multi", Some("alpha"), None)
        .await;
    let row = listed["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["run_id"] == run_id)
        .unwrap();
    assert_eq!(row["status"], json!(run_status));
}

/// Only the owner cancels; unknown ids and anonymous callers are
/// refused (Python `test_cancel_scopes_to_the_tenant`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_scopes_to_the_tenant() {
    let Some(command) = python() else { return };
    let served = start(command).await;
    let launch = served
        .launch(
            "alpha",
            json!({"script_id": SCRIPT, "tf": "5m", "limit": 120,
                   "instrument_ids": [BTC]}),
        )
        .await;
    let run_id = launch["run_id"].as_str().unwrap().to_owned();
    let path = format!("/v1/backtests/multi/{run_id}/cancel");
    let (status, _) = served.send(Method::POST, &path, Some("beta"), None).await;
    assert_eq!(status, 404);
    let (status, _) = served.send(Method::POST, &path, None, None).await;
    assert_eq!(status, 401);
    let (status, _) = served
        .send(
            Method::POST,
            "/v1/backtests/multi/mrun_0000000000000000/cancel",
            Some("alpha"),
            None,
        )
        .await;
    assert_eq!(status, 404);
}

/// Builds one stored multi-run row for the store tests.
fn row(run_id: &str, tenant: &str, now: i64) -> MultiRunRow {
    MultiRunRow {
        tenant_id: tenant.into(),
        run_id: run_id.into(),
        script_id: SCRIPT.into(),
        version: 0,
        language: "python".into(),
        timeframe: "5m".into(),
        from_ms: None,
        to_ms: None,
        settings_json: json!({"limit": 500}).to_string(),
        inputs_json: "{}".into(),
        selection_json: json!({"instrument_ids": [BTC], "group_ids": [],
                               "group_top_n": null, "watchlist_ids": []})
        .to_string(),
        status: "pending".into(),
        resolution_json: None,
        outcomes_json: None,
        aggregate_json: None,
        periods_per_year: None,
        warnings_json: "[]".into(),
        error: None,
        created_at_ms: now,
        updated_at_ms: now,
    }
}

/// A fresh migrated store over its own file database.
async fn store() -> (Arc<SqlStore>, Arc<SqlMultiRuns>, String) {
    database().await
}

/// A created run keeps its pin, settings, inputs and selection (Python
/// `test_create_keeps_the_pending_row`).
#[tokio::test]
async fn create_keeps_the_pending_row() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    let mut row = row("mrun_a", "tenant-a", now);
    row.selection_json = json!({"instrument_ids": [], "group_ids": ["crypto-top-n"],
                                "group_top_n": 10, "watchlist_ids": []})
    .to_string();
    assert!(multi.insert(&row).await.unwrap());
    let stored = multi.get("tenant-a", "mrun_a").await.unwrap().unwrap();
    assert_eq!(stored.status, "pending");
    assert_eq!(stored.script_id, SCRIPT);
    assert_eq!(stored.version, 0);
    assert_eq!(stored.language, "python");
    assert_eq!(stored.timeframe, "5m");
    assert_eq!(stored.created_at_ms, now);
    assert_eq!(stored.updated_at_ms, now);
    assert_eq!(
        serde_json::from_str::<Value>(&stored.settings_json).unwrap(),
        json!({"limit": 500})
    );
    assert_eq!(
        serde_json::from_str::<Value>(&stored.inputs_json).unwrap(),
        json!({})
    );
    let selection = serde_json::from_str::<Value>(&stored.selection_json).unwrap();
    assert_eq!(selection["group_ids"], json!(["crypto-top-n"]));
    assert_eq!(selection["group_top_n"], json!(10));
    assert!(stored.outcomes_json.is_none());
    assert!(stored.aggregate_json.is_none());
    assert!(stored.resolution_json.is_none());
}

/// Another tenant sees no run, reads no run and deletes no run (Python
/// `test_runs_belong_to_their_tenant`).
#[tokio::test]
async fn runs_belong_to_their_tenant() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(multi.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    assert!(multi.list("tenant-b").await.unwrap().is_empty());
    assert!(multi.get("tenant-b", "mrun_a").await.unwrap().is_none());
    assert!(!multi.delete("tenant-a", "mrun_missing").await.unwrap());
    let listed = multi.list("tenant-a").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].run_id, "mrun_a");
}

/// Lifecycle writes move the row through its states in order (Python
/// `test_lifecycle_moves_the_status_through_its_states`).
#[tokio::test]
async fn lifecycle_moves_the_status_through_its_states() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(multi.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    multi.start("tenant-a", "mrun_a", now + 1).await.unwrap();
    assert_eq!(
        multi
            .get("tenant-a", "mrun_a")
            .await
            .unwrap()
            .unwrap()
            .status,
        "running"
    );
    let completion = joseph_market_engine::api::multi_backtests::Completion {
        resolution_json: json!({"instrument_ids": [BTC], "groups": [],
                                "watchlists": [], "selected": [BTC]})
        .to_string(),
        outcomes_json: "[]".into(),
        aggregate_json: None,
        periods_per_year: None,
        warnings_json: json!(["pooled in USD"]).to_string(),
    };
    multi
        .complete("tenant-a", "mrun_a", &completion, now + 2)
        .await
        .unwrap();
    let stored = multi.get("tenant-a", "mrun_a").await.unwrap().unwrap();
    assert_eq!(stored.status, "complete");
    assert_eq!(
        serde_json::from_str::<Value>(&stored.warnings_json).unwrap(),
        json!(["pooled in USD"])
    );
    // A terminal run ignores a late failure.
    multi
        .fail("tenant-a", "mrun_a", "too late", now + 3)
        .await
        .unwrap();
    assert_eq!(
        multi
            .get("tenant-a", "mrun_a")
            .await
            .unwrap()
            .unwrap()
            .status,
        "complete"
    );
}

/// A failing batch keeps its bounded error, not a result (Python
/// `test_fail_keeps_the_error_of_a_running_batch`).
#[tokio::test]
async fn fail_keeps_the_error_of_a_running_batch() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(multi.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    multi.start("tenant-a", "mrun_a", now).await.unwrap();
    multi
        .fail("tenant-a", "mrun_a", "no runtime data", now)
        .await
        .unwrap();
    let stored = multi.get("tenant-a", "mrun_a").await.unwrap().unwrap();
    assert_eq!(stored.status, "failed");
    assert_eq!(stored.error.as_deref(), Some("no runtime data"));
}

/// The guarded store cancel leaves terminal runs untouched (Python
/// `test_store_cancel_moves_only_a_live_run`).
#[tokio::test]
async fn store_cancel_moves_only_a_live_run() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(multi.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    assert!(multi.insert(&row("mrun_b", "tenant-a", now)).await.unwrap());
    multi.start("tenant-a", "mrun_a", now).await.unwrap();
    multi.cancel("tenant-a", "mrun_a", now).await.unwrap();
    assert_eq!(
        multi
            .get("tenant-a", "mrun_a")
            .await
            .unwrap()
            .unwrap()
            .status,
        "cancelled"
    );
    let completion = joseph_market_engine::api::multi_backtests::Completion {
        resolution_json: json!({"instrument_ids": [], "groups": [],
                                "watchlists": [], "selected": []})
        .to_string(),
        outcomes_json: "[]".into(),
        aggregate_json: None,
        periods_per_year: None,
        warnings_json: "[]".into(),
    };
    multi
        .complete("tenant-a", "mrun_b", &completion, now)
        .await
        .unwrap();
    multi.cancel("tenant-a", "mrun_b", now).await.unwrap();
    assert_eq!(
        multi
            .get("tenant-a", "mrun_b")
            .await
            .unwrap()
            .unwrap()
            .status,
        "complete"
    );
}

/// Writes after delete change nothing (Python
/// `test_writes_after_delete_change_nothing`).
#[tokio::test]
async fn writes_after_delete_change_nothing() {
    let (_engine, multi, _url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(multi.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    assert!(multi.delete("tenant-a", "mrun_a").await.unwrap());
    multi.start("tenant-a", "mrun_a", now).await.unwrap();
    let completion = joseph_market_engine::api::multi_backtests::Completion {
        resolution_json: json!({"instrument_ids": [BTC], "groups": [],
                                "watchlists": [], "selected": [BTC]})
        .to_string(),
        outcomes_json: "[]".into(),
        aggregate_json: None,
        periods_per_year: None,
        warnings_json: "[]".into(),
    };
    multi
        .complete("tenant-a", "mrun_a", &completion, now)
        .await
        .unwrap();
    assert!(multi.get("tenant-a", "mrun_a").await.unwrap().is_none());
}

/// Reopening the store fails every pending or running row, and leaves
/// a cancelled one alone (Python `test_a_restart_marks_in_flight_runs_failed`
/// and `test_a_restart_leaves_a_cancelled_run_alone`).
#[tokio::test]
async fn a_restart_marks_in_flight_runs_failed() {
    let (engine, first, url) = store().await;
    let now = i64::try_from(NOW_MS).unwrap();
    assert!(first.insert(&row("mrun_a", "tenant-a", now)).await.unwrap());
    first.start("tenant-a", "mrun_a", now).await.unwrap();
    assert!(first.insert(&row("mrun_b", "tenant-a", now)).await.unwrap());
    first.cancel("tenant-a", "mrun_b", now).await.unwrap();
    // A second pool over the same database is the restart.
    let second = SqlMultiRuns::connect(&url, now + 10).await.unwrap();
    let stored = second.get("tenant-a", "mrun_a").await.unwrap().unwrap();
    assert_eq!(stored.status, "failed");
    assert_eq!(
        stored.error.as_deref(),
        Some("server restarted before this multi-run completed; submit a new run")
    );
    let cancelled = second.get("tenant-a", "mrun_b").await.unwrap().unwrap();
    assert_eq!(cancelled.status, "cancelled");
    assert!(cancelled.error.is_none());
    // The engine handle keeps the database alive for the assertions.
    assert!(engine.runs("tenant-a").await.unwrap().is_empty());
}
