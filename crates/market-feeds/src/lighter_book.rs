// SPDX-License-Identifier: MIT
//! Lighter perpetual L2 order books.
//!
//! Joseph IDs use the order-book symbol (`lighter:perp:BTC`); the numeric
//! market index comes from `GET /api/v1/orderBooks`. The live book
//! subscribes to `order_book/{index}` on the read-only public stream: the
//! `subscribed/order_book` message is the full book, and each
//! `update/order_book` batch's `begin_nonce` must equal the previous
//! message's `nonce` (Lighter's continuity check; `offset` may skip). A size
//! of zero removes a price. One-shot books aggregate the resting orders of
//! `GET /api/v1/orderBookOrders` (at most 250 per side) per price.
//! [Lighter WebSocket](https://docs.lighter.xyz/api/websocket)
//! · [Lighter order book orders](https://docs.lighter.xyz/api)

use crate::{
    depth::{Decode, level, live, rest_book, text_decimal},
    http::{self, MAX_RESPONSE_BYTES},
    ws,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, MarketType, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, Level, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{collections::HashMap, sync::Arc, time::Duration};
use tokio::sync::Mutex;

/// Levels per side kept from the full-depth channel.
const LIVE_DEPTH: usize = 1_000;
/// Most orders per side one REST request returns.
const SNAPSHOT_DEPTH: usize = 250;
/// Application heartbeat; Lighter closes a connection silent for 2 minutes.
const PING: &str = r#"{"type":"ping"}"#;
/// Period between heartbeats.
const PING_EVERY: Duration = Duration::from_secs(60);
/// Longest silence tolerated.
const IDLE: Duration = Duration::from_secs(120);
/// Longest symbol accepted.
const MAX_SYMBOL_LEN: usize = 32;
/// Age after which the market catalog is reloaded.
const CATALOG_TTL_MS: u64 = 3_600_000;
/// Shortest interval between reloads for an unknown symbol.
const MISS_RELOAD_MS: u64 = 60_000;
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Lighter, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Lighter, Transport::WebSocket);

/// Public Lighter REST origin and read-only stream URL.
#[derive(Clone)]
pub struct LighterBookEndpoints {
    /// HTTP origin serving `/api/v1/orderBooks` and `/api/v1/orderBookOrders`.
    pub rest: String,
    /// Read-only public stream URL.
    pub ws: String,
}

impl Default for LighterBookEndpoints {
    /// Uses the public mainnet endpoints. The read-only stream serves public
    /// market data to regions that Lighter refuses ordinary connections.
    fn default() -> Self {
        Self {
            rest: "https://mainnet.zklighter.elliot.ai".into(),
            ws: "wss://mainnet.zklighter.elliot.ai/stream?readonly=true".into(),
        }
    }
}

/// Returns the order-book symbol of `instrument` after checking that it is a
/// Lighter perpetual with 1–32 ASCII letters or digits. Others return
/// InvalidRequest.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    if instrument.venue() == Venue::Lighter
        && instrument.market_type() == MarketType::Perp
        && !id.is_empty()
        && id.len() <= MAX_SYMBOL_LEN
        && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid Lighter market ID"))
    }
}

/// Perpetual market indexes by symbol, with their load time.
struct Catalog {
    /// UTC epoch milliseconds of the load.
    loaded_ms: u64,
    /// Market index keyed by symbol.
    markets: HashMap<String, u64>,
}

/// Builds Lighter order books from resting orders and the `order_book` channel.
pub struct LighterBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: LighterBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Lazily loaded catalog; the lock also serializes reloads.
    catalog: Mutex<Option<Catalog>>,
}

