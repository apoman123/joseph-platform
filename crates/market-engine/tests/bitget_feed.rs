// SPDX-License-Identifier: AGPL-3.0-only
//! Bitget spot and USDT-M routing, paging and recovery through a local mock venue.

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
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, Market, MarketRouter};
use joseph_market_engine::router;
use joseph_market_feeds::bitget::{Bitget, BitgetEndpoints};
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
const DAY: u64 = 86_400_000;
const FIRST: u64 = 1_795_277_400_000;

type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Fake clock and request counters shared by the mock venue and the market.
#[derive(Default)]
struct MockVenue {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// `candles` requests served.
    recent_pages: AtomicU64,
    /// `history-candles` requests served.
    history_pages: AtomicU64,
    /// WebSocket connections.
    connections: AtomicU64,
}

impl Clock for MockVenue {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Bitget v2 candle query for both endpoints and product lines.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CandleQuery {
    /// Native symbol.
    symbol: String,
    /// `USDT-FUTURES` on the futures line, absent on spot.
    product_type: Option<String>,
    /// Native granularity token.
    granularity: String,
    /// Inclusive start of `candles`.
    start_time: Option<u64>,
    /// Inclusive end of `candles`, or the `history-candles` bound.
    end_time: u64,
    /// Requested rows.
    limit: u64,
}

/// Checks the product line and symbol and returns an early reply for the
/// throttled `XRPUSDT` and the unlisted `BTCUSDX`.
fn screen(line: &str, query: &CandleQuery) -> Option<Response> {
    match query.symbol.as_str() {
        "XRPUSDT" => {
            let body = json!({"code": "429", "msg": "Too Many Requests", "data": null});
            return Some((StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response());
        }
        "BTCUSDX" => {
            let body =
                json!({"code": "40034", "msg": "Parameter BTCUSDX does not exist", "data": null});
            return Some((StatusCode::BAD_REQUEST, Json(body)).into_response());
        }
        _ => {}
    }
    if line == "mix" {
        assert_eq!(query.symbol, "BTCUSDT");
        assert_eq!(query.product_type.as_deref(), Some("USDT-FUTURES"));
        assert_eq!(query.granularity, "1m");
    } else {
        assert_eq!(query.symbol, "ETHBTC");
        assert!(query.product_type.is_none());
        assert_eq!(query.granularity, "1min");
    }
    None
}

/// Builds an ascending row for the bar opening at `start` on `line`.
fn row(line: &str, start: u64) -> Value {
    if line == "mix" {
        json!([
            start.to_string(),
            "60000.0",
            "60010.5",
            "59990.25",
            "60001.1",
            "10.5",
            "630011.55"
        ])
    } else {
        json!([
            start.to_string(),
            "0.0391",
            "0.0392",
            "0.039",
            "0.03915",
            "2",
            "250.5",
            "0.0783"
        ])
    }
}

/// Wraps `rows` in the v2 success envelope.
fn reply(rows: Vec<Value>) -> Response {
    Json(json!({"code": "00000", "msg": "success", "requestTime": 0, "data": rows})).into_response()
}

/// Serves `candles` rows inside the inclusive bounds and the 90-day reach.
async fn candles(
    State(venue): State<Arc<MockVenue>>,
    Path(line): Path<String>,
    Query(query): Query<CandleQuery>,
) -> Response {
    if let Some(early) = screen(&line, &query) {
        return early;
    }
    let start = query.start_time.unwrap();
    let now = venue.now_ms();
    assert!(start >= now - 90 * DAY, "candles beyond the 90-day reach");
    assert!(query.end_time - start < 90 * DAY);
    assert!(query.limit <= 1_000);
    venue.recent_pages.fetch_add(1, Ordering::SeqCst);
    let rows: Vec<Value> = (start.div_ceil(ONE_MINUTE) * ONE_MINUTE..=query.end_time.min(now))
        .step_by(ONE_MINUTE as usize)
        .map(|start| row(&line, start))
        .collect();
    assert!(rows.len() as u64 <= query.limit);
    reply(rows)
}

/// Serves the newest `limit` finished bars ending at or before `endTime`.
async fn history_candles(
    State(venue): State<Arc<MockVenue>>,
    Path(line): Path<String>,
    Query(query): Query<CandleQuery>,
) -> Response {
    if let Some(early) = screen(&line, &query) {
        return early;
    }
    assert!(query.start_time.is_none());
    assert!(query.limit <= 200);
    venue.history_pages.fetch_add(1, Ordering::SeqCst);
    let end = query.end_time / ONE_MINUTE * ONE_MINUTE;
    let rows: Vec<Value> = (end - query.limit * ONE_MINUTE..end)
        .step_by(ONE_MINUTE as usize)
        .map(|start| row(&line, start))
        .collect();
    reply(rows)
}

/// Upgrades the public channel.
async fn stream(State(venue): State<Arc<MockVenue>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| session(socket, venue))
}

/// Reads the next JSON text frame, skipping the client's text heartbeats.
async fn next_text(socket: &mut WebSocket) -> Value {
    loop {
        let frame = timeout(Duration::from_secs(5), socket.recv())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let ServerMessage::Text(raw) = frame
            && raw.as_str() != "ping"
        {
            return serde_json::from_str(raw.as_str()).unwrap();
        }
    }
}

/// Checks the subscription, acknowledges it and pushes one forming bar,
/// then waits for the pong that proves the client read them. The first
/// connection advances the clock past three missed bars and closes.
async fn session(mut socket: WebSocket, venue: Arc<MockVenue>) {
    let initial = venue.connections.fetch_add(1, Ordering::SeqCst) == 0;
    let arg = json!({"instType": "USDT-FUTURES", "channel": "candle1m", "instId": "BTCUSDT"});
    assert_eq!(
        next_text(&mut socket).await,
        json!({"op": "subscribe", "args": [arg]})
    );
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    };
    let frames = [
        json!({"event": "subscribe", "arg": arg}).to_string(),
        json!({
            "action": "update", "arg": arg, "ts": start + 1_000,
            "data": [[start.to_string(), "60000.0", "60004.5", "59999.5", "60000.25", "0.01", "600.0025", "600.0025"]],
        })
        .to_string(),
        "pong".to_owned(),
    ];
    for frame in frames {
        socket
            .send(ServerMessage::Text(frame.into()))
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
        venue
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

/// Starts `app` on an ephemeral loopback port and returns its task.
async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

/// Running mock venue and the market API wired to it through the router.
struct Harness {
    /// Market API address.
    api: SocketAddr,
    /// Shared clock and counters.
    venue: Arc<MockVenue>,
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

/// Wires the Bitget adapter, through the router, to a local mock at `now`.
async fn setup(now: u64) -> Harness {
    let venue = Arc::new(MockVenue {
        now: AtomicU64::new(now),
        ..MockVenue::default()
    });
    let (mock, upstream) = serve(
        Router::new()
            .route("/api/v2/{line}/market/candles", get(candles))
            .route(
                "/api/v2/{line}/market/history-candles",
                get(history_candles),
            )
            .route("/v2/ws/public", get(stream))
            .with_state(venue.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = venue.clone();
    let bitget = Arc::new(
        Bitget::new(
            BitgetEndpoints {
                rest: format!("http://{mock}"),
                ws: format!("ws://{mock}/v2/ws/public"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let routes = MarketRouter::new()
        .route(Venue::Bitget, MarketType::Spot, bitget.clone())
        .route(Venue::Bitget, MarketType::Perp, bitget);
    let market = Market::new(Arc::new(routes), clock.clone());
    let (api, app) = serve(router(market, clock, PathBuf::new(), false)).await;
    Harness {
        api,
        venue,
        tasks: [app, upstream],
    }
}

/// Requests `/v1/candles` with `query` and returns the status and JSON body.
async fn candles_api(api: SocketAddr, query: &str) -> (StatusCode, Value) {
    let response = reqwest::get(format!("http://{api}/v1/candles?{query}"))
        .await
        .unwrap();
    let status = response.status();
    (status, response.json().await.unwrap())
}

/// Checks that `body` is a complete batch of `count` consecutive one-minute
/// bars of `instrument` from Bitget REST, starting at `first`.
fn assert_dense(body: &Value, instrument: &str, first: u64, count: u64) {
    assert_eq!(body["instrument_id"], instrument);
    assert_eq!(body["source"], "bitget.rest");
    assert_eq!(body["complete"], true, "{}", body["gaps"]);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len() as u64, count);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["start_ms"], first + index as u64 * ONE_MINUTE);
        assert_eq!(row["source"], "bitget.rest");
    }
}

/// Pages recent futures history through `candles` and spot rows by column.
#[tokio::test]
async fn recent_history_pages_through_candles() {
    let harness = setup(FIRST + 1_501 * ONE_MINUTE).await;
    let end = FIRST + 1_500 * ONE_MINUTE;
    let query =
        format!("instrument_id=bitget:perp:BTCUSDT&tf=1m&from_ms={FIRST}&to_ms={end}&limit=1500");
    let (status, body) = candles_api(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "bitget:perp:BTCUSDT", FIRST, 1_500);
    assert_eq!(body["candles"][0]["close"], "60001.1");
    assert_eq!(body["candles"][0]["quote_turnover"], "630011.55");
    assert_eq!(harness.venue.recent_pages.load(Ordering::SeqCst), 2);
    assert_eq!(harness.venue.history_pages.load(Ordering::SeqCst), 0);

    let spot = format!("instrument_id=bitget:spot:ETHBTC&tf=1m&to_ms={end}&limit=3");
    let (status, body) = candles_api(harness.api, &spot).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "bitget:spot:ETHBTC", end - 3 * ONE_MINUTE, 3);
    assert_eq!(body["candles"][0]["quote_turnover"], "0.0783");
}

/// Pages history older than the `candles` reach through `history-candles`,
/// and splits a window that straddles the reach.
#[tokio::test]
async fn older_history_pages_through_history_candles() {
    let harness = setup(FIRST + 120 * DAY).await;
    let end = FIRST + 1_000 * ONE_MINUTE;
    let query =
        format!("instrument_id=bitget:perp:BTCUSDT&tf=1m&from_ms={FIRST}&to_ms={end}&limit=1000");
    let (status, body) = candles_api(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "bitget:perp:BTCUSDT", FIRST, 1_000);
    assert_eq!(harness.venue.history_pages.load(Ordering::SeqCst), 6);
    assert_eq!(harness.venue.recent_pages.load(Ordering::SeqCst), 0);

    let reach = FIRST + 120 * DAY - 90 * DAY + ONE_MINUTE;
    let (from, to) = (reach - 300 * ONE_MINUTE, reach + 300 * ONE_MINUTE);
    let query =
        format!("instrument_id=bitget:perp:BTCUSDT&tf=1m&from_ms={from}&to_ms={to}&limit=600");
    let (status, body) = candles_api(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_dense(&body, "bitget:perp:BTCUSDT", from, 600);
    assert_eq!(harness.venue.history_pages.load(Ordering::SeqCst), 8);
    assert_eq!(harness.venue.recent_pages.load(Ordering::SeqCst), 1);
}

/// Maps HTTP 429 to RATE_LIMITED and an unknown symbol to VALIDATION_FAILED.
#[tokio::test]
async fn maps_throttles_and_unknown_symbols() {
    let harness = setup(FIRST).await;
    let (status, body) = candles_api(
        harness.api,
        "instrument_id=bitget:perp:XRPUSDT&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "RATE_LIMITED");
    let (status, body) = candles_api(
        harness.api,
        "instrument_id=bitget:perp:BTCUSDX&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "VALIDATION_FAILED");
    for query in [
        "instrument_id=bitget:spot:ETHBTC&tf=2h",
        "instrument_id=bitget:perp:BTCUSDT&tf=8h",
        "instrument_id=bitget:future:BTCUSDT&tf=1m",
        "instrument_id=bitget:perp:BTC-USDT&tf=1m",
    ] {
        let (status, body) = candles_api(harness.api, query).await;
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

/// Repairs the missed bars over REST before the candle channel resumes.
#[tokio::test]
async fn stream_backfills_after_reconnect() {
    let harness = setup(FIRST + 1_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let channels = json!([{"channel": "candles", "instrument_id": "bitget:perp:BTCUSDT", "timeframe": "1m", "feed_mode": "NATIVE_WS"}]);
    socket
        .send(Message::Text(
            json!({"action": "subscribe", "channels": channels})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let ack = next_event(&mut socket).await;
    assert_eq!(ack["type"], "subscribed");
    let repair = next_event(&mut socket).await;
    assert_eq!(repair["payload"]["start_ms"], FIRST - ONE_MINUTE);
    assert_eq!(repair["payload"]["source"], "bitget.rest");
    let live = next_event(&mut socket).await;
    assert_eq!(live["payload"]["start_ms"], FIRST);
    assert_eq!(live["payload"]["is_final"], false);
    assert_eq!(live["payload"]["source"], "bitget.ws");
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
        assert_eq!(recovered["payload"]["source"], "bitget.rest");
        assert_eq!(recovered["payload"]["is_final"], true);
    }
    let resumed = next_event(&mut socket).await;
    assert_eq!(resumed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(resumed["payload"]["source"], "bitget.ws");
    assert_eq!(harness.venue.connections.load(Ordering::SeqCst), 2);
}
