// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Each adapter's private stream end to end over real sockets: the
//! default `tokio-tungstenite` connector against a local WebSocket server
//! that checks the venue's login signature, plus the mock REST venue for
//! the resync snapshot.

mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::extract::WebSocketUpgrade;
use axum::extract::ws::{Message, WebSocket};
use futures_util::StreamExt;
use joseph_execution_core::ports::VenueEvent;
use joseph_execution_venues::binance::Binance;
use joseph_execution_venues::bitget::{self, Bitget};
use joseph_execution_venues::hyperliquid::Hyperliquid;
use joseph_execution_venues::lighter::Lighter;
use joseph_execution_venues::lighter_crypto::{self, Fp5};
use joseph_execution_venues::lighter_signer::{self, ApiKey};
use joseph_execution_venues::live::{LiveVenueAdapter, StreamingAdapter, VenueDeps};
use joseph_execution_venues::mexc::Mexc;
use joseph_execution_venues::mexc_protobuf::{AssetChange, ContractWrapper};
use joseph_execution_venues::signing;
use joseph_execution_venues::timer::SystemTimer;
use joseph_execution_venues::ws::TungsteniteConnector;
use prost::Message as _;
use serde_json::{Value, json};
use support::{MockVenue, Scripted};

/// Fake API secret of every test.
const SECRET: &str = "fake-secret";

/// Returns a scripted `200` answer to `method` `path` with `body`.
fn ok(method: &str, path: &str, body: &Value) -> Scripted {
    Scripted {
        method: method.to_owned(),
        path: path.to_owned(),
        status: 200,
        headers: Vec::new(),
        body: body.to_string(),
    }
}

