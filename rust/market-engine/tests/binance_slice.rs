// SPDX-License-Identifier: AGPL-3.0-only
//! Contract parity and missing-bar recovery through local mock transports.

use axum::{
    Json, Router,
    extract::{
        Path, Query, State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    http::StatusCode,
    response::Response,
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use joseph_market_core::{Clock, Market};
use joseph_market_engine::router;
use joseph_market_feeds::{Binance, BinanceEndpoints};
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
const JAN_2024: u64 = 1_704_067_200_000;
const FEB_2024: u64 = 1_706_745_600_000;
const MAR_2024: u64 = 1_709_251_200_000;

type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Test clock and counters shared by the mock venue and market application.
struct MockVenue {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// Number of requested spot history pages.
    pages: AtomicU64,
    /// Number of spot WebSocket connections.
    connections: AtomicU64,
}

impl Clock for MockVenue {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Public kline query parameters expected by the mock.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct KlineQuery {
    /// Exact venue symbol.
    symbol: String,
    /// Native timeframe.
    interval: String,
    /// Inclusive start epoch milliseconds.
    start_time: u64,
    /// Inclusive end epoch milliseconds.
    end_time: u64,
    /// Binance page size.
    limit: usize,
}

/// Produces spot fixture rows and validates bounds and page sizes.
async fn spot_rest(
    State(venue): State<Arc<MockVenue>>,
    Query(query): Query<KlineQuery>,
) -> Result<Json<Vec<Value>>, StatusCode> {
    if !matches!(query.symbol.as_str(), "BTCUSDT" | "ETHUSDT")
        || query.interval != "1m"
        || query.limit > 1000
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    if query.start_time == 0 {
        return Err(StatusCode::TOO_MANY_REQUESTS);
    }
    venue.pages.fetch_add(1, Ordering::SeqCst);
    let rows = (query.start_time..=query.end_time)
        .step_by(ONE_MINUTE as usize)
        .take(query.limit)
        .map(|start| {
            json!([
                start,
                "60000.00",
                "60005.25",
                "59995.10",
                "60001.10",
                "10.1000",
                start + ONE_MINUTE - 1,
                "606011.11",
                42,
                "6.000",
                "360000",
                "0"
            ])
        })
        .collect();
    Ok(Json(rows))
}

/// Serves the existing perpetual capture or a mock leap-year window for `query`.
async fn perp_rest(Query(query): Query<KlineQuery>) -> Json<Value> {
    assert_eq!(query.symbol, "BTCUSDT");
    if query.interval == "1M" {
        assert_eq!(query.start_time, JAN_2024);
        assert_eq!(query.end_time, MAR_2024 - 1);
        assert_eq!(query.limit, 2);
        return Json(json!([
            [
                JAN_2024,
                "42000",
                "44000",
                "41000",
                "43000",
                "10",
                JAN_2024 + 31 * 86_400_000 - 1,
                "430000",
                42,
                "5",
                "215000",
                "0"
            ],
            [
                FEB_2024,
                "43000",
                "62000",
                "42900",
                "61000",
                "20",
                MAR_2024 - 1,
                "1220000",
                84,
                "10",
                "610000",
                "0"
            ]
        ]));
    }
    assert_eq!(query.interval, "5m");
    assert_eq!(query.start_time, 1_795_276_800_000);
    assert_eq!(query.end_time, 1_795_277_699_999);
    Json(
        serde_json::from_str(include_str!(
            "../../../joseph-market-engine/fixtures/venues/binance/klines_5m.json"
        ))
        .unwrap(),
    )
}

/// Upgrades the expected Binance native candle channel.
async fn spot_stream(
    State(venue): State<Arc<MockVenue>>,
    Path(channel): Path<String>,
    upgrade: WebSocketUpgrade,
) -> Response {
    assert_eq!(channel, "btcusdt@kline_1m");
    upgrade.on_upgrade(move |socket| send_mock_frames(socket, venue))
}

/// Sends an open candle, advances the mock clock across missed bars on the
/// first disconnect, then serves a newer open candle after reconnect.
async fn send_mock_frames(mut socket: WebSocket, venue: Arc<MockVenue>) {
    let initial = venue.connections.fetch_add(1, Ordering::SeqCst) == 0;
    let ping = vec![1, 2, 3];
    socket
        .send(ServerMessage::Ping(ping.clone().into()))
        .await
        .unwrap();
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    };
    let event = start + 1_000;
    let frame = json!({
        "e": "kline", "E": event,
        "k": {"s": "BTCUSDT", "i": "1m", "t": start, "T": start + ONE_MINUTE - 1, "x": false,
              "o": "60000.00", "h": "60004.50", "l": "59999.50", "c": "60000.25",
              "v": "0.01", "q": "600.01", "V": "0.005", "n": 1}
    });
    socket
        .send(ServerMessage::Text(frame.to_string().into()))
        .await
        .unwrap();
    let pong = timeout(Duration::from_secs(2), socket.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(pong, ServerMessage::Pong(ping.into()));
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

/// Starts a test router on an ephemeral loopback port and returns its task.
async fn serve(app: Router) -> (SocketAddr, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, task)
}

/// Wires real Rust transport adapters to a local venue with the specified clock.
async fn setup(now: u64) -> (SocketAddr, Arc<MockVenue>, JoinHandle<()>, JoinHandle<()>) {
    let venue = Arc::new(MockVenue {
        now: AtomicU64::new(now),
        pages: AtomicU64::new(0),
        connections: AtomicU64::new(0),
    });
    let (provider, upstream) = serve(
        Router::new()
            .route("/api/v3/klines", get(spot_rest))
            .route("/fapi/v1/klines", get(perp_rest))
            .route("/ws/{channel}", get(spot_stream))
            .with_state(venue.clone()),
    )
    .await;
    let endpoints = BinanceEndpoints {
        spot_rest: format!("http://{provider}"),
        perpetual_rest: format!("http://{provider}"),
        spot_ws: format!("ws://{provider}/ws"),
        perpetual_ws: format!("ws://{provider}/market/ws"),
    };
    let feed = Binance::new(endpoints, venue.clone()).unwrap();
    let market = Market::new(Arc::new(feed), venue.clone());
    let (api, app) = serve(router(market, venue.clone(), PathBuf::new(), false)).await;
    (api, venue, app, upstream)
}

/// Compares the Rust HTTP body to the v1 Python serializer on the same capture.
#[tokio::test]
async fn perpetual_history_matches_python_baseline() {
    let golden: Value =
        serde_json::from_str(include_str!("../fixtures/perpetual-5m-v1.json")).unwrap();
    let (api, _, app, upstream) = setup(golden["as_of_ms"].as_u64().unwrap()).await;
    let url = format!(
        "http://{api}/v1/candles?instrument_id=binance:perp:BTCUSDT&tf=5m&from_ms=1795276800000&to_ms=1795277700000&limit=3"
    );
    let body: Value = reqwest::get(url)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body, golden);
    app.abort();
    upstream.abort();
}

/// Resolves the two newest monthly closes and preserves leap-day coverage.
#[tokio::test]
async fn monthly_history_uses_exchange_calendar_boundaries() {
    let (api, _, app, upstream) = setup(MAR_2024 + ONE_MINUTE).await;
    let url = format!(
        "http://{api}/v1/candles?instrument_id=binance:perp:BTCUSDT&tf=1M&to_ms={MAR_2024}&limit=2"
    );
    let body: Value = reqwest::get(url)
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(body["candles"][0]["start_ms"], JAN_2024);
    assert_eq!(body["candles"][0]["end_ms"], FEB_2024);
    assert_eq!(body["candles"][1]["end_ms"], MAR_2024);
    assert_eq!(body["gaps"], json!([]));
    assert_eq!(body["complete"], true);
    app.abort();
    upstream.abort();
}

/// Checks spot symbol routing, page advancement and the throttling envelope.
#[tokio::test]
async fn spot_history_pages_and_maps_venue_rate_limits() {
    let (api, venue, app, upstream) = setup(FIRST + 1_002 * ONE_MINUTE).await;
    let base = format!("http://{api}/v1/candles?instrument_id=binance:spot:ETHUSDT&tf=1m");
    let invalid = format!("http://{api}/v1/candles?instrument_id=binance:spot:ETH/USDT&tf=1m");
    assert_eq!(
        reqwest::get(invalid).await.unwrap().status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let end = FIRST + 1_001 * ONE_MINUTE;
    let response = reqwest::get(format!("{base}&from_ms={FIRST}&to_ms={end}&limit=1001"))
        .await
        .unwrap();
    let body: Value = response.error_for_status().unwrap().json().await.unwrap();
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(body["instrument_id"], "binance:spot:ETHUSDT");
    assert!(
        rows.iter()
            .all(|row| row["instrument_id"] == "binance:spot:ETHUSDT")
    );
    assert_eq!(rows.len(), 1_001);
    assert_eq!(venue.pages.load(Ordering::SeqCst), 2);
    assert_eq!(rows.last().unwrap()["end_ms"], end);
    assert_eq!(rows[0]["close"], "60001.1");
    assert_eq!(body["complete"], true);

    let throttled = reqwest::get(format!("{base}&from_ms=0&to_ms=60000&limit=1"))
        .await
        .unwrap();
    assert_eq!(throttled.status(), StatusCode::TOO_MANY_REQUESTS);
    let trace = throttled.headers()["x-trace-id"]
        .to_str()
        .unwrap()
        .to_owned();
    let body: Value = throttled.json().await.unwrap();
    assert_eq!(body["code"], "RATE_LIMITED");
    assert_eq!(body["trace_id"], trace);
    assert_eq!(body["retryable"], true);
    app.abort();
    upstream.abort();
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

/// Checks gap fill before the first live observation after a dropped connection.
#[tokio::test]
async fn native_socket_backfills_all_missed_bars_in_order() {
    let (api, venue, app, upstream) = setup(FIRST + 1_000).await;
    let (mut socket, _) = connect_async(format!("ws://{api}/v1/stream/market"))
        .await
        .unwrap();
    let channels =
        json!([{"channel":"candles","instrument_id":"binance:spot:BTCUSDT", "timeframe":"1m"}]);
    socket
        .send(Message::Text(
            json!({"action":"subscribe","channels":channels})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let ack = next_event(&mut socket).await;
    assert_eq!(ack["type"], "subscribed");
    assert_eq!(
        ack["payload"]["channels"],
        json!(["candles:binance:spot:BTCUSDT:1m"])
    );
    let initial_repair = next_event(&mut socket).await;
    assert_eq!(initial_repair["payload"]["start_ms"], FIRST - ONE_MINUTE);
    let live = next_event(&mut socket).await;
    assert_eq!(live["payload"]["start_ms"], FIRST);
    assert_eq!(live["payload"]["is_final"], false);
    let error = next_event(&mut socket).await;
    assert_eq!(error["type"], "error");
    for index in 0..3 {
        let recovered = next_event(&mut socket).await;
        assert_eq!(recovered["type"], "candle.updated");
        assert_eq!(recovered["sequence"], 3 + index);
        assert_eq!(recovered["payload"]["start_ms"], FIRST + index * ONE_MINUTE);
        assert_eq!(recovered["payload"]["source"], "binance.rest");
        assert_eq!(recovered["payload"]["is_final"], true);
    }
    let resumed = next_event(&mut socket).await;
    assert_eq!(resumed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(resumed["payload"]["source"], "binance.ws");
    assert_eq!(venue.connections.load(Ordering::SeqCst), 2);
    socket
        .send(Message::Text(
            json!({"action":"unsubscribe","channels":channels})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    assert_eq!(
        next_event(&mut socket).await["payload"]["channels"],
        json!([])
    );
    app.abort();
    upstream.abort();
}
