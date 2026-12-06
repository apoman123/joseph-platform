// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! HTTP market gateway reading the Market service's public read models
//! (port of Python `adapters/market_http.HttpMarketDataGateway`).
//!
//! Selected by `JOSEPH_MARKET_GATEWAY=http`; the base URL is
//! `JOSEPH_MARKET_URL` (default `http://localhost:8000`). Requests carry no
//! credentials, as in Python.
//!
//! | Port method | Request | Cache |
//! | --- | --- | --- |
//! | `instrument` | `GET /v1/instruments?venue=<venue>&q=<native symbol>`, exact `instrument_id` match | 300 s per instrument |
//! | `quote` | `GET /v1/market/snapshot?instrument_id=` | none |
//! | `order_book` | `GET /v1/market/orderbook?instrument_id=&depth=` | none |
//! | `sessions` | `GET /v1/calendars/<calendar>/sessions?from_ms=&to_ms=`; `24x7` answers `[]` without a request | 1 h per calendar and window hours |
//! | `previous_close` | `GET /v1/candles?instrument_id=&tf=1d&limit=5`, close of the latest final bar | 5 min per instrument, failures not cached |
//!
//! Fail closed: a transport error, a timeout (5 s), a status other than
//! 200 (redirects are not followed), a body that is not JSON or a JSON
//! value that is not an object answers `Ok(None)`, so the risk gateway sees
//! UNKNOWN; nothing is fabricated. A body that is JSON but breaks the
//! contract (a missing required field, a bad decimal or an unknown enum
//! value) answers an error where Python raises; the core treats both the
//! same (unknown). Malformed session lists answer `Ok(None)` and are logged.

use std::collections::HashMap;
use std::future::Future;
use std::str::FromStr;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use joseph_execution_core::decimals;
use joseph_execution_core::domain::market::{
    BookView, CONTINUOUS_CALENDAR, InstrumentMeta, MarketQuote, TickStep, TradingSession,
};
use joseph_execution_core::enums::{AssetClass, FeedState, InstrumentStatus};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{MarketData, PortResult};
use rust_decimal::Decimal;
use serde_json::{Map, Value};

use crate::redact;

/// Default instrument metadata cache lifetime (Python `metadata_ttl_s`).
pub const METADATA_TTL: Duration = Duration::from_secs(300);
/// Trading calendars change rarely.
const SESSION_TTL: Duration = Duration::from_secs(3_600);
/// The previous close changes once a day but must pick up a new final bar
/// soon after it.
const CLOSE_TTL: Duration = Duration::from_secs(300);
/// Request timeout (Python's `httpx.AsyncClient(timeout=5.0)`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
/// One hour in milliseconds: windows within the same hours share a cache
/// entry.
const HOUR_MS: i64 = 3_600_000;

/// Failure to build the gateway.
#[derive(Debug, thiserror::Error)]
#[error("market gateway: {0}")]
pub struct GatewayBuildError(String);

/// Cache of the gateway, guarded by one lock.
#[derive(Default)]
struct Caches {
    /// Instrument metadata by id.
    meta: HashMap<String, (Instant, InstrumentMeta)>,
    /// Sessions by `(calendar, from hour, to hour)`.
    sessions: HashMap<(String, i64, i64), (Instant, Vec<TradingSession>)>,
    /// Previous closes by instrument.
    closes: HashMap<String, (Instant, Decimal)>,
}

/// Market gateway over the Market service's HTTP API.
pub struct HttpMarketData {
    /// Base URL without a trailing slash.
    base: String,
    /// HTTP client (connection pool) on [`Self::runtime`].
    client: reqwest::Client,
    /// Instrument metadata lifetime.
    metadata_ttl: Duration,
    /// Caches.
    caches: Mutex<Caches>,
    /// Runtime that drives the client; the port is blocking, so callers
    /// wait for its answers (from any thread, as the storage runtime).
    runtime: Option<tokio::runtime::Runtime>,
}

impl std::fmt::Debug for HttpMarketData {
    /// Writes the base URL.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpMarketData")
            .field("base", &self.base)
            .finish_non_exhaustive()
    }
}

