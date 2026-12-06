// SPDX-License-Identifier: MIT
//! MEXC USDT perpetual L2 order books.
//!
//! The futures `sub.depth` channel pushes increments only, each covering
//! versions `begin..=end`, so the live book follows MEXC's documented
//! procedure: buffer the first push, fetch `GET /api/v1/contract/depth/{symbol}`
//! until its `version` reaches the push, then apply the pushes under the
//! bridged rule (pushes ending at or before the version are old; a push
//! starting after the version plus one is a gap). Quantities are contracts
//! and are converted to base units with the contract's `contractSize`.
//! [MEXC futures WebSocket](https://www.mexc.com/api-docs/futures/websocket-api)
//! · [MEXC incremental depth](https://www.mexc.com/api-docs/futures/websocket-api/incremental-order-book-maintenance-mechanism)
//! · [MEXC contract depth](https://www.mexc.com/api-docs/futures/market-endpoints/get-contract-s-depth-information)

use crate::{
    depth::{Decode, level, live, rest_book},
    http::{self, MAX_RESPONSE_BYTES},
    mexc::parse_detail,
    normalize::number_decimal,
    ws,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Instrument, MarketType, OrderBook, Source, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError,
    book::{BookDelta, BookSnapshot, BookUpdate, Level, SequenceRule},
    books::{BookCapabilities, BookPort, BookStream},
};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

/// Levels per side requested for the snapshot that seeds a live book.
const LIVE_DEPTH: usize = 1_000;
/// Most levels per side one REST request returns.
const SNAPSHOT_DEPTH: usize = 1_000;
/// Application heartbeat; MEXC closes a connection without pings for a minute.
const PING: &str = r#"{"method":"ping"}"#;
/// Period between heartbeats.
const PING_EVERY: Duration = Duration::from_secs(15);
/// Longest silence tolerated; pongs arrive at least every heartbeat.
const IDLE: Duration = Duration::from_secs(60);
/// Snapshot attempts before a live book gives up on a lagging snapshot.
const SNAPSHOT_TRIES: usize = 3;
/// Delay between snapshot attempts.
const SNAPSHOT_RETRY: Duration = Duration::from_millis(250);
/// Largest contract-detail response accepted.
const MAX_DETAIL_BYTES: usize = 256 * 1024;
/// MEXC code for requests that are too frequent.
const TOO_FREQUENT: i64 = 510;
/// MEXC codes for a contract that does not exist or is not activated.
const UNKNOWN_CONTRACT: [i64; 2] = [1001, 1002];
/// Snapshot provenance label.
const REST: Source = Source::new(Venue::Mexc, Transport::Rest);
/// Live book provenance label.
const WS: Source = Source::new(Venue::Mexc, Transport::WebSocket);

/// Public MEXC futures REST origin and JSON WebSocket URL.
#[derive(Clone)]
pub struct MexcBookEndpoints {
    /// HTTP origin serving `/api/v1/contract/*`.
    pub rest: String,
    /// Futures WebSocket URL with JSON pushes.
    pub ws: String,
}

impl Default for MexcBookEndpoints {
    /// Uses the public production endpoints, which require no credentials.
    fn default() -> Self {
        Self {
            rest: "https://contract.mexc.com".into(),
            ws: "wss://contract.mexc.com/edge".into(),
        }
    }
}

/// Returns the native contract symbol of `instrument` after checking that it
/// is a MEXC perpetual such as `BTC_USDT`. Others return InvalidRequest.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let well_formed = id.len() <= 32
        && id.split_once('_').is_some_and(|(base, quote)| {
            [base, quote].iter().all(|part| {
                !part.is_empty()
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
            })
        });
    if instrument.venue() == Venue::Mexc
        && instrument.market_type() == MarketType::Perp
        && well_formed
    {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid MEXC contract ID"))
    }
}

/// REST access and the contract-size cache, shared with live streams.
struct Rest {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// HTTP origin without a trailing slash.
    origin: String,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Base units per contract, keyed by native symbol.
    sizes: Mutex<HashMap<String, Decimal>>,
}

impl Rest {
    /// Returns the base units per contract of `native`, loading them once.
    async fn contract_size(&self, native: &str) -> Result<Decimal, MarketError> {
        if let Some(size) = self
            .sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(native)
        {
            return Ok(*size);
        }
        let url = format!("{}/api/v1/contract/detail", self.origin);
        let request = self.http.get(url).query(&[("symbol", native)]);
        let reply = http::send(request, MAX_DETAIL_BYTES).await?;
        let size = parse_detail(reply.status, &reply.body, native)?;
        self.sizes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(native.to_owned(), size);
        Ok(size)
    }

