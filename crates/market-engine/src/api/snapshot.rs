// SPDX-License-Identifier: AGPL-3.0-only
//! `GET /v1/market/snapshot`: the contract `MarketSnapshot` with Python's
//! serializer, one-second cache, `data_age_ms` and stale flag.
//!
//! Snapshots come from a [`SnapshotPort`]. The Rust feeds have no ticker
//! adapters yet, so [`CandleSnapshots`] derives the last price and rolling
//! 24-hour statistics from five-minute candles of the routed venue and
//! leaves book, mark, index, funding and open interest empty.

use super::{
    V1,
    error::{Params, V1Error, py_repr},
};
use axum::{
    Json,
    extract::{Query, State},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument, Timeframe};
use joseph_market_core::{Clock, HistoryQuery, Market, MarketError, Series};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// How long a fetched snapshot is reused, as in the Python service.
pub const SNAPSHOT_TTL_MS: u64 = 1_000;
/// Five-minute bars in a rolling 24-hour window.
const DAY_OF_FIVE_MINUTE_BARS: u64 = 288;

/// Formats `value` as a contract `DecimalString` like Python's
/// `decimals.format_decimal`: no trailing zeros, no exponent, `0` for zero.
pub fn format_decimal(value: Decimal) -> String {
    if value.is_zero() {
        return "0".to_owned();
    }
    value.normalize().to_string()
}

/// Formats an optional decimal `value`, preserving `None` as JSON null.
fn format_optional(value: Option<Decimal>) -> Value {
    value.map_or(Value::Null, |value| Value::String(format_decimal(value)))
}

/// Contract `FundingKind`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FundingKind {
    /// A projected rate for the current period.
    Predicted,
    /// A settled payment.
    Settled,
}

/// Funding rate observation of a perpetual.
#[derive(Clone, Debug, PartialEq)]
pub struct Funding {
    /// Exact venue instrument.
    pub instrument: Instrument,
    /// Rate per interval as a decimal fraction (0.0001 = 0.01%).
    pub rate: Decimal,
    /// Funding interval length in hours.
    pub interval_hours: f64,
    /// Predicted or settled.
    pub kind: FundingKind,
    /// Time the rate applies to, UTC epoch milliseconds.
    pub effective_time_ms: u64,
    /// Optional next settlement time, UTC epoch milliseconds.
    pub next_funding_ms: Option<u64>,
    /// Data origin such as `binance.rest`.
    pub source: String,
    /// Observation time, UTC epoch milliseconds.
    pub as_of_ms: u64,
}

impl Funding {
    /// Returns the rate in percent per eight hours, `rate * 100 * 8 / interval`.
    pub fn normalized_8h_pct(&self) -> Option<Decimal> {
        let interval = Decimal::try_from(self.interval_hours).ok()?;
        if interval.is_zero() {
            return None;
        }
        Some(self.rate * Decimal::ONE_HUNDRED * Decimal::from(8) / interval)
    }

    /// Serializes the contract `Funding` object.
    pub fn to_contract(&self) -> Value {
        json!({
            "instrument_id": self.instrument,
            "rate": format_decimal(self.rate),
            "interval_hours": self.interval_hours,
            "normalized_8h_pct": format_optional(self.normalized_8h_pct()),
            "kind": match self.kind {
                FundingKind::Predicted => "PREDICTED",
                FundingKind::Settled => "SETTLED",
            },
            "effective_time_ms": self.effective_time_ms,
            "next_funding_ms": self.next_funding_ms,
            "source": self.source,
            "as_of_ms": self.as_of_ms,
        })
    }
}

/// Open interest observation of a derivative.
#[derive(Clone, Debug, PartialEq)]
pub struct OpenInterest {
    /// Exact venue instrument.
    pub instrument: Instrument,
    /// Open interest in base units.
    pub base_quantity: Decimal,
    /// Open interest notional in US dollars.
    pub notional_usd: Decimal,
    /// Optional mark price used for the notional.
    pub mark_price: Option<Decimal>,
    /// Data origin such as `binance.rest`.
    pub source: String,
    /// Observation time, UTC epoch milliseconds.
    pub as_of_ms: u64,
}

impl OpenInterest {
    /// Serializes the contract `OpenInterest` object.
    pub fn to_contract(&self) -> Value {
        json!({
            "instrument_id": self.instrument,
            "base_quantity": format_decimal(self.base_quantity),
            "notional_usd": format_decimal(self.notional_usd),
            "mark_price": format_optional(self.mark_price),
            "source": self.source,
            "as_of_ms": self.as_of_ms,
        })
    }
}