impl LighterBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: LighterBookEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            catalog: Mutex::new(None),
        })
    }

    /// Returns the URL of REST `path` under `/api/v1`.
    fn url(&self, path: &str) -> String {
        format!(
            "{}/api/v1/{path}",
            self.endpoints.rest.trim_end_matches('/')
        )
    }

    /// Returns the market index of `symbol`, loading the catalog when it is
    /// absent or an hour old, or reloading it for an unknown symbol at most
    /// once a minute. An unlisted symbol returns InvalidRequest.
    async fn market_id(&self, symbol: &str) -> Result<u64, MarketError> {
        let mut catalog = self.catalog.lock().await;
        let now = self.clock.now_ms();
        let stale = catalog.as_ref().is_none_or(|loaded| {
            let age = now.saturating_sub(loaded.loaded_ms);
            age >= CATALOG_TTL_MS || (!loaded.markets.contains_key(symbol) && age >= MISS_RELOAD_MS)
        });
        if stale {
            let reply =
                http::send(self.http.get(self.url("orderBooks")), MAX_RESPONSE_BYTES).await?;
            *catalog = Some(Catalog {
                loaded_ms: now,
                markets: parse_markets(reply.status, &reply.body)?,
            });
        }
        catalog
            .as_ref()
            .and_then(|loaded| loaded.markets.get(symbol).copied())
            .ok_or(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ))
    }

    /// Fetches a REST book of `instrument` from up to `depth` orders per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let market_id = self.market_id(symbol(&instrument)?).await?;
        let request = self.http.get(self.url("orderBookOrders")).query(&[
            ("market_id", market_id.to_string()),
            ("limit", depth.clamp(1, SNAPSHOT_DEPTH).to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let snapshot = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `order_book` channel of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let market_id = self.market_id(symbol(&instrument)?).await?;
        let subscribe = serde_json::json!({
            "type": "subscribe",
            "channel": format!("order_book/{market_id}"),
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
            Decoder::new(market_id),
            self.clock.clone(),
        )
        .await
    }
}

impl BookPort for LighterBook {
    /// Serves perpetual books whose batches name the previous nonce.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        symbol(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Linked,
            live_depth: LIVE_DEPTH,
            snapshot_depth: SNAPSHOT_DEPTH,
            live_source: WS,
        })
    }

    /// Fetches the REST book of `instrument` from at most `depth` orders per side.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
        Box::pin(self.rest_book(instrument, depth))
    }

    /// Opens the live `order_book` channel of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Rejects HTTP `status` and envelope `code` failures. HTTP 405 is Lighter's
/// documented alternative throttle status and returns RateLimited, as does a
/// 429 result code; other failures return Unavailable.
fn check(status: u16, code: Option<i64>) -> Result<(), MarketError> {
    match (status, code) {
        (405, _) | (_, Some(429)) => Err(MarketError::RateLimited),
        (200, Some(200)) => Ok(()),
        _ => Err(MarketError::Unavailable),
    }
}

/// Parses an `orderBooks` reply into perpetual market indexes by symbol.
pub(crate) fn parse_markets(status: u16, body: &[u8]) -> Result<HashMap<String, u64>, MarketError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    check(status, reply["code"].as_i64())?;
    let books = reply["order_books"]
        .as_array()
        .ok_or(MarketError::Unavailable)?;
    let mut markets = HashMap::new();
    for book in books.iter().filter(|book| book["market_type"] == "perp") {
        let symbol = book["symbol"].as_str().ok_or(MarketError::Unavailable)?;
        let id = book["market_id"].as_u64().ok_or(MarketError::Unavailable)?;
        markets.insert(symbol.to_owned(), id);
    }
    Ok(markets)
}

/// Sums the `remaining_base_amount` of `orders` per price, in first-seen
/// price order.
fn aggregate(orders: &Value) -> Result<Vec<Level>, MarketError> {
    let mut levels: Vec<(Decimal, Decimal)> = Vec::new();
    let mut index: HashMap<Decimal, usize> = HashMap::new();
    for order in orders.as_array().ok_or(MarketError::Unavailable)? {
        let price = text_decimal(order["price"].as_str().ok_or(MarketError::Unavailable)?)?;
        let amount = text_decimal(
            order["remaining_base_amount"]
                .as_str()
                .ok_or(MarketError::Unavailable)?,
        )?;
        match index.get(&price) {
            Some(&at) => {
                levels[at].1 = levels[at]
                    .1
                    .checked_add(amount)
                    .ok_or(MarketError::Unavailable)?;
            }
            None => {
                index.insert(price, levels.len());
                levels.push((price, amount));
            }
        }
    }
    levels
        .into_iter()
        .map(|(price, amount)| level(price, amount))
        .collect()
}

