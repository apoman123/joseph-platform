// SPDX-License-Identifier: MIT
//! Bitget USDT-FUTURES ticker snapshots, field for field as the Python
//! adapter's `fetch_snapshot`.
//!
//! A snapshot reads `GET /api/v2/mix/market/ticker`: last, mark and index
//! prices, the best bid and ask, 24-hour statistics (`change24h` is a
//! fraction), the predicted funding rate and open interest (`holdingAmount`
//! in base units, valued at the mark). The funding interval comes from the
//! `contracts` list, loaded once and reloaded hourly, which also decides
//! whether the perpetual is listed.
//! [Bitget ticker](https://www.bitget.com/api-doc/contract/market/Get-Ticker)
//! · [Bitget contracts](https://www.bitget.com/api-doc/contract/market/Get-All-Symbols-Contracts)

use crate::{
    http::{self, MAX_RESPONSE_BYTES},
    normalize::number_decimal,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument, MarketType, Venue};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort},
};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Product type of the USDT-margined perpetuals.
const PRODUCT: &str = "USDT-FUTURES";
/// Path prefix of the mix market endpoints.
const PREFIX: &str = "/api/v2/mix/market";
/// Age after which the contracts list is reloaded.
const CATALOG_TTL: Duration = Duration::from_secs(3_600);
/// Shortest interval between reloads caused by an unknown symbol.
const MISS_RELOAD: Duration = Duration::from_secs(60);
/// Funding interval Python assumes when a contract publishes none.
const DEFAULT_INTERVAL_HOURS: f64 = 8.0;
/// Provenance label of every snapshot part.
const SOURCE: &str = "bitget.rest";

/// Public Bitget REST origin.
#[derive(Clone)]
pub struct BitgetTickerEndpoints {
    /// HTTP origin serving `/api/v2/mix/market/*`.
    pub rest: String,
}

impl Default for BitgetTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://api.bitget.com".into(),
        }
    }
}

/// Loaded perpetuals: funding interval in hours by native symbol.
type Catalog = (Instant, HashMap<String, f64>);

/// Bitget ticker snapshots with a cached contracts list.
pub struct BitgetTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured origin.
    endpoints: BitgetTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Contracts list and its load time.
    catalog: Mutex<Option<Catalog>>,
}

/// Returns the native symbol of a Bitget perpetual `instrument`, or
/// InvalidRequest for other venues, market types or symbol syntax.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let valid = instrument.venue() == Venue::Bitget
        && instrument.market_type() == MarketType::Perp
        && (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit());
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest(
            "invalid Bitget perpetual symbol",
        ))
    }
}

impl BitgetTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: BitgetTickerEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            catalog: Mutex::new(None),
        })
    }

    /// Fetches `path` with `query` and returns its JSON body; HTTP errors
    /// return Unavailable and throttles RateLimited.
    async fn get(&self, path: &str, query: &[(&str, &str)]) -> Result<Value, MarketError> {
        let url = format!("{}{path}", self.endpoints.rest.trim_end_matches('/'));
        let reply = http::send(self.http.get(url).query(query), MAX_RESPONSE_BYTES).await?;
        if !(200..300).contains(&reply.status) {
            return Err(MarketError::Unavailable);
        }
        serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)
    }

    /// Returns the funding interval of the listed perpetual `native`,
    /// loading the contracts list when it is missing or old, and once more
    /// for an unknown symbol. Returns InvalidRequest when it is not listed.
    async fn interval_hours(&self, native: &str) -> Result<f64, MarketError> {
        let cached = {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            catalog
                .as_ref()
                .map(|(at, rows)| (at.elapsed(), rows.get(native).copied()))
        };
        match cached {
            Some((age, Some(hours))) if age < CATALOG_TTL => return Ok(hours),
            Some((age, None)) if age < MISS_RELOAD => {
                return Err(MarketError::InvalidRequest(
                    "instrument is not listed by the venue",
                ));
            }
            _ => {}
        }
        let body = self
            .get(&format!("{PREFIX}/contracts"), &[("productType", PRODUCT)])
            .await?;
        let rows = parse_contracts(&body)?;
        let found = rows.get(native).copied();
        *self.catalog.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), rows));
        found.ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))
    }

    /// Fetches the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let native = symbol(instrument)?;
        let interval = self.interval_hours(native).await?;
        let body = self
            .get(
                &format!("{PREFIX}/ticker"),
                &[("symbol", native), ("productType", PRODUCT)],
            )
            .await?;
        let row = body
            .get("data")
            .and_then(Value::as_array)
            .and_then(|rows| rows.first())
            .ok_or(MarketError::Unavailable)?;
        parse_ticker(instrument, interval, row, self.clock.now_ms())
    }
}