impl Drop for HttpMarketData {
    /// Stops the runtime without waiting for its tasks, so the gateway may
    /// be dropped from inside another runtime.
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

/// Raises a contract violation of `what`.
fn contract(what: impl Into<String>) -> ExecutionError {
    ExecutionError::new(
        ErrorCode::Internal,
        format!("market engine response: {}", what.into()),
    )
}

/// Python `str(value)` of a JSON value.
fn py_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        other => other.to_string(),
    }
}

/// Python truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0),
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
    }
}

/// Python `int(str(value))`: an integer in decimal digits.
fn py_int(value: &Value, field: &str) -> PortResult<i64> {
    let text = py_str(value);
    let digits = text.trim().replace('_', "");
    i64::from_str(&digits).map_err(|_| contract(format!("{field} is not an integer")))
}

/// Python `decimals.to_decimal(value)`.
fn to_decimal(value: &Value, field: &str) -> PortResult<Decimal> {
    match value {
        Value::String(text) => decimals::parse(text),
        Value::Number(number) => decimals::parse(&number.to_string()),
        _ => Err(ExecutionError::new(
            ErrorCode::ValidationFailed,
            "unsupported numeric type",
        )),
    }
    .map_err(|_| contract(format!("{field} is not a decimal")))
}

/// Python `decimals.to_optional(value)`: absent for `None`, null and `""`.
fn to_optional(value: Option<&Value>, field: &str) -> PortResult<Option<Decimal>> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(other) => to_decimal(other, field).map(Some),
    }
}

/// Returns the required field `name` of `row`.
fn required<'a>(row: &'a Map<String, Value>, name: &str) -> PortResult<&'a Value> {
    row.get(name)
        .ok_or_else(|| contract(format!("missing {name}")))
}

/// Parses a contract tick ladder; steps sorted by `min_price`.
///
/// # Errors
///
/// A step without a decimal `min_price` or `tick_size`.
fn ladder(raw: Option<&Value>) -> PortResult<Vec<TickStep>> {
    let Some(Value::Array(steps)) = raw else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for step in steps {
        if let Value::Object(step) = step {
            out.push(TickStep {
                min_price: to_decimal(required(step, "min_price")?, "min_price")?,
                tick_size: to_decimal(required(step, "tick_size")?, "tick_size")?,
            });
        }
    }
    out.sort();
    Ok(out)
}

/// Parses a contract `Instrument` (Python `parse_instrument`).
///
/// # Errors
///
/// A missing precision field, a bad decimal or an unknown status.
pub fn parse_instrument(row: &Map<String, Value>) -> PortResult<InstrumentMeta> {
    let key = row.get("key").and_then(Value::as_object);
    let key_text = |name: &str, default: &str| {
        key.map_or_else(
            || default.to_owned(),
            |key| key.get(name).map_or_else(|| default.to_owned(), py_str),
        )
    };
    let status_raw = row
        .get("status")
        .map_or_else(|| "UNKNOWN".to_owned(), py_str);
    let status = InstrumentStatus::from_str(&status_raw)
        .map_err(|_| contract(format!("unknown instrument status {status_raw:?}")))?;
    let calendar = match row.get("calendar") {
        Some(value) if truthy(value) => py_str(value),
        _ => CONTINUOUS_CALENDAR.to_owned(),
    };
    let asset_class = row
        .get("asset_class")
        .and_then(|raw| AssetClass::from_str(&py_str(raw)).ok())
        .unwrap_or(AssetClass::Unknown);
    Ok(InstrumentMeta {
        instrument_id: py_str(required(row, "instrument_id")?),
        venue: key_text("venue", ""),
        tick_size: to_decimal(required(row, "tick_size")?, "tick_size")?,
        lot_size: to_decimal(required(row, "lot_size")?, "lot_size")?,
        min_qty: to_decimal(required(row, "min_qty")?, "min_qty")?,
        status,
        contract_multiplier: match row.get("contract_multiplier") {
            Some(value) => to_decimal(value, "contract_multiplier")?,
            None => Decimal::ONE,
        },
        min_notional: to_optional(row.get("min_notional"), "min_notional")?,
        max_qty: to_optional(row.get("max_qty"), "max_qty")?,
        max_leverage: to_optional(row.get("max_leverage"), "max_leverage")?,
        quote: key_text("quote", "USD"),
        calendar,
        listing_exchange: match row.get("listing_exchange") {
            None | Some(Value::Null) => None,
            Some(value) => Some(py_str(value)),
        },
        tick_ladder: ladder(row.get("tick_ladder"))?,
        price_limit_pct: to_optional(row.get("price_limit_pct"), "price_limit_pct")?,
        board_lot: to_optional(row.get("board_lot"), "board_lot")?,
        asset_class,
    })
}

