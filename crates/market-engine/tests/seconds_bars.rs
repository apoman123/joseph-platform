// SPDX-License-Identifier: MIT
//! Seconds bars built from public trades, through local mock venues: the
//! Binance `aggTrades` history and `@aggTrade` stream, the Hyperliquid
//! `trades` subscription, the Bitget `fills-history` history and `trade`
//! channel, the Lighter `trades` history, and the MEXC Protobuf `push.deal`
//! stream, served by `/v1/candles` and the market stream.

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
use joseph_market_feeds::{
    Binance, BinanceEndpoints, Bitget, BitgetEndpoints, Hyperliquid, HyperliquidEndpoints, Lighter,
    LighterEndpoints, Mexc, MexcEndpoints,
};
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

/// Recorded fills and `fills-history` queries of the mock Bitget.
struct MockBitget {
    /// `fills-history` rows `(id, ts, price, size, side)`, oldest first.
    archive: Vec<(u64, u64, &'static str, &'static str, &'static str)>,
    /// `fills-history` queries as `(startTime, endTime)`, in order.
    queries: Mutex<Vec<(u64, u64)>>,
    /// Frames for the next stream connection.
    frames: Mutex<Option<mpsc::UnboundedReceiver<String>>>,
}

/// `fills-history` query of the mock.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FillsQuery {
    /// Venue symbol.
    symbol: String,
    /// Product line of the perpetuals.
    product_type: String,
    /// Inclusive start in epoch milliseconds.
    start_time: u64,
    /// Inclusive end in epoch milliseconds.
    end_time: u64,
    /// Page size.
    limit: usize,
    /// Paging bound below the smallest served trade ID.
    id_less_than: Option<u64>,
}

/// Serves the recorded fills of `[startTime, endTime]`, newest first.
async fn fills_history(
    State(venue): State<Arc<MockBitget>>,
    Query(query): Query<FillsQuery>,
) -> Json<Value> {
    assert_eq!(query.symbol, "BTCUSDT");
    assert_eq!(query.product_type, "USDT-FUTURES");
    assert_eq!(query.limit, 1_000);
    venue
        .queries
        .lock()
        .unwrap()
        .push((query.start_time, query.end_time));
    let rows: Vec<Value> = venue
        .archive
        .iter()
        .rev()
        .filter(|row| query.start_time <= row.1 && row.1 <= query.end_time)
        .filter(|row| {
            query
                .id_less_than
                .is_none_or(|id_less_than| row.0 < id_less_than)
        })
        .take(query.limit)
        .map(|(id, ts, price, size, side)| {
            json!({"tradeId": id.to_string(), "price": price, "size": size,
                   "side": side, "ts": ts.to_string()})
        })
        .collect();
    Json(json!({"code": "00000", "msg": "success", "data": rows}))
}

/// Upgrades the Bitget `trade` stream after checking its subscription.
async fn bitget_trade_stream(
    State(venue): State<Arc<MockBitget>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let frames = venue.frames.lock().unwrap().take();
    upgrade.on_upgrade(move |socket| bitget_trade_session(socket, frames))
}

/// Checks the Bitget subscription text, then relays the scripted frames.
async fn bitget_trade_session(
    mut socket: WebSocket,
    frames: Option<mpsc::UnboundedReceiver<String>>,
) {
    let message = timeout(Duration::from_secs(5), socket.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ServerMessage::Text(text) = message else {
        panic!("a subscription");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text.as_str()).unwrap(),
        json!({"op": "subscribe", "args": [{"instType": "USDT-FUTURES",
                                             "channel": "trade", "instId": "BTCUSDT"}]})
    );
    relay(socket, frames).await;
}

/// Returns a Bitget `trade` channel frame carrying one taker trade.
fn bitget_trade_frame(id: u64, ts_ms: u64, price: &str, size: &str, side: &str) -> String {
    json!({"action": "update",
           "arg": {"instType": "USDT-FUTURES", "channel": "trade", "instId": "BTCUSDT"},
           "data": [{"ts": ts_ms.to_string(), "price": price, "size": size,
                     "side": side, "tradeId": id.to_string()}]})
    .to_string()
}