impl SnapshotPort for BitgetTicker {
    /// Returns the ticker snapshot of a listed Bitget perpetual.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Parses a `contracts` reply into the funding interval of each perpetual,
/// as Python's `float(fundInterval or 8)` (an interval of 0 counts as 8).
pub(crate) fn parse_contracts(body: &Value) -> Result<HashMap<String, f64>, MarketError> {
    let rows = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    let mut contracts = HashMap::new();
    for row in rows {
        if row.get("symbolType").and_then(Value::as_str) != Some("perpetual") {
            continue;
        }
        let native = row
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or(MarketError::Unavailable)?;
        let hours = match row.get("fundInterval") {
            None | Some(Value::Null) => DEFAULT_INTERVAL_HOURS,
            Some(Value::String(text)) if text.is_empty() => DEFAULT_INTERVAL_HOURS,
            Some(Value::String(text)) => text
                .trim()
                .parse::<f64>()
                .map_err(|_| MarketError::Unavailable)?,
            Some(Value::Number(number)) => number.as_f64().ok_or(MarketError::Unavailable)?,
            Some(_) => return Err(MarketError::Unavailable),
        };
        let hours = if hours == 0.0 {
            DEFAULT_INTERVAL_HOURS
        } else {
            hours
        };
        contracts.insert(native.to_owned(), hours);
    }
    Ok(contracts)
}

/// Builds the snapshot of `instrument` from a ticker `row` received at
/// `now_ms`, with `interval_hours` between fundings.
pub(crate) fn parse_ticker(
    instrument: &Instrument,
    interval_hours: f64,
    row: &Value,
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let field = |name: &str| py_decimal(row.get(name));
    let mark = field("markPrice")?;
    let held = field("holdingAmount")?;
    let change = field("change24h")?;
    let ts = py_int_or(row.get("ts"), now_ms)?;
    let funding = field("fundingRate")?.map(|rate| Funding {
        instrument: instrument.clone(),
        rate,
        interval_hours,
        kind: FundingKind::Predicted,
        effective_time_ms: ts,
        next_funding_ms: None,
        source: SOURCE.into(),
        as_of_ms: ts,
    });
    let open_interest = match (held, mark) {
        (Some(base), Some(mark)) => Some(OpenInterest {
            instrument: instrument.clone(),
            base_quantity: base,
            notional_usd: base.checked_mul(mark).ok_or(MarketError::Unavailable)?,
            mark_price: Some(mark),
            source: SOURCE.into(),
            as_of_ms: ts,
        }),
        _ => None,
    };
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Live,
        source: SOURCE.into(),
        as_of_ms: ts,
        last: field("lastPr")?,
        mark,
        index: field("indexPrice")?,
        best_bid: field("bidPr")?,
        best_ask: field("askPr")?,
        turnover_24h_quote: field("quoteVolume")?,
        volume_24h_base: field("baseVolume")?,
        change_24h_pct: change.map(|fraction| fraction * Decimal::ONE_HUNDRED),
        funding,
        open_interest,
    })
}

/// Parses an optional venue number as Python's `opt_dec` does: missing,
/// null and `""` are None; decimal text (an exponent allowed) and JSON
/// numbers are exact. Anything else returns Unavailable.
pub(crate) fn py_decimal(raw: Option<&Value>) -> Result<Option<Decimal>, MarketError> {
    match raw {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => {
            let text = text.trim();
            Decimal::from_str_exact(text)
                .or_else(|_| Decimal::from_scientific(text))
                .map(Some)
                .map_err(|_| MarketError::Unavailable)
        }
        Some(Value::Number(number)) => number_decimal(number).map(Some),
        Some(_) => Err(MarketError::Unavailable),
    }
}

/// Parses Python's `int(value or default)`: missing, null, `""` and the
/// number `0` give `default`; digit text and JSON integers parse.
pub(crate) fn py_int_or(raw: Option<&Value>, default: u64) -> Result<u64, MarketError> {
    match raw {
        None | Some(Value::Null) => Ok(default),
        Some(Value::String(text)) if text.is_empty() => Ok(default),
        Some(Value::String(text)) => text.trim().parse().map_err(|_| MarketError::Unavailable),
        Some(Value::Number(number)) => match number.as_u64() {
            Some(0) => Ok(default),
            Some(value) => Ok(value),
            None => Err(MarketError::Unavailable),
        },
        Some(_) => Err(MarketError::Unavailable),
    }
}

