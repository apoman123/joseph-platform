// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! LIVE Hyperliquid wiring end to end: an API wallet key sealed in the
//! vault, Python's gates (global gate, verification, arming, preview
//! tokens) in front of the Hyperliquid adapter, and a local mock of the
//! Hyperliquid API that recovers the EIP-712 signer of every `/exchange`
//! action and refuses any signer but the approved agent. Every key is
//! fake.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use axum::body::{Body, Bytes};
use axum::http::Response;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::domain::market::InstrumentMeta;
use joseph_execution_core::enums::{
    FeedState, InstrumentStatus, IntentSource, OrderMode, OrderSide, OrderState, OrderType,
};
use joseph_execution_core::ports::PortResult;
use joseph_execution_engine::app::Engine;
use joseph_execution_engine::step_up::totp;
use joseph_execution_venues::hyperliquid_signing::{
    AgentKey, L1Signature, action_hash, recover_address, typed_data_digest,
};
use joseph_execution_venues::pyjson::Json;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use support::{START_MS, engine_with};

/// Canonical id of the Hyperliquid BTC perpetual.
const BTC: &str = "hyperliquid:perp:BTC";
/// TOTP secret of the test settings.
const TOTP: &str = "JBSWY3DPEHPK3PXP";
/// Documented key order of the actions Joseph sends.
const KEY_ORDER: &[&str] = &[
    "type",
    "orders",
    "cancels",
    "modifies",
    "grouping",
    "asset",
    "isCross",
    "leverage",
    "a",
    "b",
    "p",
    "s",
    "r",
    "t",
    "c",
    "limit",
    "trigger",
    "tif",
    "isMarket",
    "triggerPx",
    "tpsl",
    "cloid",
    "oid",
    "order",
];

/// Returns the fake API wallet key.
fn agent_key() -> String {
    format!("0x{}", "11".repeat(32))
}

/// Returns the fake master account address.
fn master() -> String {
    format!("0x{}", "ab".repeat(20))
}

/// Returns tenant A's principal.
fn tenant_a() -> Principal {
    Principal::new("tenant-a", "user-a")
}

/// Rebuilds a received action in the documented key order, so the
/// recovered signer only matches when the adapter signed that order.
fn canonical(value: &Value) -> Json {
    match value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Number(n) => Json::Int(n.as_i64().unwrap()),
        Value::String(s) => Json::str(s.clone()),
        Value::Array(items) => Json::Arr(items.iter().map(canonical).collect()),
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by_key(|k| KEY_ORDER.iter().position(|o| o == k).unwrap());
            Json::Obj(
                keys.into_iter()
                    .map(|k| (k.clone(), canonical(&map[k])))
                    .collect(),
            )
        }
    }
}

/// What the mock venue saw.
#[derive(Debug, Default)]
struct Seen {
    /// `/info` request types in order.
    info: Vec<String>,
    /// Verified `/exchange` actions in order.
    actions: Vec<Value>,
}

