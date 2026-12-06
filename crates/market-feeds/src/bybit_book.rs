// SPDX-License-Identifier: MIT
//! Bybit v5 spot and USDT linear perpetual L2 order books.
//!
//! The live book subscribes to `orderbook.200.{symbol}`: the first push is a
//! snapshot, each delta carries the update ID `u` one above the previous, and
//! a new snapshot (for example after a venue restart) replaces the book.
//! One-shot books use `GET /v5/market/orderbook`, which returns at most 200
//! spot or 500 linear levels per side.
//! [Bybit order book stream](https://bybit-exchange.github.io/docs/v5/websocket/public/orderbook)
//! · [Bybit order book](https://bybit-exchange.github.io/docs/v5/market/orderbook)

use crate::{
    BybitEndpoints,
    bybit::market,
    depth::{levels, rest_book},
    http::{self, MAX_RESPONSE_BYTES},
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

/// Levels per side of the subscribed order-book topic.
const LIVE_DEPTH: usize = 200;
/// Most spot levels one REST request returns.
const SPOT_SNAPSHOT_DEPTH: usize = 200;
/// Most linear levels one REST request returns.
const LINEAR_SNAPSHOT_DEPTH: usize = 500;
/// Application heartbeat recommended by Bybit.
const PING: &str = r#"{"op":"ping"}"#;
/// Period between application heartbeats.
const PING_EVERY: Duration = Duration::from_secs(20);
/// Longest silence tolerated; heartbeat replies keep a quiet topic alive.
const IDLE: Duration = Duration::from_secs(45);
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Bybit, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Bybit, Transport::WebSocket);

/// Builds Bybit order books from the REST book and the order-book topic.
pub struct BybitBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints, shared with the candle adapter.
    endpoints: BybitEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl BybitBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: BybitEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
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
        let market = market(&instrument)?;
        let url = format!(
            "{}/v5/market/orderbook",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self.http.get(url).query(&[
            ("category", market.category().to_owned()),
            ("symbol", market.symbol.to_owned()),
            ("limit", depth.to_string()),
        ]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let snapshot = parse_snapshot(
            reply.status,
            &reply.body,
            market.symbol,
            self.clock.now_ms(),
        )?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the order-book topic of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let market = market(&instrument)?;
        let topic = format!("orderbook.{LIVE_DEPTH}.{}", market.symbol);
        let url = if market.spot {
            &self.endpoints.spot_ws
        } else {
            &self.endpoints.linear_ws
        };
        let subscribe = serde_json::json!({"op": "subscribe", "args": [topic]}).to_string();
        let mut frames = ws::open(ws::Channel {
            url: url.clone(),
            subscribe: Some(subscribe),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        })
        .await?;
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::try_stream! {
            while let Some(frame) = frames.next().await {
                if let Some(update) = parse_frame(&frame?, &topic, clock.now_ms())? {
                    yield update;
                }
            }
        }))
    }
}

