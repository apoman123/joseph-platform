// SPDX-License-Identifier: MIT
//! End-to-end flows of the Rust Execution service: signal intake -> risk ->
//! OMS -> PAPER -> audit over HTTP, SHADOW recording, the LIVE gate
//! refusing without touching any adapter, restart recovery from the
//! database (outbox resumes, unknown ACK reconciled without a second
//! submit), the PAPER simulator surviving a crash (positions, cash and
//! every kind of working order, on SQLite and PostgreSQL), the background
//! loops with graceful shutdown, and the user stream.

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use joseph_execution_core::decimals::fmt;
use joseph_execution_core::demo_market::DemoMarket;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::domain::market::{
    BookView, InstrumentMeta, MarketQuote, TradingSession,
};
use joseph_execution_core::enums::{
    IntentSource, KillSwitchScope, OrderMode, OrderSide, OrderState, OrderType, PositionEffect,
    TimeInForce,
};
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{
    Clock, MarketData, OrderQuery, PortResult, Store, TradingAdapter,
};
use joseph_execution_engine::app::Engine;
use joseph_execution_engine::jobs::{Jobs, enforce_kill_switches, pump_simulators};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use sqlx::{AssertSqlSafe, Connection, Executor};
use support::{
    BTC, PAPER_A, SERVICE_TOKEN, START_MS, TOKEN_A, TOKEN_B, TempDir, engine, engine_with,
    engine_with_ids, serve, sqlite_url,
};
use tokio_tungstenite::tungstenite::Message;

/// Returns tenant A's principal.
fn tenant_a() -> Principal {
    Principal::new("tenant-a", "user-a")
}

