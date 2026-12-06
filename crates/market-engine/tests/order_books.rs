// SPDX-License-Identifier: MIT
//! Hyperliquid candles and live L2 books through the market API against local mock venues.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    response::Response,
    routing::{get, post},
};
use futures_util::{SinkExt, StreamExt};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{BookRouter, BookSettings, Clock, Market, MarketRouter};
use joseph_market_engine::router;
use joseph_market_feeds::{
    BinanceBook, BinanceBookEndpoints, BybitBook, BybitEndpoints, Hyperliquid, HyperliquidEndpoints,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

/// Minute-aligned start of the candle scenario.
const FIRST: u64 = 1_795_277_400_000;
/// One minute in milliseconds.
const MINUTE: u64 = 60_000;
/// Receipt time of the golden order book.
const BOOK_NOW: u64 = 1_795_277_530_000;
/// Captured Hyperliquid REST `l2Book` reply.
const L2_BOOK: &str =
    include_str!("../../../joseph-market-engine/fixtures/venues/hyperliquid/l2_book.json");

type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Fake clock and connection counters shared by the mock venues and the market.
#[derive(Default)]
struct MockVenues {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// Hyperliquid `l2Book` connections opened.
    hl_books: AtomicU64,
    /// Hyperliquid `l2Book` connections closed by the client.
    hl_books_closed: AtomicU64,
    /// Hyperliquid `candleSnapshot` requests.
    hl_candle_pages: AtomicU64,
    /// Bybit order-book connections.
    bybit_books: AtomicU64,
    /// Binance depth connections.
    binance_books: AtomicU64,
    /// Binance depth snapshots served.
    binance_snapshots: AtomicU64,
    /// Hyperliquid coins named by REST requests and subscriptions.
    hl_coins: Mutex<Vec<String>>,
}

impl MockVenues {
    /// Records a Hyperliquid `coin`, which must be `BTC` or the HIP-3 `xyz:TSLA`.
    fn hl_coin(&self, coin: &Value) -> String {
        let coin = coin.as_str().unwrap().to_owned();
        assert!(["BTC", "xyz:TSLA"].contains(&coin.as_str()), "{coin}");
        self.hl_coins.lock().unwrap().push(coin.clone());
        coin
    }
}

impl Clock for MockVenues {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Builds a synthetic Hyperliquid one-minute row of `coin` starting at `start` with close `close` and volume `volume`.
fn hl_row(coin: &str, start: u64, close: &str, volume: &str) -> Value {
    json!({"t": start, "T": start + MINUTE - 1, "s": coin, "i": "1m", "o": "100.0",
           "c": close, "h": "102.0", "l": "99.0", "v": volume, "n": 10})
}

/// Serves `candleSnapshot` rows for the requested range and the captured `l2Book`.
async fn hl_info(State(venues): State<Arc<MockVenues>>, Json(body): Json<Value>) -> Json<Value> {
    match body["type"].as_str() {
        Some("candleSnapshot") => {
            venues.hl_candle_pages.fetch_add(1, Ordering::SeqCst);
            let request = &body["req"];
            let coin = venues.hl_coin(&request["coin"]);
            assert_eq!(request["interval"], "1m");
            let (start, end) = (
                request["startTime"].as_u64().unwrap(),
                request["endTime"].as_u64().unwrap(),
            );
            let rows: Vec<Value> = (start.div_ceil(MINUTE) * MINUTE..=end)
                .step_by(MINUTE as usize)
                .map(|start| hl_row(&coin, start, "101.0", "5.5"))
                .collect();
            Json(Value::Array(rows))
        }
        Some("l2Book") => {
            let mut book: Value = serde_json::from_str(L2_BOOK).unwrap();
            book["coin"] = json!(venues.hl_coin(&body["coin"]));
            Json(book)
        }
        other => panic!("unexpected info request {other:?}"),
    }
}

/// Upgrades the Hyperliquid WebSocket.
async fn hl_stream(State(venues): State<Arc<MockVenues>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| hl_session(socket, venues))
}

/// Reads the next text frame of a mock venue session.
async fn next_text(socket: &mut WebSocket) -> Value {
    loop {
        let frame = timeout(Duration::from_secs(5), socket.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let ServerMessage::Text(raw) = frame {
            return serde_json::from_str(raw.as_str()).unwrap();
        }
    }
}

/// Sends `value` as a text frame.
async fn push(socket: &mut WebSocket, value: &Value) {
    socket
        .send(ServerMessage::Text(value.to_string().into()))
        .await
        .unwrap();
}

/// Waits until the client closes `socket`.
async fn hold(mut socket: WebSocket) {
    while let Some(Ok(message)) = socket.recv().await {
        if matches!(message, ServerMessage::Close(_)) {
            break;
        }
    }
}

/// Serves one `candle` or `l2Book` subscription.
async fn hl_session(mut socket: WebSocket, venues: Arc<MockVenues>) {
    let subscribe = next_text(&mut socket).await;
    assert_eq!(subscribe["method"], "subscribe");
    let subscription = &subscribe["subscription"];
    let coin = venues.hl_coin(&subscription["coin"]);
    push(
        &mut socket,
        &json!({"channel": "subscriptionResponse", "data": subscribe}),
    )
    .await;
    match subscription["type"].as_str() {
        Some("l2Book") => {
            venues.hl_books.fetch_add(1, Ordering::SeqCst);
            let mut book: Value = serde_json::from_str(L2_BOOK).unwrap();
            book["time"] = json!(1_700_000_000_000_u64);
            book["coin"] = json!(coin);
            push(&mut socket, &json!({"channel": "l2Book", "data": book})).await;
            hold(socket).await;
            venues.hl_books_closed.fetch_add(1, Ordering::SeqCst);
        }
        Some("candle") => {
            assert_eq!(subscription["interval"], "1m");
            push(
                &mut socket,
                &json!({"channel": "candle", "data": hl_row(&coin, FIRST + MINUTE, "100.5", "2.0")}),
            )
            .await;
            // Let the forming bar through before the next bar closes it.
            tokio::time::sleep(Duration::from_millis(200)).await;
            venues
                .now
                .store(FIRST + 2 * MINUTE + 1_000, Ordering::SeqCst);
            push(
                &mut socket,
                &json!({"channel": "candle", "data": hl_row(&coin, FIRST + 2 * MINUTE, "100.25", "1.0")}),
            )
            .await;
            hold(socket).await;
        }
        other => panic!("unexpected subscription {other:?}"),
    }
}

/// Upgrades the Bybit linear channel.
async fn bybit_stream(
    State(venues): State<Arc<MockVenues>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| bybit_session(socket, venues))
}

/// Builds a Bybit order-book push of `kind` with update ID `u`, bid `bid` and the given `ts`.
fn bybit_push(kind: &str, u: u64, bid: &str, ts: u64) -> Value {
    json!({"topic": "orderbook.200.BTCUSDT", "type": kind, "ts": ts,
           "data": {"s": "BTCUSDT", "b": [[bid, "1.000"]], "a": [["37010.0", "2.000"]], "u": u, "seq": u}})
}

/// Sends a snapshot and deltas; the first session skips an update ID.
async fn bybit_session(mut socket: WebSocket, venues: Arc<MockVenues>) {
    let initial = venues.bybit_books.fetch_add(1, Ordering::SeqCst) == 0;
    let subscribe = next_text(&mut socket).await;
    assert_eq!(
        subscribe,
        json!({"op": "subscribe", "args": ["orderbook.200.BTCUSDT"]})
    );
    push(
        &mut socket,
        &json!({"success": true, "ret_msg": "", "conn_id": "mock", "op": "subscribe"}),
    )
    .await;
    let frames = if initial {
        vec![
            bybit_push("snapshot", 1, "37000.0", 1),
            bybit_push("delta", 2, "37001.0", 2),
            bybit_push("delta", 4, "37002.0", 4),
        ]
    } else {
        vec![
            bybit_push("snapshot", 10, "37003.0", 10),
            bybit_push("delta", 11, "37004.0", 11),
        ]
    };
    for frame in frames {
        push(&mut socket, &frame).await;
    }
    hold(socket).await;
}

/// Binance depth query.
#[derive(Deserialize)]
struct DepthQuery {
    /// Native symbol.
    symbol: String,
    /// Requested levels.
    limit: u64,
}

/// Serves a USD-M depth snapshot that bridges the current session's first event.
async fn binance_depth(
    State(venues): State<Arc<MockVenues>>,
    Query(query): Query<DepthQuery>,
) -> Json<Value> {
    assert_eq!(query.symbol, "BTCUSDT");
    assert!([5, 10, 20, 50, 100, 500, 1_000].contains(&query.limit));
    venues.binance_snapshots.fetch_add(1, Ordering::SeqCst);
    let id = if venues.binance_books.load(Ordering::SeqCst) <= 1 {
        158
    } else {
        302
    };
    Json(json!({"lastUpdateId": id, "E": 1, "T": 1,
                "bids": [["37000.00", "1.000"]], "asks": [["37001.00", "1.000"]]}))
}

/// Upgrades a Binance USD-M raw depth stream.
async fn binance_stream(
    State(venues): State<Arc<MockVenues>>,
    Path(stream): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    assert_eq!(stream, "btcusdt@depth@100ms");
    upgrade.on_upgrade(move |socket| binance_session(socket, venues))
}

/// Builds a `depthUpdate` covering `first..=last` after `prev` with bid quantity `quantity`.
fn depth_update(first: u64, last: u64, prev: u64, quantity: &str) -> Value {
    json!({"e": "depthUpdate", "E": last, "T": last, "s": "BTCUSDT", "U": first, "u": last,
           "pu": prev, "b": [["37000.00", quantity]], "a": []})
}

/// Sends depth events; the first session then closes to force a reconnect.
async fn binance_session(mut socket: WebSocket, venues: Arc<MockVenues>) {
    let initial = venues.binance_books.fetch_add(1, Ordering::SeqCst) == 0;
    let frames = if initial {
        vec![
            depth_update(157, 160, 149, "2.000"),
            depth_update(161, 165, 160, "3.000"),
        ]
    } else {
        vec![
            depth_update(300, 305, 299, "4.000"),
            depth_update(306, 310, 305, "5.000"),
        ]
    };
    for frame in frames {
        push(&mut socket, &frame).await;
    }
    if initial {
        // Wait until the snapshot is served so both events were read in order.
        while venues.binance_snapshots.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
        socket.send(ServerMessage::Close(None)).await.unwrap();
    } else {
        hold(socket).await;
    }
}

/// Starts `app` on an ephemeral loopback port and returns its task.
async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

/// Running mock venues and the market API wired to them.
struct Harness {
    /// Market API address.
    api: SocketAddr,
    /// Shared clock and counters.
    venues: Arc<MockVenues>,
    /// Market API and mock venue tasks.
    tasks: [JoinHandle<()>; 2],
}

impl Drop for Harness {
    /// Stops both servers.
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// Wires Hyperliquid, Bybit and Binance adapters to local mocks at `now`.
async fn setup(now: u64) -> Harness {
    let settings = BookSettings {
        idle_after: Duration::from_millis(200),
        ..BookSettings::default()
    };
    setup_with(now, settings).await
}

/// Starts the mock venues and an API whose books use `settings` at fake time `now`.
async fn setup_with(now: u64, settings: BookSettings) -> Harness {
    let venues = Arc::new(MockVenues {
        now: AtomicU64::new(now),
        ..MockVenues::default()
    });
    let (mock, upstream) = serve(
        Router::new()
            .route("/info", post(hl_info))
            .route("/ws", get(hl_stream))
            .route("/v5/public/linear", get(bybit_stream))
            .route("/fapi/v1/depth", get(binance_depth))
            .route("/public/ws/{stream}", get(binance_stream))
            .with_state(venues.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = venues.clone();
    let hyperliquid = Arc::new(
        Hyperliquid::new(
            HyperliquidEndpoints {
                rest: format!("http://{mock}"),
                ws: format!("ws://{mock}/ws"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let bybit = Arc::new(
        BybitBook::new(
            BybitEndpoints {
                rest: format!("http://{mock}"),
                spot_ws: format!("ws://{mock}/v5/public/spot"),
                linear_ws: format!("ws://{mock}/v5/public/linear"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let binance = Arc::new(
        BinanceBook::new(
            BinanceBookEndpoints {
                spot_rest: format!("http://{mock}"),
                spot_ws: format!("ws://{mock}/ws"),
                perpetual_rest: format!("http://{mock}"),
                perpetual_ws: format!("ws://{mock}/public/ws"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let candles =
        MarketRouter::new().route(Venue::Hyperliquid, MarketType::Perp, hyperliquid.clone());
    let books = BookRouter::new()
        .route(Venue::Hyperliquid, MarketType::Perp, hyperliquid)
        .route(Venue::Bybit, MarketType::Perp, bybit)
        .route(Venue::Binance, MarketType::Perp, binance);
    let market =
        Market::new(Arc::new(candles), clock.clone()).with_books(Arc::new(books), settings);
    let (api, server) = serve(router(market, clock, PathBuf::from("missing"), false)).await;
    Harness {
        api,
        venues,
        tasks: [server, upstream],
    }
}

/// Fetches `path` from the API and returns the status and JSON body.
async fn get_json(api: SocketAddr, path: &str) -> (u16, Value) {
    let response = reqwest::get(format!("http://{api}{path}")).await.unwrap();
    (response.status().as_u16(), response.json().await.unwrap())
}

/// Opens a market stream client.
async fn client(api: SocketAddr) -> ClientSocket {
    connect_async(format!("ws://{api}/v1/stream/market"))
        .await
        .unwrap()
        .0
}

/// Sends a client `message` as text.
async fn send(socket: &mut ClientSocket, message: Value) {
    socket
        .send(Message::text(message.to_string()))
        .await
        .unwrap();
}

/// Returns the next non-heartbeat envelope.
async fn envelope(socket: &mut ClientSocket) -> Value {
    loop {
        let frame = timeout(Duration::from_secs(10), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let Message::Text(raw) = frame {
            let value: Value = serde_json::from_str(raw.as_str()).unwrap();
            if value["type"] != "heartbeat" {
                return value;
            }
        }
    }
}

/// Subscribes `socket` to the order book of `instrument` and checks the acknowledgement.
async fn subscribe_book(socket: &mut ClientSocket, instrument: &str) {
    send(
        socket,
        json!({"action": "subscribe", "channels": [{"channel": "orderbook", "instrument_id": instrument}]}),
    )
    .await;
    let ack = envelope(socket).await;
    assert_eq!(ack["type"], "subscribed");
    assert_eq!(
        ack["payload"]["channels"],
        json!([format!("orderbook:{instrument}")])
    );
}

/// Collects order-book payloads until `done` accepts one.
async fn books_until(socket: &mut ClientSocket, done: impl Fn(&Value) -> bool) -> Vec<Value> {
    let mut seen = Vec::new();
    loop {
        let event = envelope(socket).await;
        if event["type"] != "orderbook.updated" {
            continue;
        }
        let book = event["payload"].clone();
        let finished = done(&book);
        seen.push(book);
        if finished {
            return seen;
        }
    }
}

/// Waits until `check` holds, polling every 10 ms for up to five seconds.
async fn eventually(check: impl Fn() -> bool) {
    timeout(Duration::from_secs(5), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

/// Serves the captured Hyperliquid book as the v1 golden and validates queries.
#[tokio::test]
async fn serves_rest_order_books_matching_the_golden() {
    let rest_only = BookSettings {
        idle_after: Duration::ZERO,
        ..BookSettings::default()
    };
    let harness = setup_with(BOOK_NOW, rest_only).await;
    let (status, body) = get_json(
        harness.api,
        "/v1/market/orderbook?instrument_id=hyperliquid:perp:BTC&depth=5",
    )
    .await;
    assert_eq!(status, 200);
    let golden: Value =
        serde_json::from_str(include_str!("../fixtures/orderbook-v1.json")).unwrap();
    assert_eq!(body, golden);
    let (_, default) = get_json(
        harness.api,
        "/v1/market/orderbook?instrument_id=hyperliquid:perp:BTC",
    )
    .await;
    assert_eq!(default["depth"], 20);
    for query in [
        "instrument_id=hyperliquid:perp:BTC&depth=0",
        "instrument_id=hyperliquid:perp:BTC&depth=1001",
        "instrument_id=okx:perp:BTC-USDT-SWAP",
        "instrument_id=hyperliquid:perp:xyz_TSLA",
        "instrument_id=bad",
    ] {
        let (status, body) = get_json(harness.api, &format!("/v1/market/orderbook?{query}")).await;
        assert_eq!(status, 422, "{query}");
        assert_eq!(body["code"], "VALIDATION_FAILED");
    }
}

/// Opens one live book for repeated REST requests and closes it once idle.
#[tokio::test]
async fn serves_rest_requests_from_an_on_demand_live_book() {
    let harness = setup(BOOK_NOW).await;
    let path = "/v1/market/orderbook?instrument_id=hyperliquid:perp:BTC&depth=5";
    for _ in 0..3 {
        let (status, book) = get_json(harness.api, path).await;
        assert_eq!(status, 200);
        assert_eq!(book["source"], "hyperliquid.ws");
        assert_eq!(book["stale"], false);
        assert_eq!(book["depth"], 5);
    }
    let (_, deep) = get_json(
        harness.api,
        "/v1/market/orderbook?instrument_id=hyperliquid:perp:BTC&depth=50",
    )
    .await;
    assert_eq!(deep["source"], "hyperliquid.ws");
    assert_eq!(deep["depth"], 20);
    assert_eq!(harness.venues.hl_books.load(Ordering::SeqCst), 1);
    let venues = harness.venues.clone();
    eventually(move || venues.hl_books_closed.load(Ordering::SeqCst) == 1).await;
}

/// Shares one upstream `l2Book` subscription and closes it after the last client leaves.
#[tokio::test]
async fn shares_one_upstream_book_per_instrument() {
    let harness = setup(BOOK_NOW).await;
    let mut first = client(harness.api).await;
    let mut second = client(harness.api).await;
    subscribe_book(&mut first, "hyperliquid:perp:BTC").await;
    let seen = books_until(&mut first, |_| true).await;
    subscribe_book(&mut second, "hyperliquid:perp:BTC").await;
    let joined = books_until(&mut second, |_| true).await;
    assert_eq!(seen[0], joined[0]);
    assert_eq!(seen[0]["source"], "hyperliquid.ws");
    assert_eq!(seen[0]["depth"], 20);
    assert_eq!(seen[0]["stale"], false);
    assert_eq!(seen[0]["snapshot_ts_ms"], 1_700_000_000_000_u64);
    assert_eq!(harness.venues.hl_books.load(Ordering::SeqCst), 1);
    let (_, live) = get_json(
        harness.api,
        "/v1/market/orderbook?instrument_id=hyperliquid:perp:BTC&depth=3",
    )
    .await;
    assert_eq!(live["source"], "hyperliquid.ws");
    send(
        &mut first,
        json!({"action": "unsubscribe", "channels": [{"channel": "orderbook", "instrument_id": "hyperliquid:perp:BTC"}]}),
    )
    .await;
    assert_eq!(envelope(&mut first).await["payload"]["channels"], json!([]));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(harness.venues.hl_books_closed.load(Ordering::SeqCst), 0);
    second.close(None).await.unwrap();
    let venues = harness.venues.clone();
    eventually(move || venues.hl_books_closed.load(Ordering::SeqCst) == 1).await;
    assert_eq!(harness.venues.hl_books.load(Ordering::SeqCst), 1);
}

/// Publishes a stale book on a Bybit sequence gap and resyncs from a new snapshot.
#[tokio::test]
async fn resyncs_a_bybit_book_after_a_gap() {
    let harness = setup(BOOK_NOW).await;
    let mut socket = client(harness.api).await;
    subscribe_book(&mut socket, "bybit:perp:BTCUSDT").await;
    let books = books_until(&mut socket, |book| {
        book["venue_sequence"] == 11 && book["stale"] == false
    })
    .await;
    let stale = books.iter().position(|book| book["stale"] == true).unwrap();
    assert!(books[..stale].iter().all(|book| book["stale"] == false));
    assert!(books[stale]["venue_sequence"].as_u64().unwrap() < 4);
    let last = books.last().unwrap();
    assert_eq!(last["bids"][0], json!(["37004", "1"]));
    assert_eq!(last["source"], "bybit.ws");
    assert_eq!(harness.venues.bybit_books.load(Ordering::SeqCst), 2);
}

/// Seeds a Binance USD-M book from REST, reconnects after a close and resyncs.
#[tokio::test]
async fn reconnects_a_binance_book() {
    let harness = setup(BOOK_NOW).await;
    let mut socket = client(harness.api).await;
    subscribe_book(&mut socket, "binance:perp:BTCUSDT").await;
    let books = books_until(&mut socket, |book| {
        book["venue_sequence"] == 310 && book["stale"] == false
    })
    .await;
    let synced: Vec<u64> = books
        .iter()
        .filter(|book| book["stale"] == false)
        .map(|book| book["venue_sequence"].as_u64().unwrap())
        .collect();
    assert!(
        synced
            .iter()
            .all(|id| [158, 160, 165, 302, 305, 310].contains(id))
    );
    let stale = books.iter().position(|book| book["stale"] == true).unwrap();
    assert_eq!(books[stale]["venue_sequence"], 165);
    assert_eq!(books.last().unwrap()["bids"][0], json!(["37000", "5"]));
    assert_eq!(harness.venues.binance_books.load(Ordering::SeqCst), 2);
    assert_eq!(harness.venues.binance_snapshots.load(Ordering::SeqCst), 2);
    let (_, live) = get_json(
        harness.api,
        "/v1/market/orderbook?instrument_id=binance:perp:BTCUSDT&depth=1",
    )
    .await;
    assert_eq!(live["source"], "binance.ws");
    assert_eq!(live["venue_sequence"], 310);
}

/// Serves Hyperliquid history and confirms each streamed bar over REST at rollover.
#[tokio::test]
async fn streams_hyperliquid_candles_with_rest_confirmation() {
    let harness = setup(FIRST + MINUTE + 1_000).await;
    let (status, batch) = get_json(
        harness.api,
        &format!(
            "/v1/candles?instrument_id=hyperliquid:perp:BTC&tf=1m&from_ms={}&to_ms={}",
            FIRST - 2 * MINUTE,
            FIRST + MINUTE
        ),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(batch["source"], "hyperliquid.rest");
    assert_eq!(batch["complete"], true);
    assert_eq!(batch["candles"].as_array().unwrap().len(), 3);
    assert_eq!(batch["candles"][0]["trade_count"], 10);
    let (status, _) = get_json(
        harness.api,
        "/v1/candles?instrument_id=hyperliquid:perp:BTC&tf=1w",
    )
    .await;
    assert_eq!(status, 422);
    let mut socket = client(harness.api).await;
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [{"channel": "candles", "instrument_id": "hyperliquid:perp:BTC", "timeframe": "1m"}]}),
    )
    .await;
    assert_eq!(envelope(&mut socket).await["type"], "subscribed");
    let mut seen = Vec::new();
    while seen.len() < 4 {
        let event = envelope(&mut socket).await;
        assert_eq!(event["type"], "candle.updated", "{event}");
        let candle = &event["payload"];
        seen.push((
            candle["start_ms"].as_u64().unwrap(),
            candle["is_final"].as_bool().unwrap(),
            candle["source"].as_str().unwrap().to_owned(),
        ));
    }
    let rest = "hyperliquid.rest".to_owned();
    let ws = "hyperliquid.ws".to_owned();
    assert_eq!(
        seen,
        [
            (FIRST, true, rest.clone()),
            (FIRST + MINUTE, false, ws.clone()),
            (FIRST + MINUTE, true, rest),
            (FIRST + 2 * MINUTE, false, ws),
        ]
    );
    assert!(harness.venues.hl_candle_pages.load(Ordering::SeqCst) >= 3);
}

/// Serves a HIP-3 coin under its `{dex}/{COIN}` ID while asking the venue for `dex:COIN`.
#[tokio::test]
async fn serves_a_hip3_coin_by_its_native_name() {
    let harness = setup(FIRST + MINUTE + 1_000).await;
    let id = "hyperliquid:perp:xyz/TSLA";
    let (status, batch) = get_json(
        harness.api,
        &format!(
            "/v1/candles?instrument_id={id}&tf=1m&from_ms={}&to_ms={}",
            FIRST - 2 * MINUTE,
            FIRST + MINUTE
        ),
    )
    .await;
    assert_eq!(status, 200, "{batch}");
    assert_eq!(batch["instrument_id"], id);
    assert_eq!(batch["source"], "hyperliquid.rest");
    assert_eq!(batch["candles"].as_array().unwrap().len(), 3);
    let (status, book) = get_json(
        harness.api,
        &format!("/v1/market/orderbook?instrument_id={id}&depth=5"),
    )
    .await;
    assert_eq!(status, 200, "{book}");
    assert_eq!(book["instrument_id"], id);
    assert_eq!(book["depth"], 5);
    let mut socket = client(harness.api).await;
    subscribe_book(&mut socket, id).await;
    let live = books_until(&mut socket, |_| true).await;
    assert_eq!(live[0]["instrument_id"], id);
    assert_eq!(live[0]["source"], "hyperliquid.ws");
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [{"channel": "candles", "instrument_id": id, "timeframe": "1m"}]}),
    )
    .await;
    let candle = loop {
        let event = envelope(&mut socket).await;
        if event["type"] == "candle.updated" {
            break event["payload"].clone();
        }
    };
    assert_eq!(candle["instrument_id"], id);
    let coins = harness.venues.hl_coins.lock().unwrap().clone();
    assert!(coins.len() >= 4, "{coins:?}");
    assert!(coins.iter().all(|coin| coin == "xyz:TSLA"), "{coins:?}");
}