/// A mock of the Hyperliquid API on a loopback port.
struct MockHyperliquid {
    /// Base URL.
    base: String,
    /// Requests received.
    seen: Arc<Mutex<Seen>>,
    /// Runtime serving the mock.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for MockHyperliquid {
    /// Stops the mock runtime without blocking.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Answers one request, verifying the agent signature of every action.
fn answer(seen: &Mutex<Seen>, path: &str, body: &[u8]) -> (u16, Value) {
    let request: Value = serde_json::from_slice(body).unwrap();
    let mut seen = seen.lock().unwrap_or_else(PoisonError::into_inner);
    if path == "/info" {
        let kind = request["type"].as_str().unwrap().to_owned();
        seen.info.push(kind.clone());
        let user = request["user"].as_str().unwrap_or_default();
        let reply = match kind.as_str() {
            "allMids" => json!({"BTC": "95000"}),
            "userRole" => json!({"role": "agent", "data": {"user": master()}}),
            "meta" => json!({"universe": [{"name": "BTC", "szDecimals": 5}]}),
            "clearinghouseState" => {
                assert_eq!(user, master(), "info uses the master address");
                json!({"marginSummary": {"accountValue": "100000", "totalMarginUsed": "0"},
                       "assetPositions": [], "time": START_MS})
            }
            "frontendOpenOrders" | "userFillsByTime" => json!([]),
            _ => json!({"status": "unknownOid"}),
        };
        return (200, reply);
    }
    let nonce = request["nonce"].as_u64().unwrap();
    let expires = request["expiresAfter"].as_u64().unwrap();
    assert_eq!(expires, nonce + 60_000);
    assert!(request["vaultAddress"].is_null());
    let signature = L1Signature {
        r: request["signature"]["r"].as_str().unwrap().to_owned(),
        s: request["signature"]["s"].as_str().unwrap().to_owned(),
        v: u8::try_from(request["signature"]["v"].as_u64().unwrap()).unwrap(),
    };
    let hash = action_hash(&canonical(&request["action"]), None, nonce, Some(expires));
    let signer = recover_address(&typed_data_digest(&hash, true), &signature);
    let agent = AgentKey::parse(&agent_key()).unwrap().address();
    if signer.as_deref() != Some(agent.as_str()) {
        return (
            200,
            json!({"status": "err", "response": "L1 error: User or API Wallet does not exist."}),
        );
    }
    seen.actions.push(request["action"].clone());
    match request["action"]["type"].as_str().unwrap() {
        "order" => (
            200,
            json!({"status": "ok", "response": {"type": "order",
                   "data": {"statuses": [{"resting": {"oid": 777}}]}}}),
        ),
        _ => (
            200,
            json!({"status": "ok", "response": {"type": "default"}}),
        ),
    }
}

impl MockHyperliquid {
    /// Starts the mock on a free loopback port.
    fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let seen = Arc::new(Mutex::new(Seen::default()));
        let shared = Arc::clone(&seen);
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(move |uri: axum::http::Uri, body: Bytes| {
            let seen = Arc::clone(&shared);
            async move {
                let (status, reply) = answer(&seen, uri.path(), &body);
                Response::builder()
                    .status(status)
                    .body(Body::from(reply.to_string()))
                    .unwrap()
            }
        });
        runtime.spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            base,
            seen,
            runtime: Some(runtime),
        }
    }

    /// Returns the verified actions so far.
    fn actions(&self) -> Vec<Value> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .actions
            .clone()
    }

    /// Returns the `/info` request types so far.
    fn info(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .info
            .clone()
    }
}

/// Builds an engine with the gate on whose Hyperliquid adapter talks to
/// `mock`, and lists BTC in its market.
fn hyperliquid_engine(mock: &MockHyperliquid) -> Arc<Engine> {
    let base = mock.base.clone();
    let test = engine_with(
        None,
        move |s| {
            s.live_trading_enabled = true;
            s.venues.urls = BTreeMap::from([(
                "hyperliquid".to_owned(),
                BTreeMap::from([("rest_url".to_owned(), base)]),
            )]);
        },
        None,
        None,
    );
    let mut meta = InstrumentMeta::new(
        BTC,
        "hyperliquid",
        Decimal::ONE,
        Decimal::new(1, 3),
        Decimal::new(1, 3),
        InstrumentStatus::Trading,
    );
    meta.min_notional = Some(Decimal::from(10));
    meta.max_leverage = Some(Decimal::from(40));
    let demo = test
        .engine
        .demo_market
        .as_ref()
        .expect("the default gateway is the DEMO market");
    demo.set_feed_state(FeedState::Live);
    demo.add_instrument(meta, Some(Decimal::from(95_000)));
    test.engine
}

/// Returns a LIVE GTC limit buy of 0.002 BTC at 95000 on `account`.
fn live_buy(account: &str) -> OrderIntentRequest {
    let mut request = OrderIntentRequest::draft(
        account,
        BTC,
        OrderSide::Buy,
        OrderType::Limit,
        Decimal::new(2, 3),
        OrderMode::Live,
        IntentSource::ManualTicket,
    );
    request.limit_price = Some(Decimal::from(95_000));
    request
}

