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
//!
//! The simulator handover tests hand one PAPER database Python -> Rust ->
//! Python -> Rust -> Python (`tools/execution_simulator_handover.py`), on
//! SQLite and, with `JOSEPH_TEST_POSTGRES_URL`, on PostgreSQL: after each
//! crash the next engine must restore exactly the positions, cash and
//! working orders the previous one reported.

mod support;

use std::process::Command;
use std::sync::Arc;

use joseph_execution_core::decimals::fmt;
use joseph_execution_core::domain::accounts::LiveArming;
use joseph_execution_core::domain::equities::Date;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::domain::market::{InstrumentMeta, TickStep, TradingSession};
use joseph_execution_core::enums::{
    InstrumentStatus, IntentSource, OrderMode, OrderSide, OrderState, OrderType, TimeInForce,
};
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{Clock, OrderQuery, Store, TradingAdapter};
use joseph_execution_engine::config::ClosedMarketPolicy;
use joseph_execution_engine::jobs::pump_simulators;
use joseph_execution_engine::storage::SqlStore;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, Executor};
use support::{
    PAPER_A, SERVICE_TOKEN, START_MS, TOKEN_A, TOKEN_B, TempDir, diff, engine_with,
    engine_with_ids, python, run_python, serve, snapshot, sqlite_url, test_vault,
};

/// Ledger table of the versioned migrations.
const LEDGER: &str = "joseph_schema_migrations";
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

