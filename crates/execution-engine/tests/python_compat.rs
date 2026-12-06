// SPDX-License-Identifier: MIT
//! Cross-language migration tests: databases written by the Python
//! Execution service are read (and extended) through the Rust storage, and
//! the reverse.
//!
//! The committed `fixtures/python-execution.sql` dump and its snapshot
//! always run. With a Python environment (`JOSEPH_EXECUTION_PYTHON`, a
//! synced `joseph-execution-engine/.venv`, or `uv` with
//! `JOSEPH_REQUIRE_PYTHON_COMPAT=1`), the tests also run the Python scenario
//! into a fresh database and let the Python adapters verify a database the
//! Rust service wrote. `JOSEPH_TEST_POSTGRES_URL` opts in to running the
//! Rust scenario on PostgreSQL and comparing it with SQLite.

mod support;

use std::sync::Arc;

use joseph_execution_core::domain::accounts::LiveArming;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::enums::OrderState;
use joseph_execution_core::ports::{Clock, Store};
use joseph_execution_engine::storage::SqlStore;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, Executor};
use support::{
    PAPER_A, SERVICE_TOKEN, START_MS, TOKEN_A, TOKEN_B, TempDir, diff, engine_with, python,
    run_python, serve, snapshot, sqlite_url, test_vault,
};

/// SQL dump of a database the Python service wrote.
const PYTHON_DUMP: &str = include_str!("fixtures/python-execution.sql");
/// Snapshot of that database read through the Python repositories.
const PYTHON_SNAPSHOT: &str = include_str!("fixtures/python-execution.snapshot.json");

/// Loads `sql` into a new SQLite database at `path`.
async fn load_dump(path: &std::path::Path, sql: &str) {
    let mut conn =
        sqlx::SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", path.display()))
            .await
            .unwrap();
    conn.execute(sqlx::raw_sql(AssertSqlSafe(sql)))
        .await
        .unwrap();
    conn.close().await.unwrap();
}

/// Returns `(name, sql)` of every table, index and trigger of the SQLite
/// database at `path`, whitespace-normalized and without `IF NOT EXISTS`.
async fn schema_of(path: &std::path::Path) -> Vec<(String, String)> {
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap();
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&mut conn)
    .await
    .unwrap();
    conn.close().await.unwrap();
    rows.into_iter()
        .map(|(name, sql)| {
            let sql = sql
                .unwrap_or_default()
                .replace("IF NOT EXISTS ", "")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            (name, sql)
        })
        .collect()
}