/// Returns tenant A's PAPER market IOC buy of `quantity` BTC.
fn market_buy(quantity: &str) -> OrderIntentRequest {
    let mut request = OrderIntentRequest::draft(
        PAPER_A,
        BTC,
        OrderSide::Buy,
        OrderType::Market,
        quantity.parse().unwrap(),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    request.time_in_force = TimeInForce::Ioc;
    request
}

/// Sends `method` `path` with `token` (service token when `None`) and
/// `body`; returns the status and JSON body.
async fn call(
    base: &str,
    method: reqwest::Method,
    path: &str,
    token: Option<&str>,
    key: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let client = reqwest::Client::new();
    let mut request = client.request(method, format!("{base}{path}"));
    request = match token {
        Some(token) => request.bearer_auth(token),
        None => request.header("X-Joseph-Service-Token", SERVICE_TOKEN),
    };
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

/// Signal intake -> risk -> OMS -> PAPER fill -> audit over HTTP: one order
/// per signal and deployment, redelivery replays, and the audit chain
/// records the whole path.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn signal_intake_to_audit_on_paper() {
    let test = tokio::task::spawn_blocking(engine).await.unwrap();
    let served = serve(&test.engine).await;
    let base = served.base.clone();
    let post = reqwest::Method::POST;
    let (status, deployment) = call(
        &base,
        post.clone(),
        "/v1/deployments",
        Some(TOKEN_A),
        None,
        Some(json!({
        "strategy_version_id": "e2e-trend:v1", "account_id": PAPER_A, "mode": "PAPER",
        "limits": {"max_notional": "5000", "max_open_positions": 3, "max_daily_loss": "500",
                   "allowed_instruments": [BTC], "max_leverage": "2"},
        "sizing": {"model": "RISK_PCT", "risk_pct": "0.5"}})),
    )
    .await;
    assert_eq!(status, 201, "{deployment}");
    let signal = json!({
        "signal_id": "sig-e2e-1", "tenant_id": "tenant-a", "strategy_version_id": "e2e-trend:v1",
        "instrument_id": BTC, "direction": "LONG", "kind": "ENTRY_CONFIRMED", "mode": "PAPER",
        "bar_close_ms": START_MS - 1_000, "entry_price": null, "stop_price": "94000",
        "target_price": "97000"});
    let (status, unauthenticated) = call(
        &base,
        post.clone(),
        "/internal/v1/signals",
        Some(TOKEN_A),
        None,
        Some(signal.clone()),
    )
    .await;
    assert_eq!(
        status, 401,
        "user tokens cannot post signals: {unauthenticated}"
    );
    let (status, first) = call(
        &base,
        post.clone(),
        "/internal/v1/signals",
        None,
        None,
        Some(signal.clone()),
    )
    .await;
    assert_eq!(status, 202);
    let result = &first["results"][0];
    assert_eq!(result["decision"], "ALLOW", "{first}");
    assert_eq!(result["replayed"], false);
    let (_, again) = call(
        &base,
        post.clone(),
        "/internal/v1/signals",
        None,
        None,
        Some(signal),
    )
    .await;
    assert_eq!(again["results"][0]["replayed"], true);
    assert_eq!(again["results"][0]["intent_id"], result["intent_id"]);
    let (_, orders) = call(
        &base,
        reqwest::Method::GET,
        "/v1/orders",
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    let orders = orders["orders"].as_array().unwrap();
    assert_eq!(orders.len(), 3, "entry plus stop-loss and take-profit legs");
    let entry = orders.iter().find(|o| o["role"] == "PRIMARY").unwrap();
    assert_eq!(entry["state"], "FILLED");
    assert_eq!(entry["signal_id"], "sig-e2e-1");
    assert_eq!(entry["strategy_version_id"], "e2e-trend:v1");
    let (_, audit) = call(
        &base,
        reqwest::Method::GET,
        "/v1/audit/events?limit=1000",
        Some(TOKEN_A),
        None,
        None,
    )
    .await;
    assert_eq!(audit["chain_valid"], true);
    let actions: Vec<&str> = audit["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["action"].as_str().unwrap())
        .collect();
    for wanted in ["deployment.created", "intent.created", "order.filled"] {
        assert!(
            actions
                .iter()
                .any(|a| a.starts_with(wanted.split('.').next().unwrap())),
            "{wanted} missing from {actions:?}"
        );
    }
    let (_, b_orders) = call(
        &base,
        reqwest::Method::GET,
        "/v1/orders",
        Some(TOKEN_B),
        None,
        None,
    )
    .await;
    assert!(
        b_orders["orders"].as_array().unwrap().is_empty(),
        "tenants are isolated"
    );
    served.stop().await;
}

/// SHADOW orders fill in the simulator, are recorded with their deviation
/// from the decision mark, and never reach a venue.
#[tokio::test(flavor = "multi_thread")]
async fn shadow_orders_are_recorded_not_sent() {
    let test = tokio::task::spawn_blocking(engine).await.unwrap();
    let engine = Arc::clone(&test.engine);
    tokio::task::spawn_blocking(move || {
        let mut request = market_buy("0.010");
        request.mode = OrderMode::Shadow;
        let result = engine
            .oms
            .submit_intent(&tenant_a(), &request, "shadow-1", None, None)
            .unwrap();
        assert_eq!(result.orders[0].state, OrderState::Filled);
        assert_eq!(result.orders[0].mode, OrderMode::Shadow);
        let records = engine.shadow.records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].client_order_id, result.orders[0].client_order_id);
        assert!(records[0].decision_mark.is_some());
        assert!(records[0].deviation_bps.is_some());
        assert_eq!(engine.paper.submit_calls(), 0, "PAPER is untouched");
        assert!(engine.registry.live_calls().values().all(Vec::is_empty));
        let positions = engine
            .oms
            .list_positions(&tenant_a(), Some(PAPER_A))
            .unwrap();
        assert_eq!(positions[0]["mode"], "SHADOW");
    })
    .await
    .unwrap();
}

/// LIVE fails closed: without a preview token, with the global gate off,
/// and with the gate on but no armed, verified account; no LIVE adapter
/// method is ever called.
#[tokio::test(flavor = "multi_thread")]
async fn live_is_refused_at_every_gate() {
    for gate in [false, true] {
        let test = tokio::task::spawn_blocking(move || {
            engine_with(None, |s| s.live_trading_enabled = gate, None, None)
        })
        .await
        .unwrap();
        let engine = Arc::clone(&test.engine);
        tokio::task::spawn_blocking(move || {
            let mut request = market_buy("0.010");
            request.mode = OrderMode::Live;
            let unpreviewed = engine
                .oms
                .submit_intent(&tenant_a(), &request, "live-1", None, None)
                .unwrap_err();
            assert_eq!(unpreviewed.code.as_str(), "PREVIEW_REQUIRED");
            let preview = engine.oms.preview(&tenant_a(), &request, None).unwrap();
            assert!(!preview.allowed, "gate {gate}: LIVE preview must deny");
            let mut signed = preview.normalized.clone();
            signed.preview_token = Some(preview.token.clone());
            let submitted = engine
                .oms
                .submit_intent(&tenant_a(), &signed, "live-2", None, None)
                .unwrap();
            assert!(!submitted.decision.allowed());
            assert!(submitted.orders.is_empty());
            let armed = engine
                .accounts
                .grant_live_consent(&tenant_a(), PAPER_A, "000000", true, None)
                .unwrap_err();
            assert!(matches!(
                armed.code.as_str(),
                "TRADE_MODE_DISABLED" | "STEP_UP_REQUIRED"
            ));
            assert!(
                engine.registry.live_calls().values().all(Vec::is_empty),
                "no LIVE adapter call: {:?}",
                engine.registry.live_calls()
            );
            assert_eq!(engine.paper.submit_calls(), 0);
        })
        .await
        .unwrap();
    }
}

/// Restart recovery: a crash leaves a RESERVED order with a pending SUBMIT
/// and an order whose ACK was lost; a new engine on the same database
/// resumes the outbox and reconciles the unknown ACK by client id without
/// submitting it twice (the venue outlives the restart).
#[tokio::test(flavor = "multi_thread")]
async fn restart_resumes_the_outbox_and_reconciles_unknown_acks() {
    let dir = TempDir::new("restart");
    let url = sqlite_url(&dir.file("exec.db"));
    let clock = Arc::new(ManualClock::new(START_MS));
    let market = Arc::new(joseph_execution_core::demo_market::DemoMarket::new(
        clock.clone(),
    ));
    let venue = Arc::new(PaperVenue::new(
        market.clone() as Arc<dyn MarketData>,
        clock.clone() as Arc<dyn Clock>,
        "paper",
    ));
    let (url1, venue1, clock1) = (url.clone(), Arc::clone(&venue), clock.clone());
    let (pending_id, unknown_id) = tokio::task::spawn_blocking(move || {
        let first = engine_with(
            Some(&url1),
            |s| s.inline_dispatch = false,
            Some(venue1),
            Some(clock1),
        );
        let pending = first
            .engine
            .oms
            .submit_intent(
                &tenant_a(),
                &market_buy("0.010"),
                "restart-pending",
                None,
                None,
            )
            .unwrap();
        assert_eq!(pending.orders[0].state, OrderState::Reserved);
        first.engine.paper.faults(|f| f.drop_ack_next = 1);
        let mut eth = market_buy("0.10");
        eth.instrument_id = "mock:perp:ETHUSD".into();
        let unknown = first
            .engine
            .oms
            .submit_intent(&tenant_a(), &eth, "restart-unknown", None, None)
            .unwrap();
        first
            .engine
            .oms
            .dispatch_order(&unknown.orders[0].order_id)
            .unwrap();
        let state = first
            .engine
            .oms
            .get_order(&tenant_a(), &unknown.orders[0].order_id)
            .unwrap()
            .state;
        assert_eq!(state, OrderState::UnknownReconciling);
        let report = joseph_execution_engine::handover::report(&first.engine.store).unwrap();
        assert_eq!(
            report["ready_to_hand_over"], false,
            "a SUBMIT is still pending"
        );
        assert_eq!(report["unknown_ack_orders"].as_array().unwrap().len(), 1);
        // The process dies here: nothing else of the first engine runs.
        (
            pending.orders[0].order_id.clone(),
            unknown.orders[0].order_id.clone(),
        )
    })
    .await
    .unwrap();
    assert_eq!(
        venue.submit_calls(),
        1,
        "only the lost-ACK order reached the venue"
    );
    clock.advance(10_000);
    let (url2, venue2, clock2) = (url.clone(), Arc::clone(&venue), clock.clone());
    tokio::task::spawn_blocking(move || {
        let second = engine_with_ids(Some(&url2), |_| {}, Some(venue2), Some(clock2), "restart");
        second.engine.oms.dispatch_pending(50).unwrap();
        for id in [&pending_id, &unknown_id] {
            let order = second.engine.oms.get_order(&tenant_a(), id).unwrap();
            assert_eq!(order.state, OrderState::Filled, "{id}");
        }
        let report = joseph_execution_engine::handover::report(&second.engine.store).unwrap();
        assert_eq!(report["ready_to_hand_over"], true, "{report:#}");
        assert_eq!(report["audit"]["tenant-a"]["chain_valid"], true);
    })
    .await
    .unwrap();
    assert_eq!(
        venue.submit_calls(),
        2,
        "the pending SUBMIT was sent once and the unknown ACK was not resent"
    );
}

/// Market data whose quotes can be switched off (the simulator then leaves
/// a market order ACKNOWLEDGED, as when Market fails at submission).
struct QuietMarket {
    /// Delegate.
    inner: Arc<DemoMarket>,
    /// Quotes are withheld while set.
    quiet: AtomicBool,
}

impl MarketData for QuietMarket {
    /// Returns the delegate's metadata.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        self.inner.instrument(instrument_id)
    }
    /// Returns the delegate's quote unless quiet.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        if self.quiet.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.inner.quote(instrument_id)
    }
    /// Returns the delegate's book unless quiet.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        if self.quiet.load(Ordering::SeqCst) {
            return Ok(None);
        }
        self.inner.order_book(instrument_id, depth)
    }
    /// Returns the delegate's sessions.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        self.inner.sessions(calendar, start_ms, end_ms)
    }
    /// Returns the delegate's previous close.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        self.inner.previous_close(instrument_id)
    }
}

