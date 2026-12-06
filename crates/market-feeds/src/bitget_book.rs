// SPDX-License-Identifier: MIT
//! Bitget spot and USDT perpetual L2 order books.
//!
//! The live book subscribes to the public v2 `books` channel (every level):
//! the first push is a snapshot with `pseq` 0, and each update's `pseq` must
//! equal the previous push's `seq`. Bitget removed the `checksum` field from
//! its depth channels in 2026, so the book relies on `seq`/`pseq`; a stray
//! checksum is ignored. One-shot books use `GET /api/v2/spot/market/orderbook`
//! (at most 150 levels) and `GET /api/v2/mix/market/orderbook` (at most 100).
//! [Bitget spot depth channel](https://www.bitget.com/api-doc/spot/websocket/public/Depth-Channel)
//! · [Bitget futures depth channel](https://www.bitget.com/api-doc/contract/websocket/public/Order-Book-Channel)
//! · [Bitget spot order book](https://www.bitget.com/api-doc/spot/market/Get-Orderbook)
//! · [Bitget futures order book](https://www.bitget.com/api-doc/contract/market/Get-Merge-Depth)

use crate::{
    depth::{Decode, level, live, rest_book, text_decimal},
    http::{self, MAX_RESPONSE_BYTES},
    normalize::{integer, number_decimal},
    ws,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, MarketType, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, Level, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// Levels per side kept from the full-depth `books` channel.
const LIVE_DEPTH: usize = 1_000;
/// Most spot levels one REST request returns.
const SPOT_SNAPSHOT_DEPTH: usize = 150;
/// Most futures levels one REST request returns.
const PERP_SNAPSHOT_DEPTH: usize = 100;
/// `limit` values the futures order-book endpoint accepts.
const PERP_LIMITS: [usize; 5] = [1, 5, 15, 50, 100];
/// Application heartbeat; Bitget closes a connection without pings for 2 min.
const PING: &str = "ping";
/// Period between heartbeats.
const PING_EVERY: Duration = Duration::from_secs(25);
/// Longest silence tolerated; heartbeat replies keep a quiet book alive.
const IDLE: Duration = Duration::from_secs(60);
/// Bitget error codes of an unknown symbol or channel argument.
const UNKNOWN_INSTRUMENT: [&str; 3] = ["40034", "40019", "30001"];
/// Bitget error code of a throttle.
const THROTTLED: &str = "429";
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Bitget, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Bitget, Transport::WebSocket);

/// Public Bitget REST origin and public v2 WebSocket URL.
#[derive(Clone)]
pub struct BitgetBookEndpoints {
    /// HTTP origin serving `/api/v2/{spot,mix}/market/orderbook`.
    pub rest: String,
    /// Public v2 WebSocket URL that carries the `books` channel.
    pub ws: String,
}

impl Default for BitgetBookEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.bitget.com".into(),
            ws: "wss://ws.bitget.com/v2/ws/public".into(),
        }
    }
}

/// Resolves `instrument` to whether it is spot and its native symbol, such
/// as `BTCUSDT`. Other venues, market types or symbols return InvalidRequest.
fn market(instrument: &Instrument) -> Result<(bool, &str), MarketError> {
    let invalid = MarketError::InvalidRequest("invalid Bitget market ID");
    if instrument.venue() != Venue::Bitget {
        return Err(invalid);
    }
    let spot = match instrument.market_type() {
        MarketType::Spot => true,
        MarketType::Perp => false,
        _ => return Err(invalid),
    };
    let symbol = instrument.venue_market_id();
    if symbol.is_empty()
        || symbol.len() > 32
        || !symbol
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
    {
        return Err(invalid);
    }
    Ok((spot, symbol))
}

/// Returns the WebSocket `instType` of a spot or futures book.
const fn inst_type(spot: bool) -> &'static str {
    if spot { "SPOT" } else { "USDT-FUTURES" }
}

/// Builds Bitget order books from the REST book and the `books` channel.
pub struct BitgetBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: BitgetBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl BitgetBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: BitgetBookEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
        })
    }

    /// Fetches a REST book of `instrument` with `depth` levels per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let (spot, symbol) = market(&instrument)?;
        let origin = self.endpoints.rest.trim_end_matches('/');
        let request = if spot {
            self.http
                .get(format!("{origin}/api/v2/spot/market/orderbook"))
                .query(&[
                    ("symbol", symbol.to_owned()),
                    ("type", "step0".to_owned()),
                    ("limit", depth.to_string()),
                ])
        } else {
            self.http
                .get(format!("{origin}/api/v2/mix/market/orderbook"))
                .query(&[
                    ("symbol", symbol.to_owned()),
                    ("productType", "USDT-FUTURES".to_owned()),
                    ("limit", perp_limit(depth).to_string()),
                ])
        };
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let snapshot = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `books` channel of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let (spot, symbol) = market(&instrument)?;
        let subscribe = serde_json::json!({
            "op": "subscribe",
            "args": [{"instType": inst_type(spot), "channel": "books", "instId": symbol}],
        });
        let channel = ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        };
        live(
            channel,
            Vec::new(),
            Decoder::new(spot, symbol),
            self.clock.clone(),
        )
        .await
    }
}

/// Returns the smallest futures `limit` the endpoint accepts for `depth`.
fn perp_limit(depth: usize) -> usize {
    PERP_LIMITS
        .into_iter()
        .find(|limit| *limit >= depth)
        .unwrap_or(PERP_SNAPSHOT_DEPTH)
}

