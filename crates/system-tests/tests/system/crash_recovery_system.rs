// SPDX-License-Identifier: MIT
//! Crash recovery of PAPER trading: the Market and the Execution service
//! are both killed with SIGKILL in the middle of a burst of orders (as a
//! power loss would) and started again on the same databases, alternating
//! the Execution implementation so that every handover happens once:
//! Python -> Python, Python -> Rust, Rust -> Rust and Rust -> Python (in
//! that order when the configured Execution engine is Python, else from
//! Rust).
//!
//! After each restart the restored PAPER simulator must agree with the
//! database: no position is flagged by reconciliation, every order the
//! crash interrupted is resolved (no submission, cancel or market order
//! left pending), every resting order is still held (its cancel succeeds),
//! the untouched ETH position keeps its quantity, entry price and realized
//! PnL, settled cash is the starting cash plus the realized PnL the
//! database holds, and a new order passes the risk gateway and fills.
//!
//! The pair of services is the test's own (`CrashPair`), on its own
//! databases (SQLite files, or PostgreSQL schemas with
//! `JOSEPH_SYSTEM_POSTGRES_URL`); it needs the Rust binaries in every mix.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use joseph_system_tests::client::IDEMPOTENCY_HEADER;
use joseph_system_tests::config::Implementation;
use joseph_system_tests::stack::CrashPair;
use joseph_system_tests::values::{dec, decimal, new_key, quantize, wait_for};
use joseph_system_tests::{Api, MOCK_BTC, PAPER, TOKEN_A, session};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::support::q;

/// The mock ETH perpetual (untouched by the bursts).
const MOCK_ETH: &str = "mock:perp:ETHUSD";
/// Request timeout of the drill's clients.
const TIMEOUT: Duration = Duration::from_secs(30);

/// Builds a PAPER order body on tenant A's account.
fn order(instrument_id: &str, side: &str, quantity: &str, limit: Option<&str>) -> Value {
    json!({
        "account_id": PAPER,
        "instrument_id": instrument_id,
        "side": side,
        "position_effect": "open",
        "order_type": if limit.is_some() { "limit" } else { "market" },
        "quantity_base": quantity,
        "limit_price": limit,
        "trigger_price": null,
        "trigger_basis": null,
        "time_in_force": if limit.is_some() { "GTC" } else { "IOC" },
        "reduce_only": false,
        "margin_mode": "isolated",
        "leverage": "2",
        "bracket": null,
        "mode": "PAPER",
        "source": "MANUAL_TICKET",
        "strategy_version_id": null,
        "signal_id": null,
        "expires_at_ms": null,
        "preview_token": null,
    })
}

/// Submits `body`; returns the response body when the service answered
/// with JSON (`None` once it is gone).
fn submit(api: &Api, body: &Value) -> Option<Value> {
    let key = new_key();
    let reply = api.try_post(
        "/v1/orders/intents",
        Some(body),
        &[(IDEMPOTENCY_HEADER, &key)],
    )?;
    serde_json::from_str::<Value>(&reply.text)
        .ok()
        .filter(Value::is_object)
}

/// Returns a resting limit price 7% below the mark of `instrument_id`
/// (inside the default 10% band), with `places` decimals.
fn resting_price(api: &Api, instrument_id: &str, places: u32) -> String {
    let preview = api
        .post(
            "/v1/orders/preview",
            &order(instrument_id, "buy", "0.010", None),
        )
        .expect_json(&[200]);
    quantize(decimal(&preview["mark_price"]) * dec("0.93"), places).to_string()
}