/// Asserts that `actual` equals `expected` up to decimal formatting.
fn assert_same(expected: &Value, actual: &Value, what: &str) {
    let mut problems = Vec::new();
    diff(expected, actual, "$", &mut problems);
    assert!(
        problems.is_empty(),
        "{what}: {} differences:\n{}",
        problems.len(),
        problems
            .iter()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

/// Returns the latest timestamp recorded in `snap` (audit records).
fn last_ts(snap: &Value) -> i64 {
    snap["audit"]
        .as_object()
        .unwrap()
        .values()
        .flat_map(|t| t["chain"].as_array().unwrap().iter())
        .filter_map(|e| e["ts_ms"].as_i64())
        .max()
        .unwrap_or(START_MS)
}

/// Checks that Rust migration of a Python database changes no table,
/// index or trigger, and that a Rust-created database has the same schema.
#[tokio::test(flavor = "multi_thread")]
async fn migration_matches_the_python_schema() {
    let dir = TempDir::new("schema");
    let python_db = dir.file("python.db");
    load_dump(&python_db, PYTHON_DUMP).await;
    let before = schema_of(&python_db).await;
    let url = sqlite_url(&python_db);
    tokio::task::spawn_blocking(move || {
        let clock = Arc::new(joseph_execution_core::memory::ManualClock::new(START_MS));
        let store = SqlStore::connect(&url, clock).unwrap();
        store.migrate().unwrap();
        store.migrate().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(
        schema_of(&python_db).await,
        before,
        "migration changed the Python schema"
    );
    let rust_db = dir.file("rust.db");
    let url = sqlite_url(&rust_db);
    tokio::task::spawn_blocking(move || {
        let clock = Arc::new(joseph_execution_core::memory::ManualClock::new(START_MS));
        SqlStore::connect(&url, clock).unwrap().migrate().unwrap();
    })
    .await
    .unwrap();
    assert_eq!(
        schema_of(&rust_db).await,
        before,
        "Rust DDL differs from SQLAlchemy's"
    );
}

/// Reads the committed Python database through the Rust ports, then
/// resumes its outbox (a pending SUBMIT and an unknown ACK) with the Rust
/// OMS and keeps extending its audit chains.
#[tokio::test(flavor = "multi_thread")]
async fn reads_and_extends_the_committed_python_database() {
    let dir = TempDir::new("committed");
    let path = dir.file("python.db");
    load_dump(&path, PYTHON_DUMP).await;
    let expected: Value = serde_json::from_str(PYTHON_SNAPSHOT).unwrap();
    let url = sqlite_url(&path);
    tokio::task::spawn_blocking(move || {
        let clock = Arc::new(joseph_execution_core::memory::ManualClock::new(
            last_ts(&expected) + 60_000,
        ));
        // A restarted simulator numbers its fills from 1 again; a new name
        // keeps them apart from the fills the Python simulator recorded
        // (venue fill ids are unique per account).
        let market = Arc::new(joseph_execution_core::demo_market::DemoMarket::new(
            clock.clone(),
        ));
        let venue = Arc::new(joseph_execution_core::paper::PaperVenue::new(
            market,
            clock.clone(),
            "restarted",
        ));
        let test = engine_with(Some(&url), |_| {}, Some(venue), Some(clock));
        let vault = test_vault();
        assert_same(
            &expected,
            &snapshot(&test.engine.store, &vault),
            "python snapshot",
        );
        let principal = Principal::new("tenant-a", "user-a");
        let open: Vec<_> = test
            .engine
            .oms
            .list_orders(
                &principal,
                None,
                &[OrderState::Reserved, OrderState::UnknownReconciling],
            )
            .unwrap();
        assert_eq!(
            open.len(),
            2,
            "the dump holds a pending submit and an unknown ACK"
        );
        // Restart recovery on a Python database: the outbox resumes.
        test.engine.oms.dispatch_pending(50).unwrap();
        test.clock.advance(60_000);
        test.engine.oms.dispatch_pending(50).unwrap();
        // The resubmitted unknown order fills on the next simulator tick,
        // as the ticker loop would apply it.
        joseph_execution_engine::jobs::pump_simulators(&test.engine).unwrap();
        for order in &open {
            let now = test
                .engine
                .oms
                .get_order(&principal, &order.order_id)
                .unwrap();
            assert_eq!(
                now.state,
                OrderState::Filled,
                "{} resumed: {now:?} {:?}",
                order.instrument_id,
                test.engine
                    .store
                    .transact(|uow| Ok(uow.outbox().for_aggregate(&order.order_id)))
            );
        }
        // The Rust OMS writes on top of the Python rows.
        let mut request = joseph_execution_core::domain::intents::OrderIntentRequest::draft(
            PAPER_A,
            "mock:perp:BTCUSD",
            joseph_execution_core::enums::OrderSide::Sell,
            joseph_execution_core::enums::OrderType::Market,
            "0.001".parse().unwrap(),
            joseph_execution_core::enums::OrderMode::Paper,
            joseph_execution_core::enums::IntentSource::ManualTicket,
        );
        request.time_in_force = joseph_execution_core::enums::TimeInForce::Ioc;
        let result = test
            .engine
            .oms
            .submit_intent(&principal, &request, "rust-after-python", None, None)
            .unwrap();
        assert_eq!(result.orders[0].state, OrderState::Filled);
        let replay = test
            .engine
            .oms
            .submit_intent(&principal, &request, "k-market", None, None)
            .unwrap_err();
        assert_eq!(
            replay.code.as_str(),
            "IDEMPOTENCY_CONFLICT",
            "Python idempotency keys hold"
        );
        let after = snapshot(&test.engine.store, &vault);
        for tenant in ["tenant-a", "tenant-b"] {
            assert_eq!(after["audit"][tenant]["valid"], true, "{tenant} chain");
        }
        let before_len =
            serde_json::from_str::<Value>(PYTHON_SNAPSHOT).unwrap()["audit"]["tenant-a"]["chain"]
                .as_array()
                .unwrap()
                .len();
        assert!(
            after["audit"]["tenant-a"]["chain"]
                .as_array()
                .unwrap()
                .len()
                > before_len
        );
    })
    .await
    .unwrap();
}

/// Runs the Python scenario into a fresh database and compares the Rust
/// reads with the Python reads.
#[tokio::test(flavor = "multi_thread")]
async fn reads_a_fresh_python_database() {
    let Some(python) = python() else {
        return;
    };
    let dir = TempDir::new("fresh");
    let db = dir.file("python.db");
    let snap = dir.file("python.json");
    run_python(
        python,
        "tools/execution_store_compat.py",
        &["write", db.to_str().unwrap(), snap.to_str().unwrap()],
    );
    let expected: Value = serde_json::from_str(&std::fs::read_to_string(&snap).unwrap()).unwrap();
    let url = sqlite_url(&db);
    tokio::task::spawn_blocking(move || {
        let test = engine_with(Some(&url), |_| {}, None, None);
        assert_same(
            &expected,
            &snapshot(&test.engine.store, &test_vault()),
            "fresh python snapshot",
        );
    })
    .await
    .unwrap();
}

/// Sends `body` to `path` with `token` and idempotency `key`; returns the
/// status and JSON body.
async fn call(
    client: &reqwest::Client,
    base: &str,
    method: reqwest::Method,
    path: &str,
    token: Option<&str>,
    key: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let mut request = client.request(method, format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    } else {
        request = request.header("X-Joseph-Service-Token", SERVICE_TOKEN);
    }
    if let Some(key) = key {
        request = request.header("Idempotency-Key", key);
    }
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    (status, response.json().await.unwrap_or(Value::Null))
}

/// Returns the harness intent body with `overrides`.
fn intent(overrides: Value) -> Value {
    let mut body = json!({
        "account_id": PAPER_A, "instrument_id": "mock:perp:BTCUSD", "side": "buy",
        "position_effect": "open", "order_type": "market", "quantity_base": "0.010",
        "time_in_force": "IOC", "reduce_only": false, "leverage": "2", "mode": "PAPER",
        "source": "MANUAL_TICKET"
    });
    for (k, v) in overrides.as_object().unwrap() {
        body[k] = v.clone();
    }
    body
}

/// Runs the Rust counterpart of the Python compat scenario on the database
/// at `url`; returns the snapshot of the result.
async fn rust_scenario(url: &str) -> Value {
    let url_owned = url.to_owned();
    let test =
        tokio::task::spawn_blocking(move || engine_with(Some(&url_owned), |_| {}, None, None))
            .await
            .unwrap();
    let served = serve(&test.engine).await;
    let client = reqwest::Client::new();
    let base = served.base.clone();
    let post = reqwest::Method::POST;
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        "/v1/orders/intents",
        Some(TOKEN_A),
        Some("k-market"),
        Some(intent(json!({}))),
    )
    .await;
    assert_eq!(status, 201);
    test.clock.advance(1_000);
    let (_, limit) = call(
        &client,
        &base,
        post.clone(),
        "/v1/orders/intents",
        Some(TOKEN_A),
        Some("k-limit"),
        Some(intent(
            json!({"order_type": "limit", "limit_price": "90000", "time_in_force": "GTC"}),
        )),
    )
    .await;
    let resting = &limit["orders"][0];
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        &format!("/v1/orders/{}/amend", resting["order_id"].as_str().unwrap()),
        Some(TOKEN_A),
        None,
        Some(json!({"limit_price": "90500", "expected_version": resting["version"]})),
    )
    .await;
    assert_eq!(status, 200);
    let (_, doomed) = call(
        &client,
        &base,
        post.clone(),
        "/v1/orders/intents",
        Some(TOKEN_A),
        Some("k-cancel"),
        Some(intent(
            json!({"order_type": "limit", "limit_price": "89000", "time_in_force": "GTC"}),
        )),
    )
    .await;
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        &format!(
            "/v1/orders/{}/cancel",
            doomed["orders"][0]["order_id"].as_str().unwrap()
        ),
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200);
    test.clock.advance(1_000);
    let (status, _) = call(&client, &base, post.clone(), "/v1/orders/intents", Some(TOKEN_A), Some("k-bracket"),
        Some(intent(json!({"bracket": {"stop_loss": {"trigger": "90000", "basis": "mark"}, "take_profit": [{"trigger": "99000", "fraction": "1"}]}})))).await;
    assert_eq!(status, 201);
    test.clock.advance(1_000);
    let (_, positions) = call(
        &client,
        &base,
        reqwest::Method::GET,
        "/v1/positions",
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    let position_id = positions["positions"][0]["position_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        &format!("/v1/positions/{position_id}/close"),
        Some(TOKEN_A),
        Some("k-close"),
        Some(json!({"fraction": "0.5", "order_type": "market"})),
    )
    .await;
    assert_eq!(status, 201);
    for engage in [true, false] {
        let (status, _) = call(&client, &base, post.clone(), "/v1/risk/kill-switch", Some(TOKEN_A), None,
            Some(json!({"scope": "ACCOUNT", "target_id": PAPER_A, "engage": engage, "cancel_open_orders": false, "flatten_positions": false, "reason": "compat drill"}))).await;
        assert_eq!(status, 200);
    }
    let (status, _) = call(
        &client,
        &base,
        reqwest::Method::PUT,
        "/v1/risk/limits",
        Some(TOKEN_A),
        None,
        Some(json!({"account_id": PAPER_A, "limits": {"max_open_positions": "7"}})),
    )
    .await;
    assert_eq!(status, 200);
    let (status, deployment) = call(&client, &base, post.clone(), "/v1/deployments", Some(TOKEN_A), None, Some(json!({
        "strategy_version_id": "compat-trend:v1", "account_id": PAPER_A, "mode": "PAPER",
        "limits": {"max_notional": "5000", "max_open_positions": 3, "max_daily_loss": "500", "allowed_instruments": ["mock:perp:BTCUSD"], "max_leverage": "2"},
        "sizing": {"model": "FIXED_QTY", "fixed_qty": "0.002"}}))).await;
    assert_eq!(status, 201);
    test.clock.advance(1_000);
    let now = test.clock.now_ms();
    let (status, ingested) = call(&client, &base, post.clone(), "/internal/v1/signals", None, None, Some(json!({
        "signal_id": "sig-compat-1", "tenant_id": "tenant-a", "strategy_version_id": "compat-trend:v1",
        "instrument_id": "mock:perp:BTCUSD", "direction": "LONG", "kind": "ENTRY_CONFIRMED", "mode": "PAPER",
        "bar_close_ms": now - 500, "entry_price": null, "stop_price": "94000", "target_price": "97000"}))).await;
    assert_eq!(status, 202, "{ingested}");
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        &format!(
            "/v1/deployments/{}/disable",
            deployment["deployment_id"].as_str().unwrap()
        ),
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, venue) = call(
        &client,
        &base,
        post.clone(),
        "/v1/accounts/connect/start",
        Some(TOKEN_A),
        None,
        Some(json!({
        "venue": "binance", "label": "Compat binance",
        "credentials": {"api_key": "ak-compat-0001", "api_secret": "sk-compat-0002"},
        "withdrawal_permission_disabled": true})),
    )
    .await;
    assert_eq!(status, 201);
    assert!(
        !venue.to_string().contains("sk-compat-0002"),
        "secrets are never echoed"
    );
    let venue_id = venue["account_id"].as_str().unwrap().to_owned();
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        &format!("/v1/accounts/{venue_id}/verify"),
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, _) = call(
        &client,
        &base,
        post.clone(),
        "/v1/orders/intents",
        Some(TOKEN_B),
        Some("k-b-short"),
        Some(intent(
            json!({"account_id": "acct-paper-tenant-b", "side": "sell"}),
        )),
    )
    .await;
    assert_eq!(status, 201);
    let engine = Arc::clone(&test.engine);
    let clock = test.clock.clone();
    tokio::task::spawn_blocking(move || {
        engine
            .store
            .transact(|uow| {
                let account = uow.accounts().get(&venue_id).unwrap();
                uow.live_arming().put(LiveArming::grant(
                    &account,
                    "user:user-a",
                    clock.now_ms(),
                    3_600_000,
                ));
                Ok(())
            })
            .unwrap();
    })
    .await
    .unwrap();
    test.clock.advance(1_000);
    // A second engine on the same store without inline dispatch leaves a
    // pending SUBMIT, as Python does with `inline_dispatch=False`.
    let store = Arc::clone(&test.engine.store);
    let clock = test.clock.clone();
    let lazy = tokio::task::spawn_blocking(move || {
        let mut settings = joseph_execution_engine::config::Settings::for_tests();
        settings.inline_dispatch = false;
        joseph_execution_engine::app::Engine::build(
            settings,
            joseph_execution_engine::app::Overrides {
                clock: Some(clock.clone()),
                ids: Some(Arc::new(joseph_execution_core::memory::SequentialIds::new(
                    "lazy",
                ))),
                market: Some(Arc::new(
                    joseph_execution_core::demo_market::DemoMarket::new(clock),
                )),
                paper: None,
                store: Some(store),
            },
        )
        .unwrap()
    })
    .await
    .unwrap();
    let principal = Principal::new("tenant-a", "user-a");
    let eth = {
        let mut request =
            joseph_execution_core::domain::intents::OrderIntentRequest::from_contract(&intent(
                json!({"instrument_id": "mock:perp:ETHUSD", "quantity_base": "0.10"}),
            ))
            .unwrap();
        request.preview_token = None;
        request
    };
    let pending = tokio::task::spawn_blocking(move || {
        lazy.oms
            .submit_intent(&principal, &eth, "k-pending", None, None)
            .unwrap()
    })
    .await
    .unwrap();
    assert_eq!(pending.orders[0].state, OrderState::Reserved);
    test.engine.paper.faults(|f| f.drop_ack_next = 1);
    let (status, unknown) = call(
        &client,
        &base,
        post,
        "/v1/orders/intents",
        Some(TOKEN_A),
        Some("k-unknown"),
        Some(intent(
            json!({"instrument_id": "mock:perp:SOLUSD", "quantity_base": "1.0"}),
        )),
    )
    .await;
    assert_eq!(status, 201);
    assert_eq!(unknown["orders"][0]["state"], "UNKNOWN_RECONCILING");
    served.stop().await;
    let engine = Arc::clone(&test.engine);
    tokio::task::spawn_blocking(move || snapshot(&engine.store, &test_vault()))
        .await
        .unwrap()
}

