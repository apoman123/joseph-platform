// SPDX-License-Identifier: AGPL-3.0-only
//! MEXC futures history paging, contract sizing and the Protobuf kline stream
//! through a local mock venue.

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
use joseph_market_core::{Clock, Market, MarketRouter, Volume};
use joseph_market_engine::router;
use joseph_market_feeds::mexc::{Mexc, MexcEndpoints};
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

/// Fake clock and request counters shared by the mock venue and the market.
#[derive(Default)]
struct MockMexc {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// Contract detail requests served.
    details: AtomicU64,
    /// Kline pages served.
    pages: AtomicU64,
    /// WebSocket connections accepted.
    connections: AtomicU64,
}

impl Clock for MockMexc {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Contract detail query.
#[derive(Deserialize)]
struct DetailQuery {
    /// Native contract symbol.
    symbol: String,
}

/// Serves BTC_USDT and ETH_USDT details and rejects other contracts.
async fn detail(
    State(venue): State<Arc<MockMexc>>,
    Query(query): Query<DetailQuery>,
) -> Json<Value> {
    venue.details.fetch_add(1, Ordering::SeqCst);
    match query.symbol.as_str() {
        "BTC_USDT" | "ETH_USDT" => Json(json!({
            "success": true, "code": 0,
            "data": {"symbol": query.symbol, "contractSize": 0.0001, "futureType": 1},
        })),
        _ => Json(json!({"success": false, "code": 1001, "message": "Contract does not exist"})),
    }
}

/// Kline query with epoch-second bounds.
#[derive(Deserialize)]
struct KlineQuery {
    /// Native interval name.
    interval: String,
    /// Inclusive start in seconds.
    start: u64,
    /// Inclusive end in seconds.
    end: u64,
}

/// Serves column-oriented minute klines, or code 510 for ETH_USDT.
async fn kline(
    State(venue): State<Arc<MockMexc>>,
    Path(symbol): Path<String>,
    Query(query): Query<KlineQuery>,
) -> Response {
    assert_eq!(query.interval, "Min1");
    if symbol == "ETH_USDT" {
        let body = json!({"success": false, "code": 510, "message": "Requests are too frequent"});
        return Json(body).into_response();
    }
    assert_eq!(symbol, "BTC_USDT");
    venue.pages.fetch_add(1, Ordering::SeqCst);
    let times: Vec<u64> = (query.start.div_ceil(60) * 60..=query.end)
        .step_by(60)
        .collect();
    assert!(times.len() <= 2_000);
    let column = |value: &str| vec![value; times.len()].join(",");
    let body = format!(
        r#"{{"success":true,"code":0,"data":{{"time":[{}],"open":[{}],"close":[{}],"high":[{}],"low":[{}],"vol":[{}],"amount":[{}]}}}}"#,
        times
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(","),
        column("60000.5"),
        column("60001.1"),
        column("60010.25"),
        column("59990.0"),
        column("1000.0"),
        column("6000110.5"),
    );
    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        body,
    )
        .into_response()
}

/// Appends `value` as a Protobuf varint to `out`.
fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

/// Appends varint field `tag` with `value` to `out`.
fn int_field(tag: u64, value: u64, out: &mut Vec<u8>) {
    varint(tag << 3, out);
    varint(value, out);
}

