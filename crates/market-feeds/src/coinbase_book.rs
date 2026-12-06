// SPDX-License-Identifier: MIT
//! Coinbase spot L2 order books.
//!
//! The live book subscribes to the Advanced Trade `level2` channel and the
//! `heartbeats` channel, which keeps a quiet connection open. The first
//! `l2_data` event is a snapshot of the whole aggregated book and updates
//! carry absolute quantities in arrival order. Every message of the
//! connection, whatever its channel, carries a `sequence_num` one above the
//! previous; a skipped number means a lost message, so the decoder ends the
//! connection and the book resyncs from a new snapshot. One-shot books use
//! the Exchange `GET /products/{product_id}/book?level=2`.
//! [Advanced Trade channels](https://docs.cdp.coinbase.com/coinbase-app/advanced-trade-apis/websocket/websocket-channels)
//! · [Exchange product book](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductbook)

use crate::{
    coinbase::product,
    depth::{Decode, live, rest_book, rfc3339_floor_ms, text_levels},
    http, ws,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{Instrument, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, Level, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use serde::Deserialize;
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// Most levels per side kept from the full `level2` snapshot.
const LIVE_DEPTH: usize = 1_000;
/// Most levels per side kept from one REST book.
const SNAPSHOT_DEPTH: usize = 1_000;
/// Longest silence tolerated; heartbeats arrive every second.
const IDLE: Duration = Duration::from_secs(30);
/// Largest REST book accepted: level 2 returns the whole aggregated book.
const MAX_BOOK_BYTES: usize = 16 * 1024 * 1024;
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Coinbase, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Coinbase, Transport::WebSocket);

/// Public Coinbase Exchange REST origin and Advanced Trade WebSocket URL.
#[derive(Clone)]
pub struct CoinbaseBookEndpoints {
    /// HTTP origin serving `/products/{product_id}/book`.
    pub rest: String,
    /// Public Advanced Trade market data WebSocket URL.
    pub ws: String,
}

impl Default for CoinbaseBookEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.exchange.coinbase.com".into(),
            ws: "wss://advanced-trade-ws.coinbase.com".into(),
        }
    }
}

/// Builds Coinbase order books from the Exchange book and `level2` channel.
pub struct CoinbaseBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: CoinbaseBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl CoinbaseBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: CoinbaseBookEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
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
        let id = product(&instrument)?;
        let url = format!(
            "{}/products/{id}/book",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[("level", "2")]);
        let reply = http::send(request, MAX_BOOK_BYTES).await?;
        let snapshot = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `level2` and `heartbeats` channels of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let id = product(&instrument)?;
        let level2 =
            serde_json::json!({"type": "subscribe", "product_ids": [id], "channel": "level2"});
        let heartbeats = serde_json::json!({"type": "subscribe", "channel": "heartbeats"});
        let channel = ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(level2.to_string()),
            keepalive: None,
            idle: IDLE,
        };
        live(
            channel,
            vec![heartbeats.to_string()],
            Decoder::new(id),
            self.clock.clone(),
        )
        .await
    }
}

impl BookPort for CoinbaseBook {
    /// Serves spot books of unsequenced updates on a numbered connection.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        product(instrument)?;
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

