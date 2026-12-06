// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! LIVE crypto venue wiring end to end: credentials sealed in the vault,
//! Python's gates (global gate, account verification and arming, preview
//! tokens, Risk Gateway, kill switch) in front of the Binance adapter, a
//! local mock of the Binance REST API that checks every signature, and the
//! private stream supervisor applying venue fills through the OMS. With
//! `JOSEPH_MARKET_GATEWAY=http` the Risk Gateway prices LIVE orders from a
//! (mock) Market service: a fresh LIVE snapshot passes `data.quote_fresh`,
//! a stale or DEMO one refuses, as in Python.

mod support;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, Response};
use futures_util::StreamExt;
use futures_util::stream::BoxStream;
use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::OrderIntentRequest;
use joseph_execution_core::domain::market::InstrumentMeta;
use joseph_execution_core::enums::{
    FeedState, HealthState, InstrumentStatus, IntentSource, KillSwitchScope, OrderMode, OrderSide,
    OrderState, OrderType,
};
use joseph_execution_core::error::ExecutionError;
use joseph_execution_core::ports::{
    Metrics, PortResult, TradingAdapter, VenueAccountSnapshot, VenueEvent, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use joseph_execution_engine::app::Engine;
use joseph_execution_engine::live_streams::LiveStreamSupervisor;
use joseph_execution_engine::step_up::totp;
use joseph_execution_venues::live::StreamingAdapter;
use joseph_execution_venues::signing;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use support::{START_MS, engine_with};

/// Canonical id of the Binance BTC perpetual.
const BTCUSDT: &str = "binance:perp:BTCUSDT";
/// Fake API key of the test account.
const KEY: &str = "fake-api-key";
/// Fake API secret of the test account.
const SECRET: &str = "fake-secret";
/// TOTP secret of the test settings.
const TOTP: &str = "JBSWY3DPEHPK3PXP";

/// Returns tenant A's principal.
fn tenant_a() -> Principal {
    Principal::new("tenant-a", "user-a")
}

/// One request the mock venue received.
#[derive(Debug, Clone)]
struct Seen {
    /// Method and path.
    route: String,
    /// Decoded query parameters without the signature.
    params: BTreeMap<String, String>,
}

/// A mock of the Binance USDⓈ-M REST API on a loopback port.
struct MockBinance {
    /// Base URL.
    base: String,
    /// Requests received.
    seen: Arc<Mutex<Vec<Seen>>>,
    /// Runtime serving the mock.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for MockBinance {
    /// Stops the mock runtime without blocking (tests drop it in async
    /// contexts).
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Decodes `a=1&b=2` with percent-encoding.
fn decode(query: &str) -> BTreeMap<String, String> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            let unescape = |s: &str| {
                let bytes = s.as_bytes();
                let mut out = Vec::new();
                let mut i = 0;
                while i < bytes.len() {
                    if bytes[i] == b'%' && i + 2 < bytes.len() + 1 {
                        let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap();
                        out.push(u8::from_str_radix(hex, 16).unwrap());
                        i += 3;
                    } else {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
                String::from_utf8(out).unwrap()
            };
            (unescape(k), unescape(v))
        })
        .collect()
}

/// Answers one request of the mock venue, checking the HMAC signature of
/// every signed request.
fn answer(seen: &Mutex<Vec<Seen>>, request: &Request<Body>) -> (u16, Value) {
    let route = format!("{} {}", request.method(), request.uri().path());
    let query = request.uri().query().unwrap_or("").to_owned();
    let signed = query.contains("&signature=");
    if signed {
        let (body, signature) = query.rsplit_once("&signature=").unwrap();
        assert_eq!(signing::hmac_sha256_hex(SECRET, body), signature, "{route}");
        assert_eq!(request.headers()["x-mbx-apikey"], KEY);
    }
    let params = decode(query.split("&signature=").next().unwrap_or(""));
    seen.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .push(Seen {
            route: route.clone(),
            params: params.clone(),
        });
    let order = |status: &str| {
        json!({
            "clientOrderId": params.get("newClientOrderId").or(params.get("origClientOrderId")),
            "orderId": 777, "status": status, "executedQty": "0",
            "updateTime": START_MS, "side": "BUY", "origQty": "0.002", "price": "95000"
        })
    };
    match route.as_str() {
        "GET /fapi/v1/time" => (200, json!({ "serverTime": START_MS })),
        "GET /fapi/v1/accountConfig" => (
            200,
            json!({"canTrade": true, "dualSidePosition": false, "multiAssetsMargin": false}),
        ),
        "GET /sapi/v1/account/apiRestrictions" => (
            200,
            json!({"enableFutures": true, "enableWithdrawals": false, "enableReading": true}),
        ),
        "GET /fapi/v3/account" => (
            200,
            json!({"totalMarginBalance": "100000", "availableBalance": "90000"}),
        ),
        "POST /fapi/v1/marginType" => (
            400,
            json!({"code": -4046, "msg": "No need to change margin type."}),
        ),
        "POST /fapi/v1/leverage" => (200, json!({"leverage": 1, "symbol": "BTCUSDT"})),
        "POST /fapi/v1/order" => (200, order("NEW")),
        "GET /fapi/v1/order" => (200, order("NEW")),
        _ => (404, json!({"code": -1, "msg": "unknown route"})),
    }
}

impl MockBinance {
    /// Starts the mock on a free loopback port.
    fn start() -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::clone(&seen);
        let listener = runtime
            .block_on(tokio::net::TcpListener::bind("127.0.0.1:0"))
            .unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().fallback(move |request: Request<Body>| {
            let seen = Arc::clone(&shared);
            async move {
                let (status, body) = answer(&seen, &request);
                Response::builder()
                    .status(status)
                    .body(Body::from(body.to_string()))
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

    /// Returns the routes received so far.
    fn routes(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|s| s.route.clone())
            .collect()
    }

    /// Returns the parameters of the last request to `route`.
    fn last(&self, route: &str) -> Option<BTreeMap<String, String>> {
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .find(|s| s.route == route)
            .map(|s| s.params.clone())
    }
}

/// Builds an engine with the global gate `gate` whose Binance adapter
/// talks to `mock`, and lists BTCUSDT in its market.
fn binance_engine(gate: bool, mock: &MockBinance) -> Arc<Engine> {
    binance_engine_on(gate, mock, None)
}

/// Builds an engine like [`binance_engine`]; with `market_url` it prices
/// from that Market service (`JOSEPH_MARKET_GATEWAY=http`), else from the
/// DEMO market with BTCUSDT on a LIVE feed.
fn binance_engine_on(gate: bool, mock: &MockBinance, market_url: Option<String>) -> Arc<Engine> {
    let base = mock.base.clone();
    let http = market_url.is_some();
    let test = engine_with(
        None,
        move |s| {
            if let Some(url) = market_url {
                s.market_gateway = "http".into();
                s.market_url = url;
            }
            s.live_trading_enabled = gate;
            s.venues.urls = BTreeMap::from([(
                "binance".to_owned(),
                BTreeMap::from([
                    ("rest_url".to_owned(), base.clone()),
                    ("sapi_url".to_owned(), base),
                ]),
            )]);
        },
        None,
        None,
    );
    if http {
        return test.engine;
    }
    let mut meta = InstrumentMeta::new(
        BTCUSDT,
        "binance",
        Decimal::new(1, 1),
        Decimal::new(1, 3),
        Decimal::new(1, 3),
        InstrumentStatus::Trading,
    );
    meta.min_notional = Some(Decimal::from(5));
    meta.max_leverage = Some(Decimal::from(20));
    // The Market service's feed is live in production; the DEMO market
    // stands in for it here.
    let demo = test
        .engine
        .demo_market
        .as_ref()
        .expect("the static gateway");
    demo.set_feed_state(FeedState::Live);
    demo.add_instrument(meta, Some(Decimal::from(95_000)));
    test.engine
}

/// Snapshot the mock Market service serves: `(feed_state, as_of_ms)`.
type Snapshot = Arc<Mutex<(&'static str, i64)>>;

/// Serves BTCUSDT's instrument, snapshot and book like the Market service,
/// with the snapshot's feed state and time from `snapshot`; returns the
/// base URL.
fn mock_market(snapshot: Snapshot) -> String {
    use axum::extract::State;
    use axum::routing::get;
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = axum::Router::new()
        .route(
            "/v1/instruments",
            get(|| async {
                axum::Json(json!({"instruments": [{
                    "instrument_id": BTCUSDT,
                    "key": {"venue": "binance", "quote": "USDT"},
                    "tick_size": "0.1", "lot_size": "0.001", "min_qty": "0.001",
                    "min_notional": "5", "max_leverage": "20", "status": "TRADING",
                    "calendar": "24x7", "asset_class": "CRYPTO"
                }]}))
            }),
        )
        .route(
            "/v1/market/snapshot",
            get(|State(snapshot): State<Snapshot>| async move {
                let (feed_state, as_of_ms) =
                    *snapshot.lock().unwrap_or_else(PoisonError::into_inner);
                axum::Json(json!({
                    "instrument_id": BTCUSDT, "mark": "95000", "last": "95000",
                    "best_bid": "94999.9", "best_ask": "95000.1",
                    "feed_state": feed_state, "as_of_ms": as_of_ms, "stale": false
                }))
            }),
        )
        .route(
            "/v1/market/orderbook",
            get(|| async {
                axum::Json(json!({
                    "instrument_id": BTCUSDT, "bids": [["94999.9", "5"]],
                    "asks": [["95000.1", "5"]], "snapshot_ts_ms": START_MS, "stale": false
                }))
            }),
        )
        .with_state(snapshot);
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    base
}

/// Returns the outcome of `name` in the risk checks of `preview`.
fn check_outcome(
    preview: &joseph_execution_core::oms::service::PreviewResult,
    name: &str,
) -> String {
    preview
        .decision
        .checks
        .iter()
        .find(|check| check.check == name)
        .map(|check| format!("{:?}", check.outcome))
        .unwrap_or_default()
}

/// With the HTTP market gateway a verified, armed LIVE order is priced
/// from the Market service: a fresh LIVE snapshot passes `data.quote_fresh`
/// and the order reaches the venue; a stale or DEMO snapshot refuses it
/// before the adapter.
#[tokio::test(flavor = "multi_thread")]
async fn live_orders_price_from_the_market_service() {
    let mock = Arc::new(
        tokio::task::spawn_blocking(MockBinance::start)
            .await
            .unwrap(),
    );
    let snapshot: Snapshot = Arc::new(Mutex::new(("LIVE", START_MS)));
    let market_url = mock_market(Arc::clone(&snapshot));
    let venue = Arc::clone(&mock);
    let engine =
        tokio::task::spawn_blocking(move || binance_engine_on(true, &venue, Some(market_url)))
            .await
            .unwrap();
    assert!(engine.demo_market.is_none());
    let m = Arc::clone(&mock);
    tokio::task::spawn_blocking(move || {
        let e = engine;
        let account = connect(&e);
        e.accounts.verify(&tenant_a(), &account).unwrap();
        let code = totp(TOTP, e.clock.now_ms()).unwrap();
        e.live
            .arm(&tenant_a(), &account, &code, true, None)
            .unwrap();
        let fresh = e
            .oms
            .preview(&tenant_a(), &live_buy(&account), None)
            .unwrap();
        assert_eq!(
            check_outcome(&fresh, "data.quote_fresh"),
            "Pass",
            "{:?}",
            fresh.decision
        );
        assert!(fresh.allowed, "{:?}", fresh.decision);
        let (allowed, submitted) = preview_and_submit(&e, &live_buy(&account), "http-1");
        assert!(allowed);
        assert_eq!(submitted.unwrap().orders[0].state, OrderState::Acknowledged);
        let sent = m
            .routes()
            .iter()
            .filter(|r| *r == "POST /fapi/v1/order")
            .count();
        assert_eq!(sent, 1);
        for (feed_state, as_of_ms) in [("LIVE", START_MS - 600_000), ("DEMO", START_MS)] {
            *snapshot.lock().unwrap_or_else(PoisonError::into_inner) = (feed_state, as_of_ms);
            let refused = e
                .oms
                .preview(&tenant_a(), &live_buy(&account), None)
                .unwrap();
            assert!(!refused.allowed, "{feed_state} {as_of_ms}");
            assert_ne!(
                check_outcome(&refused, "data.quote_fresh"),
                "Pass",
                "{feed_state}"
            );
            let (allowed, blocked) = preview_and_submit(
                &e,
                &live_buy(&account),
                &format!("http-{feed_state}-{as_of_ms}"),
            );
            assert!(!allowed);
            assert!(blocked.unwrap().orders.is_empty());
        }
        let after = m
            .routes()
            .iter()
            .filter(|r| *r == "POST /fapi/v1/order")
            .count();
        assert_eq!(after, 1, "refused orders never reach the venue");
    })
    .await
    .unwrap();
}

/// Connects a Binance account of tenant A with the fake keys and returns
/// its id.
fn connect(engine: &Engine) -> String {
    let fields = BTreeMap::from([
        ("api_key".to_owned(), KEY.to_owned()),
        ("api_secret".to_owned(), SECRET.to_owned()),
    ]);
    let summary = engine
        .accounts
        .connect_start(&tenant_a(), "binance", "Main", &fields, true)
        .unwrap();
    summary["account_id"].as_str().unwrap().to_owned()
}

/// Returns a LIVE GTC limit buy of 0.002 BTCUSDT at 95000 on `account`.
fn live_buy(account: &str) -> OrderIntentRequest {
    let mut request = OrderIntentRequest::draft(
        account,
        BTCUSDT,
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

/// With the gate on, a verified and armed Binance account sends a signed
/// LIVE order through the OMS to the venue; a kill switch then stops new
/// exposure before the adapter; the stream supervisor applies a venue fill.
#[tokio::test(flavor = "multi_thread")]
async fn live_binance_orders_pass_every_gate() {
    let mock = Arc::new(
        tokio::task::spawn_blocking(MockBinance::start)
            .await
            .unwrap(),
    );
    let venue = Arc::clone(&mock);
    let engine = tokio::task::spawn_blocking(move || binance_engine(true, &venue))
        .await
        .unwrap();
    let (e, m) = (Arc::clone(&engine), Arc::clone(&mock));
    let (account, order) = tokio::task::spawn_blocking(move || {
        let account = connect(&e);
        // Unverified accounts cannot trade LIVE.
        let (allowed, _) = preview_and_submit(&e, &live_buy(&account), "early");
        assert!(!allowed);
        assert!(m.last("POST /fapi/v1/order").is_none());
        let verified = e.accounts.verify(&tenant_a(), &account).unwrap();
        assert_eq!(verified["status"], "CONNECTED", "{verified}");
        assert_eq!(verified["capabilities"]["status"], "AVAILABLE");
        let notes = verified["capabilities"]["notes"].to_string();
        assert!(notes.contains("MAINNET: orders go to the real binance market."));
        assert!(notes.contains("withdrawals disabled"));
        assert_eq!(verified["health"], "HEALTHY");
        // Not armed yet: manual LIVE orders are refused.
        let (allowed, _) = preview_and_submit(&e, &live_buy(&account), "unarmed");
        assert!(!allowed);
        assert!(m.last("POST /fapi/v1/order").is_none());
        let code = totp(TOTP, e.clock.now_ms()).unwrap();
        e.live
            .arm(&tenant_a(), &account, &code, true, None)
            .unwrap();
        // A submit without the preview token is refused.
        let unpreviewed = e
            .oms
            .submit_intent(&tenant_a(), &live_buy(&account), "no-token", None, None)
            .unwrap_err();
        assert_eq!(unpreviewed.code.as_str(), "PREVIEW_REQUIRED");
        let (allowed, submitted) = preview_and_submit(&e, &live_buy(&account), "live-1");
        assert!(allowed);
        let submitted = submitted.unwrap();
        assert!(submitted.decision.allowed());
        let order = submitted.orders[0].clone();
        assert_eq!(order.state, OrderState::Acknowledged, "{order:?}");
        assert_eq!(order.exchange_order_id.as_deref(), Some("777"));
        let sent = m.last("POST /fapi/v1/order").unwrap();
        assert_eq!(sent["symbol"], "BTCUSDT");
        assert_eq!(sent["type"], "LIMIT");
        assert_eq!(sent["quantity"], "0.002");
        assert_eq!(sent["price"], "95000");
        assert_eq!(sent["newClientOrderId"], order.client_order_id);
        assert_eq!(
            m.last("POST /fapi/v1/marginType").unwrap()["marginType"],
            "ISOLATED"
        );
        // A global kill switch blocks new exposure before the adapter.
        let orders_sent = m
            .routes()
            .iter()
            .filter(|r| *r == "POST /fapi/v1/order")
            .count();
        e.kill_switches
            .set(
                &tenant_a(),
                KillSwitchScope::Global,
                None,
                true,
                false,
                false,
                "test",
            )
            .unwrap();
        let (allowed, blocked) = preview_and_submit(&e, &live_buy(&account), "live-2");
        assert!(!allowed);
        let blocked = blocked.unwrap();
        assert!(!blocked.decision.allowed());
        assert!(blocked.orders.is_empty());
        let after = m
            .routes()
            .iter()
            .filter(|r| *r == "POST /fapi/v1/order")
            .count();
        assert_eq!(after, orders_sent);
        (account, order)
    })
    .await
    .unwrap();
    // The supervisor streams the account (it has a working LIVE order)
    // and applies the venue's fill through the OMS.
    let fake = Arc::new(FakeStream {
        fill: VenueFill {
            exchange_fill_id: "BTCUSDT:1".to_owned(),
            client_order_id: order.client_order_id.clone(),
            price: Decimal::from(95_000),
            quantity_base: Decimal::new(2, 3),
            fee: Decimal::new(1, 2),
            fee_asset: "USDT".to_owned(),
            liquidity: "maker".to_owned(),
            ts_ms: START_MS,
        },
        account: account.clone(),
    });
    let supervisor = Arc::new(LiveStreamSupervisor::new(
        Arc::clone(&engine.store),
        Arc::clone(&engine.oms),
        Arc::clone(&engine.metrics) as Arc<dyn Metrics>,
        BTreeMap::from([("binance".to_owned(), fake as Arc<dyn StreamingAdapter>)]),
        Duration::from_millis(50),
        Duration::from_millis(50),
    ));
    let scope = {
        let s = Arc::clone(&supervisor);
        tokio::task::spawn_blocking(move || s.scope())
            .await
            .unwrap()
            .unwrap()
    };
    assert_eq!(
        scope
            .iter()
            .map(|a| a.account_id.clone())
            .collect::<Vec<_>>(),
        vec![account.clone()]
    );
    supervisor.sync().await.unwrap();
    for _ in 0..100 {
        if supervisor.applied() >= 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(supervisor.applied() >= 1, "the fill was applied");
    assert_eq!(supervisor.running(), vec![account.clone()]);
    supervisor.stop();
    let e = Arc::clone(&engine);
    let state = tokio::task::spawn_blocking(move || {
        e.oms
            .get_order(&tenant_a(), &order.order_id)
            .map(|o| o.state)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(state, OrderState::Filled);
}

/// With the gate off, a stored Binance key never reaches the venue: the
/// account cannot be verified or armed and LIVE orders are refused.
#[tokio::test(flavor = "multi_thread")]
async fn live_gate_off_sends_nothing() {
    let mock = Arc::new(
        tokio::task::spawn_blocking(MockBinance::start)
            .await
            .unwrap(),
    );
    let venue = Arc::clone(&mock);
    let engine = tokio::task::spawn_blocking(move || binance_engine(false, &venue))
        .await
        .unwrap();
    let m = Arc::clone(&mock);
    tokio::task::spawn_blocking(move || {
        let account = connect(&engine);
        let verified = engine.accounts.verify(&tenant_a(), &account).unwrap();
        assert_eq!(verified["status"], "TRADING_UNAVAILABLE");
        let notes = verified["capabilities"]["notes"].as_array().unwrap();
        assert_eq!(
            notes.last().unwrap(),
            "Live trading is switched off on this deployment (JOSEPH_LIVE_TRADING_ENABLED=false)."
        );
        assert_eq!(verified["health"], "UNAVAILABLE");
        let code = totp(TOTP, engine.clock.now_ms()).unwrap();
        let armed = engine
            .live
            .arm(&tenant_a(), &account, &code, true, None)
            .unwrap_err();
        assert_eq!(armed.code.as_str(), "LIVE_TRADING_DISABLED");
        let (allowed, _) = preview_and_submit(&engine, &live_buy(&account), "off");
        assert!(!allowed);
        let adapter = engine.registry.venues["binance"].clone();
        let refused = adapter
            .submit_order(&VenueOrderRequest {
                account_id: account.clone(),
                instrument_id: BTCUSDT.to_owned(),
                client_order_id: "j0123456789abcdef0123456789abcd".to_owned(),
                side: OrderSide::Buy,
                order_type: OrderType::Limit,
                quantity_base: Decimal::new(2, 3),
                time_in_force: joseph_execution_core::enums::TimeInForce::Gtc,
                reduce_only: false,
                limit_price: Some(Decimal::from(95_000)),
                trigger_price: None,
                trigger_basis: None,
                leverage: Decimal::ONE,
                margin_mode: joseph_execution_core::enums::MarginMode::Isolated,
                outside_rth: false,
            })
            .unwrap_err();
        assert_eq!(refused.code.as_str(), "LIVE_TRADING_DISABLED");
        assert_eq!(
            refused.message,
            "binance: live trading is switched off on this deployment \
             (JOSEPH_LIVE_TRADING_ENABLED); nothing was sent"
        );
        assert!(m.routes().is_empty(), "no venue call: {:?}", m.routes());
        // The live Hyperliquid adapter refuses too while the gate is off.
        let caps = engine.registry.live["hyperliquid"]
            .capabilities("x")
            .unwrap();
        assert!(caps.notes.last().unwrap().contains("switched off"));
    })
    .await
    .unwrap();
}

/// A streaming adapter that emits one fill of `account` and then ends.
struct FakeStream {
    /// The fill.
    fill: VenueFill,
    /// The account.
    account: String,
}

/// Returns the refusal of every port method of [`FakeStream`].
fn refused<T>() -> PortResult<T> {
    Err(ExecutionError::adapter_unavailable(
        joseph_execution_core::error::ErrorCode::VenueUnavailable,
        "fake",
    ))
}

impl TradingAdapter for FakeStream {
    /// Returns the venue.
    fn name(&self) -> String {
        "binance".to_owned()
    }

    /// Refuses.
    fn capabilities(&self, _account_id: &str) -> PortResult<TradingCapabilities> {
        refused()
    }

    /// Returns healthy.
    fn health(&self) -> PortResult<HealthState> {
        Ok(HealthState::Healthy)
    }

    /// Refuses.
    fn account_snapshot(&self, _account_id: &str) -> PortResult<VenueAccountSnapshot> {
        refused()
    }

    /// Refuses.
    fn list_open_orders(&self, _account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        refused()
    }

    /// Refuses.
    fn list_positions(&self, _account_id: &str) -> PortResult<Vec<VenuePosition>> {
        refused()
    }

    /// Refuses.
    fn list_recent_fills(&self, _account_id: &str, _since_ms: i64) -> PortResult<Vec<VenueFill>> {
        refused()
    }

    /// Refuses.
    fn submit_order(&self, _request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        refused()
    }

    /// Refuses.
    fn cancel_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        refused()
    }

    /// Refuses.
    fn amend_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
        _limit_price: Option<Decimal>,
        _trigger_price: Option<Decimal>,
        _quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        refused()
    }

    /// Refuses.
    fn get_order_by_client_id(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        refused()
    }
}

impl StreamingAdapter for FakeStream {
    /// Yields the fill once, then waits forever.
    fn stream_account_events(
        &self,
        account_id: &str,
    ) -> BoxStream<'static, PortResult<VenueEvent>> {
        assert_eq!(account_id, self.account);
        let event = VenueEvent {
            account_id: account_id.to_owned(),
            sequence: 1,
            order: None,
            fill: Some(self.fill.clone()),
            position: None,
            balance: None,
            resync: false,
        };
        Box::pin(
            futures_util::stream::iter([PortResult::Ok(event)])
                .chain(futures_util::stream::pending()),
        )
    }

    /// Returns no calls.
    fn calls(&self) -> Vec<String> {
        Vec::new()
    }
}

/// The resolver's documented crypto capabilities equal the venue catalog
/// (one table for fail-closed and live adapters).
#[test]
fn resolver_documents_venues_like_the_catalog() {
    for venue in joseph_execution_venues::catalog::CRYPTO_VENUES {
        assert_eq!(
            joseph_execution_engine::resolver::documented(venue),
            joseph_execution_venues::catalog::documented(venue).unwrap(),
            "{venue}"
        );
    }
}