/// Starts a WebSocket server running `session` for every connection at
/// `route`; returns its `ws://` base address.
async fn serve_ws<F, Fut>(route: &str, session: F) -> String
where
    F: Fn(WebSocket) -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let app = axum::Router::new().route(
        route,
        axum::routing::get(move |upgrade: WebSocketUpgrade| {
            let session = session.clone();
            async move { upgrade.on_upgrade(session) }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("ws://{address}")
}

/// Receives the next text frame of `socket`.
async fn next_text(socket: &mut WebSocket) -> Value {
    loop {
        match socket.recv().await {
            Some(Ok(Message::Text(text))) => return serde_json::from_str(text.as_str()).unwrap(),
            Some(Ok(_)) => {}
            other => panic!("socket ended: {other:?}"),
        }
    }
}

/// Returns real-time collaborators of account `acct` with `fields`, the
/// default connector and the endpoint overrides `urls`.
fn deps(fields: &[(&str, &str)], urls: &[(&str, String)]) -> VenueDeps {
    let mut deps = VenueDeps::new(
        Arc::new(joseph_execution_venues::credentials::StaticCredentials::single("acct", fields)),
        Arc::new(joseph_execution_core::memory::ManualClock::new(
            1_795_000_000_000,
        )),
        joseph_execution_venues::runtime::VenueRuntime::new().unwrap(),
    );
    deps.options.live_trading_enabled = true;
    deps.connector = Arc::new(TungsteniteConnector);
    deps.timer = Arc::new(SystemTimer::default());
    deps.urls = urls
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect();
    deps
}

/// Takes `count` events of `adapter`'s stream of `acct` (10 s budget).
async fn events(adapter: &Arc<dyn StreamingAdapter>, count: usize) -> Vec<VenueEvent> {
    let mut stream = adapter.stream_account_events("acct");
    let mut out = Vec::new();
    while out.len() < count {
        let next = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("the stream answers in time");
        out.push(
            next.expect("the stream continues")
                .expect("no stream error"),
        );
    }
    out
}

/// Binance: a fresh listen key selects the stream; the snapshot replays,
/// then pushed order updates arrive.
#[tokio::test(flavor = "multi_thread")]
async fn binance_stream_over_websocket() {
    let ws = serve_ws("/private/ws/{key}", |mut socket: WebSocket| async move {
        let push = json!({
            "e": "ORDER_TRADE_UPDATE", "E": 1, "T": 1,
            "o": {"s": "BTCUSDT", "c": "j0123456789abcdef0123456789abcd", "x": "NEW",
                  "X": "NEW", "i": 42, "l": "0", "z": "0", "L": "0", "T": 7}
        });
        let _ = socket.send(Message::Text(push.to_string().into())).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let http = MockVenue::start_async(vec![
        ok(
            "POST",
            "/fapi/v1/listenKey",
            &json!({"listenKey": "fake-lk"}),
        ),
        ok(
            "GET",
            "/fapi/v1/time",
            &json!({"serverTime": 1_795_000_000_000_i64}),
        ),
        ok("GET", "/fapi/v1/openOrders", &json!([])),
        ok("GET", "/fapi/v1/openAlgoOrders", &json!([])),
        ok("GET", "/fapi/v3/positionRisk", &json!([])),
        ok(
            "GET",
            "/fapi/v3/account",
            &json!({"totalMarginBalance": "5", "availableBalance": "4"}),
        ),
    ])
    .await;
    let adapter: Arc<dyn StreamingAdapter> = Arc::new(LiveVenueAdapter::new(Binance::new(deps(
        &[("api_key", "fake-api-key"), ("api_secret", SECRET)],
        &[
            ("rest_url", http.base_url.clone()),
            ("ws_url", format!("{ws}/private/ws/")),
        ],
    ))));
    let got = events(&adapter, 2).await;
    assert!(got[0].resync && got[0].balance.is_some());
    let order = got[1].order.as_ref().unwrap();
    assert!(!got[1].resync);
    assert_eq!(order.exchange_order_id.as_deref(), Some("42"));
    assert!(http.mismatches().is_empty(), "{:?}", http.mismatches());
}

/// Bitget: the login carries a valid signature over the second timestamp,
/// the subscription follows, then the snapshot and pushed orders arrive.
#[tokio::test(flavor = "multi_thread")]
async fn bitget_stream_over_websocket() {
    let ws = serve_ws("/v3/ws/private", |mut socket: WebSocket| async move {
        let login = next_text(&mut socket).await;
        let args = &login["args"][0];
        let timestamp = args["timestamp"].as_str().unwrap();
        assert_eq!(login["op"], "login");
        assert_eq!(args["passphrase"], "fake-passphrase");
        assert_eq!(
            args["sign"],
            bitget::sign(SECRET, timestamp, "GET", "/user/verify", "")
        );
        let ack = json!({"event": "login", "code": "0", "msg": ""});
        let _ = socket.send(Message::Text(ack.to_string().into())).await;
        let subscribe = next_text(&mut socket).await;
        assert_eq!(subscribe["op"], "subscribe");
        assert_eq!(subscribe["args"].as_array().unwrap().len(), 4);
        let push = json!({
            "arg": {"instType": "UTA", "topic": "order"},
            "data": [{"category": "usdt-futures", "symbol": "BTCUSDT", "orderId": "9",
                      "clientOid": "j0123456789abcdef0123456789abcd",
                      "orderStatus": "live", "cumExecQty": "0", "updatedTime": "5"}]
        });
        let _ = socket.send(Message::Text(push.to_string().into())).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let empty = json!({"code": "00000", "data": {"list": []}});
    let http = MockVenue::start_async(vec![
        ok("GET", "/api/v3/trade/fills", &empty),
        ok("GET", "/api/v3/trade/unfilled-orders", &empty),
        ok(
            "GET",
            "/api/v3/trade/unfilled-strategy-orders",
            &json!({"code": "00000", "data": []}),
        ),
        ok("GET", "/api/v3/position/current-position", &empty),
        ok(
            "GET",
            "/api/v3/account/assets",
            &json!({"code": "00000", "data": {"accountEquity": "3", "effEquity": "3", "imr": "1"}}),
        ),
    ])
    .await;
    let adapter: Arc<dyn StreamingAdapter> = Arc::new(LiveVenueAdapter::new(Bitget::new(deps(
        &[
            ("api_key", "fake-api-key"),
            ("api_secret", SECRET),
            ("passphrase", "fake-passphrase"),
        ],
        &[
            ("rest_url", http.base_url.clone()),
            ("ws_url", format!("{ws}/v3/ws/private")),
        ],
    ))));
    let got = events(&adapter, 2).await;
    let balance = got[0].balance.as_ref().unwrap();
    assert_eq!(balance.available_margin, rust_decimal::Decimal::from(2));
    let order = got[1].order.as_ref().unwrap();
    assert_eq!(order.client_order_id, "j0123456789abcdef0123456789abcd");
    assert!(http.mismatches().is_empty(), "{:?}", http.mismatches());
}

/// MEXC: the login signs key and request time; JSON and Protobuf pushes
/// both arrive after the snapshot.
#[tokio::test(flavor = "multi_thread")]
async fn mexc_stream_over_websocket() {
    let ws = serve_ws("/edge", |mut socket: WebSocket| async move {
        let login = next_text(&mut socket).await;
        let param = &login["param"];
        let expected = signing::hmac_sha256_hex(
            SECRET,
            &format!(
                "{}{}",
                param["apiKey"].as_str().unwrap(),
                param["reqTime"].as_str().unwrap()
            ),
        );
        assert_eq!(param["signature"], expected);
        let ack = json!({"channel": "rs.login", "data": "success", "ts": 1});
        let _ = socket.send(Message::Text(ack.to_string().into())).await;
        let asset = json!({"channel": "push.personal.asset", "ts": 2,
            "data": {"currency": "USDT", "availableBalance": "10", "positionMargin": "1",
                     "frozenBalance": "0.5"}});
        let _ = socket.send(Message::Text(asset.to_string().into())).await;
        let binary = ContractWrapper {
            channel: "push.personal.asset".to_owned(),
            ts: 3,
            asset_change: Some(AssetChange {
                currency: Some("USDT".to_owned()),
                available_balance: Some("20".to_owned()),
                frozen_balance: Some("0".to_owned()),
                position_margin: Some("2".to_owned()),
                bonus: None,
            }),
            ..ContractWrapper::default()
        }
        .encode_to_vec();
        let _ = socket.send(Message::Binary(binary.into())).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let http = MockVenue::start_async(vec![
        ok(
            "GET",
            "/api/v1/private/order/list/open_orders",
            &json!({"success": true, "code": 0, "data": {"resultList": []}}),
        ),
        ok(
            "GET",
            "/api/v1/private/position/open_positions",
            &json!({"success": true, "code": 0, "data": []}),
        ),
        ok(
            "GET",
            "/api/v1/private/account/assets",
            &json!({"success": true, "code": 0,
                    "data": [{"currency": "USDT", "equity": "7", "availableOpen": "6"}]}),
        ),
    ])
    .await;
    let adapter: Arc<dyn StreamingAdapter> = Arc::new(LiveVenueAdapter::new(Mexc::new(deps(
        &[("api_key", "fake-api-key"), ("api_secret", SECRET)],
        &[
            ("rest_url", http.base_url.clone()),
            ("ws_url", format!("{ws}/edge")),
        ],
    ))));
    let got = events(&adapter, 3).await;
    assert_eq!(
        got[0].balance.as_ref().unwrap().equity,
        rust_decimal::Decimal::from(7)
    );
    assert_eq!(
        got[1].balance.as_ref().unwrap().equity,
        "11.5".parse::<rust_decimal::Decimal>().unwrap()
    );
    assert_eq!(
        got[2].balance.as_ref().unwrap().equity,
        rust_decimal::Decimal::from(22)
    );
    assert!(http.mismatches().is_empty(), "{:?}", http.mismatches());
}

/// Hyperliquid: the stream subscribes the master account's order, fill
/// and clearinghouse channels (no login), then the snapshot and pushed
/// order updates arrive; plain-text greetings are ignored.
#[tokio::test(flavor = "multi_thread")]
async fn hyperliquid_stream_over_websocket() {
    let master = format!("0x{}", "ab".repeat(20));
    let user = master.clone();
    let ws = serve_ws("/ws", move |mut socket: WebSocket| {
        let user = user.clone();
        async move {
            for kind in ["orderUpdates", "userFills", "clearinghouseState"] {
                let subscribe = next_text(&mut socket).await;
                assert_eq!(subscribe["method"], "subscribe");
                assert_eq!(subscribe["subscription"]["type"], kind);
                assert_eq!(subscribe["subscription"]["user"], user.as_str());
            }
            let hello = "Websocket connection established.";
            let _ = socket.send(Message::Text(hello.into())).await;
            let push = json!({"channel": "orderUpdates", "data": [{
                "order": {"coin": "BTC", "side": "B", "limitPx": "50000", "sz": "0.001",
                          "oid": 42, "timestamp": 1, "origSz": "0.001",
                          "cloid": "0x000123456789abcdef0123456789abcd"},
                "status": "open", "statusTimestamp": 7}]});
            let _ = socket.send(Message::Text(push.to_string().into())).await;
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    })
    .await;
    let state = json!({"marginSummary": {"accountValue": "3", "totalMarginUsed": "1"}});
    let http = MockVenue::start_async(vec![
        ok("POST", "/info", &json!([])),
        ok("POST", "/info", &json!([])),
        ok("POST", "/info", &state),
        ok("POST", "/info", &state),
    ])
    .await;
    let key = format!("0x{}", "11".repeat(32));
    let adapter: Arc<dyn StreamingAdapter> =
        Arc::new(LiveVenueAdapter::new(Hyperliquid::new(deps(
            &[("agent_private_key", &key), ("account_address", &master)],
            &[
                ("rest_url", http.base_url.clone()),
                ("ws_url", format!("{ws}/ws")),
            ],
        ))));
    let got = events(&adapter, 2).await;
    let balance = got[0].balance.as_ref().unwrap();
    assert!(got[0].resync);
    assert_eq!(balance.available_margin, rust_decimal::Decimal::from(2));
    let order = got[1].order.as_ref().unwrap();
    assert!(!got[1].resync);
    assert_eq!(order.client_order_id, "j0123456789abcdef0123456789abcd");
    assert_eq!(order.exchange_order_id.as_deref(), Some("42"));
    let bodies: Vec<Value> = http
        .received()
        .iter()
        .map(|r| serde_json::from_str(r.body.as_deref().unwrap()).unwrap())
        .collect();
    let kinds: Vec<&str> = bodies.iter().map(|b| b["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "userFillsByTime",
            "frontendOpenOrders",
            "clearinghouseState",
            "clearinghouseState"
        ]
    );
    assert!(bodies.iter().all(|b| b["user"] == master.as_str()));
    assert!(http.mismatches().is_empty(), "{:?}", http.mismatches());
}

/// Lighter: the three account channels subscribe with an auth token the
/// server verifies against the fake key's public key, then the snapshot
/// (with the token in `Authorization`) and pushed order updates arrive.
#[tokio::test(flavor = "multi_thread")]
async fn lighter_stream_over_websocket() {
    let private = "11".repeat(40);
    let public = ApiKey::parse(&private).unwrap().public_key();
    let ws = serve_ws("/stream", move |mut socket: WebSocket| async move {
        for channel in [
            "account_all_orders",
            "account_all_trades",
            "account_all_positions",
        ] {
            let subscribe = next_text(&mut socket).await;
            assert_eq!(subscribe["type"], "subscribe");
            assert_eq!(subscribe["channel"], format!("{channel}/21"));
            let token = subscribe["auth"].as_str().unwrap();
            let (message, sig) = token.rsplit_once(':').unwrap();
            assert_eq!(message, "1795025200:21:4");
            let hash = lighter_signer::auth_message_hash(message).unwrap();
            let sig: [u8; 80] = data_encoding::HEXLOWER
                .decode(sig.as_bytes())
                .unwrap()
                .try_into()
                .unwrap();
            assert!(lighter_crypto::verify(
                public,
                Fp5::from_le_bytes(&hash),
                &sig
            ));
        }
        let push = json!({"type": "update/account_all_orders", "orders": {"1": [{
            "order_index": 5, "client_order_index": 77, "status": "open",
            "filled_base_amount": "0.5", "timestamp": 1_795_000_001}]}});
        let _ = socket.send(Message::Text(push.to_string().into())).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
    })
    .await;
    let account = json!({"code": 200, "accounts": [
        {"total_asset_value": "5", "available_balance": "4", "positions": []}]});
    let books = json!({"code": 200, "order_books": [{"symbol": "BTC", "market_id": 1,
        "market_type": "perp", "supported_size_decimals": 5, "supported_price_decimals": 1}]});
    let http = MockVenue::start_async(vec![
        // The login loads the markets, so the stream parser needs no I/O.
        ok("GET", "/api/v1/orderBooks", &books),
        ok("GET", "/api/v1/trades", &json!({"code": 200, "trades": []})),
        ok(
            "GET",
            "/api/v1/accountActiveOrders",
            &json!({"code": 200, "orders": []}),
        ),
        ok("GET", "/api/v1/account", &account),
        ok("GET", "/api/v1/account", &account),
    ])
    .await;
    let adapter: Arc<dyn StreamingAdapter> = Arc::new(LiveVenueAdapter::new(Lighter::new(deps(
        &[
            ("api_private_key", &private),
            ("account_index", "21"),
            ("api_key_index", "4"),
        ],
        &[
            ("rest_url", http.base_url.clone()),
            ("ws_url", format!("{ws}/stream")),
        ],
    ))));
    let got = events(&adapter, 2).await;
    assert!(got[0].resync);
    assert_eq!(
        got[0].balance.as_ref().unwrap().available_margin,
        rust_decimal::Decimal::from(4)
    );
    let order = got[1].order.as_ref().unwrap();
    assert_eq!(order.client_order_id, "cidx:77");
    assert_eq!(order.ts_ms, 1_795_000_001_000);
    let received = http.received();
    assert!(
        received[1..3]
            .iter()
            .all(|r| r.headers["authorization"].starts_with("1795025200:21:4:"))
    );
    assert!(http.mismatches().is_empty(), "{:?}", http.mismatches());
}
