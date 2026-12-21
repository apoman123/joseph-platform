// SPDX-License-Identifier: MIT
//! Lighter symbol resolution, paging, throttling and polling through a local mock venue.

use axum::{
    Json, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use futures_util::{SinkExt, StreamExt};
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, Market, MarketRouter, Series, Volume};
use joseph_market_engine::router;
use joseph_market_feeds::lighter::{Lighter, LighterEndpoints};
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

/// One minute in milliseconds.
const ONE_MINUTE: u64 = 60_000;
/// First bar of the scenarios, on the one-minute grid.
const FIRST: u64 = 1_795_277_400_000;

/// Client side of the market stream.
type ClientSocket = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

/// Fake clock and request counters shared by the mock venue and the market.
#[derive(Default)]
struct MockLighter {
    /// Fake UTC epoch milliseconds.
    now: AtomicU64,
    /// `orderBooks` requests served.
    catalog_loads: AtomicU64,
    /// `candles` pages served.
    candle_pages: AtomicU64,
}

impl Clock for MockLighter {
    /// Returns the epoch milliseconds set by the scenario.
    fn now_ms(&self) -> u64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// Serves two perpetual books, a throttled book and a spot book.
async fn order_books(State(venue): State<Arc<MockLighter>>) -> Json<Value> {
    venue.catalog_loads.fetch_add(1, Ordering::SeqCst);
    let book = |symbol: &str, market_id: u64, market_type: &str| {
        json!({"symbol": symbol, "market_id": market_id, "market_type": market_type,
               "status": "active", "supported_price_decimals": 1,
               "supported_size_decimals": 5, "supported_quote_decimals": 6})
    };
    Json(json!({"code": 200, "order_books": [
        book("BTC", 1, "perp"), book("SLOW", 7, "perp"), book("ETH/USDC", 2048, "spot"),
    ]}))
}

/// Lighter `candles` query.
#[derive(Deserialize)]
struct CandleQuery {
    /// Numeric market identifier.
    market_id: u64,
    /// Native resolution token.
    resolution: String,
    /// Inclusive start in milliseconds.
    start_timestamp: u64,
    /// Inclusive end in milliseconds.
    end_timestamp: u64,
    /// Requested bars.
    count_back: u64,
}

/// Serves one-minute rows as JSON doubles with float residue, one bar more
/// than the window on each side as Lighter's loose bounds allow, or HTTP 429
/// for market 7.
async fn candles(
    State(venue): State<Arc<MockLighter>>,
    Query(query): Query<CandleQuery>,
) -> Response {
    if query.market_id == 7 {
        return StatusCode::TOO_MANY_REQUESTS.into_response();
    }
    assert_eq!(query.market_id, 1);
    assert_eq!(query.resolution, "1m");
    assert!(query.count_back <= 500);
    venue.candle_pages.fetch_add(1, Ordering::SeqCst);
    let first = query.start_timestamp.saturating_sub(ONE_MINUTE) / ONE_MINUTE * ONE_MINUTE;
    let now = venue.now_ms();
    let rows: Vec<Value> = (first..=query.end_timestamp + ONE_MINUTE)
        .step_by(ONE_MINUTE as usize)
        .filter(|start| *start <= now)
        .map(|start| {
            let raw = format!(
                r#"{{"t":{start},"o":59922.6,"h":59974.9,"l":59836.2,"c":59863,"v":31.803970000000042,"V":1905034.8283230008,"i":42}}"#
            );
            serde_json::from_str(&raw).unwrap()
        })
        .collect();
    Json(json!({"code": 200, "r": "1m", "c": rows})).into_response()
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
    /// Market application behind the API.
    market: Market,
    /// Shared clock and counters.
    venue: Arc<MockLighter>,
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

/// Wires the Lighter adapter, through the router, to a local mock at `now`.
async fn setup(now: u64) -> Harness {
    let venue = Arc::new(MockLighter {
        now: AtomicU64::new(now),
        ..MockLighter::default()
    });
    let (mock, upstream) = serve(
        Router::new()
            .route("/api/v1/orderBooks", get(order_books))
            .route("/api/v1/candles", get(candles))
            .with_state(venue.clone()),
    )
    .await;
    let clock: Arc<dyn Clock> = venue.clone();
    let lighter = Lighter::new(
        LighterEndpoints {
            rest: format!("http://{mock}"),
            // The stream is never connected in this test; the endpoint is
            // injectable but unused here.
            ws: format!("ws://{mock}/stream"),
        },
        clock.clone(),
        Duration::from_millis(50),
    )
    .unwrap();
    let routes = MarketRouter::new().route(Venue::Lighter, MarketType::Perp, Arc::new(lighter));
    let market = Market::new(Arc::new(routes), clock.clone());
    let (api, app) = serve(router(market.clone(), clock, PathBuf::new(), false)).await;
    Harness {
        api,
        market,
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

/// Pages 700 bars in two requests, rounds doubles exactly and loads the
/// catalog once.
#[tokio::test]
async fn history_pages_and_rounds_doubles() {
    let harness = setup(FIRST + 701 * ONE_MINUTE).await;
    let end = FIRST + 700 * ONE_MINUTE;
    let query =
        format!("instrument_id=lighter:perp:BTC&tf=1m&from_ms={FIRST}&to_ms={end}&limit=700");
    let (status, body) = candles_api(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["source"], "lighter.rest");
    assert_eq!(body["complete"], true, "{}", body["gaps"]);
    let rows = body["candles"].as_array().unwrap();
    assert_eq!(rows.len(), 700);
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row["start_ms"], FIRST + index as u64 * ONE_MINUTE);
    }
    assert_eq!(rows[0]["base_volume"], "31.80397");
    assert_eq!(rows[0]["quote_turnover"], "1905034.828323");
    assert_eq!(rows[0]["close"], "59863");
    assert_eq!(harness.venue.candle_pages.load(Ordering::SeqCst), 2);

    let (status, _) = candles_api(harness.api, &query).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(harness.venue.catalog_loads.load(Ordering::SeqCst), 1);
    let series = Series {
        instrument: "lighter:perp:BTC".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::Minute,
    };
    assert_eq!(harness.market.volume(&series).unwrap(), Volume::Reported);
}

/// Maps throttles, unlisted symbols and unpublished resolutions.
#[tokio::test]
async fn maps_throttles_and_rejections() {
    let harness = setup(FIRST + 10 * ONE_MINUTE).await;
    let (status, body) =
        candles_api(harness.api, "instrument_id=lighter:perp:SLOW&tf=1m&limit=5").await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(body["code"], "RATE_LIMITED");
    for query in [
        "instrument_id=lighter:perp:DOGE&tf=1m&limit=5",
        "instrument_id=lighter:spot:ETH&tf=1m&limit=5",
        "instrument_id=lighter:perp:BTC&tf=1w&limit=5",
        "instrument_id=lighter:perp:BTC&tf=3m&limit=5",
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

/// Subscribes `socket` to the one-minute BTC channel in `mode`.
async fn subscribe(socket: &mut ClientSocket, mode: &str) -> Value {
    let channels = json!([{"channel": "candles", "instrument_id": "lighter:perp:BTC",
                           "timeframe": "1m", "feed_mode": mode}]);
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

/// Polls live bars, closes the forming bar on time and rejects a native stream.
#[tokio::test]
async fn streams_by_polling() {
    let harness = setup(FIRST + 30_000).await;
    let (mut socket, _) = connect_async(format!("ws://{}/v1/stream/market", harness.api))
        .await
        .unwrap();
    let rejected = subscribe(&mut socket, "NATIVE_WS").await;
    assert_eq!(rejected["type"], "error");
    assert_eq!(rejected["payload"]["code"], "VALIDATION_FAILED");
    let ack = subscribe(&mut socket, "AUTO").await;
    assert_eq!(
        ack["payload"]["channels"],
        json!(["candles:lighter:perp:BTC:1m"])
    );
    let repaired = next_event(&mut socket).await;
    assert_eq!(repaired["payload"]["start_ms"], FIRST - ONE_MINUTE);
    assert_eq!(repaired["payload"]["feed_state"], "LIVE");
    let polled = next_event(&mut socket).await;
    assert_eq!(polled["payload"]["start_ms"], FIRST);
    assert_eq!(polled["payload"]["feed_state"], "POLL");
    assert_eq!(polled["payload"]["source"], "lighter.rest");
    assert_eq!(polled["payload"]["is_final"], false);
    harness
        .venue
        .now
        .store(FIRST + ONE_MINUTE + 1, Ordering::SeqCst);
    let closed = next_event(&mut socket).await;
    assert_eq!(closed["payload"]["start_ms"], FIRST);
    assert_eq!(closed["payload"]["is_final"], true);
}
