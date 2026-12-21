// SPDX-License-Identifier: MIT
//! Bitget USDT-margined perpetual public trades for seconds bars: the
//! `trade` channel and the `fills-history` REST, as the Python service
//! reads them.
//!
//! The `trade` channel pushes taker trades newest first with lowercase
//! `side` (122/122 printed through the matching side of the best bid and
//! offer) and no snapshot on subscribe, so a reconnect starts a new
//! coverage segment. `fills-history` returns trades newest first
//! (`Buy`/`Sell`), both bounds inclusive, at most 1,000 per page with
//! `idLessThan` paging, windows of at most 7 days within the last 90
//! days; `size` is in base coin. A request whose `startTime` and
//! `endTime` fall in the same second returns no rows at all (verified
//! 2026-11-23), so short windows are widened before clipping. `endTime`
//! is rounded down to a second by the venue; it must round up the
//! exclusive range end to avoid losing that second's trades (verified
//! 2026-11-26). Spot symbols have no seconds bars, as in Python.
//! [Bitget API](https://www.bitget.com/api-doc/common/intro)

use crate::{
    bitget::{Bitget, OK, THROTTLE_CODES, UNKNOWN_PARAMETER, code_text, market},
    http::{self, MAX_RESPONSE_BYTES},
    normalize::exact_decimal,
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, Venue};
use joseph_market_core::{
    MarketError,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade, TradeCoverage, coverage_from_suffix},
};
use serde::Deserialize;
use serde_json::Value;
use std::time::Duration;

/// Rows of one `fills-history` request (the endpoint's maximum).
const MAX_FILLS: usize = 1_000;
/// One day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// Longest `fills-history` window: 7 days.
const FILLS_WINDOW_MS: u64 = 7 * DAY_MS;
/// `fills-history` reach (90 days), a minute short to stay inside it.
const FILLS_HISTORY_MS: u64 = 90 * DAY_MS - 60_000;
/// `fills-history` returns nothing when both bounds fall in one second,
/// so short windows are widened to two seconds and clipped back.
const MIN_FILLS_WINDOW_MS: u64 = 2_000;
/// REST requests per trade-history call, as Python's `TRADE_MAX_PAGES`.
const MAX_PAGES: u32 = 5;
/// Application heartbeat sent on the trade stream and its period; the
/// server expects a text `ping` at least every 30 seconds.
const HEARTBEAT: (&str, Duration) = ("ping", Duration::from_secs(5));
/// Longest silence tolerated on the trade stream.
const IDLE: Duration = Duration::from_secs(30);

