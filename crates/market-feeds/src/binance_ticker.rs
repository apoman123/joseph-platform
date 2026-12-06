// SPDX-License-Identifier: MIT
//! Binance USDⓈ-M perpetual snapshots, as the Python adapter builds them.
//!
//! A snapshot reads `premiumIndex` (mark, index and the current period's
//! predicted funding), `ticker/24hr`, `ticker/bookTicker` and
//! `openInterest`, valued at the mark. The funding interval comes from
//! `fundingInfo` (8 h for symbols it does not list) and the listed
//! perpetuals from `exchangeInfo`; both are cached for an hour. Spot
//! symbols return InvalidRequest so the server falls back to its candle
//! snapshot. This module also holds the decimal helpers the Hyperliquid
//! and Lighter tickers share.
//! [USDⓈ-M market data](https://developers.binance.com/docs/derivatives/usds-margined-futures/market-data/rest-api)

use crate::{
    binance::perpetual,
    http::{self, MAX_RESPONSE_BYTES},
    normalize::number_decimal,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort},
};
use rust_decimal::Decimal;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// Provenance of every Binance snapshot field.
const SOURCE: &str = "binance.rest";
/// Contract types the Python adapter lists as perpetuals.
const PERPETUAL_TYPES: [&str; 2] = ["PERPETUAL", "TRADIFI_PERPETUAL"];
/// Funding interval of symbols `fundingInfo` does not list.
const DEFAULT_FUNDING_HOURS: f64 = 8.0;
/// Age after which the perpetual catalog is reloaded.
const CATALOG_TTL_MS: u64 = 3_600_000;
/// Age after which an unknown symbol triggers a catalog reload.
const UNKNOWN_RELOAD_MS: u64 = 60_000;
/// Largest `exchangeInfo` body accepted.
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;

/// Public Binance USDⓈ-M REST origin of the snapshot endpoints.
#[derive(Clone)]
pub struct BinanceTickerEndpoints {
    /// HTTP origin serving `/fapi/v1/*`.
    pub rest: String,
}

impl Default for BinanceTickerEndpoints {
    /// Uses the public production origin, which requires no credentials.
    fn default() -> Self {
        Self {
            rest: "https://fapi.binance.com".into(),
        }
    }
}

/// Listed perpetuals and their funding intervals, with the load time.
struct Catalog {
    /// UTC epoch milliseconds of the load.
    loaded_ms: u64,
    /// Funding interval in hours keyed by listed perpetual symbol.
    hours: HashMap<String, f64>,
}

/// Builds Binance USDⓈ-M snapshots from the REST market data endpoints.
pub struct BinanceTicker {
    /// Shared bounded HTTP client.
    http: reqwest::Client,
    /// Configured venue endpoints.
    endpoints: BinanceTickerEndpoints,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Cached perpetual catalog.
    catalog: Mutex<Option<Catalog>>,
}

impl BinanceTicker {
    /// Builds a reusable HTTP client for `endpoints` and timestamps data using
    /// `clock`. Returns Unavailable if the HTTP client cannot initialize.
    pub fn new(
        endpoints: BinanceTickerEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        Ok(Self {
            http: http::client()?,
            endpoints,
            clock,
            catalog: Mutex::new(None),
        })
    }

    /// Fetches `/fapi/v1/{path}` with `query` and parses its JSON body;
    /// throttles return RateLimited and other failures Unavailable.
    async fn get(
        &self,
        path: &str,
        query: &[(&str, &str)],
        max_bytes: usize,
    ) -> Result<Value, MarketError> {
        let url = format!(
            "{}/fapi/v1/{path}",
            self.endpoints.rest.trim_end_matches('/')
        );
        let reply = http::send(self.http.get(url).query(query), max_bytes).await?;
        json_reply(reply.status, &reply.body)
    }