/// Checks that Rust adopts a Python database from before versioning:
/// no table, index or trigger changes, the baseline is recorded as
/// stamped, and a Rust-created database has the same schema.
#[tokio::test(flavor = "multi_thread")]
async fn migration_adopts_the_python_schema() {
    let dir = TempDir::new("schema");
    let python_db = dir.file("python.db");
    load_dump(&python_db, PYTHON_DUMP).await;
    // The committed dump predates versioning; a regenerated one carries a
    // ledger, which is dropped to keep this an adoption test.
    load_dump(&python_db, "DROP TABLE IF EXISTS joseph_schema_migrations;").await;
    let before = schema_of(&python_db).await;
    assert!(!before.iter().any(|(name, _)| name == LEDGER));
    let url = sqlite_url(&python_db);
    let outcomes = tokio::task::spawn_blocking(move || {
        let clock = Arc::new(joseph_execution_core::memory::ManualClock::new(START_MS));
        let store = SqlStore::connect(&url, clock).unwrap();
        (store.migrate().unwrap(), store.migrate().unwrap())
    })
    .await
    .unwrap();
    assert!(outcomes.0.stamped);
    assert_eq!((outcomes.0.from, outcomes.0.to), (0, 1));
    assert_eq!((outcomes.1.from, outcomes.1.to), (1, 1));
    let without_ledger = |schema: Vec<(String, String)>| -> Vec<(String, String)> {
        schema
            .into_iter()
            .filter(|(name, _)| !name.contains(LEDGER))
            .collect()
    };
    assert_eq!(
        without_ledger(schema_of(&python_db).await),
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
        without_ledger(schema_of(&rust_db).await),
        before,
        "the baseline migration differs from SQLAlchemy's DDL"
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

/// Monday 2026-11-23 as UTC epoch days (phase 0 of the handover).
const MONDAY_DAYS: i64 = 20_780;
/// TSMC on TWSE.
const TSMC: &str = "twse:stock:2330";
/// The mock BTC perpetual.
const BTC: &str = "mock:perp:BTCUSD";
/// Tenant A's TWD paper account.
const TWD_A: &str = "acct-twd-paper-tenant-a";
/// Idempotency keys of the handover scenario's orders.
const HANDOVER_KEYS: &[&str] = &[
    "tsmc-buy",
    "btc-buy",
    "btc-rest",
    "btc-stop",
    "tsmc-day",
    "tsmc-queued",
    "btc-cancel",
    "btc-rest-2",
    "btc-cancel-2",
    "btc-again",
];

/// Returns the epoch milliseconds of `hour`:00 Taipei on epoch day `day`.
fn taipei(day: i64, hour: i64) -> i64 {
    day * 86_400_000 + (hour - 8) * 3_600_000
}

/// Returns TSMC's metadata as the Python securities fixtures publish it.
fn tsmc_meta() -> InstrumentMeta {
    let mut meta = InstrumentMeta::new(
        TSMC,
        "twse",
        "0.01".parse().unwrap(),
        Decimal::ONE,
        Decimal::ONE,
        InstrumentStatus::Trading,
    );
    meta.quote = "TWD".to_owned();
    meta.calendar = "XTAI".to_owned();
    meta.listing_exchange = Some("TWSE".to_owned());
    meta.tick_ladder = [
        ("0", "0.01"),
        ("10", "0.05"),
        ("50", "0.1"),
        ("100", "0.5"),
        ("500", "1"),
        ("1000", "5"),
    ]
    .iter()
    .map(|(min_price, tick_size)| TickStep {
        min_price: min_price.parse().unwrap(),
        tick_size: tick_size.parse().unwrap(),
    })
    .collect();
    meta.price_limit_pct = Some(Decimal::from(10));
    meta.board_lot = Some(Decimal::from(1000));
    meta
}

/// Returns the TWSE sessions (09:00-13:30 Taipei) on the weekdays of the
/// 21 days from the week before Monday (Python `fixtures.install`).
fn xtai_sessions() -> Vec<TradingSession> {
    let start = MONDAY_DAYS - 7;
    (start..start + 21)
        // Epoch day 0 was a Thursday.
        .filter(|day| (day + 3).rem_euclid(7) < 5)
        .map(|day| TradingSession {
            day: {
                let date = Date::from_epoch_days(day);
                format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
            },
            open_ms: taipei(day, 9),
            close_ms: taipei(day, 9) + 4 * 3_600_000 + 1_800_000,
        })
        .collect()
}

/// Builds a Rust engine on `url` at the view's time and marks, with the
/// TWD paper account and the TWSE fixtures, and restores its simulators.
fn handover_engine(url: &str, view: &Value, prefix: &str) -> support::TestEngine {
    let clock = Arc::new(ManualClock::new(view["now_ms"].as_i64().unwrap()));
    let test = engine_with_ids(
        Some(url),
        |s| {
            s.paper_twd_starting_cash = Some(Decimal::from(3_000_000));
            s.closed_market_orders = ClosedMarketPolicy::Queue;
        },
        None,
        Some(clock),
        prefix,
    );
    let market = test.engine.demo_market.clone().unwrap();
    market.add_instrument(tsmc_meta(), Some(Decimal::from(600)));
    market.set_previous_close(TSMC, Some(Decimal::from(600)));
    market.set_sessions("XTAI", xtai_sessions());
    for (instrument_id, mark) in view["marks"].as_object().unwrap() {
        market.set_mark(
            instrument_id,
            mark.as_str().unwrap().parse().unwrap(),
            1,
            None,
        );
    }
    test.engine.restore_simulators().unwrap();
    test
}

/// Returns the OMS state of the first order of tenant A's intent `key`.
fn handover_state(test: &support::TestEngine, key: &str) -> Option<String> {
    test.engine
        .store
        .read(|uow| {
            let stored = uow.intents().find_by_idempotency("tenant-a", key)?;
            let query = OrderQuery {
                intent_id: Some(stored.intent.intent_id().to_owned()),
                ..OrderQuery::default()
            };
            uow.orders()
                .list(&query)
                .into_iter()
                .find(|o| o.parent_order_id.is_none())
                .map(|o| o.state.as_str().to_owned())
        })
        .unwrap()
}

/// Reads the client-visible state like `execution_simulator_handover.view`.
fn handover_view(test: &support::TestEngine, marks: &Value) -> Value {
    let engine = &test.engine;
    let principal = Principal::new("tenant-a", "user-a");
    let mut accounts = serde_json::Map::new();
    for account_id in [PAPER_A, TWD_A] {
        let summary = engine.accounts.summary(&principal, account_id).unwrap();
        let snapshot = engine.paper.account_snapshot(account_id).unwrap();
        let mut positions: Vec<Value> = summary["positions"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| json!([p["instrument_id"], p["quantity_base"], p["entry_price"]]))
            .collect();
        positions.sort_by_key(Value::to_string);
        let mut simulated_positions: Vec<Value> = engine
            .paper
            .list_positions(account_id)
            .unwrap()
            .iter()
            .map(|p| json!([p.instrument_id, fmt(p.signed_qty), p.entry_price.map(fmt)]))
            .collect();
        simulated_positions.sort_by_key(Value::to_string);
        let mut open_orders: Vec<Value> = engine
            .paper
            .list_open_orders(account_id)
            .unwrap()
            .iter()
            .map(|o| {
                json!([
                    o.client_order_id,
                    o.status.as_str(),
                    fmt(o.filled_base),
                    o.exchange_order_id
                ])
            })
            .collect();
        open_orders.sort_by_key(Value::to_string);
        accounts.insert(
            account_id.to_owned(),
            json!({
                "settled_cash": summary["settled_cash"],
                "unsettled_cash": summary["unsettled_cash"],
                "equity": snapshot.equity.to_string(),
                "positions": positions,
                "simulated_positions": simulated_positions,
                "simulated_open_orders": open_orders,
            }),
        );
    }
    let orders: serde_json::Map<String, Value> = HANDOVER_KEYS
        .iter()
        .filter_map(|key| handover_state(test, key).map(|s| ((*key).to_owned(), json!(s))))
        .collect();
    json!({
        "now_ms": test.clock.now_ms(),
        "marks": marks,
        "accounts": accounts,
        "orders": orders,
    })
}

/// Submits tenant A's `request` as intent `key`, requiring risk to pass.
fn handover_submit(test: &support::TestEngine, key: &str, request: &OrderIntentRequest) {
    let result = test
        .engine
        .oms
        .submit_intent(
            &Principal::new("tenant-a", "user-a"),
            request,
            key,
            None,
            None,
        )
        .unwrap();
    assert!(result.decision.allowed(), "{key}: {:?}", result.decision);
}

/// Returns tenant A's PAPER BTC request of `order_type` for 0.010 BTC at
/// leverage 2 (the Python harness body).
fn btc(order_type: OrderType, side: OrderSide) -> OrderIntentRequest {
    let mut request = OrderIntentRequest::draft(
        PAPER_A,
        BTC,
        side,
        order_type,
        "0.010".parse().unwrap(),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    request.leverage = Decimal::from(2);
    request.time_in_force = TimeInForce::Ioc;
    request
}

/// Returns a resting BTC GTC limit buy at `price`.
fn btc_limit(price: &str) -> OrderIntentRequest {
    let mut request = btc(OrderType::Limit, OrderSide::Buy);
    request.limit_price = Some(price.parse().unwrap());
    request.time_in_force = TimeInForce::Gtc;
    request
}

/// Restores a Rust engine on `url`, checks it reports `expected` (written
/// by Python before its crash) with no position mismatch, runs Rust phase
/// `phase` (1 or 3) and returns its view.
fn rust_phase(url: &str, phase: u8, expected: &Value) -> Value {
    let test = handover_engine(url, expected, &format!("rust{phase}"));
    let mut marks = expected["marks"].clone();
    let restored = handover_view(&test, &marks);
    assert_same_view(
        expected,
        &restored,
        &format!("Rust restore before phase {phase}"),
    );
    let report = test.engine.reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 0, "phase {phase}");
    let engine = &test.engine;
    let market = engine.demo_market.clone().unwrap();
    let pump = || pump_simulators(engine).unwrap();
    let expect = |states: &[(&str, &str)]| {
        for (key, state) in states {
            assert_eq!(
                handover_state(&test, key).as_deref(),
                Some(*state),
                "phase {phase}: {key}"
            );
        }
    };
    if phase == 1 {
        pump();
        expect(&[("btc-cancel", "CANCELED"), ("tsmc-day", "EXPIRED")]);
        marks[BTC] = json!("99500");
        market.set_mark(BTC, Decimal::from(99_500), 1, None);
        pump();
        expect(&[("btc-stop", "FILLED")]);
        handover_submit(&test, "btc-rest-2", &btc_limit("95000"));
        handover_submit(&test, "btc-cancel-2", &btc_limit("91000"));
        let order_id = engine
            .store
            .read(|uow| {
                let stored = uow
                    .intents()
                    .find_by_idempotency("tenant-a", "btc-cancel-2")
                    .unwrap();
                uow.orders()
                    .list(&OrderQuery {
                        intent_id: Some(stored.intent.intent_id().to_owned()),
                        ..OrderQuery::default()
                    })
                    .remove(0)
                    .order_id
            })
            .unwrap();
        engine.paper.faults(|f| f.cancel_timeout_next = 1);
        let order = engine
            .oms
            .cancel_order(&Principal::new("tenant-a", "user-a"), &order_id)
            .unwrap();
        assert_eq!(order.state, OrderState::CancelPending);
    } else {
        test.clock.set(taipei(MONDAY_DAYS + 2, 9));
        handover_submit(&test, "btc-again", &btc(OrderType::Market, OrderSide::Buy));
        expect(&[("btc-again", "FILLED")]);
        let twd = engine.paper.account_snapshot(TWD_A).unwrap();
        // The Monday purchase settled at the Wednesday open; Tuesday's
        // settles on Thursday.
        assert_eq!(twd.settled_cash.unwrap().to_string(), "2398144");
    }
    handover_view(&test, &marks)
}

/// Asserts that two handover views are equal, byte for byte.
fn assert_same_view(expected: &Value, actual: &Value, what: &str) {
    assert!(
        expected == actual,
        "{what}: views differ\nexpected {}\nactual {}",
        serde_json::to_string_pretty(expected).unwrap(),
        serde_json::to_string_pretty(actual).unwrap()
    );
}

/// Hands one PAPER database Python -> Rust -> Python -> Rust -> Python,
/// each engine crashing after its phase: every restore must report exactly
/// the positions, cash and working orders the previous engine reported.
async fn simulator_handover(
    rust_url: String,
    python_url: String,
    mut python: impl FnMut() -> Command,
) {
    let dir = TempDir::new("sim-handover");
    let view = |n: u8| dir.file(&format!("view-{n}.json"));
    let read = |path: std::path::PathBuf| -> Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    };
    let tool = "tools/execution_simulator_handover.py";
    run_python(
        python(),
        tool,
        &["start", &python_url, view(0).to_str().unwrap()],
    );
    let (url, v0) = (rust_url.clone(), read(view(0)));
    let v1 = tokio::task::spawn_blocking(move || rust_phase(&url, 1, &v0))
        .await
        .unwrap();
    std::fs::write(view(1), serde_json::to_string_pretty(&v1).unwrap()).unwrap();
    run_python(
        python(),
        tool,
        &[
            "resume",
            &python_url,
            "2",
            view(1).to_str().unwrap(),
            view(2).to_str().unwrap(),
        ],
    );
    let (url, v2) = (rust_url.clone(), read(view(2)));
    let v3 = tokio::task::spawn_blocking(move || rust_phase(&url, 3, &v2))
        .await
        .unwrap();
    std::fs::write(view(3), serde_json::to_string_pretty(&v3).unwrap()).unwrap();
    run_python(
        python(),
        tool,
        &["resume", &python_url, "4", view(3).to_str().unwrap(), "-"],
    );
}

/// Hands a PAPER database between the engines on SQLite.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simulator_state_hands_over_between_engines_on_sqlite() {
    if python().is_none() {
        return;
    }
    let dir = TempDir::new("sim-handover-db");
    let db = dir.file("handover.db");
    simulator_handover(
        sqlite_url(&db),
        format!("sqlite:///{}", db.display()),
        || python().unwrap(),
    )
    .await;
}