/// Reads the epoch milliseconds of `value`, which Bitget sends as text
/// (and Python's `int` also accepts as a number).
fn epoch_ms(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

/// One `trade` channel row or `fills-history` fill:
/// `{tradeId, price, size, side, ts}`.
#[derive(Deserialize)]
struct Fill {
    /// Trade ID, unique and increasing (decimal text).
    #[serde(rename = "tradeId")]
    trade_id: String,
    /// Trade price.
    price: String,
    /// Quantity in base coin.
    size: String,
    /// Taker side: lowercase `buy`/`sell` on the stream, `Buy`/`Sell` on
    /// the REST history.
    side: String,
    /// Trade time in epoch milliseconds.
    ts: Value,
}

impl Fill {
    /// Converts the fill received at `now_ms` into a trade keyed by its
    /// numeric trade ID, or None when the record does not parse (Python's
    /// `parse_fill` raises and the frame's trades are lost).
    fn keyed_trade(&self, now_ms: u64) -> Option<(u64, u64, Trade)> {
        let id = self.trade_id.parse().ok()?;
        let ts_ms = epoch_ms(&self.ts)?;
        Some((
            ts_ms,
            id,
            Trade {
                trade_id: self.trade_id.clone(),
                ts_ms,
                received_at_ms: now_ms,
                price: exact_decimal(&self.price).ok()?,
                quantity: exact_decimal(&self.size).ok()?,
                quote_quantity: None,
                side: match self.side.to_ascii_lowercase().as_str() {
                    "buy" => AggressorSide::Buy,
                    "sell" => AggressorSide::Sell,
                    _ => AggressorSide::Unknown,
                },
                aggregated: false,
            },
        ))
    }
}

/// Orders fills ascending by time and numeric trade ID, as Python's
/// `sort_fills` does for the newest-first venue rows.
fn sort_fills(rows: Vec<(u64, u64, Trade)>) -> Vec<Trade> {
    let mut keyed = rows;
    keyed.sort_by_key(|(ts_ms, id, _)| (*ts_ms, *id));
    keyed.into_iter().map(|(_, _, trade)| trade).collect()
}

/// Parses one stream `frame` of `symbol` received at `now_ms`: its trades
/// ascending by time and trade ID (none for acknowledgements, pongs and
/// other symbols), or Malformed for a frame that does not parse.
pub(crate) fn parse_frame(frame: &str, symbol: &str, now_ms: u64) -> TradeFrame {
    if frame == "pong" {
        return TradeFrame::Trades(Vec::new());
    }
    let Ok(message) = serde_json::from_str::<Value>(frame) else {
        return TradeFrame::Malformed;
    };
    if !message.is_object() || message.get("data").is_none() {
        return TradeFrame::Trades(Vec::new());
    }
    let channel = message
        .get("arg")
        .and_then(|arg| arg.get("channel"))
        .and_then(Value::as_str);
    let inst_id = message
        .get("arg")
        .and_then(|arg| arg.get("instId"))
        .and_then(Value::as_str);
    if channel != Some("trade") || inst_id != Some(symbol) {
        return TradeFrame::Trades(Vec::new());
    }
    let rows: Vec<Fill> = match serde_json::from_value(message["data"].clone()) {
        Ok(rows) => rows,
        Err(_) => return TradeFrame::Malformed,
    };
    let mut keyed = Vec::with_capacity(rows.len());
    for row in rows {
        match row.keyed_trade(now_ms) {
            Some(trade) => keyed.push(trade),
            None => return TradeFrame::Malformed,
        }
    }
    TradeFrame::Trades(sort_fills(keyed))
}

/// `fills-history` response envelope.
#[derive(Deserialize)]
struct FillsReply {
    /// `00000` on success, otherwise a Bitget error code.
    code: Value,
    /// Fill rows on success, null when the venue has none.
    data: Option<Vec<Fill>>,
}

/// Parses a `fills-history` reply with HTTP `status` and `body` into its
/// newest-first rows. Throttle codes return RateLimited, an unknown symbol
/// (code 40034) returns InvalidRequest and other failures or malformed
/// bodies return Unavailable, as the candle replies do.
fn parse_fills(status: u16, body: &[u8]) -> Result<Vec<Fill>, MarketError> {
    let reply: FillsReply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let code = code_text(&reply.code);
    if THROTTLE_CODES.contains(&code.as_str()) {
        return Err(MarketError::RateLimited);
    }
    if code == UNKNOWN_PARAMETER {
        return Err(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ));
    }
    if code != OK || status != 200 {
        return Err(MarketError::Unavailable);
    }
    Ok(reply.data.unwrap_or_default())
}