    /// Returns the funding interval of `symbol`, loading the catalog when it
    /// is missing, older than an hour or (after a minute) lacks the symbol.
    /// Returns InvalidRequest for a symbol Binance does not list.
    async fn funding_hours(&self, symbol: &str) -> Result<f64, MarketError> {
        let now = self.clock.now_ms();
        let cached = {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            catalog.as_ref().and_then(|catalog| {
                let age = now.saturating_sub(catalog.loaded_ms);
                match catalog.hours.get(symbol) {
                    Some(hours) if age < CATALOG_TTL_MS => Some(Some(*hours)),
                    None if age < UNKNOWN_RELOAD_MS => Some(None),
                    _ => None,
                }
            })
        };
        let found = match cached {
            Some(found) => found,
            None => {
                let (info, funding) = futures_util::try_join!(
                    self.get("exchangeInfo", &[], MAX_CATALOG_BYTES),
                    self.get("fundingInfo", &[], MAX_RESPONSE_BYTES),
                )?;
                let hours = parse_catalog(&info, &funding)?;
                let found = hours.get(symbol).copied();
                *self.catalog.lock().unwrap_or_else(PoisonError::into_inner) = Some(Catalog {
                    loaded_ms: now,
                    hours,
                });
                found
            }
        };
        found.ok_or(MarketError::InvalidRequest(
            "instrument is not listed by the venue",
        ))
    }

    /// Builds the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        if !perpetual(instrument)? {
            return Err(MarketError::InvalidRequest(
                "the Binance snapshot serves USD-M perpetuals",
            ));
        }
        let symbol = instrument.venue_market_id();
        let hours = self.funding_hours(symbol).await?;
        let query = [("symbol", symbol)];
        let (premium, ticker, book, oi) = futures_util::try_join!(
            self.get("premiumIndex", &query, MAX_RESPONSE_BYTES),
            self.get("ticker/24hr", &query, MAX_RESPONSE_BYTES),
            self.get("ticker/bookTicker", &query, MAX_RESPONSE_BYTES),
            self.get("openInterest", &query, MAX_RESPONSE_BYTES),
        )?;
        snapshot(
            instrument,
            hours,
            [&premium, &ticker, &book, &oi],
            self.clock.now_ms(),
        )
    }
}

