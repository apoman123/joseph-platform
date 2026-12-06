// SPDX-License-Identifier: MIT
//! Kraken spot L2 order books.
//!
//! The live book subscribes to the WebSocket v2 `book` channel at depth 100:
//! a snapshot, then updates in arrival order (they carry no sequence). Each
//! message has a `checksum`, the CRC-32 of the best 10 asks and bids written
//! as the venue sent them (prices and quantities are JSON numbers whose text
//! keeps trailing zeros); the book is truncated to the subscribed depth
//! after each update, because Kraken sends no removal for levels that leave
//! it. The Joseph ID is the REST alternate name (`kraken:spot:XBTUSD`),
//! resolved once to its v2 symbol (`BTC/USD`) through `AssetPairs`. One-shot
//! books use `GET /0/public/Depth` with at most 500 levels.
//! [Kraken book channel](https://docs.kraken.com/api/docs/websocket-v2/book)
//! · [Book checksum](https://docs.kraken.com/api/docs/guides/spot-ws-book-v2)
//! · [Kraken order book](https://docs.kraken.com/api/docs/rest-api/get-order-book)

use crate::{
    depth::{Decode, level, live, rest_book, rfc3339_floor_ms, text_decimal, text_levels},
    http::{self, MAX_RESPONSE_BYTES},
    kraken::{error, pair, parse_pair},
    ws,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, Checksum, Level, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use serde::Deserialize;
use serde_json::{Number, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Levels per side of the subscribed `book` channel.
const LIVE_DEPTH: usize = 100;
/// Most levels per side one REST request returns.
const SNAPSHOT_DEPTH: usize = 500;
/// Longest silence tolerated; Kraken sends a heartbeat every second.
const IDLE: Duration = Duration::from_secs(30);
/// Largest `AssetPairs` reply accepted for one pair.
const MAX_PAIR_BYTES: usize = 64 * 1024;
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Kraken, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Kraken, Transport::WebSocket);

/// Public Kraken REST origin and WebSocket v2 URL.
#[derive(Clone)]
pub struct KrakenBookEndpoints {
    /// HTTP origin serving `/0/public/Depth` and `/0/public/AssetPairs`.
    pub rest: String,
    /// WebSocket v2 public URL.
    pub ws: String,
}

impl Default for KrakenBookEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.kraken.com".into(),
            ws: "wss://ws.kraken.com/v2".into(),
        }
    }
}

/// Builds Kraken order books from the REST depth and the v2 `book` channel.
pub struct KrakenBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: KrakenBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// v2 symbols already resolved, keyed by REST alternate name.
    symbols: Mutex<HashMap<String, String>>,
}

impl KrakenBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: KrakenBookEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            symbols: Mutex::default(),
        })
    }

    /// Returns the REST URL of `path`.
    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.endpoints.rest.trim_end_matches('/'))
    }

    /// Returns the v2 symbol of `alt`, resolving it once through AssetPairs.
    async fn symbol(&self, alt: &str) -> Result<String, MarketError> {
        if let Some(symbol) = self
            .symbols
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(alt)
        {
            return Ok(symbol.clone());
        }
        let request = self
            .http
            .get(self.url("/0/public/AssetPairs"))
            .query(&[("pair", alt)]);
        let reply = http::send(request, MAX_PAIR_BYTES).await?;
        let symbol = parse_pair(reply.status, &reply.body, alt)?;
        self.symbols
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(alt.to_owned(), symbol.clone());
        Ok(symbol)
    }

    /// Fetches a REST book of `instrument` with `depth` levels per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let alt = pair(&instrument)?;
        let request = self
            .http
            .get(self.url("/0/public/Depth"))
            .query(&[("pair", alt.to_owned()), ("count", depth.to_string())]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let snapshot = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `book` channel of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let symbol = self.symbol(pair(&instrument)?).await?;
        let subscribe = serde_json::json!({
            "method": "subscribe",
            "params": {"channel": "book", "symbol": [symbol], "depth": LIVE_DEPTH},
        });
        let channel = ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: None,
            idle: IDLE,
        };
        live(
            channel,
            Vec::new(),
            Decoder::new(&symbol),
            self.clock.clone(),
        )
        .await
    }
}

impl BookPort for KrakenBook {
    /// Serves spot books of unsequenced, checksummed updates.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        pair(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Unsequenced,
            live_depth: LIVE_DEPTH,
            snapshot_depth: SNAPSHOT_DEPTH,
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