impl BookPort for BybitBook {
    /// Serves spot and linear perpetual books with contiguous update IDs.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        let market = market(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Contiguous,
            live_depth: LIVE_DEPTH,
            snapshot_depth: if market.spot {
                SPOT_SNAPSHOT_DEPTH
            } else {
                LINEAR_SNAPSHOT_DEPTH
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

    /// Opens the live order-book topic of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Book payload of the REST reply and of topic pushes.
#[derive(Deserialize)]
struct Levels {
    /// Native symbol.
    s: String,
    /// Bid levels, best first.
    b: Vec<(String, String)>,
    /// Ask levels, best first.
    a: Vec<(String, String)>,
    /// Update ID.
    u: u64,
    /// REST venue time in UTC milliseconds.
    ts: Option<u64>,
}

/// Common v5 response envelope.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Reply {
    /// Zero on success, otherwise a Bybit error code.
    ret_code: i64,
    /// Result payload, an empty object on failure.
    result: Option<serde_json::Value>,
}

/// Parses an order-book reply with HTTP `status` and `body` for `symbol`
/// received at `now_ms`. HTTP 403 and codes 10006 and 10018 return
/// RateLimited, code 10001 returns InvalidRequest and malformed data return
/// Unavailable.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    symbol: &str,
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    if status == 403 {
        return Err(MarketError::RateLimited);
    }
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply.ret_code {
        0 if status == 200 => {}
        10006 | 10018 => return Err(MarketError::RateLimited),
        10001 => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let book: Levels = serde_json::from_value(reply.result.ok_or(MarketError::Unavailable)?)
        .map_err(|_| MarketError::Unavailable)?;
    if book.s != symbol {
        return Err(MarketError::Unavailable);
    }
    Ok(BookSnapshot {
        bids: levels(&book.b)?,
        asks: levels(&book.a)?,
        sequence: Some(book.u),
        venue_ts_ms: book.ts.unwrap_or(now_ms),
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// WebSocket message: a topic push, a subscription reply or a pong.
#[derive(Deserialize)]
struct Frame {
    /// Topic of a data push.
    topic: Option<String>,
    /// `snapshot` or `delta`.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// Push time in UTC milliseconds.
    ts: Option<u64>,
    /// Book payload of a push.
    data: Option<Levels>,
    /// Outcome of a subscribe or ping request.
    success: Option<bool>,
}

/// Parses a WebSocket text `raw` on `topic` at receipt time `now_ms` into a
/// book update. Replies, pongs and other topics return None; a rejected
/// subscription or malformed push returns Unavailable.
pub(crate) fn parse_frame(
    raw: &str,
    topic: &str,
    now_ms: u64,
) -> Result<Option<BookUpdate>, MarketError> {
    let frame: Frame = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if frame.success == Some(false) {
        return Err(MarketError::Unavailable);
    }
    if frame.topic.as_deref() != Some(topic) {
        return Ok(None);
    }
    let book = frame.data.ok_or(MarketError::Unavailable)?;
    let venue_ts_ms = frame.ts.ok_or(MarketError::Unavailable)?;
    let (bids, asks) = (levels(&book.b)?, levels(&book.a)?);
    Ok(Some(match frame.kind.as_deref() {
        Some("snapshot") => BookUpdate::Snapshot(BookSnapshot {
            bids,
            asks,
            sequence: Some(book.u),
            venue_ts_ms,
            received_at_ms: now_ms,
            checksum: None,
        }),
        Some("delta") => BookUpdate::Delta(BookDelta {
            first: book.u,
            last: book.u,
            prev: None,
            bids,
            asks,
            venue_ts_ms,
            received_at_ms: now_ms,
            checksum: None,
        }),
        _ => return Err(MarketError::Unavailable),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_market_core::book::{LocalBook, OutOfSync};

    /// Parses the REST book with its update ID and venue time.
    #[test]
    fn parses_rest_fixture() {
        let body = include_bytes!("../fixtures/bybit/orderbook_linear.json");
        let snapshot = parse_snapshot(200, body, "BTCUSDT", 1_700_000_000_050).unwrap();
        assert_eq!(snapshot.sequence, Some(400));
        assert_eq!(snapshot.venue_ts_ms, 1_700_000_000_000);
        assert_eq!(snapshot.bids[0].0.to_string(), "37000.1");
        assert!(parse_snapshot(200, body, "ETHUSDT", 0).is_err());
        assert!(matches!(
            parse_snapshot(403, b"", "BTCUSDT", 0),
            Err(MarketError::RateLimited)
        ));
        let throttled = include_bytes!("../fixtures/bybit/rate_limited.json");
        assert!(matches!(
            parse_snapshot(200, throttled, "BTCUSDT", 0),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_snapshot(
                200,
                br#"{"retCode":10001,"retMsg":"bad","result":{}}"#,
                "BTCUSDT",
                0
            ),
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// Replays the topic fixture: snapshot, contiguous delta, then a gap.
    #[test]
    fn applies_topic_fixture() {
        let frames: Vec<String> =
            serde_json::from_str(include_str!("../fixtures/bybit/ws_orderbook_200.json")).unwrap();
        let topic = "orderbook.200.BTCUSDT";
        assert!(parse_frame(&frames[0], topic, 0).unwrap().is_none());
        assert!(parse_frame(&frames[4], topic, 0).unwrap().is_none());
        let mut book = LocalBook::new(SequenceRule::Contiguous, LIVE_DEPTH);
        let updates: Vec<_> = frames[1..4]
            .iter()
            .map(|raw| parse_frame(raw, topic, 1_700_000_000_100).unwrap().unwrap())
            .collect();
        assert!(matches!(updates[0], BookUpdate::Snapshot(_)));
        book.apply(updates[0].clone()).unwrap();
        book.apply(updates[1].clone()).unwrap();
        let instrument: Instrument = "bybit:perp:BTCUSDT".parse().unwrap();
        let view = book.view(&instrument, WS, 5, 1_700_000_000_100, 5_000);
        assert_eq!(view.venue_sequence, Some(401));
        assert_eq!(view.bids[0].0.to_string(), "37000");
        assert_eq!(view.bids[1].0.to_string(), "36999.9");
        assert_eq!(view.asks[0].1.to_string(), "0.5");
        assert_eq!(view.snapshot_ts_ms, 1_700_000_000_020);
        assert_eq!(book.apply(updates[2].clone()), Err(OutOfSync::Gap));
        assert!(
            parse_frame(
                r#"{"success":false,"ret_msg":"bad","op":"subscribe"}"#,
                topic,
                0
            )
            .is_err()
        );
        assert!(parse_frame(r#"{"topic":"orderbook.200.BTCUSDT","type":"other","ts":1,"data":{"s":"BTCUSDT","b":[],"a":[],"u":1}}"#, topic, 0).is_err());
    }

    /// Decodes the order-book topic of one symbol for the fixture replay.
    struct FixtureDecoder {
        /// Subscribed topic.
        topic: String,
    }

    impl crate::depth::Decode for FixtureDecoder {
        /// Converts one topic push into a book update.
        fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
            Ok(parse_frame(raw, &self.topic, now_ms)?.into_iter().collect())
        }
    }

    /// Replays the shared Bybit fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in crate::depth::fixtures::cases("bybit") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let symbol = market(&instrument).unwrap().symbol.to_owned();
            let mut decoder = FixtureDecoder {
                topic: format!("orderbook.{LIVE_DEPTH}.{symbol}"),
            };
            crate::depth::fixtures::replay(
                &name,
                &case,
                &mut decoder,
                &|status, body, now_ms| parse_snapshot(status, body, &symbol, now_ms),
                SequenceRule::Contiguous,
                LIVE_DEPTH,
            );
        }
    }
}