/// Previews `request` and submits it with the preview token under `key`.
fn preview_and_submit(
    engine: &Engine,
    request: &OrderIntentRequest,
    key: &str,
) -> (
    bool,
    PortResult<joseph_execution_core::oms::service::SubmitResult>,
) {
    let preview = engine.oms.preview(&tenant_a(), request, None).unwrap();
    let mut signed = preview.normalized.clone();
    signed.preview_token = Some(preview.token.clone());
    (
        preview.allowed,
        engine
            .oms
            .submit_intent(&tenant_a(), &signed, key, None, None),
    )
}

/// With the gate on, a verified and armed Hyperliquid account sends an
/// agent-signed LIVE order through the OMS; the venue recovers the agent
/// as the signer of the leverage and order actions.
#[tokio::test(flavor = "multi_thread")]
async fn live_hyperliquid_orders_are_agent_signed() {
    let mock = Arc::new(
        tokio::task::spawn_blocking(MockHyperliquid::start)
            .await
            .unwrap(),
    );
    let venue = Arc::clone(&mock);
    let engine = tokio::task::spawn_blocking(move || hyperliquid_engine(&venue))
        .await
        .unwrap();
    let m = Arc::clone(&mock);
    tokio::task::spawn_blocking(move || {
        let fields = BTreeMap::from([
            ("agent_private_key".to_owned(), agent_key()),
            ("account_address".to_owned(), master()),
        ]);
        let summary = engine
            .accounts
            .connect_start(&tenant_a(), "hyperliquid", "Main", &fields, true)
            .unwrap();
        let account = summary["account_id"].as_str().unwrap().to_owned();
        // Unverified accounts cannot trade LIVE.
        let (allowed, _) = preview_and_submit(&engine, &live_buy(&account), "early");
        assert!(!allowed);
        assert!(m.actions().is_empty());
        let verified = engine.accounts.verify(&tenant_a(), &account).unwrap();
        assert_eq!(verified["status"], "CONNECTED", "{verified}");
        assert_eq!(verified["capabilities"]["status"], "AVAILABLE");
        let notes = verified["capabilities"]["notes"].to_string();
        assert!(notes.contains("MAINNET: orders go to the real hyperliquid market."));
        let agent = AgentKey::parse(&agent_key()).unwrap().address();
        assert!(notes.contains(&format!("API wallet {agent} is approved for {}.", master())));
        let code = totp(TOTP, engine.clock.now_ms()).unwrap();
        engine
            .live
            .arm(&tenant_a(), &account, &code, true, None)
            .unwrap();
        let (allowed, submitted) = preview_and_submit(&engine, &live_buy(&account), "live-1");
        assert!(allowed);
        let submitted = submitted.unwrap();
        let order = submitted.orders[0].clone();
        assert_eq!(order.state, OrderState::Acknowledged, "{order:?}");
        assert_eq!(order.exchange_order_id.as_deref(), Some("777"));
        let actions = m.actions();
        assert_eq!(actions.len(), 2, "{actions:?}");
        assert_eq!(actions[0]["type"], "updateLeverage");
        assert_eq!(actions[0]["asset"], 0);
        let wire = &actions[1]["orders"][0];
        assert_eq!(actions[1]["grouping"], "na");
        assert_eq!(wire["p"], "95000");
        assert_eq!(wire["s"], "0.002");
        assert_eq!(wire["t"]["limit"]["tif"], "Gtc");
        assert_eq!(
            wire["c"],
            joseph_execution_venues::wire::cloid_of(&order.client_order_id)
        );
        let info = m.info();
        assert_eq!(&info[..2], ["allMids", "userRole"]);
        assert!(info.contains(&"meta".to_owned()));
    })
    .await
    .unwrap();
}