    /// Opens the live `book` channel of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// REST envelope of `/0/public/Depth`.
#[derive(Deserialize)]
struct Reply {
    /// Error strings; empty on success.
    error: Vec<String>,
    /// Book keyed by Kraken's pair name, absent on failure.
    result: Option<HashMap<String, Value>>,
}

/// REST book of one pair: rows of price, volume and Unix seconds.
#[derive(Deserialize)]
struct RestBook {
    /// Ask rows, best first.
    asks: Vec<(String, String, u64)>,
    /// Bid rows, best first.
    bids: Vec<(String, String, u64)>,
}

/// Parses a REST depth reply with HTTP `status` and `body` received at
/// `now_ms`. The venue time is the newest level time, or the receipt time of
/// an empty book. Kraken errors map as the candle adapter maps them.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if !reply.error.is_empty() {
        return Err(error(&reply.error));
    }
    let result = reply.result.ok_or(MarketError::Unavailable)?;
    if status != 200 || result.len() != 1 {
        return Err(MarketError::Unavailable);
    }
    let book = result
        .into_values()
        .next()
        .ok_or(MarketError::Unavailable)?;
    let book: RestBook = serde_json::from_value(book).map_err(|_| MarketError::Unavailable)?;
    let newest = book
        .asks
        .iter()
        .chain(&book.bids)
        .map(|(_, _, seconds)| *seconds)
        .max();
    let rows = |rows: &[(String, String, u64)]| {
        let pairs: Vec<(&str, &str)> = rows
            .iter()
            .map(|(price, volume, _)| (price.as_str(), volume.as_str()))
            .collect();
        text_levels(&pairs)
    };
    Ok(BookSnapshot {
        bids: rows(&book.bids)?,
        asks: rows(&book.asks)?,
        sequence: None,
        venue_ts_ms: match newest {
            Some(seconds) => seconds.checked_mul(1_000).ok_or(MarketError::Unavailable)?,
            None => now_ms,
        },
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// One `book` level; both values are JSON numbers.
#[derive(Deserialize)]
struct PushedLevel {
    /// Price.
    price: Number,
    /// Base quantity; zero removes the price.
    qty: Number,
}

/// One symbol's book in a `book` push.
#[derive(Deserialize)]
struct PushedBook {
    /// v2 symbol such as `BTC/USD`.
    symbol: String,
    /// Changed or snapshot bids.
    #[serde(default)]
    bids: Vec<PushedLevel>,
    /// Changed or snapshot asks.
    #[serde(default)]
    asks: Vec<PushedLevel>,
    /// CRC-32 of the best 10 asks and bids after the message.
    checksum: u32,
    /// Venue time, RFC 3339 with microseconds.
    timestamp: Option<String>,
}

/// Parses pushed levels keeping the venue's number text.
fn pushed(levels: &[PushedLevel]) -> Result<Vec<Level>, MarketError> {
    levels
        .iter()
        .map(|row| {
            level(
                text_decimal(&row.price.to_string())?,
                text_decimal(&row.qty.to_string())?,
            )
        })
        .collect()
}

/// Returns whether a failed subscription's `text` names an unknown pair.
fn unknown_pair(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    text.contains("currency pair not supported") || text.contains("unknown")
}

/// Decodes the `book` pushes of one v2 symbol.
pub(crate) struct Decoder {
    /// v2 symbol such as `BTC/USD`.
    symbol: String,
}

impl Decoder {
    /// Creates a decoder of the pushes of `symbol`.
    pub(crate) fn new(symbol: &str) -> Self {
        Self {
            symbol: symbol.to_owned(),
        }
    }
}

impl Decode for Decoder {
    /// Converts a `book` push to snapshots or increments with checksums.
    /// Heartbeats, status pushes, acknowledgements and other symbols yield
    /// nothing; a failed subscription or a malformed push is an error.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        let frame: Value = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        if frame["success"] == false {
            let text = frame["error"].as_str().unwrap_or_default();
            return Err(if unknown_pair(text) {
                MarketError::InvalidRequest("instrument is not listed by the venue")
            } else {
                MarketError::Unavailable
            });
        }
        if frame["channel"] != "book" {
            return Ok(Vec::new());
        }
        let kind = frame["type"].as_str().unwrap_or_default().to_owned();
        let books: Vec<PushedBook> =
            serde_json::from_value(frame["data"].clone()).map_err(|_| MarketError::Unavailable)?;
        books
            .into_iter()
            .filter(|book| book.symbol == self.symbol)
            .map(|book| {
                let bids = pushed(&book.bids)?;
                let asks = pushed(&book.asks)?;
                let venue_ts_ms = match &book.timestamp {
                    Some(time) => rfc3339_floor_ms(time)?,
                    None => now_ms,
                };
                let checksum = Some(Checksum::Kraken10(book.checksum));
                match kind.as_str() {
                    "snapshot" => Ok(BookUpdate::Snapshot(BookSnapshot {
                        bids,
                        asks,
                        sequence: None,
                        venue_ts_ms,
                        received_at_ms: now_ms,
                        checksum,
                    })),
                    "update" => Ok(BookUpdate::Delta(BookDelta {
                        first: 0,
                        last: 0,
                        prev: None,
                        bids,
                        asks,
                        venue_ts_ms,
                        received_at_ms: now_ms,
                        checksum,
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

    /// Replays the shared Kraken fixtures, including a real capture.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("kraken") {
            let symbol = case["params"]["symbol"].as_str().unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(symbol),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms),
                SequenceRule::Unsequenced,
                LIVE_DEPTH,
            );
        }
    }

    /// Maps REST and WebSocket failures.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_snapshot(200, br#"{"error":["EQuery:Unknown asset pair"]}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"error":["EAPI:Rate limit exceeded"]}"#, 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_snapshot(
                500,
                br#"{"error":[],"result":{"X":{"asks":[],"bids":[]}}}"#,
                0
            ),
            Err(MarketError::Unavailable)
        ));
        let mut decoder = Decoder::new("BTC/USD");
        assert!(matches!(
            decoder.frame(
                r#"{"error":"Currency pair not supported BTC/XYZ","method":"subscribe","success":false}"#,
                0
            ),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            decoder.frame(
                r#"{"error":"Internal","method":"subscribe","success":false}"#,
                0
            ),
            Err(MarketError::Unavailable)
        ));
        assert!(
            decoder
                .frame(r#"{"channel":"heartbeat"}"#, 0)
                .unwrap()
                .is_empty()
        );
        assert!(pair(&"kraken:perp:XBTUSD".parse().unwrap()).is_err());
    }
}