/// Serves Bitget seconds bars from the `fills-history` REST history under
/// the `bitget.trades.rest` label, and from the `trade` channel stream primed
/// over REST under the `bitget.trades` label.
#[tokio::test]
async fn serves_bitget_seconds_bars_from_trade_channel() {
    let clock = TestClock::at(BASE + 10_500);
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let venue = Arc::new(MockBitget {
        archive: vec![
            (1, BASE - 2_000, "99", "1", "Buy"),
            (2, BASE + 7_200, "100", "2", "Sell"),
            (3, BASE + 9_200, "100.5", "0.5", "Buy"),
            (4, BASE + 10_100, "101", "1", "Buy"),
        ],
        queries: Mutex::new(Vec::new()),
        frames: Mutex::new(Some(frames_rx)),
    });
    let mock = Router::new()
        .route("/api/v2/mix/market/fills-history", get(fills_history))
        .route("/v2/ws/public", get(bitget_trade_stream))
        .with_state(venue.clone());
    let (venue_addr, _venue) = serve(mock).await;
    let bitget = Arc::new(
        Bitget::new(
            BitgetEndpoints {
                rest: format!("http://{venue_addr}"),
                ws: format!("ws://{venue_addr}/v2/ws/public"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let provider = Arc::new(SecondsBars::new(bitget, clock.clone()));
    let market = Market::new(provider, clock.clone());
    let (addr, _server) = serve(router(market.clone(), clock.clone(), PathBuf::new(), false)).await;
    let batch: Value = reqwest::get(format!(
        "http://{addr}/v1/candles?instrument_id=bitget:perp:BTCUSDT&tf=1s&limit=5"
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
    assert_eq!(batch["source"], "bitget.trades.rest");
    assert_eq!(batch["candles"][1]["source"], "bitget.trades.rest");
    // Individual fills count as trades, unlike Binance's aggregated prints.
    assert_eq!(batch["candles"][1]["trade_count"], json!(1));
    assert_eq!(batch["candles"][1]["taker_buy_base_volume"], "0");
    assert_eq!(batch["candles"][1]["taker_buy_method"], "taker");
    assert_eq!(batch["candles"][3]["taker_buy_base_volume"], "0.5");
    assert_eq!(batch["candles"][3]["trade_count"], json!(1));
    assert_eq!(
        batch["gaps"],
        json!([{"from_ms": BASE + 9_000, "to_ms": BASE + 10_000}])
    );
    assert_eq!(batch["complete"], false);
    // The seed lookback starts ten seconds before the first requested bar
    // and the window end rounds up to the next second.
    let served = venue.queries.lock().unwrap().clone();
    assert_eq!(served, vec![(BASE - 4_000, BASE + 10_000)]);

    // The stream is primed from the previous bar (9 s) over REST.
    let series = Series {
        instrument: "bitget:perp:BTCUSDT".parse().unwrap(),
        timeframe: Timeframe::Second,
    };
    let mut stream = market.subscribe(series).unwrap();
    frames_tx
        .send(bitget_trade_frame(5, BASE + 10_700, "102", "1", "buy"))
        .unwrap();
    frames_tx
        .send(bitget_trade_frame(6, BASE + 11_300, "103", "2", "sell"))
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
            (9_000, "100.5".into(), true, "bitget.trades".into()),
            (10_000, "101".into(), false, "bitget.trades".into()),
            (10_000, "102".into(), false, "bitget.trades".into()),
            (10_000, "102".into(), true, "bitget.trades".into()),
            (11_000, "103".into(), false, "bitget.trades".into()),
        ]
    );
    // The first connection backfilled once more, rounding its end up too.
    let served = venue.queries.lock().unwrap().clone();
    assert_eq!(
        served,
        vec![(BASE - 4_000, BASE + 10_000), (BASE + 9_000, BASE + 16_000),]
    );
    let (_, source) = market_source(&market, Timeframe::Second, "bitget:perp:BTCUSDT").await;
    assert_eq!(source, "bitget.trades");
}

/// The first bar second of the captured Lighter trades page.
const LIGHTER_BASE: u64 = 1_795_348_766_000;

/// Catalog and trades counters of the mock Lighter.
struct MockLighter {
    /// The captured `trades` page, newest first, plus one older trade that
    /// the venue's deeper history would have served.
    page: Vec<Value>,
    /// `orderBooks` requests served.
    catalog_loads: AtomicUsize,
    /// `trades` requests served.
    trades: AtomicUsize,
    /// Exclusive `from` bounds of the served `trades` requests.
    from_bounds: Mutex<Vec<u64>>,
}

/// Builds the mock Lighter around the captured trades page.
fn mock_lighter() -> Arc<MockLighter> {
    let capture: Value = serde_json::from_str(include_str!(
        "../../market-feeds/fixtures/lighter/trades_range.json"
    ))
    .unwrap();
    let mut page: Vec<Value> = capture["trades"].as_array().unwrap().clone();
    // The captured page spans three seconds and cannot reach the ten-second
    // seed window, so one older trade stands in for the venue's history and
    // proves the requested range complete.
    page.push(json!({"trade_id": 1, "timestamp": LIGHTER_BASE - 11_000,
                     "price": "61000", "size": "1", "usd_amount": "61000",
                     "is_maker_ask": true}));
    Arc::new(MockLighter {
        page,
        catalog_loads: AtomicUsize::new(0),
        trades: AtomicUsize::new(0),
        from_bounds: Mutex::new(Vec::new()),
    })
}

/// Serves the captured order-book catalog resolving BTC to market 1.
async fn order_books(State(venue): State<Arc<MockLighter>>) -> Json<Value> {
    venue.catalog_loads.fetch_add(1, Ordering::SeqCst);
    Json(json!({"code": 200, "order_books": [
        {"symbol": "BTC", "market_id": 1, "market_type": "perp",
         "supported_price_decimals": 1, "supported_size_decimals": 5},
    ]}))
}

/// Lighter `trades` query of the mock.
#[derive(Deserialize)]
struct TradesQuery {
    /// Numeric market identifier.
    market_id: u64,
    /// Sort order of the rows.
    sort_by: String,
    /// Page size.
    limit: usize,
    /// Exclusive end of the first page, in epoch milliseconds.
    from: Option<u64>,
    /// Cursor of a later page.
    cursor: Option<String>,
}

/// Serves the captured trades page below `from`, newest first.
async fn trades(
    State(venue): State<Arc<MockLighter>>,
    Query(query): Query<TradesQuery>,
) -> Json<Value> {
    venue.trades.fetch_add(1, Ordering::SeqCst);
    assert_eq!(query.market_id, 1);
    assert_eq!(query.sort_by, "timestamp");
    assert_eq!(query.limit, 100);
    assert!(query.cursor.is_none(), "the page completes on one request");
    let from = query.from.expect("a first-page bound");
    venue.from_bounds.lock().unwrap().push(from);
    let rows: Vec<Value> = venue
        .page
        .iter()
        .filter(|row| row["timestamp"].as_u64().unwrap() < from)
        .cloned()
        .collect();
    Json(json!({"code": 200, "trades": rows}))
}

/// Serves Lighter seconds bars from the `trades` REST history under the
/// `lighter.trades.rest` label. The public trade stream is not exercised:
/// the test covers the REST history end to end (the stream URL is
/// injectable, but no local socket subscribes here).
#[tokio::test]
async fn serves_lighter_seconds_bars_from_trades_rest_history() {
    let clock = TestClock::at(LIGHTER_BASE + 4_300);
    let venue = mock_lighter();
    let mock = Router::new()
        .route("/api/v1/orderBooks", get(order_books))
        .route("/api/v1/trades", get(trades))
        .with_state(venue.clone());
    let (venue_addr, _venue) = serve(mock).await;
    let lighter = Arc::new(
        Lighter::new(
            LighterEndpoints {
                rest: format!("http://{venue_addr}"),
                ws: format!("ws://{venue_addr}/stream"),
            },
            clock.clone(),
            joseph_market_feeds::lighter::DEFAULT_POLL_INTERVAL,
        )
        .unwrap(),
    );
    let market = Market::new(
        Arc::new(SecondsBars::new(lighter, clock.clone())),
        clock.clone(),
    );
    let (addr, _server) = serve(router(market.clone(), clock.clone(), PathBuf::new(), false)).await;
    let batch: Value = reqwest::get(format!(
        "http://{addr}/v1/candles?instrument_id=lighter:perp:BTC&tf=1s&limit=5"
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
                bar["start_ms"].as_u64().unwrap() - LIGHTER_BASE,
                bar["close"].as_str().unwrap().to_owned(),
                bar["base_volume"].as_str().unwrap().to_owned(),
                bar["is_final"].as_bool().unwrap(),
            )
        })
        .collect();
    // The quiet second between the blocks of captured trades becomes a flat
    // bar at the previous close; the bar at 3 s straddles the end of the
    // published history and stays open.
    assert_eq!(
        bars,
        [
            (0, "61082.5".into(), "0.00105".into(), true),
            (1_000, "61082.5".into(), "0".into(), true),
            (2_000, "61077.7".into(), "0.01058".into(), true),
            (3_000, "61077.9".into(), "0.00332".into(), false),
        ]
    );
    assert_eq!(batch["source"], "lighter.trades.rest");
    assert_eq!(batch["candles"][0]["source"], "lighter.trades.rest");
    assert_eq!(batch["candles"][0]["open"], "61085");
    assert_eq!(batch["candles"][0]["high"], "61086");
    assert_eq!(batch["candles"][0]["trade_count"], json!(4));
    assert_eq!(batch["candles"][0]["taker_buy_base_volume"], "0.00104");
    assert_eq!(batch["candles"][0]["quote_turnover"], "64.140061");
    assert_eq!(batch["candles"][2]["taker_buy_base_volume"], "0");
    assert_eq!(batch["candles"][2]["trade_count"], json!(3));
    assert_eq!(batch["candles"][3]["taker_buy_base_volume"], "0.00163");
    assert_eq!(batch["candles"][3]["trade_count"], json!(2));
    assert_eq!(
        batch["gaps"],
        json!([{"from_ms": LIGHTER_BASE + 3_000, "to_ms": LIGHTER_BASE + 4_000}])
    );
    assert_eq!(batch["complete"], false);
    // One catalog load and one trades request whose exclusive end is the
    // publish-lag-clipped window end.
    assert_eq!(venue.catalog_loads.load(Ordering::SeqCst), 1);
    assert_eq!(venue.trades.load(Ordering::SeqCst), 1);
    let from_bounds = venue.from_bounds.lock().unwrap().clone();
    assert_eq!(from_bounds, vec![LIGHTER_BASE + 3_300]);
}

/// Counters and binary frames of the mock MEXC.
struct MockMexc {
    /// Contract detail requests served.
    details: AtomicUsize,
    /// Binary frames for the next stream connection.
    frames: Mutex<Option<mpsc::UnboundedReceiver<Vec<u8>>>>,
}

/// MEXC contract detail query.
#[derive(Deserialize)]
struct DetailQuery {
    /// Native contract symbol.
    symbol: String,
}

/// Serves the BTC_USDT perpetual detail with its contract size.
async fn contract_detail(
    State(venue): State<Arc<MockMexc>>,
    Query(query): Query<DetailQuery>,
) -> Json<Value> {
    venue.details.fetch_add(1, Ordering::SeqCst);
    assert_eq!(query.symbol, "BTC_USDT");
    Json(json!({"success": true, "code": 0,
                "data": {"symbol": "BTC_USDT", "contractSize": 0.0001, "futureType": 1}}))
}

/// Appends a Protobuf varint to `out`.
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

/// Encodes one `push.deal` Protobuf frame carrying a single deal of
/// `contracts` contracts at `side` (1 buy, 2 sell), as the captures send.
fn deal_push(trade_id: u64, ts_ms: u64, price: &str, contracts: &str, side: u64) -> Vec<u8> {
    let mut deal = Vec::new();
    bytes_field(1, price.as_bytes(), &mut deal);
    bytes_field(2, contracts.as_bytes(), &mut deal);
    int_field(3, side, &mut deal);
    int_field(6, ts_ms, &mut deal);
    int_field(7, trade_id, &mut deal);
    int_field(8, ts_ms, &mut deal);
    let mut wrapper = Vec::new();
    bytes_field(1, b"BTC_USDT", &mut wrapper);
    bytes_field(2, b"push.deal", &mut wrapper);
    int_field(3, ts_ms, &mut wrapper);
    bytes_field(2005, &deal, &mut wrapper);
    wrapper
}

/// Upgrades the MEXC Protobuf deal stream after checking its subscription.
async fn mexc_deal_stream(
    State(venue): State<Arc<MockMexc>>,
    upgrade: WebSocketUpgrade,
) -> Response {
    let frames = venue.frames.lock().unwrap().take();
    upgrade.on_upgrade(move |socket| deal_session(socket, frames))
}

/// Checks the `sub.deal` subscription, then pushes the scripted binary deals.
async fn deal_session(mut socket: WebSocket, frames: Option<mpsc::UnboundedReceiver<Vec<u8>>>) {
    let message = timeout(Duration::from_secs(5), socket.recv())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let ServerMessage::Text(text) = message else {
        panic!("a subscription");
    };
    assert_eq!(
        serde_json::from_str::<Value>(text.as_str()).unwrap(),
        json!({"method": "sub.deal",
               "param": {"symbol": "BTC_USDT", "reduce": false}})
    );
    let Some(mut frames) = frames else {
        return;
    };
    loop {
        tokio::select! {
            frame = frames.recv() => match frame {
                Some(bytes) => {
                    if socket.send(ServerMessage::Binary(bytes.into())).await.is_err() {
                        return;
                    }
                }
                None => return,
            },
            message = socket.recv() => match message {
                Some(Ok(_)) => {}
                _ => return,
            },
        }
    }
}

/// Reports a MEXC seconds window without a live session as a gap, then
/// serves the bars a deal-stream session built, scaled by the contract
/// size. MEXC declares no REST trade history, so sessions alone serve it.
#[tokio::test]
async fn serves_mexc_seconds_bars_from_live_deal_sessions_only() {
    let clock = TestClock::at(BASE + 10_500);
    let (frames_tx, frames_rx) = mpsc::unbounded_channel();
    let venue = Arc::new(MockMexc {
        details: AtomicUsize::new(0),
        frames: Mutex::new(Some(frames_rx)),
    });
    let mock = Router::new()
        .route("/api/v1/contract/detail", get(contract_detail))
        .route("/edge", get(mexc_deal_stream))
        .with_state(venue.clone());
    let (venue_addr, _venue) = serve(mock).await;
    let mexc = Arc::new(
        Mexc::new(
            MexcEndpoints {
                rest: format!("http://{venue_addr}"),
                ws: format!("ws://{venue_addr}/edge?Trans-Protocol=Protobuf"),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let market = Market::new(
        Arc::new(SecondsBars::new(mexc, clock.clone())),
        clock.clone(),
    );
    let (addr, _server) = serve(router(market.clone(), clock.clone(), PathBuf::new(), false)).await;
    let url = format!("http://{addr}/v1/candles?instrument_id=mexc:perp:BTC_USDT&tf=1s&limit=5");
    let empty: Value = reqwest::get(&url).await.unwrap().json().await.unwrap();
    assert_eq!(empty["candles"], json!([]));
    assert_eq!(empty["source"], "mexc.trades");
    assert_eq!(
        empty["gaps"],
        json!([{"from_ms": BASE + 6_000, "to_ms": BASE + 10_000}])
    );

    let mut stream = market
        .subscribe(Series {
            instrument: "mexc:perp:BTC_USDT".parse().unwrap(),
            timeframe: Timeframe::Second,
        })
        .unwrap();
    frames_tx
        .send(deal_push(1, BASE + 7_100, "97000", "1000", 1))
        .unwrap();
    frames_tx
        .send(deal_push(2, BASE + 8_100, "97001", "2000", 2))
        .unwrap();
    frames_tx
        .send(deal_push(3, BASE + 10_100, "97002", "3000", 1))
        .unwrap();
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
    // Contract volumes scale by the detail's contract size.
    assert_eq!(batch["candles"][0]["base_volume"], "0.2");
    assert_eq!(batch["candles"][0]["taker_buy_base_volume"], "0");
    assert_eq!(batch["candles"][0]["trade_count"], json!(1));
    assert_eq!(batch["candles"][1]["close"], "97001");
    assert_eq!(batch["candles"][2]["base_volume"], "0.3");
    assert_eq!(batch["candles"][2]["taker_buy_base_volume"], "0.3");
    assert_eq!(batch["candles"][0]["source"], "mexc.trades");
    assert_eq!(batch["source"], "mexc.trades");
    // The window starts at the first bar served, as in Python.
    assert_eq!(batch["gaps"], json!([]));
    assert_eq!(batch["complete"], true);
    assert_eq!(venue.details.load(Ordering::SeqCst), 1);
    drop(frames_tx);
}
