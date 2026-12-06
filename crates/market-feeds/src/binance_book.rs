// SPDX-License-Identifier: MIT
//! Binance spot and USDⓈ-M perpetual L2 order books.
//!
//! The live book follows Binance's documented procedure: open the
//! `{symbol}@depth@100ms` diff stream, buffer it, fetch a REST snapshot no
//! older than the first buffered event, then apply the buffered and later
//! events under the spot rule (`U` bridges the book ID) or the USD-M rule
//! (first event straddles the snapshot, then `pu` chains). USD-M depth
//! streams are served from the `/public` WebSocket path.
//! [Spot local book](https://developers.binance.com/docs/binance-spot-api-docs/web-socket-streams#how-to-manage-a-local-order-book-correctly)
//! · [USD-M local book](https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/How-to-manage-a-local-order-book-correctly)

use crate::{
    binance::perpetual,
    depth::{levels, rest_book},
    http::{self, MAX_RESPONSE_BYTES},
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, MAX_DEPTH, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

/// Levels requested for the snapshot that seeds a live book.
const LIVE_DEPTH: usize = 1_000;
/// `limit` values that `/fapi/v1/depth` accepts.
const PERPETUAL_LIMITS: [usize; 7] = [5, 10, 20, 50, 100, 500, 1_000];
/// Snapshot attempts before a live book gives up on a lagging REST snapshot.
const SNAPSHOT_TRIES: usize = 3;
/// Delay between snapshot attempts.
const SNAPSHOT_RETRY: Duration = Duration::from_millis(250);
/// Longest silence tolerated; venue pings count as traffic.
const IDLE: Duration = Duration::from_secs(60);
/// Snapshot provenance label.
const REST: Source = Source::BINANCE_REST;
/// Live book provenance label.
const WS: Source = Source::new(Venue::Binance, Transport::WebSocket);

/// Public Binance endpoints for depth snapshots and diff streams.
#[derive(Clone)]
pub struct BinanceBookEndpoints {
    /// HTTP origin serving the spot `/api/v3/depth` path.
    pub spot_rest: String,
    /// Raw-stream WebSocket base for spot, ending in `/ws`.
    pub spot_ws: String,
    /// HTTP origin serving the USDⓈ-M `/fapi/v1/depth` path.
    pub perpetual_rest: String,
    /// Raw-stream WebSocket base for USDⓈ-M depth, ending in `/public/ws`.
    pub perpetual_ws: String,
}

impl Default for BinanceBookEndpoints {
    /// Uses the public market data endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            spot_rest: "https://data-api.binance.vision".into(),
            spot_ws: "wss://data-stream.binance.vision/ws".into(),
            perpetual_rest: "https://fapi.binance.com".into(),
            perpetual_ws: "wss://fstream.binance.com/public/ws".into(),
        }
    }
}

/// REST depth client cloned into live book streams.
#[derive(Clone)]
struct Depth {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: BinanceBookEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
}