/// Latest market state of one instrument. Missing values stay `None`.
#[derive(Clone, Debug, PartialEq)]
pub struct MarketSnapshot {
    /// Exact venue instrument.
    pub instrument: Instrument,
    /// Provenance of the snapshot.
    pub feed_state: FeedState,
    /// Data origin such as `binance.rest`.
    pub source: String,
    /// Observation time, UTC epoch milliseconds.
    pub as_of_ms: u64,
    /// Last traded price.
    pub last: Option<Decimal>,
    /// Mark price.
    pub mark: Option<Decimal>,
    /// Index price.
    pub index: Option<Decimal>,
    /// Best bid.
    pub best_bid: Option<Decimal>,
    /// Best ask.
    pub best_ask: Option<Decimal>,
    /// Rolling 24-hour quote turnover.
    pub turnover_24h_quote: Option<Decimal>,
    /// Rolling 24-hour base volume.
    pub volume_24h_base: Option<Decimal>,
    /// Rolling 24-hour price change in percent.
    pub change_24h_pct: Option<Decimal>,
    /// Latest funding observation.
    pub funding: Option<Funding>,
    /// Latest open interest observation.
    pub open_interest: Option<OpenInterest>,
}

impl MarketSnapshot {
    /// Returns the spread in percent of the mid, `(ask - bid) / mid * 100`,
    /// or `None` without both sides or with a mid that is not positive.
    pub fn spread_pct(&self) -> Option<Decimal> {
        let (bid, ask) = (self.best_bid?, self.best_ask?);
        let mid = (bid + ask) / Decimal::TWO;
        if mid <= Decimal::ZERO {
            return None;
        }
        Some((ask - bid) / mid * Decimal::ONE_HUNDRED)
    }

    /// Serializes the contract `MarketSnapshot` at `now_ms`, flagging it
    /// stale when older than `stale_after_ms`.
    pub fn to_contract(&self, now_ms: u64, stale_after_ms: u64) -> Value {
        let age = now_ms.saturating_sub(self.as_of_ms);
        let spread = self
            .spread_pct()
            .map(|value| value.round_dp_with_strategy(6, RoundingStrategy::MidpointNearestEven));
        json!({
            "instrument_id": self.instrument,
            "last": format_optional(self.last),
            "mark": format_optional(self.mark),
            "index": format_optional(self.index),
            "best_bid": format_optional(self.best_bid),
            "best_ask": format_optional(self.best_ask),
            "spread_pct": format_optional(spread),
            "turnover_24h_quote": format_optional(self.turnover_24h_quote),
            "volume_24h_base": format_optional(self.volume_24h_base),
            "change_24h_pct": format_optional(self.change_24h_pct),
            "funding": self.funding.as_ref().map_or(Value::Null, Funding::to_contract),
            "open_interest": self
                .open_interest
                .as_ref()
                .map_or(Value::Null, OpenInterest::to_contract),
            "feed_state": self.feed_state,
            "source": self.source,
            "as_of_ms": self.as_of_ms,
            "data_age_ms": age,
            "stale": age > stale_after_ms,
        })
    }
}

/// Port returning the latest snapshot of an instrument.
pub trait SnapshotPort: Send + Sync {
    /// Returns the snapshot of `instrument` or the provider's error.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>>;
}

/// Snapshots derived from the newest 24 hours of five-minute candles.
pub struct CandleSnapshots {
    /// Market whose history supplies the candles.
    market: Market,
    /// Clock for the one-second cache.
    clock: Arc<dyn Clock>,
    /// Recent snapshots and the time each was fetched.
    cache: Mutex<HashMap<Instrument, (u64, MarketSnapshot)>>,
}

impl CandleSnapshots {
    /// Creates the adapter over `market`, caching by `clock`.
    pub fn new(market: Market, clock: Arc<dyn Clock>) -> Self {
        Self {
            market,
            clock,
            cache: Mutex::default(),
        }
    }