    /// Fetches a depth snapshot of `native` with `limit` levels per side,
    /// converting contracts with `size`.
    async fn snapshot(
        &self,
        native: &str,
        size: Decimal,
        limit: usize,
    ) -> Result<BookSnapshot, MarketError> {
        let url = format!("{}/api/v1/contract/depth/{native}", self.origin);
        let request = self.http.get(url).query(&[("limit", limit.to_string())]);
        let reply = http::send(request, MAX_RESPONSE_BYTES).await?;
        parse_snapshot(reply.status, &reply.body, self.clock.now_ms(), size)
    }
}

/// Builds MEXC order books from depth snapshots and the `sub.depth` channel.
pub struct MexcBook {
    /// REST client and cache.
    rest: Arc<Rest>,
    /// Configured venue endpoints.
    endpoints: MexcBookEndpoints,
}

impl MexcBook {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: MexcBookEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            rest: Arc::new(Rest {
                http: http::client()?,
                origin: endpoints.rest.trim_end_matches('/').to_owned(),
                clock,
                sizes: Mutex::default(),
            }),
            endpoints,
        })
    }

    /// Fetches a REST book of `instrument` with `depth` levels per side.
    async fn rest_book(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> Result<OrderBook, MarketError> {
        let native = symbol(&instrument)?;
        let size = self.rest.contract_size(native).await?;
        let snapshot = self.rest.snapshot(native, size, depth).await?;
        Ok(rest_book(&instrument, REST, snapshot, depth))
    }

    /// Subscribes to the depth pushes of `instrument`, seeds them with a
    /// snapshot that reaches the first push and returns snapshot then pushes.
    async fn open_book(&self, instrument: Instrument) -> Result<BookStream, MarketError> {
        let native = symbol(&instrument)?.to_owned();
        let size = self.rest.contract_size(&native).await?;
        let subscribe = serde_json::json!({"method": "sub.depth", "param": {"symbol": native}});
        let channel = ws::Channel {
            url: self.endpoints.ws.clone(),
            subscribe: Some(subscribe.to_string()),
            keepalive: Some((PING, PING_EVERY)),
            idle: IDLE,
        };
        let mut pushes = live(
            channel,
            Vec::new(),
            Decoder::new(&native, size),
            self.rest.clock.clone(),
        )
        .await?;
        let rest = self.rest.clone();
        Ok(Box::pin(async_stream::try_stream! {
            let first = loop {
                match pushes.next().await {
                    Some(update) => {
                        if let BookUpdate::Delta(delta) = update? {
                            break delta;
                        }
                    }
                    None => {
                        Err::<(), _>(MarketError::Disconnected)?;
                        return;
                    }
                }
            };
            let reaches = |snapshot: &BookSnapshot| {
                snapshot
                    .sequence
                    .is_some_and(|version| version.saturating_add(1) >= first.first)
            };
            let mut snapshot = rest.snapshot(&native, size, LIVE_DEPTH).await?;
            for _ in 1..SNAPSHOT_TRIES {
                if reaches(&snapshot) {
                    break;
                }
                tokio::time::sleep(SNAPSHOT_RETRY).await;
                snapshot = rest.snapshot(&native, size, LIVE_DEPTH).await?;
            }
            if !reaches(&snapshot) {
                Err::<(), _>(MarketError::Unavailable)?;
            }
            yield BookUpdate::Snapshot(snapshot);
            yield BookUpdate::Delta(first);
            while let Some(update) = pushes.next().await {
                yield update?;
            }
        }))
    }
}

impl BookPort for MexcBook {
    /// Serves USDT perpetual books under the bridged rule.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        symbol(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::Bridged,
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

    /// Opens the live depth pushes of `instrument`.
    fn connect_book(
        &self,
        instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(self.open_book(instrument))
    }
}

/// Parses a decimal given as a JSON number or text.
fn decimal(value: &Value) -> Result<Decimal, MarketError> {
    match value {
        Value::Number(number) => number_decimal(number),
        Value::String(text) => crate::depth::text_decimal(text),
        _ => Err(MarketError::Unavailable),
    }
}

/// Parses `[price, contracts, orders]` rows into base-unit levels with
/// contract `size`.
fn levels(rows: &Value, size: Decimal) -> Result<Vec<Level>, MarketError> {
    rows.as_array()
        .ok_or(MarketError::Unavailable)?
        .iter()
        .map(|row| match row.as_array().map(Vec::as_slice) {
            Some([price, contracts, ..]) => {
                let quantity = decimal(contracts)?
                    .checked_mul(size)
                    .ok_or(MarketError::Unavailable)?;
                level(decimal(price)?, quantity)
            }
            _ => Err(MarketError::Unavailable),
        })
        .collect()
}