/// Hands a PAPER database between the engines on PostgreSQL, in a scratch
/// schema (`JOSEPH_TEST_POSTGRES_URL`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn simulator_state_hands_over_between_engines_on_postgres() {
    let Ok(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let Some(_) = python_with_psycopg() else {
        return;
    };
    let schema = format!("joseph_handover_{}", std::process::id());
    let mut admin = sqlx::PgConnection::connect(&url).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"
        )))
        .await
        .unwrap();
    let separator = if url.contains('?') { '&' } else { '?' };
    let options = format!("{separator}options=-c%20search_path%3D{schema}");
    let python_url = format!(
        "{}{options}",
        url.replacen("postgres://", "postgresql+psycopg://", 1)
    );
    simulator_handover(format!("{url}{options}"), python_url, || {
        python_with_psycopg().unwrap()
    })
    .await;
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .await
        .unwrap();
    admin.close().await.unwrap();
}

/// Returns a Python command of the Execution project that can import
/// `psycopg` (the services do not depend on it): `JOSEPH_EXECUTION_PYTHON`
/// when it has it, else `uv run --with psycopg[binary]`. `None` (or a
/// failure when `JOSEPH_REQUIRE_PYTHON_COMPAT=1`) without one.
fn python_with_psycopg() -> Option<Command> {
    let has_psycopg = |mut command: Command| {
        command
            .current_dir(support::repository_root())
            .args(["-c", "import psycopg"])
            .output()
            .is_ok_and(|output| output.status.success())
    };
    if let Some(command) = python()
        && has_psycopg(command)
    {
        return python();
    }
    let uv = || {
        let mut command = Command::new("uv");
        command.args([
            "run",
            "--offline",
            "--project",
            "joseph-execution-engine",
            "--with",
            "psycopg[binary]>=3.2,<4",
            "python",
        ]);
        command
    };
    if has_psycopg(uv()) {
        return Some(uv());
    }
    assert!(
        std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() != Ok("1"),
        "a Python environment with psycopg is required"
    );
    eprintln!("skipping the PostgreSQL handover: no Python with psycopg");
    None
}