impl Depth {
    /// Fetches a snapshot of `symbol` with `limit` levels per side from the
    /// perpetual endpoint when `perp` is true, otherwise from spot.
    async fn snapshot(
        &self,
        symbol: &str,
        perp: bool,
        limit: usize,
    ) -> Result<BookSnapshot, MarketError> {
        let (origin, path) = if perp {
            (&self.endpoints.perpetual_rest, "/fapi/v1/depth")
        } else {
            (&self.endpoints.spot_rest, "/api/v3/depth")
        };
        let url = format!("{}{path}", origin.trim_end_matches('/'));
        let request = self
            .http
            .get(url)
            .query(&[("symbol", symbol.to_owned()), ("limit", limit.to_string())]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        parse_snapshot(reply.status, &reply.body, self.clock.now_ms())
    }
}

/// Builds Binance order books from depth snapshots and diff streams.
pub struct BinanceBook {
    /// REST client and endpoints.
    depth: Depth,
}

impl BinanceBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: BinanceBookEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            depth: Depth {
                http: http::client()?,
                endpoints,
                clock,
            },
        })
    }

    /// Fetches a REST book of `instrument` with `depth` levels per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let perp = perpetual(&instrument)?;
        let limit = if perp {
            PERPETUAL_LIMITS
                .into_iter()
                .find(|limit| *limit >= depth)
                .unwrap_or(MAX_DEPTH)
        } else {
            depth
        };
        let snapshot = self
            .depth
            .snapshot(instrument.venue_market_id(), perp, limit)
            .await?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Opens the diff stream of `instrument`, seeds it with a snapshot no
    /// older than the first buffered event and returns snapshot then events.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let perp = perpetual(&instrument)?;
        let symbol = instrument.venue_market_id().to_owned();
        let base = if perp {
            &self.depth.endpoints.perpetual_ws
        } else {
            &self.depth.endpoints.spot_ws
        };
        let url = format!(
            "{}/{}@depth@100ms",
            base.trim_end_matches('/'),
            symbol.to_ascii_lowercase()
        );
        let mut frames = ws::open(ws::Channel {
            url,
            subscribe: None,
            keepalive: None,
            idle: IDLE,
        })
        .await?;
        let depth = self.depth.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let first = loop {
                let Some(frame) = frames.next().await else {
                    Err::<(), _>(MarketError::Disconnected)?;
                    return;
                };
                if let Some(delta) = parse_frame(&frame?, &symbol, perp, depth.clock.now_ms())? {
                    break delta;
                }
            };
            let mut snapshot = depth.snapshot(&symbol, perp, LIVE_DEPTH).await?;
            for _ in 1..SNAPSHOT_TRIES {
                if snapshot.sequence.is_some_and(|id| id >= first.first) {
                    break;
                }
                tokio::time::sleep(SNAPSHOT_RETRY).await;
                snapshot = depth.snapshot(&symbol, perp, LIVE_DEPTH).await?;
            }
            if snapshot.sequence.is_none_or(|id| id < first.first) {
                Err::<(), _>(MarketError::Unavailable)?;
            }
            yield BookUpdate::Snapshot(snapshot);
            yield BookUpdate::Delta(first);
            while let Some(frame) = frames.next().await {
                if let Some(delta) = parse_frame(&frame?, &symbol, perp, depth.clock.now_ms())? {
                    yield BookUpdate::Delta(delta);
                }
            }
        }))
    }
}