/// Parses a depth reply with HTTP `status` and `body` received at `now_ms`,
/// converting contracts with `size`. Code 510 returns RateLimited, codes
/// 1001 and 1002 InvalidRequest, and other failures Unavailable.
pub(crate) fn parse_snapshot(
    status: u16,
    body: &[u8],
    now_ms: u64,
    size: Decimal,
) -> Result<BookSnapshot, MarketError> {
    let reply: Value = serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)?;
    match reply["code"].as_i64() {
        Some(0) if reply["success"] == true && status == 200 => {}
        Some(TOO_FREQUENT) => return Err(MarketError::RateLimited),
        Some(code) if UNKNOWN_CONTRACT.contains(&code) => {
            return Err(MarketError::InvalidRequest(
                "instrument is not listed by the venue",
            ));
        }
        _ => return Err(MarketError::Unavailable),
    }
    let data = &reply["data"];
    Ok(BookSnapshot {
        bids: levels(&data["bids"], size)?,
        asks: levels(&data["asks"], size)?,
        sequence: Some(data["version"].as_u64().ok_or(MarketError::Unavailable)?),
        venue_ts_ms: data["timestamp"].as_u64().unwrap_or(now_ms),
        received_at_ms: now_ms,
        checksum: None,
    })
}

/// Decodes the `push.depth` messages of one contract.
pub(crate) struct Decoder {
    /// Native contract symbol.
    symbol: String,
    /// Base units per contract.
    size: Decimal,
}

impl Decoder {
    /// Creates a decoder of the pushes of `symbol` with contract `size`.
    pub(crate) fn new(symbol: &str, size: Decimal) -> Self {
        Self {
            symbol: symbol.to_owned(),
            size,
        }
    }
}

impl Decode for Decoder {
    /// Converts a `push.depth` message to an increment covering versions
    /// `begin..=end` (or its single `version`). Pongs, acknowledgements and
    /// other symbols yield nothing; `rs.error` is InvalidRequest and a
    /// malformed push Unavailable.
    fn frame(&mut self, raw: &str, now_ms: u64) -> Result<Vec<BookUpdate>, MarketError> {
        let frame: Value = serde_json::from_str(raw).map_err(|_| MarketError::Unavailable)?;
        match frame["channel"].as_str() {
            Some("push.depth") if frame["symbol"] == self.symbol.as_str() => {}
            Some("rs.error") => {
                return Err(MarketError::InvalidRequest(
                    "instrument is not listed by the venue",
                ));
            }
            _ => return Ok(Vec::new()),
        }
        let data = &frame["data"];
        let version = data["version"].as_u64().ok_or(MarketError::Unavailable)?;
        let first = match &data["begin"] {
            Value::Null => version,
            begin => begin.as_u64().ok_or(MarketError::Unavailable)?,
        };
        let last = match &data["end"] {
            Value::Null => version,
            end => end.as_u64().ok_or(MarketError::Unavailable)?,
        };
        Ok(vec![BookUpdate::Delta(BookDelta {
            first,
            last,
            prev: None,
            bids: levels(&data["bids"], self.size)?,
            asks: levels(&data["asks"], self.size)?,
            venue_ts_ms: frame["ts"].as_u64().ok_or(MarketError::Unavailable)?,
            received_at_ms: now_ms,
            checksum: None,
        })])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::depth::fixtures;

    /// Replays the shared MEXC fixtures.
    #[test]
    fn replays_shared_fixtures() {
        for (name, case) in fixtures::cases("mexc") {
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            let size: Decimal = case["params"]["contract_size"]
                .as_str()
                .unwrap()
                .parse()
                .unwrap();
            fixtures::replay(
                &name,
                &case,
                &mut Decoder::new(symbol(&instrument).unwrap(), size),
                &|status, body, now_ms| parse_snapshot(status, body, now_ms, size),
                SequenceRule::Bridged,
                LIVE_DEPTH,
            );
        }
    }

    /// Maps failures, single-version pushes and malformed IDs.
    #[test]
    fn maps_failures() {
        let size = Decimal::ONE;
        assert!(matches!(
            parse_snapshot(200, br#"{"success":false,"code":1002}"#, 0, size),
            Err(MarketError::InvalidRequest(_))
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"success":false,"code":510}"#, 0, size),
            Err(MarketError::RateLimited)
        ));
        assert!(matches!(
            parse_snapshot(200, br#"{"success":false,"code":9999}"#, 0, size),
            Err(MarketError::Unavailable)
        ));
        let mut decoder = Decoder::new("BTC_USDT", size);
        let single = decoder
            .frame(
                r#"{"symbol":"BTC_USDT","channel":"push.depth","ts":5,"data":{"asks":[],"bids":[[1.5,"2",1]],"version":7}}"#,
                9,
            )
            .unwrap();
        let BookUpdate::Delta(delta) = &single[0] else {
            panic!("expected an increment");
        };
        assert_eq!((delta.first, delta.last, delta.venue_ts_ms), (7, 7, 5));
        assert!(
            decoder
                .frame(r#"{"channel":"pong","data":1}"#, 0)
                .unwrap()
                .is_empty()
        );
        for bad in ["mexc:spot:BTC_USDT", "mexc:perp:BTCUSDT"] {
            assert!(symbol(&bad.parse().unwrap()).is_err(), "{bad}");
        }
    }
}