    /// Fetches the newest day of five-minute bars of `instrument` and
    /// derives the snapshot; returns Unavailable without any bar.
    async fn derive(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let series = Series {
            instrument: instrument.clone(),
            timeframe: Timeframe::FiveMinutes,
        };
        let batch = self
            .market
            .history(
                series,
                HistoryQuery {
                    limit: Some(DAY_OF_FIVE_MINUTE_BARS),
                    ..HistoryQuery::default()
                },
            )
            .await?;
        let (Some(first), Some(newest)) = (batch.candles.first(), batch.candles.last()) else {
            return Err(MarketError::Unavailable);
        };
        let change = (!first.open.is_zero()).then(|| {
            ((newest.close - first.open) / first.open * Decimal::ONE_HUNDRED)
                .round_dp_with_strategy(3, RoundingStrategy::MidpointNearestEven)
        });
        let volume = batch.candles.iter().map(|bar| bar.base_volume).sum();
        let turnover = batch
            .candles
            .iter()
            .map(|bar| bar.quote_turnover)
            .sum::<Option<Decimal>>();
        Ok(MarketSnapshot {
            instrument: instrument.clone(),
            feed_state: newest.feed_state,
            source: batch.source.to_string(),
            as_of_ms: batch.as_of_ms,
            last: Some(newest.close),
            mark: None,
            index: None,
            best_bid: None,
            best_ask: None,
            turnover_24h_quote: turnover,
            volume_24h_base: Some(volume),
            change_24h_pct: change,
            funding: None,
            open_interest: None,
        })
    }
}

impl SnapshotPort for CandleSnapshots {
    /// Returns a cached snapshot younger than one second or derives a new one.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move {
            let now = self.clock.now_ms();
            let cached = self
                .cache
                .lock()
                .expect("snapshot cache lock is never poisoned")
                .get(instrument)
                .filter(|(at, _)| now.saturating_sub(*at) < SNAPSHOT_TTL_MS)
                .map(|(_, snapshot)| snapshot.clone());
            if let Some(snapshot) = cached {
                return Ok(snapshot);
            }
            let snapshot = self.derive(instrument).await?;
            let mut cache = self
                .cache
                .lock()
                .expect("snapshot cache lock is never poisoned");
            cache.retain(|_, (at, _)| now.saturating_sub(*at) < SNAPSHOT_TTL_MS);
            cache.insert(instrument.clone(), (now, snapshot.clone()));
            Ok(snapshot)
        })
    }
}

/// Parses the canonical instrument ID `raw`, failing with Python's message.
pub fn parse_instrument(raw: &str) -> Result<Instrument, V1Error> {
    raw.parse()
        .map_err(|_| V1Error::validation(format!("invalid instrument id: {}", py_repr(raw))))
}

/// Returns the contract `MarketSnapshot` of the `instrument_id` query
/// parameter, flagged stale after the configured age.
pub async fn snapshot(
    State(v1): State<Arc<V1>>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let raw = params.required("instrument_id");
    params.finish()?;
    let instrument = parse_instrument(&raw.unwrap_or_default())?;
    v1.check_venue(instrument.venue())?;
    let snapshot = v1.snapshots.snapshot(&instrument).await?;
    Ok(Json(
        snapshot.to_contract(v1.clock.now_ms(), v1.stale_after_ms),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Formats decimals like Python's `format_decimal`.
    #[test]
    fn formats_decimals_like_python() {
        for (input, expected) in [
            ("94700.50", "94700.5"),
            ("0.00010000", "0.0001"),
            ("-0.000", "0"),
            ("100", "100"),
            ("1E+3", "1000"),
        ] {
            let value = Decimal::from_scientific(input)
                .or_else(|_| input.parse())
                .unwrap();
            assert_eq!(format_decimal(value), expected, "{input}");
        }
    }

    /// Computes the spread, its quantization and the stale flag.
    #[test]
    fn serializes_spread_age_and_staleness() {
        let snapshot = MarketSnapshot {
            instrument: "binance:perp:BTCUSDT".parse().unwrap(),
            feed_state: FeedState::Live,
            source: "binance.rest".into(),
            as_of_ms: 1_000,
            last: None,
            mark: None,
            index: None,
            best_bid: Some("99.99".parse().unwrap()),
            best_ask: Some("100.02".parse().unwrap()),
            turnover_24h_quote: None,
            volume_24h_base: None,
            change_24h_pct: None,
            funding: None,
            open_interest: None,
        };
        let body = snapshot.to_contract(40_000, 30_000);
        assert_eq!(body["spread_pct"], "0.029999");
        assert_eq!(body["data_age_ms"], 39_000);
        assert_eq!(body["stale"], true);
        assert_eq!(snapshot.to_contract(500, 30_000)["data_age_ms"], 0);
    }
}