impl BookPort for BitgetBook {
    /// Serves spot and USDT futures books whose increments name the previous `seq`.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        let (spot, _) = market(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Linked,
            live_depth: LIVE_DEPTH,
            snapshot_depth: if spot {
                SPOT_SNAPSHOT_DEPTH
            } else {
                PERP_SNAPSHOT_DEPTH
            },
            live_source: WS,
        })
    }

    /// Fetches the REST book of `instrument` with at most `depth` levels per side.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
        Box::pin(self.rest_book(instrument, depth))
    }

    /// Opens the live `books` channel of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Parses a decimal given as text or as a JSON number.
fn decimal(value: &Value) -> Result<rust_decimal::Decimal, MarketError> {
    match value {
        Value::String(text) => text_decimal(text),
        Value::Number(number) => number_decimal(number),
        _ => Err(MarketError::Unavailable),
    }
}

/// Parses `[price, size]` rows given as text or numbers.
fn levels(rows: &Value) -> Result<Vec<Level>, MarketError> {
    rows.as_array()
        .ok_or(MarketError::Unavailable)?
        .iter()
        .map(|row| match row.as_array().map(Vec::as_slice) {
            Some([price, size, ..]) => level(decimal(price)?, decimal(size)?),
            _ => Err(MarketError::Unavailable),
        })
        .collect()
}

/// Returns an error code given as text or a number.
fn code(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Number(number) => number.to_string(),
        _ => String::new(),
    }
}

/// Maps a Bitget error `code` to a market error.
fn failure(code: &str) -> MarketError {
    if UNKNOWN_INSTRUMENT.contains(&code) {
        MarketError::InvalidRequest("instrument is not listed by the venue")
    } else if code == THROTTLED {
        MarketError::RateLimited
    } else {
        MarketError::Unavailable
    }
}

/// Parses a REST book with HTTP `status` and `body` received at `now_ms`.
/// An unknown symbol returns InvalidRequest, a throttle RateLimited and other
/// failures Unavailable. REST books carry no sequence ID; a missing `ts`
/// falls back to the receipt time.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    let code = code(&reply["code"]);
    if code != "00000" {
        return Err(failure(&code));
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    let data = &reply["data"];
    let venue_ts_ms = match &data["ts"] {
        Value::Null => now_ms,
        Value::String(ts) => integer(ts)?,
        Value::Number(ts) => ts.as_u64().ok_or(MarketError::Unavailable)?,
        _ => return Err(MarketError::Unavailable),
    };
    Ok(BookSnapshot {
        bids: levels(&data["bids"])?,
        asks: levels(&data["asks"])?,
        sequence: None,
        venue_ts_ms,
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// Decodes the `books` pushes of one instrument.
pub(crate) struct Decoder {
    /// WebSocket `instType` of the book.
    inst_type: &'static str,
    /// Native symbol.
    symbol: String,
}

impl Decoder {
    /// Creates a decoder of the spot (`spot`) or futures pushes of `symbol`.
    pub(crate) fn new(spot: bool, symbol: &str) -> Self {
        Self {
            inst_type: inst_type(spot),
            symbol: symbol.to_owned(),
        }
    }
}

impl Decode for Decoder {
    /// Converts a `books` push to a snapshot or an increment. `pong`,
    /// subscription replies and other channels yield nothing; an error event
    /// or a malformed push is an error.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        if raw == "pong" {
            return Ok(Vec::new());
        }
        let frame: Value = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        if frame["event"] == "error" {
            return Err(failure(&code(&frame["code"])));
        }
        let arg = &frame["arg"];
        if frame.get("event").is_some()
            || arg["channel"] != "books"
            || arg["instType"] != self.inst_type
            || arg["instId"] != self.symbol.as_str()
        {
            return Ok(Vec::new());
        }
        let action = frame["action"].as_str().unwrap_or_default();
        let rows = frame["data"].as_array().ok_or(MarketError::Unavailable)?;
        rows.iter()
            .map(|book| {
                let bids = levels(&book["bids"])?;
                let asks = levels(&book["asks"])?;
                let seq = book["seq"].as_u64().ok_or(MarketError::Unavailable)?;
                let venue_ts_ms = integer(book["ts"].as_str().ok_or(MarketError::Unavailable)?)?;
                match action {
                    "snapshot" => Ok(BookUpdate::Snapshot(BookSnapshot {
                        bids,
                        asks,
                        sequence: Some(seq),
                        venue_ts_ms,
                        received_at_ms: now_ms,
                        checksum: None,
                    })),
                    "update" => Ok(BookUpdate::Delta(BookDelta {
                        first: seq,
                        last: seq,
                        prev: book["pseq"].as_u64(),
                        bids,
                        asks,
                        venue_ts_ms,
                        received_at_ms: now_ms,
                        checksum: None,
                    })),
                    _ => Err(MarketError::Unavailable),
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depth::fixtures;

    /// Replays the shared Bitget fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("bitget") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let (spot, symbol) = market(&instrument).unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(spot, symbol),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms),
                SequenceRule::Linked,
                LIVE_DEPTH,
            );
        }
    }

    /// Maps REST and WebSocket failures and validates IDs.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_snapshot(400, br#"{"code":"40034","msg":"x","data":null}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"code":"429","msg":"x","data":null}"#, 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"code":"50001","msg":"x"}"#, 0),
            Err(MarketError::Unavailable)
        ));
        let mut decoder = Decoder::new(true, "BTCUSDT");
        assert!(matches!(
            decoder.frame(r#"{"event":"error","code":30001,"msg":"x"}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(decoder.frame("pong", 0).unwrap().is_empty());
        for bad in ["okx:spot:BTCUSDT", "bitget:spot:BTC_USDT"] {
            assert!(market(&bad.parse().unwrap()).is_err(), "{bad}");
        }
        assert_eq!((perp_limit(30), perp_limit(500)), (50, 100));
    }
}
