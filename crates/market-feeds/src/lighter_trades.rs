// SPDX-License-Identifier: MIT
//! Lighter (zkLighter mainnet) public trades for seconds bars: the
//! `trade/<market_id>` channel and the `trades` REST, as the Python
//! service reads them.
//!
//! The public WebSocket is read-only: Lighter refuses ordinary connections
//! from restricted regions with HTTP 400 but serves them public market
//! data, which is what the `?readonly=true` stream is for (verified
//! live 2026-11-22, docs.lighter.xyz/api). `subscribed/trade` replays the
//! latest 50 trades and `update/trade` frames follow; both list trades
//! newest first and label the channel `trade:<market_id>` (a colon, not
//! the slash subscribed to), so a replay contiguous with the live feed
//! proves no trade was missed. The client sends `{"type": "ping"}` at
//! least every 2 minutes; Python pings every 5 seconds.
//!
//! `is_maker_ask` true means the resting maker sold, so the aggressor
//! bought (714/720 trades printed through the matching touch). `trade_id`
//! is unique and increasing; `timestamp` is the block time in milliseconds,
//! shared by a block's trades; `size` is in base units and `usd_amount` is
//! the exact quote amount. Only `type == "trade"` entries count toward
//! bars: Lighter's own candles exclude liquidation fills (verified
//! 2026-11-23 against the AWS trade archive), and deleverage and
//! market-settlement entries are off-book transfers.
//!
//! REST `trades` (`sort_by=timestamp`, `from` exclusive, newest first, 100
//! per page, `next_cursor`) only reaches back about 53 minutes, so older
//! seconds history is unavailable and never fabricated.
//! [Lighter API](https://docs.lighter.xyz/api)
//! · [Rate limits](https://docs.lighter.xyz/developers/reference/rate-limits.md)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    lighter::{Lighter, check_status, envelope_code, symbol},
    normalize::{exact_decimal, number_decimal},
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, Venue};
use joseph_market_core::{
    MarketError,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade, TradeCoverage, coverage_from_suffix},
};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Trade rows of one `trades` request (the venue's page size).
const MAX_TRADES: usize = 100;
/// REST requests per trade-history call, as Python's `TRADE_MAX_PAGES`.
const MAX_PAGES: u32 = 5;
/// Application heartbeat sent on the trade stream and its period.
const HEARTBEAT: (&str, Duration) = (r#"{"type":"ping"}"#, Duration::from_secs(5));
/// Longest silence tolerated on the trade stream.
const IDLE: Duration = Duration::from_secs(30);

/// Reads the epoch milliseconds of `value`, which Lighter sends as a
/// number (and Python's `int` also accepts as text).
fn epoch_ms(value: Option<&Value>) -> Option<u64> {
    match value {
        Some(Value::Number(number)) => number.as_u64(),
        Some(Value::String(text)) => text.parse().ok(),
        _ => None,
    }
}

/// Returns whether Python treats `value` as true, as its
/// `if row["is_maker_ask"]` does: a boolean as is, a number as nonzero,
/// text, arrays and objects as nonempty, null as false.
fn python_truthy(value: &Value) -> bool {
    match value {
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(members) => !members.is_empty(),
        Value::Null => false,
    }
}

/// Parses a JSON number or decimal string `value` exactly, as Python's
/// `base.dec` does for Lighter's mixed JSON types.
fn value_decimal(value: Option<&Value>) -> Result<Decimal, MarketError> {
    match value {
        Some(Value::Number(number)) => number_decimal(number),
        Some(Value::String(text)) => exact_decimal(text),
        _ => Err(MarketError::Unavailable),
    }
}

/// Converts one REST or WebSocket trade object: `Ok(None)` for entries
/// Lighter's candles do not count (liquidation, deleverage, settlement),
/// `Err` for a row that does not parse (Python's `parse_trade` raises and
/// the batch's trades are lost).
fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Trade>, MarketError> {
    let invalid = || MarketError::Unavailable;
    match row.get("type") {
        None => {}
        Some(Value::String(kind)) if kind == "trade" => {}
        Some(_) => return Ok(None),
    }
    let trade_id = match row.get("trade_id") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => return Err(invalid()),
    };
    let ts_ms = epoch_ms(row.get("timestamp")).ok_or_else(invalid)?;
    // Python reads `row["is_maker_ask"]`: a missing key raises and loses
    // the batch's trades.
    let maker_ask = row.get("is_maker_ask").ok_or_else(invalid)?;
    let quote = match row.get("usd_amount") {
        None => None,
        Some(value) => Some(value_decimal(Some(value))?),
    };
    Ok(Some(Trade {
        trade_id,
        ts_ms,
        received_at_ms: now_ms,
        price: value_decimal(row.get("price"))?,
        quantity: value_decimal(row.get("size"))?,
        quote_quantity: quote,
        // A selling maker means the taker bought; Python's truthiness
        // decides, so any nonzero value is a buy, not only a JSON true.
        side: if python_truthy(maker_ask) {
            AggressorSide::Buy
        } else {
            AggressorSide::Sell
        },
        aggregated: false,
    }))
}

/// Converts newest-first trade rows to trades ascending by time and trade
/// ID, as Python's `parse_trade_rows`: rows Lighter's candles do not count
/// are skipped and a row that does not parse fails the whole batch.
fn parse_rows(rows: &[Value], now_ms: u64) -> Result<Vec<(u64, u64, Trade)>, MarketError> {
    let mut keyed = Vec::with_capacity(rows.len());
    for row in rows {
        if !row.is_object() {
            return Err(MarketError::Unavailable);
        }
        if let Some(trade) = parse_row(row, now_ms)? {
            let id = trade
                .trade_id
                .parse()
                .map_err(|_| MarketError::Unavailable)?;
            keyed.push((trade.ts_ms, id, trade));
        }
    }
    keyed.sort_by_key(|(ts_ms, id, _)| (*ts_ms, *id));
    Ok(keyed)
}

/// Parses one stream `frame` of market `market_id` received at `now_ms`:
/// its trades ascending by time and trade ID (none for `connected`, pongs,
/// other markets and other frames), or Malformed for a venue error frame
/// or a trades payload that does not parse.
pub(crate) fn parse_frame(frame: &str, market_id: u64, now_ms: u64) -> TradeFrame {
    let Ok(message) = serde_json::from_str::<Value>(frame) else {
        return TradeFrame::Malformed;
    };
    if !message.is_object() {
        return TradeFrame::Trades(Vec::new());
    }
    if message.get("error").is_some() {
        return TradeFrame::Malformed;
    }
    if !matches!(
        message.get("type").and_then(Value::as_str),
        Some("subscribed/trade") | Some("update/trade")
    ) {
        return TradeFrame::Trades(Vec::new());
    }
    // Frames say `trade:<id>` although the subscription says `trade/<id>`.
    let channel = format!("trade:{market_id}");
    if message.get("channel").and_then(Value::as_str) != Some(channel.as_str()) {
        return TradeFrame::Trades(Vec::new());
    }
    let rows: &[Value] = match message.get("trades") {
        None | Some(Value::Null) => &[],
        Some(Value::Array(rows)) => rows,
        Some(Value::Object(map)) if map.is_empty() => &[],
        Some(_) => return TradeFrame::Malformed,
    };
    match parse_rows(rows, now_ms) {
        Ok(keyed) => TradeFrame::Trades(keyed.into_iter().map(|(_, _, trade)| trade).collect()),
        Err(_) => TradeFrame::Malformed,
    }
}

/// `trades` response.
#[derive(Deserialize)]
struct TradesReply {
    /// Trade rows, newest first; Lighter may omit the list.
    trades: Option<Vec<Value>>,
    /// Cursor of the next older page, absent on the last page.
    next_cursor: Option<String>,
}

impl TradePort for Lighter {
    /// Builds seconds bars of every perpetual from the `trade` channel and
    /// the `trades` REST history, which reaches back only about 53 minutes.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        symbol(instrument).ok()?;
        Some(TradeSupport {
            venue: Venue::Lighter,
            history: true,
            max_pages: MAX_PAGES,
            replays_recent: true,
            buy_volume_method: None,
        })
    }

    /// Pages `trades` newest first from the range end: the first request's
    /// `from` is the exclusive end and later pages follow `next_cursor`,
    /// completing when a page's rows reach past `start_ms`. The venue keeps
    /// about 53 minutes, so an older range runs out of pages and stays a
    /// gap.
    fn trade_history(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        let symbol = symbol(instrument).map(str::to_owned);
        Box::pin(async move {
            let meta = self.rest.meta(&symbol?).await?;
            let url = format!(
                "{}/api/v1/trades",
                self.rest.endpoints.rest.trim_end_matches('/')
            );
            let mut collected: Vec<(u64, u64, Trade)> = Vec::new();
            let mut complete = false;
            let mut cursor: Option<String> = None;
            for _ in 0..max_pages {
                let mut query = vec![
                    ("market_id", meta.market_id.to_string()),
                    ("sort_by", "timestamp".to_owned()),
                    ("limit", MAX_TRADES.to_string()),
                ];
                match &cursor {
                    Some(value) => query.push(("cursor", value.clone())),
                    None => query.push(("from", end_ms.to_string())),
                }
                let reply =
                    http::send(self.rest.http.get(&url).query(&query), MAX_RESPONSE_BYTES).await?;
                check_status(reply.status, envelope_code(&reply.body))?;
                let payload: TradesReply =
                    serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)?;
                let rows = payload.trades.unwrap_or_default();
                collected.extend(parse_rows(&rows, self.rest.clock.now_ms())?);
                // A page whose rows reach past `start_ms` proves the range.
                let mut reached_past = false;
                for row in &rows {
                    let ts = epoch_ms(row.get("timestamp")).ok_or(MarketError::Unavailable)?;
                    if ts < start_ms {
                        reached_past = true;
                        break;
                    }
                }
                if reached_past {
                    complete = true;
                    break;
                }
                cursor = payload.next_cursor.filter(|value| !value.is_empty());
                if rows.len() < MAX_TRADES || cursor.is_none() {
                    break;
                }
            }
            // Python's `sort_trades` keeps the venue order within one
            // millisecond; the per-page sort already ordered by trade ID.
            collected.sort_by_key(|(ts_ms, _, _)| *ts_ms);
            Ok(coverage_from_suffix(
                collected.into_iter().map(|(_, _, trade)| trade).collect(),
                start_ms,
                end_ms,
                complete,
            ))
        })
    }

    /// Subscribes to the `trade/<market_id>` channel of `instrument` on the
    /// read-only public stream, which replays the latest trades after
    /// subscribing and so proves continuity.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let symbol = symbol(instrument).map(str::to_owned);
        Box::pin(async move {
            let meta = self.rest.meta(&symbol?).await?;
            let market_id = meta.market_id;
            let subscribe = serde_json::json!({
                "type": "subscribe",
                "channel": format!("trade/{market_id}"),
            })
            .to_string();
            let frames = ws::open(ws::Channel {
                url: self.rest.endpoints.ws.clone(),
                subscribe: Some(subscribe),
                keepalive: Some(HEARTBEAT),
                idle: IDLE,
            })
            .await?;
            let clock = self.rest.clock.clone();
            let trades: TradeFrames =
                Box::pin(frames.map(move |frame| {
                    frame.map(|text| parse_frame(&text, market_id, clock.now_ms()))
                }));
            Ok(trades)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lighter::{Lighter, LighterEndpoints};
    use axum::{
        Json, Router,
        extract::{
            Query, WebSocketUpgrade,
            ws::{Message, WebSocket},
        },
        http::{StatusCode, header},
        response::Response,
        routing::get,
    };
    use joseph_market_core::Clock;
    use serde_json::json;
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    /// 2026-11-22, when Joseph captured the Lighter trades.
    const CAPTURE_MS: u64 = 1_795_348_800_000;

    /// Fixed test clock.
    struct FixedClock(AtomicU64);

    impl Clock for FixedClock {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Serves the order-book catalog and the scripted `trades` pages,
    /// recording each query.
    async fn serve_lighter(
        script: Arc<Mutex<Vec<Value>>>,
        queries: Arc<Mutex<Vec<HashMap<String, String>>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let catalog = include_bytes!("../fixtures/lighter/order_books.json").to_vec();
        let app = Router::new()
            .route(
                "/api/v1/orderBooks",
                get(move || {
                    let catalog = catalog.clone();
                    async move {
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            catalog,
                        )
                    }
                }),
            )
            .route(
                "/api/v1/trades",
                get(move |Query(query): Query<HashMap<String, String>>| {
                    let script = script.clone();
                    let queries = queries.clone();
                    async move {
                        queries.lock().unwrap().push(query);
                        let index = queries.lock().unwrap().len() - 1;
                        Json(script.lock().unwrap()[index].clone())
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        (origin, server)
    }

    /// Builds a Lighter adapter over `origin` at `now_ms`; the stream
    /// endpoint is a dead local address the REST tests never reach.
    fn adapter(origin: &str, now_ms: u64) -> Lighter {
        Lighter::new(
            LighterEndpoints {
                rest: origin.to_owned(),
                ws: "ws://127.0.0.1:9".to_owned(),
            },
            Arc::new(FixedClock(AtomicU64::new(now_ms))),
            Duration::from_secs(5),
        )
        .unwrap()
    }

    /// Returns the BTC perpetual of the captures (market ID 1).
    fn btc() -> Instrument {
        "lighter:perp:BTC".parse().unwrap()
    }

    /// Reads the capture's stream frames.
    fn stream_frames() -> Vec<String> {
        let capture: Value =
            serde_json::from_str(include_str!("../fixtures/lighter/ws_trade.json")).unwrap();
        capture["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame.as_str().unwrap().to_owned())
            .collect()
    }

    /// Builds one REST trade row; `type` defaults to a counted trade.
    fn trade_row(trade_id: u64, ts_ms: u64) -> Value {
        json!({
            "trade_id": trade_id,
            "timestamp": ts_ms,
            "price": "60000",
            "size": "1",
            "usd_amount": "60",
            "is_maker_ask": true,
        })
    }

    /// Replays the captured channel: `connected` carries no trades, the
    /// subscribe replay ignores its `liquidation_trades` list, the taker
    /// side follows `is_maker_ask` and `usd_amount` is the quote amount.
    #[test]
    fn parses_stream_frames() {
        let frames = stream_frames();
        assert!(matches!(
            parse_frame(&frames[0], 1, 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        let replay: Vec<Trade> = match parse_frame(&frames[1], 1, 1) {
            TradeFrame::Trades(trades) => trades,
            _ => panic!("replay"),
        };
        // The separate liquidation list is ignored; only `trades` counts.
        assert_eq!(replay.len(), 8);
        let mut trades = replay;
        for frame in &frames[2..] {
            let TradeFrame::Trades(parsed) = parse_frame(frame, 1, 1) else {
                panic!("trade frame");
            };
            trades.extend(parsed);
        }
        assert_eq!(trades.len(), 19);
        assert!(trades.iter().all(|trade| trade.received_at_ms == 1));
        assert!(trades.iter().all(|trade| !trade.aggregated));
        let times: Vec<u64> = trades.iter().map(|trade| trade.ts_ms).collect();
        assert!(times.windows(2).all(|pair| pair[0] <= pair[1]));
        let raw: Value = serde_json::from_str(&frames[2]).unwrap();
        let row = &raw["trades"][0];
        let expected = row["trade_id"].to_string();
        let matched = trades
            .iter()
            .find(|trade| trade.trade_id == expected)
            .unwrap();
        assert_eq!(
            matched.side,
            if python_truthy(&row["is_maker_ask"]) {
                AggressorSide::Buy
            } else {
                AggressorSide::Sell
            }
        );
        assert_eq!(
            matched.quote_quantity,
            Decimal::from_str_exact(row["usd_amount"].as_str().unwrap()).ok()
        );
        assert!(matches!(
            parse_frame(&frames[1].replace("trade:1", "trade:2"), 1, 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
    }

    /// Drops uncounted entry types and flags malformed frames.
    #[test]
    fn skips_uncounted_and_rejects_frames() {
        let frame = |trades: Value| {
            serde_json::to_string(&json!({
                "type": "update/trade", "channel": "trade:1", "trades": trades,
            }))
            .unwrap()
        };
        let mut row = trade_row(7, 100);
        row["type"] = json!("deleverage");
        assert!(matches!(
            parse_frame(&frame(json!([row])), 1, 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        row["type"] = json!("liquidation");
        assert!(matches!(
            parse_frame(&frame(json!([row])), 1, 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        // An error frame raises in Python and loses its trades here.
        assert!(matches!(
            parse_frame(r#"{"error":{"code":30005,"message":"bad"}}"#, 1, 0),
            TradeFrame::Malformed
        ));
        for malformed in [
            "{".to_owned(),
            frame(json!("not an array")),
            frame(json!([{"trade_id": 1}])),
            frame(json!([{"trade_id": "x", "timestamp": 1, "price": "1", "size": "1"}])),
            frame(json!([{"trade_id": 1, "timestamp": 1, "price": "1", "size": "1"}])),
        ] {
            assert!(
                matches!(parse_frame(&malformed, 1, 0), TradeFrame::Malformed),
                "{malformed}"
            );
        }
        // A missing, null or empty trades payload carries no trades.
        for empty in [
            r#"{"type":"update/trade","channel":"trade:1"}"#.to_owned(),
            r#"{"type":"update/trade","channel":"trade:1","trades":null}"#.to_owned(),
            r#"{"type":"update/trade","channel":"trade:1","trades":{}}"#.to_owned(),
            r#"{"type":"connected"}"#.to_owned(),
        ] {
            assert!(matches!(
                parse_frame(&empty, 1, 0),
                TradeFrame::Trades(trades) if trades.is_empty()
            ));
        }
    }

    /// The taker side follows Python's truthiness of `is_maker_ask`, not
    /// only a JSON boolean: any nonzero value is a buy.
    #[test]
    fn side_follows_python_truthiness() {
        let side = |value: Value| {
            let mut row = trade_row(1, 100);
            row["is_maker_ask"] = value.clone();
            parse_row(&row, 0)
                .expect("a parseable row")
                .expect("a counted trade")
                .side
        };
        for buy in [
            json!(true),
            json!(1),
            json!(-1),
            json!("1"),
            // Python treats any nonempty text as true, `"false"` included.
            json!("false"),
            json!([1]),
            json!({"maker": true}),
        ] {
            assert_eq!(side(buy.clone()), AggressorSide::Buy, "{buy}");
        }
        for sell in [
            json!(false),
            json!(0),
            json!(0.0),
            json!(""),
            json!(Value::Null),
            json!([]),
            json!({}),
        ] {
            assert_eq!(side(sell.clone()), AggressorSide::Sell, "{sell}");
        }
        // A missing key raises in Python and loses the batch's trades.
        let mut row = trade_row(1, 100);
        row.as_object_mut().unwrap().remove("is_maker_ask");
        assert!(parse_row(&row, 0).is_err());
    }

    /// Answers a subscription with the capture's trade frames, proving
    /// the trade stream runs on the endpoint it is given.
    async fn trade_socket(mut socket: WebSocket) {
        while let Some(Ok(Message::Text(raw))) = socket.recv().await {
            let Ok(request) = serde_json::from_str::<Value>(raw.as_str()) else {
                continue;
            };
            if request["type"] != json!("subscribe") || request["channel"] != json!("trade/1") {
                continue;
            }
            for frame in stream_frames() {
                socket.send(Message::Text(frame.into())).await.unwrap();
            }
        }
    }

    /// Upgrades a connection to the trade socket.
    async fn upgrade(ws: WebSocketUpgrade) -> Response {
        ws.on_upgrade(trade_socket)
    }

    /// The trade stream connects to the injected ws endpoint: a local
    /// socket answering the subscription replays the capture's trades.
    #[tokio::test]
    async fn streams_on_the_injected_endpoint() {
        let catalog = include_bytes!("../fixtures/lighter/order_books.json").to_vec();
        let app = Router::new()
            .route(
                "/api/v1/orderBooks",
                get(move || {
                    let catalog = catalog.clone();
                    async move {
                        (
                            StatusCode::OK,
                            [(header::CONTENT_TYPE, "application/json")],
                            catalog,
                        )
                    }
                }),
            )
            .route("/stream", get(upgrade));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let lighter = Lighter::new(
            LighterEndpoints {
                rest: format!("http://{addr}"),
                ws: format!("ws://{addr}/stream"),
            },
            Arc::new(FixedClock(AtomicU64::new(CAPTURE_MS))),
            Duration::from_secs(5),
        )
        .unwrap();
        let mut frames = lighter.connect_trades(&btc()).await.unwrap();
        let mut trades = Vec::new();
        // The capture's eight frames carry 19 trades between them.
        for _ in 0..8 {
            let frame = tokio::time::timeout(Duration::from_secs(10), frames.next())
                .await
                .expect("a frame within the idle budget")
                .expect("a frame")
                .expect("a parsed frame");
            if let TradeFrame::Trades(rows) = frame {
                trades.extend(rows);
            }
        }
        assert_eq!(trades.len(), 19);
        server.abort();
    }

    /// Folds the captured page into the contract-valid range of the Python
    /// test: the page reaches past the start, so the whole range is
    /// covered and the rows outside it are clipped.
    #[tokio::test]
    async fn folds_the_captured_page() {
        let body: Value =
            serde_json::from_str(include_str!("../fixtures/lighter/trades_range.json")).unwrap();
        let queries = Arc::default();
        let (origin, server) =
            serve_lighter(Arc::new(Mutex::new(vec![body])), Arc::clone(&queries)).await;
        let lighter = adapter(&origin, CAPTURE_MS);
        let coverage = lighter
            .trade_history(&btc(), 1_795_348_767_000, 1_795_348_769_900, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(coverage.from_ms, 1_795_348_767_000);
        assert_eq!(coverage.to_ms, 1_795_348_769_900);
        assert_eq!(
            coverage
                .trades
                .iter()
                .map(|trade| trade.trade_id.as_str())
                .collect::<Vec<_>>(),
            [
                "42165187766",
                "42165187767",
                "42165188087",
                "42165188715",
                "42165188931",
                "42165189053",
                "42165189259",
                "42165189376"
            ]
        );
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["market_id"], "1");
            assert_eq!(seen[0]["sort_by"], "timestamp");
            assert_eq!(seen[0]["limit"], "100");
            // `from` is the exclusive end of the range.
            assert_eq!(seen[0]["from"], "1795348769900");
        }
        server.abort();
    }

    /// Follows `next_cursor` while pages are full and stops incomplete on
    /// a short one, dropping the millisecond paging cut through.
    #[tokio::test]
    async fn pages_with_cursor() {
        let base = 1_795_348_800_000u64;
        let first: Vec<Value> = (0..100)
            .map(|i| trade_row(3_000_000 + i, base - 1_000 - i * 10))
            .collect();
        let second: Vec<Value> = (0..5)
            .map(|i| trade_row(2_000_000 + i, base - 2_000 - i * 10))
            .collect();
        let queries = Arc::default();
        let (origin, server) = serve_lighter(
            Arc::new(Mutex::new(vec![
                json!({"code": 200, "next_cursor": "page-2", "trades": first}),
                json!({"code": 200, "trades": second}),
            ])),
            Arc::clone(&queries),
        )
        .await;
        let lighter = adapter(&origin, CAPTURE_MS);
        let coverage = lighter
            .trade_history(&btc(), base - 100_000, base, MAX_PAGES)
            .await
            .unwrap();
        // 105 trades collected, the oldest millisecond cut through.
        assert_eq!(coverage.from_ms, base - 2_039);
        assert_eq!(coverage.to_ms, base);
        assert_eq!(coverage.trades.len(), 104);
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0]["from"], base.to_string());
            assert_eq!(seen[1]["cursor"], "page-2");
            assert!(!seen[1].contains_key("from"));
        }
        server.abort();
    }

    /// Stops after a full page without a cursor, incomplete.
    #[tokio::test]
    async fn stops_without_a_cursor() {
        let base = 1_795_348_800_000u64;
        let page: Vec<Value> = (0..100)
            .map(|i| trade_row(4_000_000 + i, base - i * 10))
            .collect();
        let queries = Arc::default();
        let (origin, server) = serve_lighter(
            Arc::new(Mutex::new(vec![json!({"code": 200, "trades": page})])),
            Arc::clone(&queries),
        )
        .await;
        let lighter = adapter(&origin, CAPTURE_MS);
        let coverage = lighter
            .trade_history(&btc(), base - 100_000, base + 1_000, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(queries.lock().unwrap().len(), 1);
        assert_eq!(coverage.from_ms, base - 989);
        assert_eq!(coverage.to_ms, base + 1_000);
        assert_eq!(coverage.trades.len(), 99);
        server.abort();
    }

    /// Reports the Python trade spec: a REST history of five pages that
    /// replays recent trades on subscribe and the venue's taker side.
    #[test]
    fn reports_trade_support() {
        let lighter = adapter("http://127.0.0.1:9", CAPTURE_MS);
        let support = lighter.trade_support(&btc()).expect("perp support");
        assert_eq!(support.venue, Venue::Lighter);
        assert!(support.history);
        assert_eq!(support.max_pages, MAX_PAGES);
        assert!(support.replays_recent);
        assert!(support.buy_volume_method.is_none());
        for rejected in [
            "lighter:spot:BTC",
            "hyperliquid:perp:BTC",
            "lighter:perp:BTC/USDC",
        ] {
            assert!(lighter.trade_support(&rejected.parse().unwrap()).is_none());
        }
    }

    /// The market engine wraps the adapter in `SecondsBars`, which needs
    /// both ports; the wrapped capabilities gain the trade-built seconds
    /// timeframes, as Python reports.
    #[test]
    fn wraps_in_seconds_bars() {
        use joseph_contracts::Timeframe;
        use joseph_market_core::{MarketDataPort, seconds::SecondsBars};
        let lighter = adapter("http://127.0.0.1:9", CAPTURE_MS);
        let bars = SecondsBars::new(Arc::new(lighter), Arc::new(FixedClock(AtomicU64::new(0))));
        let caps = bars.capabilities(&btc()).unwrap();
        for seconds in [
            Timeframe::Second,
            Timeframe::FiveSeconds,
            Timeframe::FifteenSeconds,
            Timeframe::ThirtySeconds,
        ] {
            assert!(caps.timeframes.contains(&seconds));
        }
    }
}
