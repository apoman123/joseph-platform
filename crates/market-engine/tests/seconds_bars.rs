// SPDX-License-Identifier: MIT
//! Seconds bars built from public trades, through local mock venues: the
//! Binance `aggTrades` history and `@aggTrade` stream, and the Hyperliquid
//! `trades` subscription, served by `/v1/candles` and the market stream.

mod support;

use axum::{
    Json, Router,
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{Message as ServerMessage, WebSocket},
    },
    response::Response,
    routing::get,
};
use futures_util::StreamExt;
use joseph_contracts::Timeframe;
use joseph_market_core::{Market, Series, seconds::SecondsBars};
use joseph_market_engine::router;
use joseph_market_feeds::{Binance, BinanceEndpoints, Hyperliquid, HyperliquidEndpoints};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::{TestClock, serve};
use tokio::{sync::mpsc, time::timeout};

/// An aligned minute start of the scenarios.
const BASE: u64 = 1_795_277_520_000;

/// Recorded aggregate trades and the trade frames of the mock Binance.
struct MockBinance {
    /// `aggTrades` rows `(id, time, price, quantity, buyer_is_maker)`.
    archive: Vec<(u64, u64, &'static str, &'static str, bool)>,
    /// `aggTrades` requests served.
    requests: AtomicUsize,
    /// Frames for the next stream connection.
    frames: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
}

/// `aggTrades` query of the mock.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AggQuery {
    /// Venue symbol.
    symbol: String,
    /// Inclusive start in epoch milliseconds.
    start_time: u64,
    /// Inclusive end in epoch milliseconds.
    end_time: u64,
    /// Page size.
    limit: usize,
}

/// Serves the recorded aggregate trades of `[startTime, endTime]`.
async fn agg_trades(
    State(venue): State<Arc<MockBinance>>,
    Query(query): Query<AggQuery>,
) -> Json<Value> {
    venue.requests.fetch_add(1, Ordering::SeqCst);
    assert_eq!(query.symbol, "BTCUSDT");
    let rows: Vec<Value> = venue
        .archive
        .iter()
        .filter(|row| query.start_time <= row.1 && row.1 <= query.end_time)
        .take(query.limit)
        .map(|(id, time, price, quantity, maker)| {
            json!({"a": id, "p": price, "q": quantity, "f": id, "l": id, "T": time, "m": maker})
        })
        .collect();
    Json(Value::from(rows))
}

/// Upgrades the `btcusdt@aggTrade` stream.
async fn agg_stream(State(venue): State<Arc<MockBinance>>, upgrade: WebSocketUpgrade) -> Response {
    let frames = venue.frames.lock().unwrap().take();
    upgrade.on_upgrade(move |socket| relay(socket, frames))
}

/// Relays scripted `frames` to `socket` and answers heartbeat requests.
async fn relay(mut socket: WebSocket, frames: Option<mpsc::UnboundedReceiver<String>>) {
    let Some(mut frames) = frames else {
        return;
    };
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Some(text) => {
                    if socket.send(ServerMessage::Text(text.into())).await.is_err() {
                        return;
                    }
                }
                None => return,
            },
            message = socket.recv() => match message {
                Some(Ok(ServerMessage::Text(text))) if text.contains("LIST_SUBSCRIPTIONS") => {
                    let reply = json!({"result": [], "id": 2}).to_string();
                    if socket.send(ServerMessage::Text(reply.into())).await.is_err() {
                        return;
                    }
                }
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}

/// Returns a Binance `aggTrade` frame.
fn agg_frame(id: u64, time: u64, price: &str, quantity: &str) -> String {
    json!({"e": "aggTrade", "E": time, "s": "BTCUSDT", "a": id, "p": price, "q": quantity,
           "f": id, "l": id, "T": time, "m": false})
    .to_string()
}

