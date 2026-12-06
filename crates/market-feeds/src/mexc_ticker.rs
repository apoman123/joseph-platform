// SPDX-License-Identifier: MIT
//! MEXC USDT perpetual ticker snapshots, field for field as the Python
//! adapter's `fetch_snapshot`.
//!
//! A snapshot reads `GET /api/v1/contract/ticker?symbol=` (last, fair
//! (mark) and index prices, best bid and ask, 24-hour statistics with
//! `riseFallRate` as a fraction, open interest `holdVol` in contracts) and
//! `GET /api/v1/contract/funding_rate/{symbol}` (rate, `collectCycle` hours,
//! next settlement). Contracts are scaled to base units with the
//! `contractSize` of `GET /api/v1/contract/detail`, loaded once and reloaded
//! hourly, which also decides whether the perpetual is listed.
//! [MEXC ticker](https://www.mexc.com/api-docs/futures/market-endpoints/get-contract-trend-data)
//! · [MEXC funding rate](https://www.mexc.com/api-docs/futures/market-endpoints/get-contract-funding-rate)

use crate::{
    bitget_ticker::{py_decimal, py_int_or},
    http,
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

/// Path prefix of the contract endpoints.
const PREFIX: &str = "/api/v1/contract";
/// Largest reply accepted: the full contract list (`detail`) is about
/// 2.3 MB and grows with listings.
const MAX_REPLY_BYTES: usize = 16 * 1024 * 1024;
/// Age after which the contract details are reloaded.
const CATALOG_TTL: Duration = Duration::from_secs(3_600);
/// Shortest interval between reloads caused by an unknown symbol.
const MISS_RELOAD: Duration = Duration::from_secs(60);
/// Funding interval Python assumes when MEXC publishes no cycle.
const DEFAULT_INTERVAL_HOURS: f64 = 8.0;
/// Provenance label of every snapshot part.
const SOURCE: &str = "mexc.rest";

/// Public MEXC futures REST origin.
#[derive(Clone)]
pub struct MexcTickerEndpoints {
    /// HTTP origin serving `/api/v1/contract/*`.
    pub rest: String,
}

impl Default for MexcTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://contract.mexc.com".into(),
        }
    }
}

/// Loaded perpetuals: base units per contract by native symbol.
type Catalog = (Instant, HashMap<String, Decimal>);

/// MEXC ticker snapshots with cached contract sizes.
pub struct MexcTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured origin.
    endpoints: MexcTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Contract sizes and their load time.
    catalog: Mutex<Option<Catalog>>,
}

/// Returns the native symbol of a MEXC perpetual `instrument`, or
/// InvalidRequest for other venues, market types or symbol syntax.
fn symbol(instrument: &Instrument) -> Result<&str, MarketError> {
    let id = instrument.venue_market_id();
    let valid = instrument.venue() == Venue::Mexc
        && instrument.market_type() == MarketType::Perp
        && (1..=32).contains(&id.len())
        && id
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b'_');
    if valid {
        Ok(id)
    } else {
        Err(MarketError::InvalidRequest("invalid MEXC perpetual symbol"))
    }
}

impl MexcTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(endpoints: MexcTickerEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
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
        let reply = http::send(self.http.get(url).query(query), MAX_REPLY_BYTES).await?;
        if !(200..300).contains(&reply.status) {
            return Err(MarketError::Unavailable);
        }
        serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)
    }

    /// Returns the contract size of the listed perpetual `native`, loading
    /// the details when they are missing or old, and once more for an
    /// unknown symbol. Returns InvalidRequest when it is not listed.
    async fn contract_size(&self, native: &str) -> Result<Decimal, MarketError> {
        let cached = {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            catalog
                .as_ref()
                .map(|(at, rows)| (at.elapsed(), rows.get(native).copied()))
        };
        match cached {
            Some((age, Some(size))) if age < CATALOG_TTL => return Ok(size),
            Some((age, None)) if age < MISS_RELOAD => {
                return Err(MarketError::NotFound(
                    "instrument is not listed by the venue",
                ));
            }
            _ => {}
        }
        let rows = parse_details(&self.get(&format!("{PREFIX}/detail"), &[]).await?)?;
        let found = rows.get(native).copied();
        *self.catalog.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), rows));
        found.ok_or(MarketError::NotFound(
            "instrument is not listed by the venue",
        ))
    }

    /// Fetches the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let native = symbol(instrument)?;
        let size = self.contract_size(native).await?;
        let ticker = self
            .get(&format!("{PREFIX}/ticker"), &[("symbol", native)])
            .await?;
        let mut snapshot = parse_ticker(instrument, size, data(&ticker)?, self.clock.now_ms())?;
        let funding = self
            .get(&format!("{PREFIX}/funding_rate/{native}"), &[])
            .await?;
        snapshot.funding = Some(parse_funding(
            instrument,
            data(&funding)?,
            self.clock.now_ms(),
        )?);
        Ok(snapshot)
    }
}