/// Appends length-delimited field `tag` with `bytes` to `out`.
fn bytes_field(tag: u64, bytes: &[u8], out: &mut Vec<u8>) {
    varint((tag << 3) | 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

/// Encodes a `ContractWrapper` carrying a one-minute `WsKLine` for the bar
/// starting at `start_ms` with volume `contracts`.
fn kline_push(start_ms: u64, contracts: &str) -> Vec<u8> {
    let mut bar = Vec::new();
    bytes_field(1, b"BTC_USDT", &mut bar);
    int_field(2, 2, &mut bar);
    int_field(3, start_ms / 1_000, &mut bar);
    for (tag, value) in [
        (4, "60000.5"),
        (5, "60000.75"),
        (6, "60004.5"),
        (7, "59999.5"),
        (8, "600.0075"),
        (9, contracts),
    ] {
        bytes_field(tag, value.as_bytes(), &mut bar);
    }
    let mut wrapper = Vec::new();
    bytes_field(1, b"BTC_USDT", &mut wrapper);
    bytes_field(2, b"push.kline", &mut wrapper);
    int_field(3, start_ms + 1_000, &mut wrapper);
    // An unrelated `data` member that the adapter must skip.
    bytes_field(2001, b"", &mut wrapper);
    bytes_field(2101, &bar, &mut wrapper);
    wrapper
}

/// Reads the next text frame from the mock venue session.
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

/// Sends a protocol ping and waits for the pong that proves the client has
/// read every earlier frame.
async fn sync(socket: &mut WebSocket) {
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
}

/// Upgrades the Protobuf futures channel.
async fn edge(State(venue): State<Arc<MockMexc>>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| session(socket, venue))
}

/// Checks the subscription, acknowledges it in JSON and pushes Protobuf
/// bars. The first session pushes one bar, advances the clock past three
/// missed bars and closes; the second pushes a bar, rolls over to the next
/// one and stays open until the client leaves.
async fn session(mut socket: WebSocket, venue: Arc<MockMexc>) {
    let initial = venue.connections.fetch_add(1, Ordering::SeqCst) == 0;
    let subscribe = next_text(&mut socket).await;
    assert_eq!(
        subscribe,
        json!({"method": "sub.kline", "param": {"symbol": "BTC_USDT", "interval": "Min1"}})
    );
    let ack = json!({"channel": "rs.sub.kline", "data": "success", "ts": venue.now_ms()});
    socket
        .send(ServerMessage::Text(ack.to_string().into()))
        .await
        .unwrap();
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    };
    socket
        .send(ServerMessage::Binary(kline_push(start, "100").into()))
        .await
        .unwrap();
    sync(&mut socket).await;
    if initial {
        venue
            .now
            .store(FIRST + 3 * ONE_MINUTE + 1_000, Ordering::SeqCst);
        socket.send(ServerMessage::Close(None)).await.unwrap();
        return;
    }
    venue
        .now
        .store(FIRST + 4 * ONE_MINUTE + 1_000, Ordering::SeqCst);
    socket
        .send(ServerMessage::Binary(
            kline_push(start + ONE_MINUTE, "5").into(),
        ))
        .await
        .unwrap();
    while let Some(Ok(message)) = socket.recv().await {
        if matches!(message, ServerMessage::Close(_)) {
            break;
        }
    }
}

/// Running mock venue and the market API wired to it through the router.
struct Harness {
    /// Market API address.
    api: SocketAddr,
    /// Shared clock and counters.
    venue: Arc<MockMexc>,
    /// Market API and mock venue tasks.
    tasks: [JoinHandle<()>; 2],
    /// Market service, for capability checks.
    market: Market,
}