    /// Opens the live `level2` channel of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Exchange level-2 book: rows of price, size and order count.
#[derive(Deserialize)]
struct RestBook {
    /// Bid rows, best first.
    bids: Vec<(String, String, Value)>,
    /// Ask rows, best first.
    asks: Vec<(String, String, Value)>,
    /// Exchange sequence number of the book.
    sequence: u64,
    /// Book time, RFC 3339.
    time: Option<String>,
}

/// Parses Exchange rows keeping the venue's text.
fn rows(rows: &[(String, String, Value)]) -> Result<Vec<Level>, MarketError> {
    let pairs: Vec<(&str, &str)> = rows
        .iter()
        .map(|(price, size, _)| (price.as_str(), size.as_str()))
        .collect();
    text_levels(&pairs)
}

/// Parses an Exchange book reply with HTTP `status` and `body` received at
/// `now_ms`. HTTP 404 (an unknown product) returns InvalidRequest and other
/// failures Unavailable.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    if status == 404 {
        return Err(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ));
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    let book: RestBook = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    Ok(BookSnapshot {
        bids: rows(&book.bids)?,
        asks: rows(&book.asks)?,
        sequence: Some(book.sequence),
        venue_ts_ms: match &book.time {
            Some(time) => rfc3339_floor_ms(time)?,
            None => now_ms,
        },
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// One WebSocket message of any channel.
#[derive(Deserialize)]
struct Message {
    /// `error` on a rejected request.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// Error text of a rejected request.
    message: Option<String>,
    /// Channel such as `l2_data`, `heartbeats` or `subscriptions`.
    channel: Option<String>,
    /// Message time, RFC 3339 with nanoseconds.
    timestamp: Option<String>,
    /// Number of the message on its connection.
    sequence_num: Option<u64>,
    /// Channel events.
    #[serde(default)]
    events: Vec<Value>,
}

/// One `l2_data` event.
#[derive(Deserialize)]
struct Event {
    /// `snapshot` or `update`.
    #[serde(rename = "type")]
    kind: String,
    /// Product ID.
    product_id: String,
    /// Changed levels.
    #[serde(default)]
    updates: Vec<Update>,
}

/// One changed level.
#[derive(Deserialize)]
struct Update {
    /// `bid` or `offer`.
    side: String,
    /// Time of the change, RFC 3339.
    event_time: String,
    /// Price.
    price_level: String,
    /// New absolute size; zero removes the price.
    new_quantity: String,
}

/// Decodes the `level2` events of one product on one connection.
pub(crate) struct Decoder {
    /// Product ID.
    product_id: String,
    /// Number the next message must carry, once one was seen.
    next: Option<u64>,
}

impl Decoder {
    /// Creates a decoder of the events of `product_id` for a new connection.
    pub(crate) fn new(product_id: &str) -> Self {
        Self {
            product_id: product_id.to_owned(),
            next: None,
        }
    }
}

impl Decode for Decoder {
    /// Converts `l2_data` events of the product to snapshots and increments.
    /// Heartbeats, subscription confirmations and other products yield
    /// nothing; an error message, a skipped `sequence_num` or a malformed
    /// event is an error.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        let message: Message = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        if message.kind.as_deref() == Some("error") {
            let text = message.message.unwrap_or_default().to_ascii_lowercase();
            return Err(
                if text.contains("not found") || text.contains("invalid product") {
                    MarketError::InvalidRequest("instrument is not listed by the venue")
                } else {
                    MarketError::Unavailable
                },
            );
        }
        let number = message.sequence_num.ok_or(MarketError::Unavailable)?;
        let expected = self.next.replace(number.saturating_add(1));
        if expected.is_some_and(|expected| expected != number) {
            return Err(MarketError::Unavailable);
        }
        if message.channel.as_deref() != Some("l2_data") {
            return Ok(Vec::new());
        }
        let mut updates = Vec::new();
        for event in message.events {
            let event: Event =
                serde_json::from_value(event).map_err(|_| MarketError::Unavailable)?;
            if event.product_id != self.product_id {
                continue;
            }
            let (mut bids, mut asks) = (Vec::new(), Vec::new());
            let mut newest = None;
            for update in &event.updates {
                let time = rfc3339_floor_ms(&update.event_time)?;
                newest = newest.max(Some(time));
                let row = (update.price_level.as_str(), update.new_quantity.as_str());
                match update.side.as_str() {
                    "bid" => bids.push(row),
                    "offer" => asks.push(row),
                    _ => return Err(MarketError::Unavailable),
                }
            }
            let venue_ts_ms = match (newest, &message.timestamp) {
                (Some(time), _) => time,
                (None, Some(time)) => rfc3339_floor_ms(time)?,
                (None, None) => now_ms,
            };
            let (bids, asks) = (text_levels(&bids)?, text_levels(&asks)?);
            updates.push(match event.kind.as_str() {
                "snapshot" => BookUpdate::Snapshot(BookSnapshot {
                    bids,
                    asks,
                    sequence: None,
                    venue_ts_ms,
                    received_at_ms: now_ms,
                    checksum: None,
                }),
                "update" => BookUpdate::Delta(BookDelta {
                    first: 0,
                    last: 0,
                    prev: None,
                    bids,
                    asks,
                    venue_ts_ms,
                    received_at_ms: now_ms,
                    checksum: None,
                }),
                _ => return Err(MarketError::Unavailable),
            });
        }
        Ok(updates)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depth::fixtures;

    /// Replays the shared Coinbase fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("coinbase") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(product(&instrument).unwrap()),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms),
                SequenceRule::Unsequenced,
                LIVE_DEPTH,
            );
        }
    }

    /// Maps REST and WebSocket failures and checks the connection numbering.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_snapshot(404, br#"{"message":"NotFound"}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(400, br#"{"message":"bad"}"#, 0),
            Err(MarketError::Unavailable)
        ));
        let mut decoder = Decoder::new("BTC-USD");
        assert!(matches!(
            decoder.frame(r#"{"type":"error","message":"product not found"}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        let heartbeat = |n: u64| {
            format!(
                r#"{{"channel":"heartbeats","timestamp":"2026-12-06T14:59:27Z","sequence_num":{n},"events":[]}}"#
            )
        };
        assert!(decoder.frame(&heartbeat(5), 0).unwrap().is_empty());
        assert!(decoder.frame(&heartbeat(6), 0).unwrap().is_empty());
        assert!(matches!(
            decoder.frame(&heartbeat(8), 0),
            Err(MarketError::Unavailable)
        ));
        assert!(decoder.frame(r#"{"channel":"heartbeats"}"#, 0).is_err());
        assert!(product(&"coinbase:perp:BTC-USD".parse().unwrap()).is_err());
    }

    /// Keeps the Exchange sequence in one-shot REST views.
    #[test]
    fn keeps_the_rest_sequence() {
        let snapshot = parse_snapshot(
            200,
            br#"{"bids":[["1.0","1",1]],"asks":[["2","1",1]],"sequence":7,"time":"2023-11-14T22:13:20Z"}"#,
            5,
        )
        .unwrap();
        let instrument: Instrument = "coinbase:spot:BTC-USD".parse().unwrap();
        let book = rest_book(&instrument, REST, snapshot, 5);
        assert_eq!(book.venue_sequence, Some(7));
        assert_eq!(book.snapshot_ts_ms, 1_700_000_000_000);
        assert_eq!(book.bids[0].0.to_string(), "1");
    }
}