/// Returns tenant A's resting GTC BTC limit buy at `price`.
fn limit_buy(price: &str) -> OrderIntentRequest {
    let mut request = market_buy("0.010");
    request.order_type = OrderType::Limit;
    request.time_in_force = TimeInForce::Gtc;
    request.limit_price = Some(price.parse().unwrap());
    request
}

/// Returns the state of the order of tenant A's intent `key` on `engine`.
fn state_of(engine: &Engine, key: &str) -> OrderState {
    let order = engine
        .oms
        .lookup(&tenant_a(), key)
        .unwrap()
        .unwrap()
        .orders
        .remove(0);
    order.state
}

/// What a client and the reconciler see of tenant A's paper account: the
/// account summary, the simulator's balances, positions and open orders.
fn paper_view(engine: &Engine) -> Value {
    let snapshot = engine.paper.account_snapshot(PAPER_A).unwrap();
    let positions: Vec<Value> = engine
        .paper
        .list_positions(PAPER_A)
        .unwrap()
        .iter()
        .map(|p| json!([p.instrument_id, fmt(p.signed_qty), p.entry_price.map(fmt)]))
        .collect();
    let mut orders: Vec<Value> = engine
        .paper
        .list_open_orders(PAPER_A)
        .unwrap()
        .iter()
        .map(|o| json!([o.client_order_id, o.status.as_str(), fmt(o.filled_base)]))
        .collect();
    orders.sort_by_key(Value::to_string);
    json!({
        "summary": engine.accounts.summary(&tenant_a(), PAPER_A).unwrap(),
        "equity": snapshot.equity.to_string(),
        "settled_cash": snapshot.settled_cash.map(|c| c.to_string()),
        "positions": positions,
        "open_orders": orders,
    })
}