/// Runs the scenario through the Rust service and lets the Python adapters
/// read the database back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn python_reads_a_rust_database() {
    let dir = TempDir::new("reverse");
    let db = dir.file("rust.db");
    let snap = rust_scenario(&sqlite_url(&db)).await;
    for tenant in ["tenant-a", "tenant-b"] {
        assert_eq!(snap["audit"][tenant]["valid"], true);
    }
    assert_eq!(
        snap["orders"].as_array().unwrap().len(),
        13,
        "same shape as the Python scenario"
    );
    let Some(python) = python() else {
        return;
    };
    let file = dir.file("rust.json");
    std::fs::write(&file, serde_json::to_string_pretty(&snap).unwrap()).unwrap();
    run_python(
        python,
        "tools/execution_store_compat.py",
        &["verify", db.to_str().unwrap(), file.to_str().unwrap()],
    );
}

/// Runs the Rust scenario on PostgreSQL (in a scratch schema) and on SQLite
/// and compares the two snapshots.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn postgres_matches_sqlite_when_configured() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let schema = format!("joseph_exec_{}", std::process::id());
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"
        )))
        .await
        .unwrap();
    let separator = if url.contains('?') { '&' } else { '?' };
    let scoped = format!("{url}{separator}options=-c%20search_path%3D{schema}");
    let pg = rust_scenario(&scoped).await;
    let dir = TempDir::new("pg-sqlite");
    let lite = rust_scenario(&sqlite_url(&dir.file("rust.db"))).await;
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .await
        .unwrap();
    admin.close().await.unwrap();
    assert_same(
        &number_traces(lite),
        &number_traces(pg),
        "PostgreSQL vs SQLite",
    );
}

/// Replaces every `trace_id` in `snap` by the order in which it first
/// appears. Request trace IDs are random, so two runs agree only on which
/// records share a trace.
fn number_traces(mut snap: Value) -> Value {
    fn walk(value: &mut Value, seen: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (key, child) in map.iter_mut() {
                    match child {
                        Value::String(trace) if key == "trace_id" => {
                            let index = seen.iter().position(|t| t == trace).unwrap_or_else(|| {
                                seen.push(trace.clone());
                                seen.len() - 1
                            });
                            *child = Value::from(format!("trace-{index}"));
                        }
                        _ => walk(child, seen),
                    }
                }
            }
            Value::Array(items) => items.iter_mut().for_each(|item| walk(item, seen)),
            _ => {}
        }
    }
    walk(&mut snap, &mut Vec::new());
    snap
}