impl SnapshotPort for MexcTicker {
    /// Returns the ticker and funding snapshot of a listed MEXC perpetual.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Returns the `data` object of a reply, or MissingData when it is missing
/// or empty, as Python reports it.
fn data(body: &Value) -> Result<&Value, MarketError> {
    match body.get("data") {
        Some(value @ Value::Object(map)) if !map.is_empty() => Ok(value),
        _ => Err(MarketError::MissingData("the venue sent no data")),
    }
}

/// Parses a `detail` reply into the contract size of each perpetual
/// (`futureType` 1, the default).
pub(crate) fn parse_details(body: &Value) -> Result<HashMap<String, Decimal>, MarketError> {
    let rows = body
        .get("data")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    let mut sizes = HashMap::new();
    for row in rows {
        let future_type = match row.get("futureType") {
            None => 1,
            Some(value) => value.as_i64().ok_or(MarketError::Unavailable)?,
        };
        if future_type != 1 {
            continue;
        }
        let native = row
            .get("symbol")
            .and_then(Value::as_str)
            .ok_or(MarketError::Unavailable)?;
        let size = match row.get("contractSize") {
            Some(Value::Number(number)) => number_decimal(number)?,
            other => py_decimal(other)?.ok_or(MarketError::Unavailable)?,
        };
        sizes.insert(native.to_owned(), size);
    }
    Ok(sizes)
}

/// Builds the snapshot of `instrument` from a `ticker` received at `now_ms`
/// with `size` base units per contract, without funding.
pub(crate) fn parse_ticker(
    instrument: &Instrument,
    size: Decimal,
    ticker: &Value,
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let field = |name: &str| py_decimal(ticker.get(name));
    let overflow = || MarketError::Unavailable;
    let mark = field("fairPrice")?;
    let held = field("holdVol")?;
    let volume = field("volume24")?;
    let change = field("riseFallRate")?;
    let ts = py_int_or(ticker.get("timestamp"), now_ms)?;
    let open_interest = match (held, mark) {
        (Some(held), Some(mark)) => {
            let base = held.checked_mul(size).ok_or_else(overflow)?;
            Some(OpenInterest {
                instrument: instrument.clone(),
                base_quantity: base,
                notional_usd: base.checked_mul(mark).ok_or_else(overflow)?,
                mark_price: Some(mark),
                source: SOURCE.into(),
                as_of_ms: ts,
            })
        }
        _ => None,
    };
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Live,
        source: SOURCE.into(),
        as_of_ms: ts,
        last: field("lastPrice")?,
        mark,
        index: field("indexPrice")?,
        best_bid: field("bid1")?,
        best_ask: field("ask1")?,
        turnover_24h_quote: field("amount24")?,
        volume_24h_base: volume
            .map(|volume| volume.checked_mul(size).ok_or_else(overflow))
            .transpose()?,
        change_24h_pct: change.map(|fraction| fraction * Decimal::ONE_HUNDRED),
        funding: None,
        open_interest,
    })
}

/// Parses a `funding_rate` object of `instrument` received at `now_ms`:
/// the effective time is the next settlement, else the receipt time.
pub(crate) fn parse_funding(
    instrument: &Instrument,
    data: &Value,
    now_ms: u64,
) -> Result<Funding, MarketError> {
    let rate = py_decimal(data.get("fundingRate"))?.ok_or(MarketError::Unavailable)?;
    let interval_hours = match data.get("collectCycle") {
        None | Some(Value::Null) => DEFAULT_INTERVAL_HOURS,
        Some(Value::Number(number)) => match number.as_f64() {
            Some(hours) if hours != 0.0 => hours,
            Some(_) => DEFAULT_INTERVAL_HOURS,
            None => return Err(MarketError::Unavailable),
        },
        Some(Value::String(text)) if text.is_empty() => DEFAULT_INTERVAL_HOURS,
        Some(Value::String(text)) => text.trim().parse().map_err(|_| MarketError::Unavailable)?,
        Some(_) => return Err(MarketError::Unavailable),
    };
    let next = match py_int_or(data.get("nextSettleTime"), 0)? {
        0 => None,
        next => Some(next),
    };
    Ok(Funding {
        instrument: instrument.clone(),
        rate,
        interval_hours,
        kind: FundingKind::Predicted,
        effective_time_ms: next.unwrap_or(now_ms),
        next_funding_ms: next,
        source: SOURCE.into(),
        as_of_ms: py_int_or(data.get("timestamp"), now_ms)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bitget_ticker::golden::{self, Fixed},
        snapshot_fixtures::{cases, serve},
    };

    /// Replays the Python goldens through a local MEXC origin.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in cases("mexc") {
            let (base, server) = serve(&case).await;
            let ticker = MexcTicker::new(
                MexcTickerEndpoints { rest: base },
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
        assert!(symbol(&"mexc:perp:BTC_USDT".parse().unwrap()).is_ok());
        for id in [
            "mexc:spot:BTC_USDT",
            "bitget:perp:BTCUSDT",
            "mexc:perp:btc_usdt",
        ] {
            assert!(symbol(&id.parse().unwrap()).is_err(), "{id}");
        }
    }

    /// Skips delivery contracts and requires a contract size.
    #[test]
    fn parses_details() {
        let body = serde_json::json!({"data": [
            {"symbol": "A_USDT", "contractSize": 0.01},
            {"symbol": "B_USDT", "contractSize": 1, "futureType": 2},
        ]});
        let sizes = parse_details(&body).unwrap();
        assert_eq!(sizes["A_USDT"], Decimal::new(1, 2));
        assert!(!sizes.contains_key("B_USDT"));
        assert!(parse_details(&serde_json::json!({"data": [{"symbol": "C"}]})).is_err());
    }
}