/// Runs the PAPER crash drill on the database at `url`: a first engine
/// opens a position, rests a limit, triggers a stop-limit, leaves a cancel
/// pending and an ACKNOWLEDGED market order, then dies; a second engine on
/// the same database restores its simulator, reports the same state with
/// no position mismatch, and completes every order.
fn paper_crash_drill(url: &str) {
    let clock = Arc::new(ManualClock::new(START_MS));
    let quiet = Arc::new(QuietMarket {
        inner: Arc::new(DemoMarket::new(clock.clone())),
        quiet: AtomicBool::new(false),
    });
    let venue = Arc::new(PaperVenue::new(
        quiet.clone() as Arc<dyn MarketData>,
        clock.clone() as Arc<dyn Clock>,
        "paper",
    ));
    let first = engine_with(Some(url), |_| {}, Some(venue), Some(clock.clone()));
    let engine = &first.engine;
    let set_mark = |mark: i64| {
        engine
            .demo_market
            .as_ref()
            .unwrap()
            .set_mark(BTC, Decimal::from(mark), 1, None);
        quiet.inner.set_mark(BTC, Decimal::from(mark), 1, None);
    };
    let submit = |key: &str, request: &OrderIntentRequest| {
        let result = engine
            .oms
            .submit_intent(&tenant_a(), request, key, None, None)
            .unwrap();
        assert!(result.decision.allowed(), "{key}: {:?}", result.decision);
        result.orders[0].order_id.clone()
    };
    submit("buy", &market_buy("0.010"));
    submit("rest", &limit_buy("93000"));
    let mut stop = market_buy("0.010");
    stop.side = OrderSide::Sell;
    stop.position_effect = PositionEffect::Close;
    stop.reduce_only = true;
    stop.order_type = OrderType::StopLimit;
    stop.trigger_price = Some("94000".parse().unwrap());
    stop.limit_price = Some("99000".parse().unwrap());
    stop.time_in_force = TimeInForce::Gtc;
    submit("stop", &stop);
    set_mark(93_900);
    pump_simulators(engine).unwrap();
    let cancel = submit("cancel", &limit_buy("90000"));
    engine.paper.faults(|f| f.cancel_timeout_next = 1);
    engine.oms.cancel_order(&tenant_a(), &cancel).unwrap();
    quiet.quiet.store(true, Ordering::SeqCst);
    submit("acked", &market_buy("0.010"));
    for (key, state) in [
        ("buy", OrderState::Filled),
        ("rest", OrderState::Acknowledged),
        ("stop", OrderState::Acknowledged),
        ("cancel", OrderState::CancelPending),
        ("acked", OrderState::Acknowledged),
    ] {
        assert_eq!(state_of(engine, key), state, "before the crash: {key}");
    }
    let before = paper_view(engine);
    // The process dies here; a new engine starts on the same database.
    drop(first);
    let second = engine_with_ids(Some(url), |_| {}, None, Some(clock.clone()), "restart");
    let engine = &second.engine;
    let market = engine.demo_market.clone().unwrap();
    market.set_mark(BTC, Decimal::from(93_900), 1, None);
    engine.restore_simulators().unwrap();
    assert_eq!(paper_view(engine), before, "the restored simulator");
    let report = engine.reconciler.run_once().unwrap();
    assert_eq!(report.mismatches, 0);
    pump_simulators(engine).unwrap();
    assert_eq!(state_of(engine, "cancel"), OrderState::Canceled);
    assert_eq!(state_of(engine, "acked"), OrderState::Filled);
    market.set_mark(BTC, Decimal::from(99_500), 1, None);
    pump_simulators(engine).unwrap();
    assert_eq!(
        state_of(engine, "stop"),
        OrderState::Filled,
        "the trigger survived the restart"
    );
    market.set_mark(BTC, Decimal::from(92_000), 1, None);
    pump_simulators(engine).unwrap();
    assert_eq!(state_of(engine, "rest"), OrderState::Filled);
    let again = engine
        .oms
        .submit_intent(&tenant_a(), &market_buy("0.010"), "again", None, None)
        .unwrap();
    assert!(again.decision.allowed());
    assert_eq!(again.orders[0].state, OrderState::Filled);
    let (fill_ids, order_ids) = engine
        .store
        .read(|uow| {
            let fills: Vec<String> = uow
                .fills()
                .list("tenant-a", None, None, 1_000)
                .into_iter()
                .map(|f| f.exchange_fill_id)
                .collect();
            let orders: Vec<String> = uow
                .orders()
                .list(&OrderQuery {
                    tenant_id: Some("tenant-a".into()),
                    limit: 1_000,
                    ..OrderQuery::default()
                })
                .into_iter()
                .filter_map(|o| o.exchange_order_id)
                .collect();
            (fills, orders)
        })
        .unwrap();
    let unique = |ids: &[String]| ids.iter().collect::<std::collections::BTreeSet<_>>().len();
    assert_eq!(fill_ids.len(), 5, "{fill_ids:?}");
    assert_eq!(unique(&fill_ids), fill_ids.len(), "{fill_ids:?}");
    assert_eq!(unique(&order_ids), order_ids.len(), "{order_ids:?}");
}

