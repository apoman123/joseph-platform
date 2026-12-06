// SPDX-License-Identifier: MIT
//! Bybit, OKX, Coinbase and Kraken routing, paging and recovery through local mock venues.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use jiff::Timestamp;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, Market, MarketRouter};
use joseph_market_engine::router;
use joseph_market_feeds::{
    Bybit, BybitEndpoints, Coinbase, CoinbaseEndpoints, Kraken, KrakenEndpoints, Okx, OkxEndpoints,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    net::SocketAddr,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, task::JoinHandle, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

const ONE_MINUTE: u64 = 60_000;
const FIRST: u64 = 1_795_277_400_000;

type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Fake clock and request counters shared by the mock venues and the market.
#[derive(Default)]
struct MockVenues {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// Bybit kline pages served.
    bybit_pages: AtomicU64,
    /// Bybit WebSocket connections.
    bybit_connections: AtomicU64,
    /// OKX `candles` pages served.
    okx_recent_pages: AtomicU64,
    /// OKX `history-candles` pages served.
    okx_history_pages: AtomicU64,
    /// OKX WebSocket connections.
    okx_connections: AtomicU64,
    /// Coinbase candle pages served.
    coinbase_pages: AtomicU64,
}

impl Clock for MockVenues {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Bybit v5 kline query.
#[derive(Deserialize)]
struct BybitQuery {
    /// `spot` or `linear`.
    category: String,
    /// Native symbol without the Joseph prefix.
    symbol: String,
    /// Native interval token.
    interval: String,
    /// Inclusive start in milliseconds.
    start: u64,
    /// Inclusive end in milliseconds.
    end: u64,
    /// Requested rows.
    limit: u64,
}

/// Serves documented-shape klines newest first, or a throttle for a zero start.
async fn bybit_kline(
    State(venues): State<Arc<MockVenues>>,
    Query(query): Query<BybitQuery>,
) -> Json<Value> {
    assert!(matches!(
        (query.category.as_str(), query.symbol.as_str()),
        ("spot", "ETHUSDT") | ("linear", "BTCUSDT")
    ));
    assert_eq!(query.interval, "1");
    assert!(query.limit <= 1_000);
    if query.start == 0 {
        return Json(json!({"retCode": 10006, "retMsg": "Too many visits", "result": {}}));
    }
    venues.bybit_pages.fetch_add(1, Ordering::SeqCst);
    let mut rows: Vec<Value> = (query.start..=query.end)
        .step_by(ONE_MINUTE as usize)
        .map(|start| {
            json!([
                start.to_string(),
                "60000.0",
                "60010.5",
                "59990.25",
                "60001.1",
                "10.5",
                "630011.55"
            ])
        })
        .collect();
    assert!(rows.len() as u64 <= query.limit);
    rows.reverse();
    Json(json!({
        "retCode": 0, "retMsg": "OK",
        "result": {"category": query.category, "symbol": query.symbol, "list": rows},
        "retExtInfo": {}, "time": venues.now_ms(),
    }))
}

/// OKX v5 candle query.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct OkxQuery {
    /// Native instrument ID.
    inst_id: String,
    /// Native bar token.
    bar: String,
    /// Exclusive upper bound in milliseconds.
    after: u64,
    /// Exclusive lower bound in milliseconds.
    before: Option<u64>,
    /// Requested rows.
    limit: u64,
}

/// Builds OKX rows newest first strictly between the query bounds.
fn okx_rows(query: &OkxQuery) -> Value {
    assert_eq!(query.inst_id, "BTC-USDT-SWAP");
    assert_eq!(query.bar, "1m");
    assert!(query.limit <= 100);
    let first = query
        .before
        .map_or(0, |before| (before + 1).div_ceil(ONE_MINUTE) * ONE_MINUTE);
    let mut rows: Vec<Value> = (first..query.after)
        .step_by(ONE_MINUTE as usize)
        .map(|start| {
            json!([
                start.to_string(),
                "37000.5",
                "37010",
                "36990",
                "37005.25",
                "120",
                "1.2",
                "44406.3",
                "1"
            ])
        })
        .collect();
    assert!(rows.len() as u64 <= query.limit);
    rows.reverse();
    json!({"code": "0", "msg": "", "data": rows})
}

/// Serves the newest-candles endpoint.
async fn okx_recent(
    State(venues): State<Arc<MockVenues>>,
    Query(query): Query<OkxQuery>,
) -> Json<Value> {
    venues.okx_recent_pages.fetch_add(1, Ordering::SeqCst);
    Json(okx_rows(&query))
}

/// Serves the older-candles endpoint.
async fn okx_history(
    State(venues): State<Arc<MockVenues>>,
    Query(query): Query<OkxQuery>,
) -> Json<Value> {
    venues.okx_history_pages.fetch_add(1, Ordering::SeqCst);
    Json(okx_rows(&query))
}

/// Coinbase candle query with RFC 3339 inclusive bounds.
#[derive(Deserialize)]
struct CoinbaseQuery {
    /// Bar width in seconds.
    granularity: u64,
    /// First bar opening.
    start: String,
    /// Last bar opening.
    end: String,
}

/// Serves JSON-number rows newest first, or NotFound for an unlisted product.
async fn coinbase_candles(
    State(venues): State<Arc<MockVenues>>,
    Path(product): Path<String>,
    Query(query): Query<CoinbaseQuery>,
) -> Response {
    if product != "BTC-USD" {
        return (StatusCode::NOT_FOUND, Json(json!({"message": "NotFound"}))).into_response();
    }
    assert_eq!(query.granularity, 60);
    let seconds = |text: &str| text.parse::<Timestamp>().unwrap().as_second() as u64;
    let (start, end) = (seconds(&query.start), seconds(&query.end));
    assert!(end - start < 300 * 60);
    venues.coinbase_pages.fetch_add(1, Ordering::SeqCst);
    let mut rows: Vec<Value> = (start..=end)
        .step_by(60)
        .map(|time| json!([time, 59990.25, 60010.5, 60000.5, 60001.1, 10.5]))
        .collect();
    rows.reverse();
    Json(Value::Array(rows)).into_response()
}

/// Kraken OHLC query.
#[derive(Deserialize)]
struct KrakenQuery {
    /// REST alternate pair name.
    pair: String,
    /// Interval in minutes.
    interval: u64,
    /// Optional exclusive lower bound in seconds.
    since: Option<u64>,
}

/// Serves the newest 720 one-minute rows after `since`, a throttle for
/// `XBTEUR` and an unknown-pair error for other pairs.
async fn kraken_ohlc(
    State(venues): State<Arc<MockVenues>>,
    Query(query): Query<KrakenQuery>,
) -> Json<Value> {
    assert_eq!(query.interval, 1);
    match query.pair.as_str() {
        "XBTUSD" => {}
        "XBTEUR" => return Json(json!({"error": ["EGeneral:Too many requests"]})),
        _ => return Json(json!({"error": ["EQuery:Unknown asset pair"]})),
    }
    let current = venues.now_ms() / ONE_MINUTE * ONE_MINUTE / 1_000;
    let oldest = current - 719 * 60;
    let first = query.since.map_or(oldest, |since| oldest.max(since + 1));
    let rows: Vec<Value> = (first.div_ceil(60) * 60..=current)
        .step_by(60)
        .map(|time| {
            json!([
                time, "60000.0", "60010.5", "59990.25", "60001.1", "60002.0", "10.5", 7
            ])
        })
        .collect();
    Json(json!({"error": [], "result": {"XXBTZUSD": rows, "last": current}}))
}

/// Reads the next text frame from a mock venue session.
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

/// Sends `frames`, then a ping, and waits for the pong that proves the client
/// has read them. On the first connection it advances the clock past three
/// missed bars and closes; later connections stay open until the client leaves.
async fn finish_session(
    mut socket: WebSocket,
    venues: Arc<MockVenues>,
    frames: Vec<Value>,
    initial: bool,
) {
    for frame in frames {
        socket
            .send(ServerMessage::Text(frame.to_string().into()))
            .await
            .unwrap();
    }
    let ping = vec![7, 7];
    socket
        .send(ServerMessage::Ping(ping.clone().into()))
        .await
        .unwrap();
    loop {
        let frame = timeout(Duration::from_secs(5), socket.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if frame == ServerMessage::Pong(ping.clone().into()) {
            break;
        }
    }
    if initial {
        venues
            .now
            .store(FIRST + 3 * ONE_MINUTE + 1_000, Ordering::SeqCst);
        socket.send(ServerMessage::Close(None)).await.unwrap();
    } else {
        while let Some(Ok(message)) = socket.recv().await {
            if matches!(message, ServerMessage::Close(_)) {
                break;
            }
        }
    }
}

/// Upgrades the Bybit linear channel.
async fn bybit_stream(
    State(venues): State<Arc<MockVenues>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| bybit_session(socket, venues))
}

/// Checks the kline subscription and pushes one forming bar.
async fn bybit_session(mut socket: WebSocket, venues: Arc<MockVenues>) {
    let initial = venues.bybit_connections.fetch_add(1, Ordering::SeqCst) == 0;
    let subscribe = next_text(&mut socket).await;
    assert_eq!(
        subscribe,
        json!({"op": "subscribe", "args": ["kline.1.BTCUSDT"]})
    );
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    };
    let push = json!({
        "topic": "kline.1.BTCUSDT", "type": "snapshot", "ts": start + 1_000,
        "data": [{"start": start, "end": start + ONE_MINUTE - 1, "interval": "1",
                  "open": "60000.0", "close": "60000.25", "high": "60004.5", "low": "59999.5",
                  "volume": "0.01", "turnover": "600.0025", "confirm": false, "timestamp": start + 1_000}],
    });
    let ack = json!({"success": true, "ret_msg": "", "conn_id": "mock", "op": "subscribe"});
    finish_session(socket, venues, vec![ack, push], initial).await;
}