impl SnapshotPort for BinanceTicker {
    /// Returns the snapshot of a listed USDⓈ-M perpetual.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Parses a JSON reply with HTTP `status`; non-200 replies and malformed
/// JSON return Unavailable (throttles were mapped by `http::send`).
pub(crate) fn json_reply(status: u16, body: &[u8]) -> Result<Value, MarketError> {
    if status != 200 {
        return Err(MarketError::Unavailable);
    }
    serde_json::from_slice(body).map_err(|_| MarketError::Unavailable)
}

/// Parses `exchangeInfo` and `fundingInfo` into the funding interval of
/// every listed perpetual, as the Python catalog does.
fn parse_catalog(info: &Value, funding: &Value) -> Result<HashMap<String, f64>, MarketError> {
    let mut adjusted = HashMap::new();
    for row in funding.as_array().ok_or(MarketError::Unavailable)? {
        let hours = match &row["fundingIntervalHours"] {
            Value::Number(number) => number.as_f64(),
            Value::String(text) => text.trim().parse::<f64>().ok(),
            _ => None,
        };
        if let (Some(symbol), Some(hours)) = (row["symbol"].as_str(), hours)
            && hours != 0.0
        {
            adjusted.insert(symbol.to_owned(), hours);
        }
    }
    let symbols = info["symbols"].as_array().ok_or(MarketError::Unavailable)?;
    Ok(symbols
        .iter()
        .filter(|row| {
            row["contractType"]
                .as_str()
                .is_some_and(|kind| PERPETUAL_TYPES.contains(&kind))
        })
        .filter_map(|row| row["symbol"].as_str())
        .map(|symbol| {
            let hours = adjusted
                .get(symbol)
                .copied()
                .unwrap_or(DEFAULT_FUNDING_HOURS);
            (symbol.to_owned(), hours)
        })
        .collect())
}

/// Returns the decimal of a venue `value` like Python's `base.opt_dec`:
/// None for a missing, null or empty value, the exact text of a number or
/// numeric string otherwise. Other values return Unavailable.
pub(crate) fn optional_decimal(value: &Value) -> Result<Option<Decimal>, MarketError> {
    match value {
        Value::Null => Ok(None),
        Value::String(text) if text.trim().is_empty() => Ok(None),
        Value::String(text) => {
            let text = text.trim();
            Decimal::from_str_exact(text)
                .or_else(|_| Decimal::from_scientific(text))
                .map(Some)
                .map_err(|_| MarketError::Unavailable)
        }
        Value::Number(number) => number_decimal(number).map(Some),
        _ => Err(MarketError::Unavailable),
    }
}

/// Returns the decimal of a required venue `value` like Python's `base.dec`.
pub(crate) fn decimal(value: &Value) -> Result<Decimal, MarketError> {
    optional_decimal(value)?.ok_or(MarketError::Unavailable)
}

/// Returns an integer venue `value` (a JSON integer or digits) like Python's
/// `int(...)`, or `default` when it is missing.
pub(crate) fn integer_or(value: &Value, default: u64) -> Result<u64, MarketError> {
    match value {
        Value::Null => Ok(default),
        Value::Number(number) => number.as_u64().ok_or(MarketError::Unavailable),
        Value::String(text) => text.trim().parse().map_err(|_| MarketError::Unavailable),
        _ => Err(MarketError::Unavailable),
    }
}

/// Returns `numerator / denominator * 100` with Python's default decimal
/// context: the quotient rounded half-even to 28 significant digits, then
/// scaled by 100 (and rounded half-even to the 28 decimal places a
/// [`Decimal`] holds when it needs more). None for a zero denominator.
pub(crate) fn python_percent(numerator: Decimal, denominator: Decimal) -> Option<Decimal> {
    /// Significant digits of Python's default decimal context.
    const PRECISION: u32 = 28;
    if denominator.is_zero() {
        return None;
    }
    let negative =
        !numerator.is_zero() && numerator.is_sign_negative() != denominator.is_sign_negative();
    let mn = numerator.mantissa().unsigned_abs();
    let md = denominator.mantissa().unsigned_abs();
    // Long division of mn / md into at most 28 significant digits; the
    // value is coefficient * 10^exponent * 10^(sd - sn).
    let integer = mn / md;
    let mut remainder = mn % md;
    let mut coefficient = integer;
    let mut significant = if integer == 0 {
        0
    } else {
        integer.ilog10() + 1
    };
    if significant > PRECISION {
        return None;
    }
    let mut exponent: i64 = 0;
    let mut guard = None;
    while remainder > 0 {
        remainder *= 10;
        let digit = remainder / md;
        remainder %= md;
        if significant == PRECISION {
            guard = Some(digit);
            break;
        }
        coefficient = coefficient * 10 + digit;
        exponent -= 1;
        if coefficient > 0 {
            significant += 1;
        }
    }
    if let Some(guard) = guard {
        let sticky = remainder > 0;
        if guard > 5 || (guard == 5 && (sticky || coefficient % 2 == 1)) {
            coefficient += 1;
            if coefficient == 10_u128.pow(PRECISION) {
                coefficient /= 10;
                exponent += 1;
            }
        }
    }
    let e = exponent + i64::from(denominator.scale()) - i64::from(numerator.scale()) + 2;
    let mut value = if e >= 0 {
        let factor = 10_i128.checked_pow(u32::try_from(e).ok()?)?;
        Decimal::try_from_i128_with_scale(i128::try_from(coefficient).ok()?.checked_mul(factor)?, 0)
            .ok()?
    } else {
        let scale = u32::try_from(-e).ok()?;
        let (kept, scale) = if scale <= PRECISION {
            (coefficient, scale)
        } else {
            let divisor = 10_u128.checked_pow(scale - PRECISION)?;
            let (kept, rest, half) = (coefficient / divisor, coefficient % divisor, divisor / 2);
            let up = rest > half || (rest == half && kept % 2 == 1);
            (kept + u128::from(up), PRECISION)
        };
        Decimal::try_from_i128_with_scale(i128::try_from(kept).ok()?, scale).ok()?
    };
    value.set_sign_negative(negative);
    Some(value)
}

/// Assembles the snapshot of `instrument` from its `premiumIndex`,
/// `ticker/24hr`, `bookTicker` and `openInterest` replies received at
/// `now_ms`, with a funding interval of `hours`.
fn snapshot(
    instrument: &Instrument,
    hours: f64,
    [premium, ticker, book, oi]: [&Value; 4],
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let mark = decimal(&premium["markPrice"])?;
    let next_funding = integer_or(&premium["nextFundingTime"], u64::MAX)?;
    if next_funding == u64::MAX {
        return Err(MarketError::Unavailable);
    }
    let base_oi = decimal(&oi["openInterest"])?;
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Live,
        source: SOURCE.to_owned(),
        as_of_ms: now_ms,
        last: optional_decimal(&ticker["lastPrice"])?,
        mark: Some(mark),
        index: optional_decimal(&premium["indexPrice"])?,
        best_bid: optional_decimal(&book["bidPrice"])?,
        best_ask: optional_decimal(&book["askPrice"])?,
        turnover_24h_quote: optional_decimal(&ticker["quoteVolume"])?,
        volume_24h_base: optional_decimal(&ticker["volume"])?,
        change_24h_pct: optional_decimal(&ticker["priceChangePercent"])?,
        funding: Some(Funding {
            instrument: instrument.clone(),
            rate: decimal(&premium["lastFundingRate"])?,
            interval_hours: hours,
            kind: FundingKind::Predicted,
            effective_time_ms: next_funding,
            next_funding_ms: Some(next_funding),
            source: SOURCE.to_owned(),
            as_of_ms: integer_or(&premium["time"], now_ms)?,
        }),
        open_interest: Some(OpenInterest {
            instrument: instrument.clone(),
            base_quantity: base_oi,
            notional_usd: base_oi.checked_mul(mark).ok_or(MarketError::Unavailable)?,
            mark_price: Some(mark),
            source: SOURCE.to_owned(),
            as_of_ms: integer_or(&oi["time"], now_ms)?,
        }),
    })
}