/// Serves the history of a Binance perpetual's seconds bars from
/// `aggTrades` like Python, and streams them from `@aggTrade` primed over
/// REST.
#[tokio::test]
async fn serves_binance_seconds_bars_from_aggregate_trades() {
    let clock = TestClock::at(BASE + 10_500);
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let venue = Arc::new(MockBinance {
        archive: vec![
            (1, BASE - 2_000, "99", "1", false),
            (2, BASE + 7_200, "100", "2", true),
            (3, BASE + 9_200, "100.5", "0.5", false),
            (4, BASE + 10_100, "101", "1", false),
        ],
        requests: AtomicUsize::new(0),
        frames: Mutex::new(Some(frames_rx)),
    });
    let mock = Router::new()
        .route("/fapi/v1/aggTrades", get(agg_trades))
        .route("/market/ws/btcusdt@aggTrade", get(agg_stream))
        .with_state(venue.clone());
    let (venue_addr, _venue) = serve(mock).await;
    let binance = Arc::new(
        Binance::new(
            BinanceEndpoints {
                spot_rest: format!("http://{venue_addr}"),
                spot_ws: format!("ws://{venue_addr}/ws"),
                perpetual_rest: format!("http://{venue_addr}"),
                perpetual_ws: format!("ws://{venue_addr}/market/ws"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let provider = Arc::new(SecondsBars::new(binance, clock.clone()));
    let market = Market::new(provider, clock.clone());
    let (addr, _server) = serve(router(market.clone(), clock.clone(), PathBuf::new(), false)).await;
    let batch: Value = reqwest::get(format!(
        "http://{addr}/v1/candles?instrument_id=binance:perp:BTCUSDT&tf=1s&limit=5"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let bars: Vec<(u64, String, String, bool)> = batch["candles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bar| {
            (
                bar["start_ms"].as_u64().unwrap() - BASE,
                bar["close"].as_str().unwrap().to_owned(),
                bar["base_volume"].as_str().unwrap().to_owned(),
                bar["is_final"].as_bool().unwrap(),
            )
        })
        .collect();
    // Flat bars fill the quiet seconds at the previous close; the bar at
    // 9 s straddles the end of the published history and stays open.
    assert_eq!(
        bars,
        [
            (6_000, "99".into(), "0".into(), true),
            (7_000, "100".into(), "2".into(), true),
            (8_000, "100".into(), "0".into(), true),
            (9_000, "100.5".into(), "0.5".into(), false),
        ]
    );
    assert_eq!(batch["source"], "binance.trades.rest");
    assert_eq!(batch["candles"][1]["source"], "binance.trades.rest");
    assert_eq!(batch["candles"][1]["trade_count"], Value::Null);
    assert_eq!(batch["candles"][1]["taker_buy_base_volume"], "0");
    assert_eq!(batch["candles"][1]["taker_buy_method"], "taker");
    assert_eq!(
        batch["gaps"],
        json!([{"from_ms": BASE + 9_000, "to_ms": BASE + 10_000}])
    );
    assert_eq!(batch["complete"], false);
    let history_requests = venue.requests.load(Ordering::SeqCst);
    assert!(history_requests >= 1);

    // The stream is primed from the previous bar (9 s) over REST.
    let series = Series {
        instrument: "binance:perp:BTCUSDT".parse().unwrap(),
        timeframe: Timeframe::Second,
    };
    let mut stream = market.subscribe(series).unwrap();
    frames_tx
        .send(agg_frame(5, BASE + 10_700, "102", "1"))
        .unwrap();
    frames_tx
        .send(agg_frame(6, BASE + 11_300, "103", "2"))
        .unwrap();
    let mut seen = Vec::new();
    while seen.len() < 5 {
        let bar = timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("a seconds bar")
            .unwrap()
            .unwrap();
        seen.push((
            bar.start_ms - BASE,
            bar.close.to_string(),
            bar.is_final,
            bar.source.to_string(),
        ));
    }
    assert_eq!(
        seen,
        [
            (9_000, "100.5".into(), true, "binance.trades".into()),
            (10_000, "101".into(), false, "binance.trades".into()),
            (10_000, "102".into(), false, "binance.trades".into()),
            (10_000, "102".into(), true, "binance.trades".into()),
            (11_000, "103".into(), false, "binance.trades".into()),
        ]
    );
    assert!(venue.requests.load(Ordering::SeqCst) > history_requests);
    let (_, source) = market_source(&market, Timeframe::Second, "binance:perp:BTCUSDT").await;
    assert_eq!(source, "binance.trades");
}

/// Returns the provenance of a one-bar batch of `instrument` at `timeframe`.
async fn market_source(
    market: &Market,
    timeframe: Timeframe,
    instrument: &str,
) -> (String, String) {
    let batch = market
        .history(
            Series {
                instrument: instrument.parse().unwrap(),
                timeframe,
            },
            joseph_market_core::HistoryQuery {
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    (
        serde_json::to_value(batch.feed_state)
            .unwrap()
            .as_str()
            .unwrap()
            .to_owned(),
        batch.source.to_string(),
    )
}

/// Frames of the mock Hyperliquid trade stream.
struct MockHyperliquid {
    /// Frames for the next connection.
    frames: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
}

/// Upgrades the Hyperliquid WebSocket.
async fn hyperliquid_ws(
    State(venue): State<Arc<MockHyperliquid>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let frames = venue.frames.lock().unwrap().take();
    upgrade.on_upgrade(move |socket| relay(socket, frames))
}

/// Reports a Hyperliquid seconds window without a live session as a gap,
/// then serves the bars a trade-stream session built.
#[tokio::test]
async fn serves_hyperliquid_seconds_bars_from_live_sessions_only() {
    let clock = TestClock::at(BASE + 10_500);
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let venue = Arc::new(MockHyperliquid {
        frames: Mutex::new(Some(frames_rx)),
    });
    let mock = Router::new()
        .route("/ws", get(hyperliquid_ws))
        .with_state(venue);
    let (venue_addr, _venue) = serve(mock).await;
    let hyperliquid = Arc::new(
        Hyperliquid::new(
            HyperliquidEndpoints {
                rest: format!("http://{venue_addr}"),
                ws: format!("ws://{venue_addr}/ws"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let market = Market::new(
        Arc::new(SecondsBars::new(hyperliquid, clock.clone())),
        clock.clone(),
    );
    let (addr, _server) = serve(router(market.clone(), clock.clone(), PathBuf::new(), false)).await;
    let url = format!("http://{addr}/v1/candles?instrument_id=hyperliquid:perp:BTC&tf=1s&limit=5");
    let empty: Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(empty["candles"], json!([]));
    assert_eq!(empty["source"], "hyperliquid.trades");
    assert_eq!(
        empty["gaps"],
        json!([{"from_ms": BASE + 6_000, "to_ms": BASE + 10_000}])
    );

    let mut stream = market
        .subscribe(Series {
            instrument: "hyperliquid:perp:BTC".parse().unwrap(),
            timeframe: Timeframe::Second,
        })
        .unwrap();
    let trades = json!({"channel": "trades", "data": [
        {"coin": "BTC", "side": "B", "px": "97000", "sz": "0.1", "time": BASE + 7_100, "hash": "h", "tid": 1},
        {"coin": "BTC", "side": "A", "px": "97001", "sz": "0.2", "time": BASE + 8_100, "hash": "h", "tid": 2},
        {"coin": "BTC", "side": "B", "px": "97002", "sz": "0.3", "time": BASE + 10_100, "hash": "h", "tid": 3}
    ]});
    frames_tx.send(trades.to_string()).unwrap();
    let mut seen = Vec::new();
    while seen.len() < 2 {
        let bar = timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("a seconds bar")
            .unwrap()
            .unwrap();
        seen.push((bar.start_ms - BASE, bar.is_final));
    }
    // The first bucket (7 s) is partial: the session started inside it.
    // Bars before the stream's first bar (9 s) belong to history.
    assert_eq!(seen, [(9_000, true), (10_000, false)]);
    let batch: Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    let starts: Vec<u64> = batch["candles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|bar| bar["start_ms"].as_u64().unwrap() - BASE)
        .collect();
    assert_eq!(starts, [8_000, 9_000, 10_000]);
    assert_eq!(batch["candles"][0]["taker_buy_base_volume"], "0");
    assert_eq!(batch["source"], "hyperliquid.trades");
    // The window starts at the first bar served, as in Python.
    assert_eq!(batch["gaps"], json!([]));
    drop(frames_tx);
}