/// Test support shared by the ticker modules of Bitget, MEXC and Deriv.
#[cfg(test)]
pub(crate) mod golden {
    use super::*;
    use serde_json::json;

    /// Clock fixed at a case's `now_ms`.
    pub(crate) struct Fixed(pub(crate) u64);

    impl Clock for Fixed {
        /// Returns the fixed time.
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    /// Returns the Rust error class of a Python error code.
    fn class(code: &str) -> &'static str {
        match code {
            "NOT_FOUND" | "VALIDATION_FAILED" => "invalid",
            "RATE_LIMITED" => "throttled",
            _ => "unavailable",
        }
    }

    /// Checks `actual` against the golden of `case` named `name`. Python's
    /// `NOT_FOUND` for an unlisted instrument is Rust's InvalidRequest, and
    /// its `MISSING_DATA` is Unavailable.
    pub(crate) fn check(name: &str, case: &Value, actual: Result<MarketSnapshot, MarketError>) {
        if let Some(code) = case["expected"].get("error").and_then(Value::as_str) {
            let actual = match actual {
                Ok(snapshot) => panic!("{name}: expected {code}, got {snapshot:?}"),
                Err(MarketError::InvalidRequest(_)) => "invalid",
                Err(MarketError::RateLimited) => "throttled",
                Err(_) => "unavailable",
            };
            assert_eq!(actual, class(code), "{name}");
            return;
        }
        crate::snapshot_fixtures::check(name, case, actual);
    }

    /// Accepts JSON numbers and text like Python and rejects other values.
    #[test]
    fn parses_like_python() {
        assert_eq!(py_decimal(Some(&json!(""))).unwrap(), None);
        assert_eq!(py_decimal(None).unwrap(), None);
        assert_eq!(
            py_decimal(Some(&json!("1e-5"))).unwrap(),
            Some(Decimal::new(1, 5))
        );
        assert!(py_decimal(Some(&json!(true))).is_err());
        assert!(py_decimal(Some(&json!("x"))).is_err());
        assert_eq!(py_int_or(Some(&json!(0)), 7).unwrap(), 7);
        assert_eq!(py_int_or(Some(&json!("12")), 7).unwrap(), 12);
        assert!(py_int_or(Some(&json!("1.5")), 7).is_err());
    }
}

#[cfg(test)]
mod tests {
    use super::{golden::Fixed, *};
    use crate::snapshot_fixtures::{cases, serve};

    /// Replays the Python goldens through a local Bitget origin.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in cases("bitget") {
            let (base, server) = serve(&case).await;
            let ticker = BitgetTicker::new(
                BitgetTickerEndpoints { rest: base },
                Arc::new(Fixed(case["now_ms"].as_u64().unwrap())),
            )
            .unwrap();
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            golden::check(&name, &case, ticker.snapshot(&instrument).await);
            server.abort();
        }
    }

    /// Rejects other venues, market types and malformed symbols.
    #[test]
    fn validates_ids() {
        assert!(symbol(&"bitget:perp:BTCUSDT".parse().unwrap()).is_ok());
        for id in [
            "bitget:spot:BTCUSDT",
            "okx:perp:BTC-USDT-SWAP",
            "bitget:perp:btcusdt",
        ] {
            assert!(symbol(&id.parse().unwrap()).is_err(), "{id}");
        }
    }

    /// Treats a missing or zero funding interval as eight hours.
    #[test]
    fn defaults_the_funding_interval() {
        let body = serde_json::json!({"data": [
            {"symbol": "AUSDT", "symbolType": "perpetual", "fundInterval": "0"},
            {"symbol": "BUSDT", "symbolType": "perpetual"},
            {"symbol": "CUSDT", "symbolType": "perpetual", "fundInterval": "4"},
            {"symbol": "DUSDT", "symbolType": "delivery", "fundInterval": "4"},
        ]});
        let rows = parse_contracts(&body).unwrap();
        assert_eq!(rows["AUSDT"], 8.0);
        assert_eq!(rows["BUSDT"], 8.0);
        assert_eq!(rows["CUSDT"], 4.0);
        assert!(!rows.contains_key("DUSDT"));
    }
}