/// The PAPER crash drill on SQLite.
#[tokio::test(flavor = "multi_thread")]
async fn paper_simulator_survives_a_crash_on_sqlite() {
    let dir = TempDir::new("paper-crash");
    let url = sqlite_url(&dir.file("exec.db"));
    tokio::task::spawn_blocking(move || paper_crash_drill(&url))
        .await
        .unwrap();
}

/// The PAPER crash drill on PostgreSQL, in a scratch schema
/// (`JOSEPH_TEST_POSTGRES_URL`).
#[tokio::test(flavor = "multi_thread")]
async fn paper_simulator_survives_a_crash_on_postgres() {
    let Ok(server) = std::env::var("JOSEPH_TEST_POSTGRES_URL") else {
        eprintln!("skipping PostgreSQL: JOSEPH_TEST_POSTGRES_URL is unset");
        return;
    };
    let schema = format!("joseph_paper_crash_{}", std::process::id());
    let mut admin = sqlx::PgConnection::connect(&server).await.unwrap();
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}"
        )))
        .await
        .unwrap();
    let separator = if server.contains('?') { '&' } else { '?' };
    let url = format!("{server}{separator}options=-c%20search_path%3D{schema}");
    let drill = tokio::task::spawn_blocking(move || paper_crash_drill(&url)).await;
    admin
        .execute(AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .await
        .unwrap();
    admin.close().await.unwrap();
    drill.unwrap();
}