impl BookPort for BinanceBook {
    /// Serves spot books under the bridged rule and USDⓈ-M books under the chained rule.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        let perp = perpetual(instrument)?;
        Ok(BookCapabilities {
            rule: if perp {
                SequenceRule::Chained
            } else {
                SequenceRule::Bridged
            },
            live_depth: LIVE_DEPTH,
            snapshot_depth: MAX_DEPTH,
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

    /// Opens the live diff stream of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Spot or USDⓈ-M depth snapshot.
#[derive(Deserialize)]
struct Snapshot {
    /// Update ID of the snapshot.
    #[serde(rename = "lastUpdateId")]
    last_update_id: u64,
    /// USD-M transaction time in UTC milliseconds.
    #[serde(rename = "T")]
    transaction_ms: Option<u64>,
    /// Bid levels, best first.
    bids: Vec<(String, String)>,
    /// Ask levels, best first.
    asks: Vec<(String, String)>,
}

/// Binance error body.
#[derive(Deserialize)]
struct ApiError {
    /// Binance error code; -1121 is an invalid symbol.
    code: i64,
}

/// Parses a depth reply with HTTP `status` and `body` received at `now_ms`.
/// An invalid-symbol error returns InvalidRequest; other failures and
/// malformed levels return Unavailable.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
) -> Result<BookSnapshot, MarketError> {
    if status != 200 {
        let invalid = serde_json::from_slice::<ApiError>(body).is_ok_and(|err| err.code == -1121);
        return Err(if invalid {
            MarketError::InvalidRequest("instrument is not listed by the venue")
        } else {
            MarketError::Unavailable
        });
    }
    let snapshot: Snapshot = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    Ok(BookSnapshot {
        bids: levels(&snapshot.bids)?,
        asks: levels(&snapshot.asks)?,
        sequence: Some(snapshot.last_update_id),
        venue_ts_ms: snapshot.transaction_ms.unwrap_or(now_ms),
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// One `depthUpdate` event.
#[derive(Deserialize)]
struct DepthUpdate {
    /// Event type, `depthUpdate`.
    e: String,
    /// Event time in UTC milliseconds.
    #[serde(rename = "E")]
    event_ms: u64,
    /// USD-M transaction time in UTC milliseconds.
    #[serde(rename = "T")]
    transaction_ms: Option<u64>,
    /// Native symbol.
    s: String,
    /// First update ID of the event.
    #[serde(rename = "U")]
    first: u64,
    /// Final update ID of the event.
    u: u64,
    /// USD-M final update ID of the previous event.
    pu: Option<u64>,
    /// Changed bids.
    b: Vec<(String, String)>,
    /// Changed asks.
    a: Vec<(String, String)>,
}

/// Parses a raw-stream text `raw` for `symbol` at receipt time `now_ms`
/// into an increment. USD-M events (`perp`) must carry `pu`. Other events,
/// symbols and replies return None; a malformed event returns Unavailable.
pub(crate) fn parse_frame(
    raw: &str,
    symbol: &str,
    perp: bool,
    now_ms: u64,
) -> Result<Option<BookDelta>, MarketError> {
    let value: serde_json::Value =
        serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
    if value.get("code").is_some() {
        return Err(MarketError::Unavailable);
    }
    if value.get("e").and_then(serde_json::Value::as_str) != Some("depthUpdate") {
        return Ok(None);
    }
    let event: DepthUpdate = serde_json::from_value(value).map_err(|_| MarketError::Unavailable)?;
    if event.e != "depthUpdate" || event.s != symbol {
        return Ok(None);
    }
    if perp && event.pu.is_none() {
        return Err(MarketError::Unavailable);
    }
    Ok(Some(BookDelta {
        first: event.first,
        last: event.u,
        prev: event.pu,
        bids: levels(&event.b)?,
        asks: levels(&event.a)?,
        venue_ts_ms: event.transaction_ms.unwrap_or(event.event_ms),
        received_at_ms: now_ms,
        checksum: None,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_market_core::book::{Applied, LocalBook, OutOfSync};

    /// Reads a WebSocket fixture as raw frames.
    fn frames(raw: &str) -> Vec<String> {
        serde_json::from_str(raw).unwrap()
    }

    /// Parses the captured USD-M depth snapshot with its update ID and transaction time.
    #[test]
    fn parses_captured_perpetual_snapshot() {
        let body =
            include_bytes!("../../../joseph-market-engine/fixtures/venues/binance/depth.json");
        let snapshot = parse_snapshot(200, body, 1_795_277_530_000).unwrap();
        let raw: serde_json::Value = serde_json::from_slice(body).unwrap();
        assert_eq!(snapshot.sequence, raw["lastUpdateId"].as_u64());
        assert_eq!(snapshot.venue_ts_ms, 1_795_277_529_884);
        assert_eq!(snapshot.asks[0].0.to_string(), "59782.3");
        let instrument: Instrument = "binance:perp:BTCUSDT".parse().unwrap();
        let book = rest_book(&instrument, REST, snapshot, 5);
        assert_eq!(book.depth, 5);
        assert!(!book.stale);
        assert!(book.bids[0].0 < book.asks[0].0);
    }

    /// Maps invalid symbols and other failures.
    #[test]
    fn maps_snapshot_failures() {
        assert!(matches!(
            parse_snapshot(400, br#"{"code":-1121,"msg":"Invalid symbol."}"#, 0),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(400, b"{}", 0),
            Err(MarketError::Unavailable)
        ));
        assert!(matches!(
            parse_snapshot(
                200,
                br#"{"lastUpdateId":1,"bids":[["x","1"]],"asks":[]}"#,
                0
            ),
            Err(MarketError::Unavailable)
        ));
    }

    /// Replays the spot fixture: drops the old event, bridges, then detects a gap.
    #[test]
    fn applies_spot_fixture_under_the_bridged_rule() {
        let snapshot = parse_snapshot(
            200,
            include_bytes!("../fixtures/binance/spot_depth.json"),
            5,
        )
        .unwrap();
        let mut book = LocalBook::new(SequenceRule::Bridged, LIVE_DEPTH);
        book.apply(BookUpdate::Snapshot(snapshot)).unwrap();
        let updates: Vec<_> = frames(include_str!("../fixtures/binance/ws_spot_depth.json"))
            .iter()
            .map(|raw| parse_frame(raw, "BNBBTC", false, 9).unwrap().unwrap())
            .collect();
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[0].clone())),
            Ok(Applied::Ignored)
        );
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[1].clone())),
            Ok(Applied::Changed)
        );
        let instrument: Instrument = "binance:spot:BNBBTC".parse().unwrap();
        let view = book.view(&instrument, WS, 5, 9, 5_000);
        assert_eq!(view.bids[0].0.to_string(), "3.99");
        assert_eq!(view.asks[0].1.to_string(), "10");
        assert_eq!(view.venue_sequence, Some(1_027_027));
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[2].clone())),
            Err(OutOfSync::Gap)
        );
    }