/// Upgrades the OKX business channel.
async fn okx_stream(State(venues): State<Arc<MockVenues>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| okx_session(socket, venues))
}

/// Checks the candle subscription and pushes one forming bar.
async fn okx_session(mut socket: WebSocket, venues: Arc<MockVenues>) {
    let initial = venues.okx_connections.fetch_add(1, Ordering::SeqCst) == 0;
    let subscribe = next_text(&mut socket).await;
    let arg = json!({"channel": "candle1m", "instId": "BTC-USDT-SWAP"});
    assert_eq!(subscribe, json!({"op": "subscribe", "args": [arg]}));
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    };
    let push = json!({
        "arg": arg,
        "data": [[start.to_string(), "37000.5", "37004", "36999", "37001", "3", "0.03", "1110.03", "0"]],
    });
    let ack = json!({"event": "subscribe", "arg": arg, "connId": "mock"});
    finish_session(socket, venues, vec![ack, push], initial).await;
}

/// Starts `app` on an ephemeral loopback port and returns its task.
async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

/// Running mock venues and the market API wired to them through the router.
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

/// Wires the four venue adapters, through one router, to local mocks at `now`.
async fn setup(now: u64) -> Harness {
    let venues = Arc::new(MockVenues {
        now: AtomicU64::new(now),
        ..MockVenues::default()
    });
    let (mock, upstream) = serve(
        Router::new()
            .route("/v5/market/kline", get(bybit_kline))
            .route("/v5/public/linear", get(bybit_stream))
            .route("/api/v5/market/candles", get(okx_recent))
            .route("/api/v5/market/history-candles", get(okx_history))
            .route("/ws/v5/business", get(okx_stream))
            .route("/products/{product}/candles", get(coinbase_candles))
            .route("/0/public/OHLC", get(kraken_ohlc))
            .with_state(venues.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = venues.clone();
    let bybit = Arc::new(
        Bybit::new(
            BybitEndpoints {
                rest: format!("http://{mock}"),
                spot_ws: format!("ws://{mock}/v5/public/spot"),
                linear_ws: format!("ws://{mock}/v5/public/linear"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let okx = Arc::new(
        Okx::new(
            OkxEndpoints {
                rest: format!("http://{mock}"),
                ws: format!("ws://{mock}/ws/v5/business"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let coinbase = Arc::new(
        Coinbase::new(
            CoinbaseEndpoints {
                rest: format!("http://{mock}"),
            },
            clock.clone(),
            Duration::from_millis(50),
        )
        .unwrap(),
    );
    let kraken = Arc::new(
        Kraken::new(
            KrakenEndpoints {
                rest: format!("http://{mock}"),
                ws: format!("ws://{mock}/v2"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let routes = MarketRouter::new()
        .route(Venue::Bybit, MarketType::Spot, bybit.clone())
        .route(Venue::Bybit, MarketType::Perp, bybit)
        .route(Venue::Okx, MarketType::Spot, okx.clone())
        .route(Venue::Okx, MarketType::Perp, okx)
        .route(Venue::Coinbase, MarketType::Spot, coinbase)
        .route(Venue::Kraken, MarketType::Spot, kraken);
    let market = Market::new(Arc::new(routes), clock.clone());
    let (api, app) = serve(router(market, clock, PathBuf::new(), false)).await;
    Harness {
        api,
        venues,
        tasks: [app, upstream],
    }
}

/// Requests `/v1/candles` with `query` and returns the status and JSON body.
async fn candles(api: SocketAddr, query: &str) -> (StatusCode, Value) {
    let response = reqwest::get(format!("http://{api}/v1/candles?{query}"))
        .await
        .unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

/// Checks that `body` is a complete batch of `count` consecutive one-minute
/// bars of `instrument` labelled `source`, starting at `first`.
fn assert_dense(body: &Value, instrument: &str, source: &str, first: u64, count: u64) {
    assert_eq!(body["instrument_id"], instrument);
    assert_eq!(body["source"], source);
    assert_eq!(body["complete"], true, "{}", body["gaps"]);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len() as u64, count);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["start_ms"], first + index as u64 * ONE_MINUTE);
        assert_eq!(row["instrument_id"], instrument);
        assert_eq!(row["source"], source);
    }
}

/// Pages Bybit history backwards across two requests and maps venue throttles.
#[tokio::test]
async fn bybit_history_pages_and_maps_throttles() {
    let harness = setup(FIRST + 1_501 * ONE_MINUTE).await;
    let end = FIRST + 1_500 * ONE_MINUTE;
    let query =
        format!("instrument_id=bybit:perp:BTCUSDT&tf=1m&from_ms={FIRST}&to_ms={end}&limit=1500");
    let (status, body) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "bybit:perp:BTCUSDT", "bybit.rest", FIRST, 1_500);
    assert_eq!(harness.venues.bybit_pages.load(Ordering::SeqCst), 2);
    assert_eq!(body["candles"][0]["close"], "60001.1");
    assert_eq!(body["candles"][0]["quote_turnover"], "630011.55");

    let spot = format!("instrument_id=bybit:spot:S_ETHUSDT&tf=1m&to_ms={end}&limit=3");
    let (status, body) = candles(harness.api, &spot).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(
        &body,
        "bybit:spot:S_ETHUSDT",
        "bybit.rest",
        end - 3 * ONE_MINUTE,
        3,
    );

    let throttled = "instrument_id=bybit:perp:BTCUSDT&tf=1m&from_ms=0&to_ms=60000&limit=1";
    let (status, body) = candles(harness.api, throttled).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["message"], "venue rate limit reached");
}

/// Uses `candles` for the newest 1,440 bars and `history-candles` for older pages.
#[tokio::test]
async fn okx_history_pages_across_both_endpoints() {
    let harness = setup(FIRST + 1_500 * ONE_MINUTE + 1_000).await;
    let end = FIRST + 250 * ONE_MINUTE;
    let query =
        format!("instrument_id=okx:perp:BTC-USDT-SWAP&tf=1m&from_ms={FIRST}&to_ms={end}&limit=250");
    let (status, body) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "okx:perp:BTC-USDT-SWAP", "okx.rest", FIRST, 250);
    assert_eq!(body["candles"][0]["base_volume"], "1.2");
    assert_eq!(harness.venues.okx_recent_pages.load(Ordering::SeqCst), 1);
    assert_eq!(harness.venues.okx_history_pages.load(Ordering::SeqCst), 2);
}

/// Pages Coinbase by time range and rejects unlisted products and polled-only modes.
#[tokio::test]
async fn coinbase_history_pages_by_time_range() {
    let harness = setup(FIRST + 401 * ONE_MINUTE).await;
    let end = FIRST + 400 * ONE_MINUTE;
    let query =
        format!("instrument_id=coinbase:spot:BTC-USD&tf=1m&from_ms={FIRST}&to_ms={end}&limit=400");
    let (status, body) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "coinbase:spot:BTC-USD", "coinbase.rest", FIRST, 400);
    assert_eq!(body["candles"][0]["open"], "60000.5");
    assert_eq!(body["candles"][0]["low"], "59990.25");
    assert_eq!(harness.venues.coinbase_pages.load(Ordering::SeqCst), 2);

    let missing = format!("instrument_id=coinbase:spot:NOPE-USD&tf=1m&to_ms={end}&limit=2");
    let (status, body) = candles(harness.api, &missing).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "VALIDATION_FAILED");
}

/// Serves Kraken's retained bars, reports older windows as gaps and maps errors.
/// A REST bar is final once Kraken's data has settled, 15 s after its end.
#[tokio::test]
async fn kraken_history_serves_retained_bars() {
    let harness = setup(FIRST + 10 * ONE_MINUTE + 15_000).await;
    let (status, body) = candles(
        harness.api,
        "instrument_id=kraken:spot:XBTUSD&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(
        &body,
        "kraken:spot:XBTUSD",
        "kraken.rest",
        FIRST + 6 * ONE_MINUTE,
        5,
    );
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows[3]["is_final"], true);
    assert_eq!(rows[4]["is_final"], false);
    assert_eq!(rows[0]["trade_count"], 7);

    let old_end = FIRST - 900 * ONE_MINUTE;
    let old = format!(
        "instrument_id=kraken:spot:XBTUSD&tf=1m&from_ms={}&to_ms={old_end}&limit=100",
        old_end - 100 * ONE_MINUTE
    );
    let (status, body) = candles(harness.api, &old).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["candles"], json!([]));
    assert_eq!(body["complete"], false);

    let (status, _) = candles(
        harness.api,
        "instrument_id=kraken:spot:XBTEUR&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    let (status, _) = candles(
        harness.api,
        "instrument_id=kraken:spot:ETHUSD&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
}

/// Rejects unrouted venues, malformed native IDs and unsupported timeframes.
#[tokio::test]
async fn rejects_unsupported_series() {
    let harness = setup(FIRST).await;
    for query in [
        "instrument_id=hyperliquid:perp:BTC&tf=1m",
        "instrument_id=bybit:spot:BTCUSDT&tf=1m",
        "instrument_id=okx:perp:BTC-USD-SWAP&tf=1m",
        "instrument_id=kraken:spot:XBTUSD&tf=1w",
        "instrument_id=coinbase:spot:BTC-USD&tf=30m",
        "instrument_id=bybit:perp:BTCUSDT&tf=8h",
    ] {
        let (status, body) = candles(harness.api, query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert_eq!(body["code"], "VALIDATION_FAILED");
    }
}

/// Reads the next market envelope or times out the test.
async fn next_event(socket: &mut ClientSocket) -> Value {
    let frame = timeout(Duration::from_secs(5), socket.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    serde_json::from_str(frame.to_text().unwrap()).unwrap()
}

/// Subscribes `socket` to the one-minute `instrument` channel in `mode`.
async fn subscribe(socket: &mut ClientSocket, instrument: &str, mode: &str) -> Value {
    let channels = json!([{"channel": "candles", "instrument_id": instrument, "timeframe": "1m", "feed_mode": mode}]);
    socket
        .send(Message::Text(
            json!({"action": "subscribe", "channels": channels})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let event = next_event(socket).await;
    if event["type"] == "error" {
        // Every subscribe request ends with an acknowledgement of the
        // socket's channels, after the errors of the rejected specs.
        assert_eq!(next_event(socket).await["type"], "subscribed");
    }
    event
}

/// Streams `instrument`, drops the first venue connection and checks that
/// the three missed bars arrive from `rest` before the `ws` stream resumes.
async fn assert_stream_backfills(
    instrument: &str,
    rest: &str,
    ws: &str,
    connections: fn(&MockVenues) -> u64,
) {
    let harness = setup(FIRST + 1_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let ack = subscribe(&mut socket, instrument, "NATIVE_WS").await;
    assert_eq!(ack["type"], "subscribed");
    assert_eq!(
        ack["payload"]["channels"],
        json!([format!("candles:{instrument}:1m:NATIVE_WS")])
    );
    let initial_repair = next_event(&mut socket).await;
    assert_eq!(initial_repair["payload"]["start_ms"], FIRST - ONE_MINUTE);
    assert_eq!(initial_repair["payload"]["source"], rest);
    let live = next_event(&mut socket).await;
    assert_eq!(live["payload"]["start_ms"], FIRST);
    assert_eq!(live["payload"]["is_final"], false);
    assert_eq!(live["payload"]["source"], ws);
    let error = next_event(&mut socket).await;
    assert_eq!(error["type"], "error");
    assert_eq!(
        error["payload"]["message"],
        "venue stream disconnected; reconnecting"
    );
    for index in 0..3 {
        let recovered = next_event(&mut socket).await;
        assert_eq!(recovered["type"], "candle.updated");
        assert_eq!(recovered["payload"]["start_ms"], FIRST + index * ONE_MINUTE);
        assert_eq!(recovered["payload"]["source"], rest);
        assert_eq!(recovered["payload"]["is_final"], true);
        assert_eq!(recovered["payload"]["instrument_id"], instrument);
    }
    let resumed = next_event(&mut socket).await;
    assert_eq!(resumed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(resumed["payload"]["source"], ws);
    assert_eq!(connections(&harness.venues), 2);
}

/// Repairs Bybit's missed bars over REST before the kline topic resumes.
#[tokio::test]
async fn bybit_stream_backfills_after_reconnect() {
    assert_stream_backfills("bybit:perp:BTCUSDT", "bybit.rest", "bybit.ws", |venues| {
        venues.bybit_connections.load(Ordering::SeqCst)
    })
    .await;
}

/// Repairs OKX's missed bars over REST before the candle channel resumes.
#[tokio::test]
async fn okx_stream_backfills_after_reconnect() {
    assert_stream_backfills("okx:perp:BTC-USDT-SWAP", "okx.rest", "okx.ws", |venues| {
        venues.okx_connections.load(Ordering::SeqCst)
    })
    .await;
}

/// Polls Coinbase for live bars and rejects a native stream request.
#[tokio::test]
async fn coinbase_streams_by_polling() {
    let harness = setup(FIRST + 30_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let rejected = subscribe(&mut socket, "coinbase:spot:BTC-USD", "NATIVE_WS").await;
    assert_eq!(rejected["type"], "error");
    assert_eq!(rejected["payload"]["code"], "VALIDATION_FAILED");
    let unrouted = subscribe(&mut socket, "hyperliquid:perp:BTC", "AUTO").await;
    assert_eq!(unrouted["type"], "error");
    let ack = subscribe(&mut socket, "coinbase:spot:BTC-USD", "AUTO").await;
    assert_eq!(
        ack["payload"]["channels"],
        json!(["candles:coinbase:spot:BTC-USD:1m"])
    );
    let repaired = next_event(&mut socket).await;
    assert_eq!(repaired["payload"]["start_ms"], FIRST - ONE_MINUTE);
    assert_eq!(repaired["payload"]["feed_state"], "LIVE");
    let polled = next_event(&mut socket).await;
    assert_eq!(polled["payload"]["start_ms"], FIRST);
    assert_eq!(polled["payload"]["feed_state"], "POLL");
    assert_eq!(polled["payload"]["source"], "coinbase.rest");
    assert_eq!(polled["payload"]["is_final"], false);
    // The bar closes only once Coinbase's lagging candles have settled.
    harness
        .venues
        .now
        .store(FIRST + ONE_MINUTE + 1, Ordering::SeqCst);
    let next = next_event(&mut socket).await;
    assert!(next["payload"]["start_ms"] != FIRST || next["payload"]["is_final"] == false);
    harness
        .venues
        .now
        .store(FIRST + ONE_MINUTE + 15_000, Ordering::SeqCst);
    let mut closed = next_event(&mut socket).await;
    for _ in 0..4 {
        if closed["payload"]["start_ms"] == FIRST {
            break;
        }
        closed = next_event(&mut socket).await;
    }
    assert_eq!(closed["payload"]["start_ms"], FIRST);
    assert_eq!(closed["payload"]["is_final"], true);
}