/// The background loops fill a resting order when the market crosses it,
/// enforce an engaged kill switch on a working order, and stop gracefully.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_loops_fill_enforce_and_stop() {
    let test = tokio::task::spawn_blocking(|| {
        engine_with(
            None,
            |s| {
                s.background_tasks = true;
                s.tick_interval_ms = 20;
                s.outbox_interval_ms = 20;
                s.reconcile_interval_ms = 50;
                s.kill_switch_interval_ms = 30;
                s.demo_walk_bps = 0;
            },
            None,
            None,
        )
    })
    .await
    .unwrap();
    let engine = Arc::clone(&test.engine);
    let (rest, guard) = tokio::task::spawn_blocking(move || {
        let mut limit = market_buy("0.010");
        limit.order_type = OrderType::Limit;
        limit.time_in_force = TimeInForce::Gtc;
        limit.limit_price = Some("94000".parse().unwrap());
        let rest = engine
            .oms
            .submit_intent(&tenant_a(), &limit, "rest", None, None)
            .unwrap()
            .orders[0]
            .order_id
            .clone();
        limit.limit_price = Some("90000".parse().unwrap());
        let guard = engine
            .oms
            .submit_intent(&tenant_a(), &limit, "guard", None, None)
            .unwrap()
            .orders[0]
            .order_id
            .clone();
        (rest, guard)
    })
    .await
    .unwrap();
    let jobs = Jobs::start(&test.engine);
    test.engine
        .demo_market
        .as_ref()
        .unwrap()
        .set_mark(BTC, "93990".parse().unwrap(), 1, None);
    let engine = Arc::clone(&test.engine);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let engine = Arc::clone(&engine);
        let id = rest.clone();
        let state = tokio::task::spawn_blocking(move || {
            engine.oms.get_order(&tenant_a(), &id).unwrap().state
        })
        .await
        .unwrap();
        if state == OrderState::Filled {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the ticker never filled the order"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // Engage a switch behind the service's back (as an operator might in
    // SQL during an incident): the enforcement loop cancels the order.
    let engine2 = Arc::clone(&engine);
    tokio::task::spawn_blocking(move || {
        engine2
            .store
            .transact(|uow| {
                uow.kill_switches().upsert(KillSwitch {
                    tenant_id: "tenant-a".into(),
                    scope: KillSwitchScope::Global,
                    target_id: None,
                    engaged: true,
                    cancel_open_orders: true,
                    flatten_positions: false,
                    reason: "incident".into(),
                    actor: "user:ops".into(),
                    changed_at_ms: START_MS,
                });
                Ok(())
            })
            .unwrap();
    })
    .await
    .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        let engine = Arc::clone(&engine);
        let id = guard.clone();
        let state = tokio::task::spawn_blocking(move || {
            engine.oms.get_order(&tenant_a(), &id).unwrap().state
        })
        .await
        .unwrap();
        if state == OrderState::Canceled {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "enforcement never canceled: {state:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::timeout(Duration::from_secs(30), jobs.shutdown())
        .await
        .expect("the loops stop gracefully");
    let engine3 = Arc::clone(&engine);
    let leftover = tokio::task::spawn_blocking(move || {
        pump_simulators(&engine3).unwrap();
        enforce_kill_switches(&engine3).unwrap()
    })
    .await
    .unwrap();
    assert_eq!(leftover, 0, "nothing left to enforce");
}

/// The user stream refuses bad tokens with 1008, subscribes with channel
/// filters, streams order events and replays from `last_sequence`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn user_stream_authenticates_streams_and_replays() {
    let test = tokio::task::spawn_blocking(engine).await.unwrap();
    let served = serve(&test.engine).await;
    let ws_base = served.base.replace("http://", "ws://");
    let (mut refused, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/v1/stream/user?token=nope"))
            .await
            .unwrap();
    let first = refused.next().await.unwrap().unwrap();
    let error: Value = serde_json::from_str(first.to_text().unwrap()).unwrap();
    assert_eq!(error["type"], "error");
    assert_eq!(error["payload"]["code"], "UNAUTHENTICATED");
    match refused.next().await {
        Some(Ok(Message::Close(Some(frame)))) => assert_eq!(u16::from(frame.code), 1008),
        other => panic!("expected close 1008, got {other:?}"),
    }
    let (mut socket, _) =
        tokio_tungstenite::connect_async(format!("{ws_base}/v1/stream/user?token={TOKEN_A}"))
            .await
            .unwrap();
    socket
        .send(Message::Text(
            json!({"action": "subscribe", "channels": [{"channel": "orders"}, {"channel": "bogus"}]})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let subscribed: Value =
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(subscribed["type"], "subscribed");
    assert_eq!(subscribed["payload"]["channels"], json!(["orders"]));
    let (status, _) = call(
        &served.base,
        reqwest::Method::POST,
        "/v1/orders/intents",
        Some(TOKEN_A),
        Some("ws-1"),
        Some(json!({"account_id": PAPER_A, "instrument_id": BTC, "side": "buy", "position_effect": "open",
                    "order_type": "market", "quantity_base": "0.010", "time_in_force": "IOC",
                    "reduce_only": false, "mode": "PAPER", "source": "MANUAL_TICKET"})),
    )
    .await;
    assert_eq!(status, 201);
    let mut sequences = Vec::new();
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), socket.next())
            .await
            .expect("an order event arrives")
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        if event["type"] == "heartbeat" {
            continue;
        }
        assert_eq!(event["channel"], "orders", "{event}");
        sequences.push(event["sequence"].as_u64().unwrap());
        if event["payload"]["state"] == "FILLED" {
            break;
        }
    }
    let first_seq = sequences[0];
    socket
        .send(Message::Text(
            json!({"action": "subscribe", "channels": [{"channel": "orders"}], "last_sequence": first_seq})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let _subscribed = socket.next().await.unwrap().unwrap();
    let replayed: Value =
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert!(replayed["sequence"].as_u64().unwrap() > first_seq);
    socket
        .send(Message::Text(
            json!({"action": "subscribe", "channels": [], "last_sequence": 1_000_000})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let _subscribed = socket.next().await.unwrap().unwrap();
    let snapshot: Value =
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(snapshot["type"], "snapshot_required");
    assert_eq!(snapshot["payload"]["reason"], "server restarted");
    socket
        .send(Message::Text(json!({"action": "ping"}).to_string().into()))
        .await
        .unwrap();
    let pong: Value =
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(pong["type"], "heartbeat");
    drop(socket);
    served.stop().await;
}