    /// Replays the USD-M fixture: a straddling first event, `pu` chaining, then a gap.
    #[test]
    fn applies_perpetual_fixture_under_the_chained_rule() {
        let mut book = LocalBook::new(SequenceRule::Chained, LIVE_DEPTH);
        book.apply(BookUpdate::Snapshot(BookSnapshot {
            bids: vec![(37_000.into(), 1.into())],
            asks: vec![(37_001.into(), 1.into())],
            sequence: Some(158),
            venue_ts_ms: 0,
            received_at_ms: 0,
            checksum: None,
        }))
        .unwrap();
        let updates: Vec<_> = frames(include_str!("../fixtures/binance/ws_perp_depth.json"))
            .iter()
            .map(|raw| parse_frame(raw, "BTCUSDT", true, 9).unwrap().unwrap())
            .collect();
        assert_eq!(updates[0].prev, Some(149));
        assert_eq!(updates[0].venue_ts_ms, 1_700_000_000_098);
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[0].clone())),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[1].clone())),
            Ok(Applied::Changed)
        );
        assert_eq!(
            book.apply(BookUpdate::Delta(updates[2].clone())),
            Err(OutOfSync::Gap)
        );
    }

    /// Ignores replies and other symbols and rejects malformed events.
    #[test]
    fn filters_frames() {
        assert!(
            parse_frame(r#"{"result":null,"id":1}"#, "BTCUSDT", false, 0)
                .unwrap()
                .is_none()
        );
        let raw = &frames(include_str!("../fixtures/binance/ws_spot_depth.json"))[0];
        assert!(parse_frame(raw, "ETHBTC", false, 0).unwrap().is_none());
        assert!(parse_frame(raw, "BNBBTC", true, 0).is_err());
        assert!(parse_frame(r#"{"code":1,"msg":"bad"}"#, "BTCUSDT", false, 0).is_err());
        assert!(parse_frame(r#"{"e":"depthUpdate","s":"BTCUSDT"}"#, "BTCUSDT", false, 0).is_err());
    }

    /// Decodes the diff events of one symbol for the fixture replay.
    struct FixtureDecoder {
        /// Native symbol.
        symbol: String,
        /// Whether the events are USD-M events.
        perp: bool,
    }

    impl crate::depth::Decode for FixtureDecoder {
        /// Converts one diff event into an increment.
        fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
            Ok(parse_frame(raw, &self.symbol, self.perp, now_ms)?
                .map(BookUpdate::Delta)
                .into_iter()
                .collect())
        }
    }

    /// Replays the shared Binance fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in crate::depth::fixtures::cases("binance") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let perp = perpetual(&instrument).unwrap();
            let mut decoder = FixtureDecoder {
                symbol: instrument.venue_market_id().to_owned(),
                perp,
            };
            let rule = if perp {
                SequenceRule::Chained
            } else {
                SequenceRule::Bridged
            };
            crate::depth::fixtures::replay(
                &name,
                &case,
                &mut decoder,
                &parse_snapshot,
                rule,
                LIVE_DEPTH,
            );
        }
    }
}
