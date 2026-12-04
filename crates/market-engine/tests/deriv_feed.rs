// SPDX-License-Identifier: AGPL-3.0-only
//! Deriv history over the pooled socket, throttling, missing volume and
//! stream recovery through a local mock of the public WebSocket.

use axum::{
    Router,
    extract::{
        State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    http::StatusCode,
    response::Response,
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, Market, MarketDataPort, MarketRouter, Volume};
use joseph_market_engine::router;
use joseph_market_feeds::deriv::{Deriv, DerivEndpoints};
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

/// Fake clock and counters shared by the mock endpoint and the market.
#[derive(Default)]
struct MockDeriv {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// WebSocket connections accepted.
    connections: AtomicU64,
    /// History requests answered.
    history_requests: AtomicU64,
    /// Candle subscriptions opened.
    streams: AtomicU64,
}

impl Clock for MockDeriv {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Sends `frame` as a text message.
async fn send(socket: &mut WebSocket, frame: &str) {
    socket
        .send(ServerMessage::Text(frame.to_owned().into()))
        .await
        .unwrap();
}

/// Formats one candle opening at `epoch` seconds with JSON-number prices
/// whose last digit is `close_digit`.
fn row(epoch: u64, close_digit: u8) -> String {
    format!(
        r#"{{"close":1.1053{close_digit},"epoch":{epoch},"high":1.10560,"low":1.10500,"open":1.10531}}"#
    )
}

/// Answers a history `request` with dense one-minute candles in its
/// inclusive bounds, newest `count` kept, or with an error for the
/// throttled and unlisted test symbols.
fn history_reply(request: &Value) -> String {
    let req_id = &request["req_id"];
    match request["ticks_history"].as_str().unwrap() {
        "frxRATE" => {
            return json!({"error": {"code": "RateLimit", "message": "Rate limit reached"},
                          "msg_type": "ticks_history", "req_id": req_id, "echo_req": request})
            .to_string();
        }
        "frxNOPE" => {
            return json!({"error": {"code": "InputValidationFailed", "message": "Input validation failed"},
                          "msg_type": "ticks_history", "req_id": req_id, "echo_req": request})
            .to_string();
        }
        symbol => assert_eq!(symbol, "frxEURGBP"),
    }
    assert_eq!(request["style"], "candles");
    assert_eq!(request["granularity"], 60);
    let count = request["count"].as_u64().unwrap();
    assert!(count <= 5_000);
    let start = request["start"].as_u64().unwrap();
    let end: u64 = request["end"].as_str().unwrap().parse().unwrap();
    let epochs: Vec<u64> = (start.div_ceil(60) * 60..=end).step_by(60).collect();
    let rows: Vec<String> = epochs[epochs.len().saturating_sub(count as usize)..]
        .iter()
        .map(|epoch| row(*epoch, 5))
        .collect();
    format!(
        r#"{{"candles":[{}],"echo_req":{},"msg_type":"candles","pip_size":5,"req_id":{}}}"#,
        rows.join(","),
        request,
        req_id
    )
}

/// Upgrades a mock public connection.
async fn upgrade(State(mock): State<Arc<MockDeriv>>, upgrade: WebSocketUpgrade) -> Response {
    mock.connections.fetch_add(1, Ordering::SeqCst);
    upgrade.on_upgrade(move |socket| session(socket, mock))
}

/// Serves history requests until a subscription turns the connection into
/// a candle stream.
async fn session(mut socket: WebSocket, mock: Arc<MockDeriv>) {
    while let Some(Ok(message)) = socket.recv().await {
        let ServerMessage::Text(raw) = message else {
            continue;
        };
        let request: Value = serde_json::from_str(raw.as_str()).unwrap();
        if request.get("ping").is_some() {
            send(&mut socket, r#"{"msg_type":"ping","ping":"pong"}"#).await;
        } else if request["subscribe"] == 1 {
            return stream(socket, mock, request).await;
        } else {
            mock.history_requests.fetch_add(1, Ordering::SeqCst);
            send(&mut socket, &history_reply(&request)).await;
        }
    }
}

/// Pushes the subscription's first `candles` reply and one `ohlc` update,
/// then a ping, and waits for the pong that proves the client has read them.
/// The first stream then advances the clock past three bars and closes;
/// later streams stay open until the client leaves.
async fn stream(mut socket: WebSocket, mock: Arc<MockDeriv>, request: Value) {
    assert_eq!(request["ticks_history"], "frxEURGBP");
    assert_eq!(request["style"], "candles");
    assert_eq!(request["end"], "latest");
    let initial = mock.streams.fetch_add(1, Ordering::SeqCst) == 0;
    let start = if initial {
        FIRST
    } else {
        FIRST + 3 * ONE_MINUTE
    } / 1_000;
    let subscription = json!({"id": "5b1e9f40-7c3a-4d8e-9a26-0f4c2b7d1e83"});
    let first = format!(
        r#"{{"candles":[{}],"echo_req":{request},"msg_type":"candles","pip_size":5,"subscription":{subscription}}}"#,
        row(start, 2)
    );
    let push = json!({
        "echo_req": request, "msg_type": "ohlc", "subscription": subscription,
        "ohlc": {"open_time": start, "epoch": start + 5, "granularity": 60, "symbol": "frxEURGBP",
                 "id": subscription["id"], "pip_size": 5,
                 "open": "1.10531", "high": "1.10560", "low": "1.10500", "close": "1.10540"},
    });
    send(&mut socket, &first).await;
    send(&mut socket, &push.to_string()).await;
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
        mock.now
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

/// Running mock endpoint and market API wired through the router.
struct Harness {
    /// Market API address.
    api: SocketAddr,
    /// Shared clock and counters.
    mock: Arc<MockDeriv>,
    /// Router serving Deriv spot, kept to query capabilities directly.
    routes: Arc<MarketRouter>,
    /// Market API and mock endpoint tasks.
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

/// Wires the Deriv adapter, through one router, to the local mock at `now`.
async fn setup(now: u64) -> Harness {
    let mock = Arc::new(MockDeriv {
        now: AtomicU64::new(now),
        ..MockDeriv::default()
    });
    let (endpoint, upstream) = serve(
        Router::new()
            .route("/ws/public", get(upgrade))
            .with_state(mock.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = mock.clone();
    let deriv = Arc::new(
        Deriv::new(
            DerivEndpoints {
                ws: format!("ws://{endpoint}/ws/public"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let routes = Arc::new(MarketRouter::new().route(Venue::Deriv, MarketType::Spot, deriv));
    let market = Market::new(routes.clone(), clock.clone());
    let (api, app) = serve(router(market, clock, PathBuf::new(), false)).await;
    Harness {
        api,
        mock,
        routes,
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

/// Pages history over one reused connection with zero volume and maps errors.
#[tokio::test]
async fn history_pages_over_a_pooled_socket() {
    let harness = setup(FIRST + 6_001 * ONE_MINUTE).await;
    let end = FIRST + 6_000 * ONE_MINUTE;
    let query =
        format!("instrument_id=deriv:spot:frxEURGBP&tf=1m&from_ms={FIRST}&to_ms={end}&limit=5000");
    let (status, body) = candles(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["source"], "deriv.rest");
    assert_eq!(body["complete"], false);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len(), 5_000);
    assert_eq!(rows[0]["start_ms"], end - 5_000 * ONE_MINUTE);
    assert_eq!(harness.mock.history_requests.load(Ordering::SeqCst), 1);

    let (status, body) = candles(
        harness.api,
        &format!(
            "instrument_id=deriv:spot:frxEURGBP&tf=1m&to_ms={}&limit=5000",
            FIRST + 5_100 * ONE_MINUTE
        ),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["complete"], true, "{}", body["gaps"]);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len(), 5_000);
    assert_eq!(rows[0]["start_ms"], FIRST + 100 * ONE_MINUTE);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["start_ms"], FIRST + (100 + index as u64) * ONE_MINUTE);
        assert_eq!(row["source"], "deriv.rest");
        assert_eq!(row["is_final"], true);
    }
    assert_eq!(rows[0]["open"], "1.10531");
    assert_eq!(rows[0]["high"], "1.1056");
    assert_eq!(rows[0]["close"], "1.10535");
    assert_eq!(rows[0]["base_volume"], "0");
    assert_eq!(rows[0]["quote_turnover"], Value::Null);
    assert_eq!(rows[0]["instrument_id"], "deriv:spot:frxEURGBP");

    let paged = format!(
        "instrument_id=deriv:spot:frxEURGBP&tf=1m&from_ms={FIRST}&to_ms={}&limit=5000",
        FIRST + 4_999 * ONE_MINUTE
    );
    let (status, body) = candles(harness.api, &paged).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["candles"].as_array().unwrap().len(), 4_999);
    assert_eq!(harness.mock.history_requests.load(Ordering::SeqCst), 3);

    let throttled = "instrument_id=deriv:spot:frxRATE&tf=1m&limit=5";
    let (status, body) = candles(harness.api, throttled).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "RATE_LIMITED");
    let (status, body) = candles(
        harness.api,
        "instrument_id=deriv:spot:frxNOPE&tf=1m&limit=5",
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "VALIDATION_FAILED");
    for rejected in [
        "instrument_id=deriv:perp:frxEURGBP&tf=1m",
        "instrument_id=deriv:spot:EUR-GBP&tf=1m",
        "instrument_id=deriv:spot:frxEURGBP&tf=1w",
        "instrument_id=deriv:spot:frxEURGBP&tf=6h",
    ] {
        let (status, _) = candles(harness.api, rejected).await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{rejected}");
    }
    assert_eq!(harness.mock.connections.load(Ordering::SeqCst), 1);
}

/// Pages a window longer than 5,000 bars in two requests on one connection.
#[tokio::test]
async fn history_pages_backwards_past_one_request() {
    let harness = setup(FIRST + 6_001 * ONE_MINUTE).await;
    let market = Market::new(harness.routes.clone(), harness.mock.clone());
    let series = joseph_market_core::Series {
        instrument: "deriv:spot:frxEURGBP".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::Minute,
    };
    let window = joseph_market_core::HistoryWindow {
        series: series.clone(),
        from_ms: FIRST,
        to_ms: FIRST + 6_000 * ONE_MINUTE,
        limit: 6_000,
    };
    let rows = harness.routes.history(window).await.unwrap();
    assert_eq!(rows.len(), 6_000);
    assert_eq!(rows[0].start_ms, FIRST);
    assert_eq!(rows[5_999].start_ms, FIRST + 5_999 * ONE_MINUTE);
    assert_eq!(harness.mock.history_requests.load(Ordering::SeqCst), 2);
    assert_eq!(harness.mock.connections.load(Ordering::SeqCst), 1);
    assert_eq!(market.volume(&series).unwrap(), Volume::Missing);
    assert_eq!(
        harness.routes.volume(&series.instrument).unwrap(),
        Volume::Missing
    );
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

/// Repairs missed bars from history before the `ohlc` stream resumes.
#[tokio::test]
async fn stream_backfills_after_reconnect() {
    let harness = setup(FIRST + 1_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let instrument = "deriv:spot:frxEURGBP";
    let channels = json!([{"channel": "candles", "instrument_id": instrument, "timeframe": "1m", "feed_mode": "NATIVE_WS"}]);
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
    assert_eq!(repair["payload"]["source"], "deriv.rest");
    let snapshot = next_event(&mut socket).await;
    assert_eq!(snapshot["payload"]["start_ms"], FIRST);
    assert_eq!(snapshot["payload"]["source"], "deriv.ws");
    assert_eq!(snapshot["payload"]["is_final"], false);
    assert_eq!(snapshot["payload"]["close"], "1.10532");
    let update = next_event(&mut socket).await;
    assert_eq!(update["payload"]["close"], "1.1054");
    assert_eq!(update["payload"]["event_ts_ms"], FIRST + 5_000);
    assert_eq!(update["payload"]["base_volume"], "0");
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
        assert_eq!(recovered["payload"]["source"], "deriv.rest");
        assert_eq!(recovered["payload"]["is_final"], true);
    }
    let resumed = next_event(&mut socket).await;
    assert_eq!(resumed["payload"]["start_ms"], FIRST + 3 * ONE_MINUTE);
    assert_eq!(resumed["payload"]["source"], "deriv.ws");
    assert_eq!(harness.mock.streams.load(Ordering::SeqCst), 2);
    // Two stream sockets and one pooled history socket reused for both repairs.
    assert_eq!(harness.mock.connections.load(Ordering::SeqCst), 3);
}