/// Parses a contract `MarketSnapshot` (Python `parse_snapshot`); a snapshot
/// flagged stale is reported as STALE.
///
/// # Errors
///
/// A missing `instrument_id`, an unknown feed state, a bad time or price.
pub fn parse_snapshot(body: &Map<String, Value>) -> PortResult<MarketQuote> {
    let state_raw = body
        .get("feed_state")
        .map_or_else(|| "UNAVAILABLE".to_owned(), py_str);
    let mut feed_state = FeedState::from_str(&state_raw)
        .map_err(|_| contract(format!("unknown feed state {state_raw:?}")))?;
    if body.get("stale").is_some_and(truthy) {
        feed_state = FeedState::Stale;
    }
    let as_of_ms = match body.get("as_of_ms") {
        Some(value) => py_int(value, "as_of_ms")?,
        None => 0,
    };
    Ok(MarketQuote {
        instrument_id: py_str(required(body, "instrument_id")?),
        feed_state,
        as_of_ms,
        mark: to_optional(body.get("mark"), "mark")?,
        last: to_optional(body.get("last"), "last")?,
        best_bid: to_optional(body.get("best_bid"), "best_bid")?,
        best_ask: to_optional(body.get("best_ask"), "best_ask")?,
    })
}

/// Parses book level pairs in the order given; empty when `raw` is not a
/// list.
///
/// # Errors
///
/// A level that is not a `[price, quantity]` pair of decimals.
fn levels(raw: Option<&Value>, side: &str) -> PortResult<Vec<(Decimal, Decimal)>> {
    let Some(Value::Array(rows)) = raw else {
        return Ok(Vec::new());
    };
    rows.iter()
        .map(|level| match level.as_array().map(Vec::as_slice) {
            Some([price, qty]) => Ok((to_decimal(price, side)?, to_decimal(qty, side)?)),
            _ => Err(contract(format!("{side} level is not a pair"))),
        })
        .collect()
}

/// Parses a contract `OrderBook` (Python `parse_book`); a book without a
/// `stale` flag counts as stale.
///
/// # Errors
///
/// A missing `instrument_id`, a bad level or time.
pub fn parse_book(body: &Map<String, Value>) -> PortResult<BookView> {
    Ok(BookView {
        instrument_id: py_str(required(body, "instrument_id")?),
        bids: levels(body.get("bids"), "bids")?,
        asks: levels(body.get("asks"), "asks")?,
        as_of_ms: match body.get("snapshot_ts_ms") {
            Some(value) => py_int(value, "snapshot_ts_ms")?,
            None => 0,
        },
        stale: body.get("stale").is_none_or(truthy),
    })
}

/// Parses a contract `SessionList` (Python `parse_sessions`), in open
/// order.
///
/// # Errors
///
/// `sessions` that is not a list, or a session without a field or with a
/// time that is not an integer.
pub fn parse_sessions(body: &Map<String, Value>) -> PortResult<Vec<TradingSession>> {
    let Value::Array(rows) = required(body, "sessions")? else {
        return Err(contract("sessions must be a list"));
    };
    let mut parsed = Vec::with_capacity(rows.len());
    for row in rows {
        let Value::Object(row) = row else {
            return Err(contract("a session is not an object"));
        };
        parsed.push(TradingSession {
            day: py_str(required(row, "day")?),
            open_ms: py_int(required(row, "open_ms")?, "open_ms")?,
            close_ms: py_int(required(row, "close_ms")?, "close_ms")?,
        });
    }
    parsed.sort_by_key(|session| session.open_ms);
    Ok(parsed)
}

/// Finds the close of the latest final bar of a `CandleBatch` (Python
/// `parse_previous_close`); `None` without a final bar or with a close
/// that is not a decimal.
///
/// # Errors
///
/// A final bar whose `start_ms` is not an integer.
pub fn parse_previous_close(body: &Map<String, Value>) -> PortResult<Option<Decimal>> {
    let Some(Value::Array(rows)) = body.get("candles") else {
        return Ok(None);
    };
    let mut latest: Option<(i64, &Value)> = None;
    for row in rows {
        let Value::Object(row) = row else { continue };
        let Some(close) = row.get("close") else {
            continue;
        };
        if !row.get("is_final").is_some_and(truthy) {
            continue;
        }
        let start = match row.get("start_ms") {
            Some(value) => py_int(value, "start_ms")?,
            None => 0,
        };
        // `max` keeps the first of equal keys.
        if latest.is_none_or(|(best, _)| start > best) {
            latest = Some((start, close));
        }
    }
    Ok(latest.and_then(|(_, close)| to_decimal(close, "close").ok()))
}