/// Parses an `orderBookOrders` reply with HTTP `status` and `body` received
/// at `now_ms`. Throttles return RateLimited and other failures Unavailable;
/// the venue time is the receipt time.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    check(status, reply["code"].as_i64())?;
    Ok(BookSnapshot {
        bids: aggregate(&reply["bids"])?,
        asks: aggregate(&reply["asks"])?,
        sequence: None,
        venue_ts_ms: now_ms,
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// Parses `{price, size}` levels keeping the venue's text.
fn levels(rows: &Value) -> Result<Vec<Level>, MarketError> {
    rows.as_array()
        .ok_or(MarketError::Unavailable)?
        .iter()
        .map(|row| match (row["price"].as_str(), row["size"].as_str()) {
            (Some(price), Some(size)) => level(text_decimal(price)?, text_decimal(size)?),
            _ => Err(MarketError::Unavailable),
        })
        .collect()
}

/// Decodes the `order_book` messages of one market.
pub(crate) struct Decoder {
    /// Channel name in messages, `order_book:{index}`.
    channel: String,
}

impl Decoder {
    /// Creates a decoder of the messages of market `market_id`.
    pub(crate) fn new(market_id: u64) -> Self {
        Self {
            channel: format!("order_book:{market_id}"),
        }
    }
}

impl Decode for Decoder {
    /// Converts a `subscribed/order_book` message to a snapshot and an
    /// `update/order_book` message to an increment. Connection notices,
    /// pongs and other channels yield nothing; an error message or a
    /// malformed book is Unavailable.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        let frame: Value = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        if frame.get("error").is_some() {
            return Err(MarketError::Unavailable);
        }
        let kind = frame["type"].as_str().unwrap_or_default();
        if !matches!(kind, "subscribed/order_book" | "update/order_book")
            || frame["channel"] != self.channel.as_str()
        {
            return Ok(Vec::new());
        }
        let book = &frame["order_book"];
        let bids = levels(&book["bids"])?;
        let asks = levels(&book["asks"])?;
        let nonce = book["nonce"].as_u64().ok_or(MarketError::Unavailable)?;
        let venue_ts_ms = frame["timestamp"]
            .as_u64()
            .ok_or(MarketError::Unavailable)?;
        Ok(vec![if kind == "subscribed/order_book" {
            BookUpdate::Snapshot(BookSnapshot {
                bids,
                asks,
                sequence: Some(nonce),
                venue_ts_ms,
                received_at_ms: now_ms,
                checksum: None,
            })
        } else {
            BookUpdate::Delta(BookDelta {
                first: nonce,
                last: nonce,
                prev: book["begin_nonce"].as_u64(),
                bids,
                asks,
                venue_ts_ms,
                received_at_ms: now_ms,
                checksum: None,
            })
        }])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depth::fixtures;

    /// Replays the shared Lighter fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("lighter") {
            let market_id = case["params"]["market_id"].as_u64().unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(market_id),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms),
                SequenceRule::Linked,
                LIVE_DEPTH,
            );
        }
    }

    /// Reads perpetual market indexes and maps failures.
    #[test]
    fn parses_markets_and_failures() {
        let markets = parse_markets(
            200,
            br#"{"code":200,"order_books":[{"symbol":"ETH","market_id":0,"market_type":"perp"},{"symbol":"ETH/USDC","market_id":2048,"market_type":"spot"}]}"#,
        )
        .unwrap();
        assert_eq!(markets.len(), 1);
        assert_eq!(markets["ETH"], 0);
        assert!(matches!(
            parse_markets(405, b"{}"),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"code":500,"message":"x"}"#, 0),
            Err(MarketError::Unavailable)
        ));
        for bad in ["lighter:spot:BTC", "lighter:perp:BTC_USD"] {
            assert!(symbol(&bad.parse().unwrap()).is_err(), "{bad}");
        }
    }
}
