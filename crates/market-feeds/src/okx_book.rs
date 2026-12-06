// SPDX-License-Identifier: MIT
//! OKX spot and USDT perpetual swap L2 order books.
//!
//! The live book subscribes to the public `books` channel (400 levels): the
//! first push is a snapshot, and each update's `prevSeqId` must equal the
//! previous push's `seqId` (an unchanged book repeats the `seqId`, and a
//! maintenance reset may lower it). A nonzero `checksum` is the CRC-32 of
//! the best 25 levels interleaved; OKX now sends 0, which means none.
//! One-shot books use `GET /api/v5/market/books` with at most 400 levels.
//! [OKX order book channel](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-ws-order-book-channel)
//! · [OKX order book](https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-order-book)

use crate::{
    depth::{Decode, live, rest_book, text_levels},
    http::{self, MAX_RESPONSE_BYTES},
    normalize::integer,
    okx::inst_id,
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
use serde_json::Value;
use std::{sync::Arc, time::Duration};

/// Levels per side of the `books` channel.
const LIVE_DEPTH: usize = 400;
/// Most levels per side one REST request returns.
const SNAPSHOT_DEPTH: usize = 400;
/// Application heartbeat; OKX closes a connection silent for 30 s.
const PING: &str = "ping";
/// Period between heartbeats.
const PING_EVERY: Duration = Duration::from_secs(25);
/// Longest silence tolerated; heartbeat replies keep a quiet book alive.
const IDLE: Duration = Duration::from_secs(60);
/// OKX error code of an unknown instrument, on REST and WebSocket.
const UNKNOWN_INSTRUMENT: [&str; 2] = ["51001", "60018"];
/// OKX error codes of a throttle.
const THROTTLED: [&str; 2] = ["50011", "60014"];
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Okx, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Okx, Transport::WebSocket);

/// Public OKX REST origin and public WebSocket URL of the book channel.
#[derive(Clone)]
pub struct OkxBookEndpoints {
    /// HTTP origin serving `/api/v5/market/books`.
    pub rest: String,
    /// Public WebSocket URL that carries the `books` channel.
    pub ws: String,
}

impl Default for OkxBookEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://www.okx.com".into(),
            ws: "wss://ws.okx.com:443/ws/v5/public".into(),
        }
    }
}

/// Builds OKX order books from the REST book and the `books` channel.
pub struct OkxBook {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: OkxBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl OkxBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: OkxBookEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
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
        let (id, _) = inst_id(&instrument)?;
        let url = format!(
            "{}/api/v5/market/books",
            self.endpoints.rest.trim_end_matches('/')
        );
        let request = self
            .http
            .get(url)
            .query(&[("instId", id.to_owned()), ("sz", depth.to_string())]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        let snapshot = parse_snapshot(reply.status, &reply.body, self.clock.now_ms())?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the `books` channel of `instrument`.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let (id, _) = inst_id(&instrument)?;
        let subscribe =
            serde_json::json!({"op": "subscribe", "args": [{"channel": "books", "instId": id}]});
        let channel = ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        };
        live(channel, Vec::new(), Decoder::new(id), self.clock.clone()).await
    }
}

impl BookPort for OkxBook {
    /// Serves spot and USDT swap books whose increments name the previous ID.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        inst_id(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Linked,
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

    /// Opens the live `books` channel of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// One OKX level: price, size, a deprecated zero and the order count.
type Row = Vec<String>;

/// Book payload of the REST reply and of channel pushes.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Levels {
    /// Ask levels, best first.
    asks: Vec<Row>,
    /// Bid levels, best first.
    bids: Vec<Row>,
    /// Venue time in UTC milliseconds, as a string.
    ts: String,
    /// CRC-32 of the best 25 levels, or 0 when OKX sends none.
    checksum: Option<i64>,
    /// ID of this push.
    seq_id: Option<i64>,
    /// ID of the previous push; -1 on a snapshot.
    prev_seq_id: Option<i64>,
}

impl Levels {
    /// Returns the bid and ask levels keeping OKX's text.
    fn sides(&self) -> Result<(Vec<Level>, Vec<Level>), MarketError> {
        Ok((pairs(&self.bids)?, pairs(&self.asks)?))
    }

    /// Returns the venue time in milliseconds.
    fn venue_ms(&self) -> Result<u64, MarketError> {
        integer(&self.ts)
    }

    /// Returns the checksum to verify, if OKX sent a nonzero one.
    fn checksum(&self) -> Result<Option<Checksum>, MarketError> {
        match self.checksum {
            None | Some(0) => Ok(None),
            Some(value) => i32::try_from(value)
                .map(|value| Some(Checksum::Interleaved25(value)))
                .map_err(|_| MarketError::Unavailable),
        }
    }
}