impl HttpMarketData {
    /// Returns a gateway for the Market service at `base_url` with the
    /// Python defaults (5 s timeout, 300 s metadata cache).
    ///
    /// # Errors
    ///
    /// The runtime or the HTTP client cannot be created.
    pub fn new(base_url: &str) -> Result<Self, GatewayBuildError> {
        Self::with_options(base_url, REQUEST_TIMEOUT, METADATA_TTL)
    }

    /// Returns a gateway with a request `timeout` and an instrument
    /// metadata lifetime `metadata_ttl`.
    ///
    /// # Errors
    ///
    /// The runtime or the HTTP client cannot be created.
    pub fn with_options(
        base_url: &str,
        timeout: Duration,
        metadata_ttl: Duration,
    ) -> Result<Self, GatewayBuildError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("execution-market-http")
            .enable_all()
            .build()
            .map_err(|err| GatewayBuildError(format!("runtime: {err}")))?;
        let client = {
            let _entered = runtime.enter();
            reqwest::Client::builder()
                .timeout(timeout)
                .connect_timeout(timeout)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|err| GatewayBuildError(format!("client: {err}")))?
        };
        Ok(Self {
            base: base_url.trim_end_matches('/').to_owned(),
            client,
            metadata_ttl,
            caches: Mutex::new(Caches::default()),
            runtime: Some(runtime),
        })
    }

    /// Returns the base URL.
    pub fn base_url(&self) -> &str {
        &self.base
    }

    /// Locks the caches.
    fn caches(&self) -> std::sync::MutexGuard<'_, Caches> {
        self.caches.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `fut` on the gateway runtime and waits for its output; `None`
    /// when the runtime is gone.
    fn block<F>(&self, fut: F) -> Option<F::Output>
    where
        F: Future + Send + 'static,
        F::Output: Send + 'static,
    {
        let handle = self.runtime.as_ref()?.handle();
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        handle.spawn(async move {
            // The receiver only disappears when the caller gave up.
            let _ = sender.send(fut.await);
        });
        receiver.recv().ok()
    }

    /// GETs `path` with `params` and parses a JSON object (Python `_get`).
    ///
    /// Returns `None` on a transport error, a status other than 200, a
    /// body that is not JSON or a JSON value that is not an object;
    /// transport errors and bodies that are not JSON are logged.
    fn get(&self, path: &str, params: &[(&str, String)]) -> Option<Map<String, Value>> {
        let request = self
            .client
            .get(format!("{}{path}", self.base))
            .query(params);
        let log_path = path.to_owned();
        let outcome = self.block(async move {
            let response = match request.send().await {
                Ok(response) => response,
                Err(err) => return Err(transport_class(&err)),
            };
            if response.status().as_u16() != 200 {
                return Ok(None);
            }
            match response.bytes().await {
                Ok(body) => Ok(Some(body)),
                Err(err) => Err(transport_class(&err)),
            }
        })?;
        let body = match outcome {
            Ok(Some(body)) => body,
            Ok(None) => return None,
            Err(class) => {
                redact::log(
                    "WARNING",
                    &format!("market engine {log_path} failed: {class}"),
                );
                return None;
            }
        };
        match serde_json::from_slice::<Value>(&body) {
            Ok(Value::Object(map)) => Some(map),
            Ok(_) => None,
            Err(_) => {
                redact::log(
                    "WARNING",
                    &format!("market engine {log_path} returned a body that is not JSON"),
                );
                None
            }
        }
    }
}

/// Returns the error class of a transport failure (never the URL).
fn transport_class(err: &reqwest::Error) -> &'static str {
    if err.is_timeout() {
        "timeout"
    } else if err.is_connect() {
        "connect"
    } else if err.is_body() || err.is_decode() {
        "body"
    } else {
        "request"
    }
}