impl Drop for Harness {
    /// Stops both servers.
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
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

/// Wires the MEXC adapter, through the router, to a local mock at `now`.
async fn setup(now: u64) -> Harness {
    let venue = Arc::new(MockMexc {
        now: AtomicU64::new(now),
        ..MockMexc::default()
    });
    let (mock, upstream) = serve(
        Router::new()
            .route("/api/v1/contract/detail", get(detail))
            .route("/api/v1/contract/kline/{symbol}", get(kline))
            .route("/edge", get(edge))
            .with_state(venue.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = venue.clone();
    let mexc = Mexc::new(
        MexcEndpoints {
            rest: format!("http://{mock}"),
            ws: format!("ws://{mock}/edge?Trans-Protocol=Protobuf"),
        },
        clock.clone(),
    )
    .unwrap();
    let routes = MarketRouter::new().route(Venue::Mexc, MarketType::Perp, Arc::new(mexc));
    let market = Market::new(Arc::new(routes), clock.clone());
    let (api, app) = serve(router(market.clone(), clock, PathBuf::new(), false)).await;
    Harness {
        api,
        venue,
        tasks: [app, upstream],
        market,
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

/// Pages history backwards over two kline requests, converts contracts to
/// base units with one cached detail lookup and maps venue errors.
#[tokio::test]
async fn history_pages_scales_volume_and_maps_errors() {
    let harness = setup(FIRST + 2_501 * ONE_MINUTE).await;
    let end = FIRST + 2_500 * ONE_MINUTE;
    let query =
        format!("instrument_id=mexc:perp:BTC_USDT&tf=1m&from_ms={FIRST}&to_ms={end}&limit=2500");
    let (status, body) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["source"], "mexc.rest");
    assert_eq!(body["complete"], true, "{}", body["gaps"]);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len(), 2_500);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["start_ms"], FIRST + index as u64 * ONE_MINUTE);
    }
    assert_eq!(rows[0]["base_volume"], "0.1");
    assert_eq!(rows[0]["low"], "59990");
    assert_eq!(rows[0]["quote_turnover"], "6000110.5");
    assert_eq!(harness.venue.pages.load(Ordering::SeqCst), 2);

    let (status, _) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(harness.venue.details.load(Ordering::SeqCst), 1);

    let (status, body) = candles(
        harness.api,
        "instrument_id=mexc:perp:ETH_USDT&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "RATE_LIMITED");
    for query in [
        "instrument_id=mexc:perp:XRP_USDT&tf=1m&limit=5",
        "instrument_id=mexc:spot:BTC_USDT&tf=1m&limit=5",
        "instrument_id=mexc:perp:BTC_USDT&tf=8h&limit=5",
    ] {
        let (status, body) = candles(harness.api, query).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert_eq!(body["code"], "VALIDATION_FAILED");
    }
    let series = joseph_market_core::Series {
        instrument: "mexc:perp:BTC_USDT".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::Minute,
    };
    assert_eq!(harness.market.volume(&series).unwrap(), Volume::Reported);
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

/// Streams Protobuf bars, backfills the three bars missed during a
/// reconnect over REST and confirms a rolled-over bar over REST.
#[tokio::test]
async fn protobuf_stream_backfills_and_confirms_closed_bars() {
    let harness = setup(FIRST + 1_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let channels = json!([{"channel": "candles", "instrument_id": "mexc:perp:BTC_USDT",
                           "timeframe": "1m", "feed_mode": "NATIVE_WS"}]);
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
    assert_eq!(repair["payload"]["source"], "mexc.rest");
    let live = next_event(&mut socket).await;
    assert_eq!(live["payload"]["start_ms"], FIRST);
    assert_eq!(live["payload"]["source"], "mexc.ws");
    assert_eq!(live["payload"]["is_final"], false);
    assert_eq!(live["payload"]["base_volume"], "0.01");
    assert_eq!(live["payload"]["close"], "60000.75");
    let error = next_event(&mut socket).await;
    assert_eq!(error["type"], "error");
    for index in 0..3 {
        let recovered = next_event(&mut socket).await;
        assert_eq!(recovered["payload"]["start_ms"], FIRST + index * ONE_MINUTE);
        assert_eq!(recovered["payload"]["source"], "mexc.rest");
        assert_eq!(recovered["payload"]["is_final"], true);
    }
    let resumed = next_event(&mut socket).await;
    assert_eq!(resumed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(resumed["payload"]["source"], "mexc.ws");
    let confirmed = next_event(&mut socket).await;
    assert_eq!(confirmed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(confirmed["payload"]["source"], "mexc.rest");
    assert_eq!(confirmed["payload"]["is_final"], true);
    assert_eq!(confirmed["payload"]["base_volume"], "0.1");
    let next = next_event(&mut socket).await;
    assert_eq!(next["payload"]["start_ms"], FIRST + 4 * ONE_MINUTE);
    assert_eq!(next["payload"]["is_final"], false);
    assert_eq!(harness.venue.connections.load(Ordering::SeqCst), 2);
}