/// Lists the paper account's orders.
fn orders(api: &Api) -> Vec<Value> {
    api.get("/v1/orders", &q(&[("account_id", PAPER)]))
        .expect_json(&[200])["orders"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

/// Returns the paper account's position in `instrument_id`, if open.
fn position(api: &Api, instrument_id: &str) -> Option<Value> {
    api.get("/v1/positions", &q(&[("account_id", PAPER)]))
        .expect_json(&[200])["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|p| p["instrument_id"] == instrument_id && p["side"] != "flat")
        .cloned()
}

/// Returns the state of order `order_id`.
fn state(api: &Api, order_id: &Value) -> String {
    orders(api)
        .iter()
        .find(|o| o["order_id"] == *order_id)
        .and_then(|o| o["state"].as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Places a resting BTC limit and returns its order id.
fn rest(api: &Api) -> Value {
    let price = resting_price(api, MOCK_BTC, 1);
    let body = submit(api, &order(MOCK_BTC, "buy", "0.010", Some(&price))).expect("rest answers");
    assert_eq!(body["risk"]["decision"], "ALLOW", "{body}");
    let id = body["orders"][0]["order_id"].clone();
    assert!(
        wait_for(Duration::from_secs(10), || state(api, &id)
            == "ACKNOWLEDGED"),
        "the resting order rests"
    );
    id
}

/// Sends small BTC orders and cancels until `stop` is set, ignoring
/// failures (the services die during the burst).
fn burst(api: &Api, price: &str, stop: &AtomicBool) {
    let mut round = 0_u32;
    while !stop.load(Ordering::SeqCst) {
        round += 1;
        let side = if round.is_multiple_of(2) {
            "sell"
        } else {
            "buy"
        };
        let _ = submit(api, &order(MOCK_BTC, side, "0.001", None));
        if let Some(body) = submit(api, &order(MOCK_BTC, "buy", "0.001", Some(price)))
            && let Some(id) = body["orders"][0]["order_id"].as_str()
        {
            let _ = api.try_post(&format!("/v1/orders/{id}/cancel"), None, &[]);
        }
    }
}

/// Checks everything a restarted engine must agree on; `held` are resting
/// orders placed before the crash, `eth` the untouched ETH position.
fn verify_restored(api: &Api, held: &Value, eth: &Value, run: usize) {
    // Every order the crash interrupted is resolved.
    let unresolved = |orders: &[Value]| -> Vec<Value> {
        orders
            .iter()
            .filter(|o| {
                let state = o["state"].as_str().unwrap_or_default();
                matches!(
                    state,
                    "RESERVED" | "SUBMITTING" | "UNKNOWN_RECONCILING" | "CANCEL_PENDING"
                ) || (o["order_type"] == "market"
                    && matches!(state, "ACKNOWLEDGED" | "PARTIALLY_FILLED"))
            })
            .cloned()
            .collect()
    };
    let resolved = wait_for(Duration::from_secs(45), || {
        unresolved(&orders(api)).is_empty()
    });
    assert!(
        resolved,
        "run {run}: orders left unresolved: {:?}",
        unresolved(&orders(api))
    );
    // Reconciliation (every second here) agrees with the restored simulator.
    thread::sleep(Duration::from_millis(2_500));
    let events = api
        .get("/v1/audit/events", &q(&[("limit", "1000")]))
        .expect_json(&[200]);
    let flagged: Vec<&Value> = events["events"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| e["action"] == "position.mismatch" || e["action"] == "position.unexpected")
        .collect();
    assert!(
        flagged.is_empty(),
        "run {run}: positions flagged: {flagged:?}"
    );
    // The untouched position is exactly as before.
    let now = position(api, MOCK_ETH).expect("the ETH position survives");
    for field in ["quantity_base", "entry_price", "realized_pnl"] {
        assert_eq!(now[field], eth[field], "run {run}: ETH {field}");
    }
    // Cash carried over: the simulator's settled cash is the starting cash
    // plus the realized PnL the database holds (the summary's equity less
    // the unrealized PnL of its open positions, valued at the same marks).
    let summary = api
        .get(&format!("/v1/accounts/{PAPER}/summary"), &[])
        .expect_json(&[200]);
    let unrealized: Decimal = summary["positions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|p| !p["unrealized_pnl"].is_null())
        .map(|p| decimal(&p["unrealized_pnl"]))
        .sum();
    // The simulator's ledger rounds each fill's amount to 12 decimals.
    let gap =
        (decimal(&summary["settled_cash"]) - (decimal(&summary["equity"]) - unrealized)).abs();
    assert!(
        gap <= dec("0.000000001"),
        "run {run}: settled cash differs by {gap}: {summary}"
    );
    // The resting order is still held by the simulator: its cancel lands.
    let id = held.as_str().unwrap_or_default();
    api.post_empty(&format!("/v1/orders/{id}/cancel"))
        .expect_json(&[200]);
    assert!(
        wait_for(Duration::from_secs(10), || state(api, held) == "CANCELED"),
        "run {run}: the resting order was forgotten ({})",
        state(api, held)
    );
    // New exposure passes the risk gateway and fills.
    let body = submit(api, &order(MOCK_BTC, "buy", "0.001", None)).expect("the engine answers");
    assert_eq!(body["risk"]["decision"], "ALLOW", "run {run}: {body}");
    let id = body["orders"][0]["order_id"].clone();
    assert!(
        wait_for(Duration::from_secs(15), || state(api, &id) == "FILLED"),
        "run {run}: a new order fills"
    );
}

/// Kills both services mid-burst and restarts them, alternating the
/// Execution implementation; the restored PAPER state must be complete.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_paper_state_survives_killing_both_services() {
    let Some(s) = session() else { return };
    let Some(spawn) = s.stack().spawn_config() else {
        eprintln!("skipping the crash drill: the stack is not started by this harness");
        return;
    };
    use Implementation::{Python, Rust};
    let chain = match spawn.execution_engine {
        Python => [Python, Python, Rust, Rust, Python],
        Rust => [Rust, Rust, Python, Python, Rust],
    };
    let mut pair = CrashPair::start(
        spawn,
        chain[0],
        &[("JOSEPH_RECONCILE_INTERVAL_MS", "1000".to_owned())],
    )
    .unwrap_or_else(|err| panic!("the crash pair starts: {err}"));
    let api = |pair: &CrashPair| {
        Api::new(
            s.stack().http().clone(),
            &pair.execution_url(),
            Some(TOKEN_A),
            TIMEOUT,
        )
    };
    let client = api(&pair);
    let body = submit(&client, &order(MOCK_ETH, "buy", "0.10", None)).expect("ETH answers");
    assert_eq!(body["risk"]["decision"], "ALLOW", "{body}");
    assert!(wait_for(Duration::from_secs(15), || position(
        &client, MOCK_ETH
    )
    .is_some()));
    let eth = position(&client, MOCK_ETH).expect("ETH position");
    for (run, next) in chain.iter().enumerate().skip(1) {
        let client = api(&pair);
        let held = rest(&client);
        let price = resting_price(&client, MOCK_BTC, 1);
        let stop = Arc::new(AtomicBool::new(false));
        let sender = {
            let (client, stop) = (api(&pair), Arc::clone(&stop));
            thread::spawn(move || burst(&client, &price, &stop))
        };
        thread::sleep(Duration::from_millis(1_500));
        pair.kill();
        stop.store(true, Ordering::SeqCst);
        let _ = sender.join();
        pair.restart(*next)
            .unwrap_or_else(|err| panic!("run {run}: restart as {}: {err}", next.name()));
        verify_restored(&api(&pair), &held, &eth, run);
    }
    drop(pair);
}