impl MarketData for HttpMarketData {
    /// Fetches instrument metadata (cached for the metadata lifetime);
    /// `None` when the request fails or no instrument matches exactly.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        if let Some((at, meta)) = self.caches().meta.get(instrument_id)
            && at.elapsed() < self.metadata_ttl
        {
            return Ok(Some(meta.clone()));
        }
        // Canonical ids are `venue:kind:symbol`; the instrument search takes
        // the venue and the native symbol, and may return near matches.
        let (venue, symbol) = instrument_id.split_once(':').unwrap_or((instrument_id, ""));
        let native = symbol.split_once(':').map_or("", |(_, native)| native);
        let Some(body) = self.get(
            "/v1/instruments",
            &[("venue", venue.to_owned()), ("q", native.to_owned())],
        ) else {
            return Ok(None);
        };
        let Some(Value::Array(rows)) = body.get("instruments") else {
            return Ok(None);
        };
        for row in rows {
            let Value::Object(row) = row else { continue };
            if row.get("instrument_id").and_then(Value::as_str) == Some(instrument_id) {
                let meta = parse_instrument(row)?;
                self.caches()
                    .meta
                    .insert(instrument_id.to_owned(), (Instant::now(), meta.clone()));
                return Ok(Some(meta));
            }
        }
        Ok(None)
    }

    /// Fetches the latest snapshot; `None` when the request fails.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        self.get(
            "/v1/market/snapshot",
            &[("instrument_id", instrument_id.to_owned())],
        )
        .map(|body| parse_snapshot(&body))
        .transpose()
    }

    /// Fetches the reconciled order book; `None` when the request fails.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        self.get(
            "/v1/market/orderbook",
            &[
                ("instrument_id", instrument_id.to_owned()),
                ("depth", depth.to_string()),
            ],
        )
        .map(|body| parse_book(&body))
        .transpose()
    }

    /// Reads the sessions of `calendar` (cached for an hour); empty for
    /// `24x7`, `None` on failure or a malformed list.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        if calendar == CONTINUOUS_CALENDAR {
            return Ok(Some(Vec::new()));
        }
        let key = (
            calendar.to_owned(),
            start_ms.div_euclid(HOUR_MS),
            end_ms.div_euclid(HOUR_MS),
        );
        if let Some((at, sessions)) = self.caches().sessions.get(&key)
            && at.elapsed() < SESSION_TTL
        {
            return Ok(Some(sessions.clone()));
        }
        let Some(body) = self.get(
            &format!("/v1/calendars/{calendar}/sessions"),
            &[
                ("from_ms", start_ms.to_string()),
                ("to_ms", end_ms.to_string()),
            ],
        ) else {
            return Ok(None);
        };
        let Ok(parsed) = parse_sessions(&body) else {
            redact::log("WARNING", &format!("malformed session list for {calendar}"));
            return Ok(None);
        };
        self.caches()
            .sessions
            .insert(key, (Instant::now(), parsed.clone()));
        Ok(Some(parsed))
    }

    /// Reads the last final daily candle close (cached 5 minutes); `None`
    /// on failure or without a final daily bar (failures are not cached).
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        if let Some((at, close)) = self.caches().closes.get(instrument_id)
            && at.elapsed() < CLOSE_TTL
        {
            return Ok(Some(*close));
        }
        let close = match self.get(
            "/v1/candles",
            &[
                ("instrument_id", instrument_id.to_owned()),
                ("tf", "1d".to_owned()),
                ("limit", "5".to_owned()),
            ],
        ) {
            Some(body) => parse_previous_close(&body)?,
            None => None,
        };
        if let Some(close) = close {
            self.caches()
                .closes
                .insert(instrument_id.to_owned(), (Instant::now(), close));
        }
        Ok(close)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns the object of `value`.
    fn object(value: Value) -> Map<String, Value> {
        match value {
            Value::Object(map) => map,
            _ => panic!("not an object"),
        }
    }

    /// Parses an instrument with every optional field, and the defaults.
    #[test]
    fn parses_instruments_like_python() {
        let full = parse_instrument(&object(json!({
            "instrument_id": "mock:stock:ACME",
            "key": {"venue": "mock", "quote": "USD"},
            "tick_size": "0.01", "lot_size": "1", "min_qty": "1",
            "status": "TRADING", "contract_multiplier": "1",
            "min_notional": "", "max_qty": "1000000", "max_leverage": null,
            "calendar": "XNYS", "listing_exchange": "XNYS",
            "tick_ladder": [
                {"min_price": "1", "tick_size": "0.01"},
                {"min_price": "0", "tick_size": "0.0001"}
            ],
            "price_limit_pct": "10", "board_lot": "1000", "asset_class": "EQUITY"
        })))
        .unwrap();
        assert_eq!(full.venue, "mock");
        assert_eq!(full.calendar, "XNYS");
        assert_eq!(full.min_notional, None);
        assert_eq!(full.max_qty, Some(Decimal::from(1_000_000)));
        assert_eq!(full.tick_ladder[0].min_price, Decimal::ZERO);
        assert_eq!(full.asset_class, AssetClass::Equity);
        let bare = parse_instrument(&object(json!({
            "instrument_id": "x:perp:Y", "tick_size": 0.5, "lot_size": "1",
            "min_qty": "1", "calendar": "", "asset_class": "SPACESHIP"
        })))
        .unwrap();
        assert_eq!(bare.status, InstrumentStatus::Unknown);
        assert_eq!(bare.quote, "USD");
        assert_eq!(bare.venue, "");
        assert_eq!(bare.calendar, CONTINUOUS_CALENDAR);
        assert_eq!(bare.tick_size, Decimal::new(5, 1));
        assert_eq!(bare.asset_class, AssetClass::Unknown);
        assert!(
            parse_instrument(&object(json!({"instrument_id": "x", "tick_size": "1"}))).is_err()
        );
        assert!(
            parse_instrument(&object(json!({
                "instrument_id": "x", "tick_size": "1", "lot_size": "1", "min_qty": "1",
                "status": "OPEN"
            })))
            .is_err()
        );
    }

    /// Stale snapshots and books, integer times and level pairs.
    #[test]
    fn parses_snapshots_and_books_like_python() {
        let quote = parse_snapshot(&object(json!({
            "instrument_id": "mock:perp:BTCUSD", "feed_state": "DEMO",
            "as_of_ms": "17", "mark": "95000", "stale": true
        })))
        .unwrap();
        assert_eq!(quote.feed_state, FeedState::Stale);
        assert_eq!(quote.as_of_ms, 17);
        assert_eq!(quote.best_bid, None);
        let default = parse_snapshot(&object(json!({"instrument_id": "i"}))).unwrap();
        assert_eq!(default.feed_state, FeedState::Unavailable);
        assert!(parse_snapshot(&object(json!({"instrument_id": "i", "as_of_ms": 1.5}))).is_err());
        let book = parse_book(&object(json!({
            "instrument_id": "i", "bids": [["1", "2"]], "asks": [], "snapshot_ts_ms": 5
        })))
        .unwrap();
        assert!(book.stale, "a book without a stale flag counts as stale");
        assert_eq!(book.bids, vec![(Decimal::ONE, Decimal::TWO)]);
        assert!(parse_book(&object(json!({"instrument_id": "i", "bids": [["1"]]}))).is_err());
    }

    /// Sessions sort by open; the previous close is the latest final bar.
    #[test]
    fn parses_sessions_and_closes_like_python() {
        let sessions = parse_sessions(&object(json!({"sessions": [
            {"day": "2026-01-03", "open_ms": 30, "close_ms": 40},
            {"day": "2026-01-02", "open_ms": "10", "close_ms": 20}
        ]})))
        .unwrap();
        assert_eq!(sessions[0].day, "2026-01-02");
        assert!(parse_sessions(&object(json!({"sessions": {}}))).is_err());
        assert!(parse_sessions(&object(json!({}))).is_err());
        let close = parse_previous_close(&object(json!({"candles": [
            {"start_ms": 1, "close": "10", "is_final": true},
            {"start_ms": 3, "close": "30", "is_final": false},
            {"start_ms": 2, "close": "20", "is_final": true}
        ]})))
        .unwrap();
        assert_eq!(close, Some(Decimal::from(20)));
        let none = parse_previous_close(&object(json!({"candles": [
            {"start_ms": 1, "close": "10", "is_final": false}
        ]})))
        .unwrap();
        assert_eq!(none, None);
        let bad = parse_previous_close(&object(json!({"candles": [
            {"start_ms": 1, "close": "x", "is_final": true}
        ]})))
        .unwrap();
        assert_eq!(bad, None);
    }
}