/// Shared replay of the Python snapshot goldens for this module's tickers.
#[cfg(test)]
pub(crate) mod goldens {
    use crate::snapshot_fixtures;
    use joseph_market_core::{Clock, MarketError, snapshot::MarketSnapshot};
    use serde_json::Value;

    /// Clock fixed at a case's `now_ms`.
    pub(crate) struct Fixed(pub u64);

    impl Clock for Fixed {
        /// Returns the fixed time.
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    /// Returns Python's error codes that a Rust market error stands for.
    fn codes(err: &MarketError) -> &'static [&'static str] {
        match err {
            MarketError::InvalidRequest(_) => &["NOT_FOUND", "VALIDATION_FAILED"],
            MarketError::RateLimited => &["RATE_LIMITED"],
            _ => &["VENUE_UNAVAILABLE", "MISSING_DATA"],
        }
    }

    /// Checks `actual` against the golden of `case` named `name`; an error
    /// matches when it stands for Python's error code.
    pub(crate) fn check(name: &str, case: &Value, actual: Result<MarketSnapshot, MarketError>) {
        let expected = &case["expected"];
        match (actual, expected.get("error").and_then(Value::as_str)) {
            (Err(err), Some(code)) => {
                assert!(codes(&err).contains(&code), "{name}: {err:?} for {code}");
            }
            (actual, _) => snapshot_fixtures::check(name, case, actual),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{goldens::Fixed, *};
    use crate::snapshot_fixtures;
    use std::sync::Arc;

    /// Replays the Python goldens through a local Binance server.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in snapshot_fixtures::cases("binance") {
            let (base, server) = snapshot_fixtures::serve(&case).await;
            let ticker = BinanceTicker::new(
                BinanceTickerEndpoints { rest: base },
                Arc::new(Fixed(case["now_ms"].as_u64().unwrap())),
            )
            .unwrap();
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            goldens::check(&name, &case, ticker.snapshot(&instrument).await);
            server.abort();
        }
    }

    /// Rejects spot and foreign instruments before any request.
    #[tokio::test]
    async fn rejects_other_markets() {
        let ticker = BinanceTicker::new(
            BinanceTickerEndpoints {
                rest: "http://127.0.0.1:9".into(),
            },
            Arc::new(Fixed(0)),
        )
        .unwrap();
        for id in ["binance:spot:BTCUSDT", "bybit:perp:BTCUSDT"] {
            let instrument: Instrument = id.parse().unwrap();
            assert!(matches!(
                ticker.snapshot(&instrument).await,
                Err(MarketError::InvalidRequest(_))
            ));
        }
    }

    /// Divides like Python's default decimal context.
    #[test]
    fn divides_like_python() {
        let percent = python_percent(Decimal::from(102), Decimal::from(59_680)).unwrap();
        assert_eq!(percent.to_string(), "0.1709115281501340482573726542");
        assert_eq!(
            python_percent(Decimal::ONE, Decimal::from(4)).unwrap(),
            Decimal::from(25)
        );
        assert!(python_percent(Decimal::ONE, Decimal::ZERO).is_none());
        assert_eq!(
            optional_decimal(&Value::String(String::new())).unwrap(),
            None
        );
        assert_eq!(integer_or(&Value::Null, 7).unwrap(), 7);
    }
}