impl TradePort for Bitget {
    /// Builds seconds bars of USDT-margined perpetuals from the `trade`
    /// channel with a `fills-history` REST history; spot symbols have none.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport> {
        let perpetual = market(instrument).ok().map(|resolved| !resolved.spot)?;
        perpetual.then_some(TradeSupport {
            venue: Venue::Bitget,
            history: true,
            max_pages: MAX_PAGES,
            replays_recent: false,
            buy_volume_method: None,
        })
    }

    /// Pages `fills-history` newest first from the range end backwards:
    /// one window of at most 7 days within the 90-day reach, complete
    /// only when a short page ends the paging within `max_pages`.
    fn trade_history(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        let symbol = instrument.venue_market_id().to_owned();
        let spot = market(instrument).map(|resolved| resolved.spot);
        Box::pin(async move {
            if spot? {
                return Err(MarketError::InvalidRequest(
                    "Bitget spot has no seconds bars",
                ));
            }
            let oldest = self.clock.now_ms().saturating_sub(FILLS_HISTORY_MS);
            if end_ms <= oldest {
                return Ok(TradeCoverage::empty(end_ms));
            }
            // The venue truncates endTime to seconds. Sending end_ms - 1
            // drops the entire final second; round up and clip the extra
            // rows in the coverage below.
            let request_end = end_ms.div_ceil(1_000).saturating_mul(1_000);
            let start = start_ms
                .max(oldest)
                .max(request_end.saturating_sub(FILLS_WINDOW_MS));
            // Bounds inside one second return nothing at all, so a window
            // shorter than two seconds is widened and clipped back.
            let first_start = start.min(request_end.saturating_sub(MIN_FILLS_WINDOW_MS));
            let url = format!(
                "{}/api/v2/mix/market/fills-history",
                self.endpoints.rest.trim_end_matches('/')
            );
            let mut collected = Vec::new();
            let mut complete = false;
            let mut id_less_than: Option<u64> = None;
            for _ in 0..max_pages {
                let mut query = vec![
                    ("symbol", symbol.clone()),
                    ("productType", "USDT-FUTURES".to_owned()),
                    ("startTime", first_start.to_string()),
                    ("endTime", request_end.to_string()),
                    ("limit", MAX_FILLS.to_string()),
                ];
                if let Some(id) = id_less_than {
                    query.push(("idLessThan", id.to_string()));
                }
                let reply =
                    http::send(self.http.get(&url).query(&query), MAX_RESPONSE_BYTES).await?;
                let rows = parse_fills(reply.status, &reply.body)?;
                let count = rows.len();
                let now = self.clock.now_ms();
                let mut min_id = u64::MAX;
                for row in rows {
                    let (ts_ms, id, trade) =
                        row.keyed_trade(now).ok_or(MarketError::Unavailable)?;
                    min_id = min_id.min(id);
                    collected.push((ts_ms, id, trade));
                }
                if count < MAX_FILLS {
                    complete = true;
                    break;
                }
                id_less_than = Some(min_id);
            }
            Ok(coverage_from_suffix(
                sort_fills(collected),
                start,
                end_ms,
                complete,
            ))
        })
    }

    /// Opens the `trade` channel of `symbol` with its heartbeat.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        let symbol = instrument.venue_market_id().to_owned();
        let spot = market(instrument).map(|resolved| resolved.spot);
        Box::pin(async move {
            if spot? {
                return Err(MarketError::InvalidRequest(
                    "Bitget spot has no seconds bars",
                ));
            }
            let subscribe = serde_json::json!({
                "op": "subscribe",
                "args": [{
                    "instType": "USDT-FUTURES",
                    "channel": "trade",
                    "instId": symbol,
                }],
            })
            .to_string();
            let frames = ws::open(ws::Channel {
                url: self.endpoints.ws.clone(),
                subscribe: Some(subscribe),
                keepalive: Some(HEARTBEAT),
                idle: IDLE,
            })
            .await?;
            let clock = self.clock.clone();
            let trades: TradeFrames =
                Box::pin(frames.map(move |frame| {
                    frame.map(|text| parse_frame(&text, &symbol, clock.now_ms()))
                }));
            Ok(trades)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bitget::{Bitget, BitgetEndpoints};
    use axum::{Json, Router, extract::Query, routing::get};
    use joseph_market_core::Clock;
    use serde_json::json;
    use std::{
        collections::HashMap,
        sync::{
            Arc, Mutex,
            atomic::{AtomicU64, Ordering},
        },
    };

    /// 2026-11-22, when Joseph captured the Bitget trades.
    const CAPTURE_MS: u64 = 1_795_349_267_856;

    /// Fixed test clock.
    struct FixedClock(AtomicU64);

    impl Clock for FixedClock {
        /// Returns the fixed scenario time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Serves `fills-history` from the scripted bodies, recording queries.
    async fn serve_fills(
        script: Arc<Mutex<Vec<Value>>>,
        queries: Arc<Mutex<Vec<HashMap<String, String>>>>,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let app = Router::new().route(
            "/api/v2/mix/market/fills-history",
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

    /// Builds a `fills-history` reply of `rows` rows.
    fn reply(rows: Vec<Value>) -> Value {
        json!({"code": "00000", "msg": "success", "data": rows})
    }

    /// Builds one synthetic fill newest-first ordering by `trade_id`.
    fn fill(trade_id: u64, ts_ms: u64, side: &str) -> Value {
        json!({
            "tradeId": trade_id.to_string(),
            "price": "60000",
            "size": "1",
            "side": side,
            "ts": ts_ms.to_string(),
        })
    }

    /// Builds a Bitget adapter over `origin` at `now_ms`.
    fn adapter(origin: &str, now_ms: u64) -> Bitget {
        Bitget::new(
            BitgetEndpoints {
                rest: origin.to_owned(),
                ws: "ws://127.0.0.1:9".to_owned(),
            },
            Arc::new(FixedClock(AtomicU64::new(now_ms))),
        )
        .unwrap()
    }

    /// Returns the perpetual instrument of the captures.
    fn btcusdt() -> Instrument {
        "bitget:perp:BTCUSDT".parse().unwrap()
    }

    /// Reads the capture's stream frames.
    fn stream_frames() -> Vec<String> {
        let capture: Value =
            serde_json::from_str(include_str!("../fixtures/bitget/ws_trade.json")).unwrap();
        capture["frames"]
            .as_array()
            .unwrap()
            .iter()
            .map(|frame| frame.as_str().unwrap().to_owned())
            .collect()
    }

    /// Replays the captured channel: the subscription ack and pongs carry
    /// no trades, the taker `side` maps to the aggressor and the
    /// newest-first data parses ascending by time and trade ID.
    #[test]
    fn parses_stream_frames() {
        let frames = stream_frames();
        assert!(matches!(
            parse_frame(&frames[0], "BTCUSDT", 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame("pong", "BTCUSDT", 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame(&frames[1].replace("BTCUSDT", "ETHUSDT"), "BTCUSDT", 9),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        let mut trades = Vec::new();
        for frame in &frames[1..] {
            let TradeFrame::Trades(parsed) = parse_frame(frame, "BTCUSDT", 1) else {
                panic!("trade frame");
            };
            trades.extend(parsed);
        }
        assert_eq!(trades.len(), 7);
        assert!(trades.iter().all(|trade| trade.received_at_ms == 1));
        assert!(trades.iter().all(|trade| !trade.aggregated));
        let ids: Vec<&str> = trades.iter().map(|trade| trade.trade_id.as_str()).collect();
        let unique = {
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            sorted.dedup();
            sorted.len()
        };
        assert_eq!(unique, ids.len());
        let raw: Value = serde_json::from_str(&frames[1]).unwrap();
        let row = &raw["data"][0];
        let matched = trades
            .iter()
            .find(|trade| trade.trade_id == row["tradeId"].as_str().unwrap())
            .unwrap();
        assert_eq!(matched.price.to_string(), row["price"].as_str().unwrap());
        assert_eq!(matched.quantity.to_string(), row["size"].as_str().unwrap());
        assert_eq!(
            matched.side,
            if row["side"].as_str().unwrap() == "buy" {
                AggressorSide::Buy
            } else {
                AggressorSide::Sell
            }
        );
        let times: Vec<u64> = trades.iter().map(|trade| trade.ts_ms).collect();
        assert_eq!(times, {
            let mut sorted = times.clone();
            sorted.sort_unstable();
            sorted
        });
    }

    /// Sorts a newest-first data array ascending and flags broken rows.
    #[test]
    fn sorts_and_rejects_frames() {
        let frame = |data: Value| {
            serde_json::to_string(&json!({
                "action": "update",
                "arg": {"instType": "USDT-FUTURES", "channel": "trade", "instId": "BTCUSDT"},
                "data": data,
            }))
            .unwrap()
        };
        let two = frame(json!([
            {"ts": "100", "price": "1", "size": "2", "side": "sell", "tradeId": "9"},
            {"ts": "100", "price": "1", "size": "2", "side": "buy", "tradeId": "2"},
            {"ts": "90", "price": "1", "size": "2", "side": "hold", "tradeId": "5"},
        ]));
        let TradeFrame::Trades(trades) = parse_frame(&two, "BTCUSDT", 7) else {
            panic!("trades");
        };
        assert_eq!(
            trades
                .iter()
                .map(|t| t.trade_id.as_str())
                .collect::<Vec<_>>(),
            ["5", "2", "9"]
        );
        assert_eq!(trades[2].side, AggressorSide::Sell);
        assert_eq!(trades[1].side, AggressorSide::Buy);
        assert_eq!(trades[0].side, AggressorSide::Unknown);
        let mut malformed = vec![
            "{".to_owned(),
            frame(json!({"p": "1"})),
            frame(json!([{"ts": "100", "price": "x", "size": "2", "side": "buy", "tradeId": "1"}])),
            frame(json!([{"ts": "abc", "price": "1", "size": "2", "side": "buy", "tradeId": "1"}])),
            frame(
                json!([{"ts": "100", "price": "1", "size": "2", "side": "buy", "tradeId": "x1"}]),
            ),
            frame(json!([{"price": "1", "size": "2", "side": "buy", "tradeId": "1"}])),
        ];
        malformed.push(frame(json!("not an array")));
        for bad in &malformed {
            assert!(
                matches!(parse_frame(bad, "BTCUSDT", 0), TradeFrame::Malformed),
                "{bad}"
            );
        }
        // A frame without data (an ack), an empty data list and a
        // non-object message carry no trades.
        assert!(matches!(
            parse_frame(r#"{"event":"subscribe","arg":{}}"#, "BTCUSDT", 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame(&frame(json!([])), "BTCUSDT", 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
        assert!(matches!(
            parse_frame("[]", "BTCUSDT", 0),
            TradeFrame::Trades(empty) if empty.is_empty()
        ));
    }

    /// Reads the captured fills: REST `Buy`/`Sell` sides and text times.
    #[test]
    fn parses_fills_history_replies() {
        let body = include_bytes!("../fixtures/bitget/fills_history.json");
        let rows = parse_fills(200, body).unwrap();
        assert_eq!(rows.len(), 4);
        let times: Vec<u64> = rows.iter().map(|row| epoch_ms(&row.ts).unwrap()).collect();
        assert!(times.windows(2).all(|pair| pair[0] > pair[1]));
        let keyed = rows[0].keyed_trade(5).unwrap();
        assert_eq!(keyed.2.trade_id, "1508367128312168448");
        assert_eq!(keyed.2.side, AggressorSide::Sell);
        assert_eq!(keyed.2.received_at_ms, 5);
        assert!(matches!(
            parse_fills(429, br#"{"code":"429","data":null}"#),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_fills(200, br#"{"code":30006,"data":null}"#),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_fills(400, br#"{"code":"40034","msg":"error","data":null}"#),
            Err(MarketError::InvalidRequest(_))
        ));
        for (status, body) in [
            (200, &br#"{"code":"40001","msg":"error","data":null}"#[..]),
            (500, br#"{"code":"00000","data":[]}"#),
            (200, b"<html>"),
        ] {
            assert!(matches!(
                parse_fills(status, body),
                Err(MarketError::Unavailable)
            ));
        }
        // A null or missing data list is an empty page, as Python's
        // `payload.get("data") or []` reads it.
        assert!(
            parse_fills(200, br#"{"code":"00000","data":null}"#)
                .unwrap()
                .is_empty()
        );
        assert!(parse_fills(200, br#"{"code":"00000"}"#).unwrap().is_empty());
    }

    /// Folds the captured page into the contract-valid range of the Python
    /// test, with the rounded-up end and the widened start.
    #[tokio::test]
    async fn folds_the_captured_page() {
        let body: Value =
            serde_json::from_str(include_str!("../fixtures/bitget/fills_history.json")).unwrap();
        let queries = Arc::default();
        let (origin, server) =
            serve_fills(Arc::new(Mutex::new(vec![body])), Arc::clone(&queries)).await;
        let bitget = adapter(&origin, CAPTURE_MS);
        let coverage = bitget
            .trade_history(&btcusdt(), 1_795_348_666_000, 1_795_348_668_500, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(coverage.from_ms, 1_795_348_666_000);
        assert_eq!(coverage.to_ms, 1_795_348_668_500);
        assert_eq!(
            coverage
                .trades
                .iter()
                .map(|trade| trade.trade_id.as_str())
                .collect::<Vec<_>>(),
            [
                "1508367119948726272",
                "1508367122180096000",
                "1508367126714138624",
                "1508367128312168448"
            ]
        );
        assert_eq!(
            coverage
                .trades
                .iter()
                .map(|trade| trade.side)
                .collect::<Vec<_>>(),
            [
                AggressorSide::Sell,
                AggressorSide::Buy,
                AggressorSide::Buy,
                AggressorSide::Sell
            ]
        );
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["symbol"], "BTCUSDT");
            assert_eq!(seen[0]["productType"], "USDT-FUTURES");
            // endTime rounds the exclusive end up to the second; the start
            // stays inside the two-second minimum window.
            assert_eq!(seen[0]["startTime"], "1795348666000");
            assert_eq!(seen[0]["endTime"], "1795348669000");
            assert_eq!(seen[0]["limit"], "1000");
            assert!(!seen[0].contains_key("idLessThan"));
        }
        server.abort();
    }

    /// Pages with `idLessThan` below the smallest ID of each full page and
    /// completes on a short one, keeping the whole collected suffix.
    #[tokio::test]
    async fn pages_with_id_less_than() {
        let base = 1_795_347_990_000u64;
        // IDs increase with time, so the sorted suffix is also ID-ascending.
        let first: Vec<Value> = (0..1_000)
            .map(|i| fill(1_000_000 + i, base + i * 10, "buy"))
            .collect();
        let second: Vec<Value> = (0..3)
            .map(|i| fill(999_999 - i, base - 1_000 - i * 10, "sell"))
            .collect();
        let queries = Arc::default();
        let (origin, server) = serve_fills(
            Arc::new(Mutex::new(vec![reply(first), reply(second)])),
            Arc::clone(&queries),
        )
        .await;
        let bitget = adapter(&origin, 1_795_349_000_000);
        let coverage = bitget
            .trade_history(&btcusdt(), base - 100_000, base + 20_000, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(coverage.from_ms, base - 100_000);
        assert_eq!(coverage.to_ms, base + 20_000);
        assert_eq!(coverage.trades.len(), 1_003);
        let ids: Vec<u64> = coverage
            .trades
            .iter()
            .map(|trade| trade.trade_id.parse().unwrap())
            .collect();
        assert_eq!(ids, {
            let mut sorted = ids.clone();
            sorted.sort_unstable();
            sorted
        });
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert!(!seen[0].contains_key("idLessThan"));
            // The second page starts below the smallest ID of the first.
            assert_eq!(seen[1]["idLessThan"], "1000000");
            assert_eq!(seen[1]["startTime"], seen[0]["startTime"]);
            assert_eq!(seen[1]["endTime"], seen[0]["endTime"]);
        }
        server.abort();
    }

    /// Widens a sub-two-second window, clips the start to the 7-day
    /// window and answers nothing beyond the 90-day reach.
    #[tokio::test]
    async fn bounds_the_window_and_the_reach() {
        let empty = reply(Vec::new());
        let queries = Arc::default();
        let (origin, server) = serve_fills(
            Arc::new(Mutex::new(vec![empty.clone(), empty.clone(), empty])),
            Arc::clone(&queries),
        )
        .await;
        let now = 1_795_349_000_000u64;
        let bitget = adapter(&origin, now);
        // A 500 ms window is widened to two seconds below its start.
        let coverage = bitget
            .trade_history(&btcusdt(), 1_795_348_000_000, 1_795_348_000_500, MAX_PAGES)
            .await
            .unwrap();
        assert!(coverage.trades.is_empty());
        assert_eq!(coverage.from_ms, 1_795_348_000_000);
        assert_eq!(coverage.to_ms, 1_795_348_000_500);
        // A ten-day-old range starts at the seven-day window bound.
        let window_end = 1_795_348_001_000u64;
        bitget
            .trade_history(&btcusdt(), window_end - 10 * DAY_MS, window_end, MAX_PAGES)
            .await
            .unwrap();
        // A range ending beyond the reach proves nothing without a request.
        let oldest = now - FILLS_HISTORY_MS;
        let coverage = bitget
            .trade_history(&btcusdt(), oldest - 5_000, oldest, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(coverage, TradeCoverage::empty(oldest));
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 2);
            assert_eq!(seen[0]["startTime"], "1795347999000");
            assert_eq!(seen[0]["endTime"], "1795348001000");
            assert_eq!(
                seen[1]["startTime"],
                (window_end - FILLS_WINDOW_MS).to_string()
            );
        }
        server.abort();
        // Spot symbols have no seconds bars at all.
        let spot: Instrument = "bitget:spot:ETHBTC".parse().unwrap();
        assert!(bitget.trade_support(&spot).is_none());
        assert!(matches!(
            bitget.trade_history(&spot, 0, 1_000, MAX_PAGES).await,
            Err(MarketError::InvalidRequest(_))
        ));
        for rejected in ["bitget:perp:btcusdt", "bybit:perp:BTCUSDT"] {
            assert!(bitget.trade_support(&rejected.parse().unwrap()).is_none());
        }
    }

    /// Clips the rows the widened window collected back to the requested
    /// range: the venue truncates `endTime` to seconds, so the request
    /// rounds the exclusive end up, and trades at or past it — or before
    /// the start — never enter the coverage, as Python's fills-history
    /// reader does.
    #[tokio::test]
    async fn clips_rows_widened_past_the_end() {
        let base = 1_795_348_000_000u64;
        let rows = vec![
            fill(1, base - 500, "buy"),
            fill(2, base + 100, "sell"),
            fill(3, base + 1_500, "buy"),
            fill(4, base + 1_900, "sell"),
        ];
        let queries = Arc::default();
        let (origin, server) = serve_fills(
            Arc::new(Mutex::new(vec![reply(rows)])),
            Arc::clone(&queries),
        )
        .await;
        let bitget = adapter(&origin, base + 10_000);
        // An exclusive end inside a second: the request rounds it up to
        // the second bound, and the rows past the end clip away.
        let coverage = bitget
            .trade_history(&btcusdt(), base, base + 1_500, MAX_PAGES)
            .await
            .unwrap();
        assert_eq!(coverage.from_ms, base);
        assert_eq!(coverage.to_ms, base + 1_500);
        assert_eq!(
            coverage
                .trades
                .iter()
                .map(|trade| trade.trade_id.as_str())
                .collect::<Vec<_>>(),
            ["2"]
        );
        {
            let seen = queries.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(seen[0]["startTime"], base.to_string());
            assert_eq!(seen[0]["endTime"], (base + 2_000).to_string());
        }
        server.abort();
    }

    /// Reports the Python trade spec: a REST history of five pages, no
    /// subscribe replay and the venue's taker side.
    #[test]
    fn reports_trade_support() {
        let bitget = adapter("http://127.0.0.1:9", CAPTURE_MS);
        let support = bitget.trade_support(&btcusdt()).expect("perp support");
        assert_eq!(support.venue, Venue::Bitget);
        assert!(support.history);
        assert_eq!(support.max_pages, MAX_PAGES);
        assert!(!support.replays_recent);
        assert!(support.buy_volume_method.is_none());
    }

    /// The market engine wraps the adapter in `SecondsBars`, which needs
    /// both ports; the wrapped capabilities then gain the trade-built
    /// seconds timeframes for the perpetuals only, as Python reports.
    #[test]
    fn wraps_in_seconds_bars() {
        use joseph_contracts::Timeframe;
        use joseph_market_core::{MarketDataPort, seconds::SecondsBars};
        let bitget = adapter("http://127.0.0.1:9", CAPTURE_MS);
        let bars = SecondsBars::new(Arc::new(bitget), Arc::new(FixedClock(AtomicU64::new(0))));
        let perp = bars.capabilities(&btcusdt()).unwrap();
        for seconds in [
            Timeframe::Second,
            Timeframe::FiveSeconds,
            Timeframe::FifteenSeconds,
            Timeframe::ThirtySeconds,
        ] {
            assert!(perp.timeframes.contains(&seconds));
        }
        let spot: Instrument = "bitget:spot:ETHBTC".parse().unwrap();
        let spot_caps = bars.capabilities(&spot).unwrap();
        assert!(!spot_caps.timeframes.contains(&Timeframe::Second));
    }
}