/// Parses OKX rows keeping the venue's text, which the checksum hashes.
fn pairs(rows: &[Row]) -> Result<Vec<Level>, MarketError> {
    let pairs: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| match row.as_slice() {
            [price, size, ..] => Ok((price.as_str(), size.as_str())),
            _ => Err(MarketError::Unavailable),
        })
        .collect::<Result<_, _>>()?;
    text_levels(&pairs)
}

/// Common v5 REST envelope.
#[derive(Deserialize)]
struct Reply {
    /// `"0"` on success, otherwise an OKX error code.
    code: String,
    /// Result rows.
    #[serde(default)]
    data: Vec<Levels>,
}

/// Maps an OKX error `code` to a market error.
fn failure(code: &str) -> MarketError {
    if UNKNOWN_INSTRUMENT.contains(&code) {
        MarketError::InvalidRequest("instrument is not listed by the venue")
    } else if THROTTLED.contains(&code) {
        MarketError::RateLimited
    } else {
        MarketError::Unavailable
    }
}

/// Parses a REST book with HTTP `status` and `body` received at `now_ms`.
/// An unknown instrument returns InvalidRequest, a throttle RateLimited and
/// other failures Unavailable. REST books carry no sequence ID.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    let reply: Reply = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    if reply.code != "0" {
        return Err(failure(&reply.code));
    }
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    let book = reply.data.first().ok_or(MarketError::Unavailable)?;
    let (bids, asks) = book.sides()?;
    Ok(BookSnapshot {
        bids,
        asks,
        sequence: None,
        venue_ts_ms: book.venue_ms()?,
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// Decodes the `books` pushes of one instrument.
pub(crate) struct Decoder {
    /// Native instrument ID.
    inst_id: String,
}

impl Decoder {
    /// Creates a decoder of the pushes of `inst_id`.
    pub(crate) fn new(inst_id: &str) -> Self {
        Self {
            inst_id: inst_id.to_owned(),
        }
    }
}

impl Decode for Decoder {
    /// Converts a `books` push to a snapshot or an increment. `pong`,
    /// subscription replies, notices and other channels yield nothing; an
    /// error event or a malformed push is an error.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        if raw == "pong" {
            return Ok(Vec::new());
        }
        let frame: Value = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        if frame["event"] == "error" {
            return Err(failure(frame["code"].as_str().unwrap_or_default()));
        }
        let arg = &frame["arg"];
        if frame.get("event").is_some()
            || arg["channel"] != "books"
            || arg["instId"] != self.inst_id.as_str()
        {
            return Ok(Vec::new());
        }
        let action = frame["action"].as_str().unwrap_or_default().to_owned();
        let rows: Vec<Levels> =
            serde_json::from_value(frame["data"].clone()).map_err(|_| MarketError::Unavailable)?;
        rows.into_iter()
            .map(|book| {
                let (bids, asks) = book.sides()?;
                let id = book
                    .seq_id
                    .and_then(|id| u64::try_from(id).ok())
                    .ok_or(MarketError::Unavailable)?;
                let venue_ts_ms = book.venue_ms()?;
                let checksum = book.checksum()?;
                match action.as_str() {
                    "snapshot" => Ok(BookUpdate::Snapshot(BookSnapshot {
                        bids,
                        asks,
                        sequence: Some(id),
                        venue_ts_ms,
                        received_at_ms: now_ms,
                        checksum,
                    })),
                    "update" => Ok(BookUpdate::Delta(BookDelta {
                        first: id,
                        last: id,
                        prev: book.prev_seq_id.and_then(|prev| u64::try_from(prev).ok()),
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

    /// Replays the shared OKX fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("okx") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let (id, _) = inst_id(&instrument).unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(id),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms),
                SequenceRule::Linked,
                LIVE_DEPTH,
            );
        }
    }

    /// Maps REST and WebSocket failures.
    #[test]
    fn maps_failures() {
        assert!(matches!(
            parse_snapshot(200, br#"{"code":"51001","msg":"x","data":[]}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(429, br#"{"code":"50011","msg":"x","data":[]}"#, 0),
            Err(MarketError::RateLimited)
        ));
        let mut decoder = Decoder::new("BTC-USDT");
        assert!(matches!(
            decoder.frame(r#"{"event":"error","code":"60018","msg":"x"}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(decoder.frame("pong", 0).unwrap().is_empty());
        let caps = OkxBook::new(OkxBookEndpoints::default(), Arc::new(Fixed))
            .unwrap()
            .book_capabilities(&"okx:perp:BTC-USDT-SWAP".parse().unwrap())
            .unwrap();
        assert_eq!(caps.live_source.to_string(), "okx.ws");
    }

    /// Clock fixed at zero.
    struct Fixed;

    impl Clock for Fixed {
        /// Returns zero.
        fn now_ms(&self) -> u64 {
            0
        }
    }
}
