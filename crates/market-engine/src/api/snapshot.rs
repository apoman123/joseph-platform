// SPDX-License-Identifier: MIT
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
use futures_util::future::{BoxFuture, join_all};
use joseph_contracts::{Instrument, Timeframe};
pub use joseph_market_core::snapshot::{
    Funding, FundingKind, MarketSnapshot, OpenInterest, SNAPSHOT_TTL_MS, SnapshotPort,
    format_decimal,
};
use joseph_market_core::{Clock, HistoryQuery, Market, MarketError, Series};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

/// Five-minute bars in a rolling 24-hour window.
const DAY_OF_FIVE_MINUTE_BARS: u64 = 288;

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
    let snapshot = one(&v1, &raw.unwrap_or_default()).await?;
    Ok(Json(
        snapshot.to_contract(v1.clock.now_ms(), v1.stale_after_ms),
    ))
}

/// Returns the snapshot of the instrument ID `raw`, failing as
/// `GET /v1/market/snapshot` does.
async fn one(v1: &V1, raw: &str) -> Result<MarketSnapshot, V1Error> {
    let instrument = parse_instrument(raw)?;
    v1.check_venue(instrument.venue())?;
    // Like the Python adapters, answer an instrument the venue's refreshed
    // catalog does not list with NOT_FOUND and their message, without
    // asking the venue.
    let listed = v1.instruments.listings(Some(instrument.venue())).await?;
    if !listed.is_empty() && !listed.iter().any(|row| row.instrument == instrument) {
        return Err(V1Error::not_found(format!(
            "unknown instrument {instrument}"
        )));
    }
    Ok(v1.snapshots.snapshot(&instrument).await?)
}

/// Most instruments of one `/v1/market/snapshots` request.
pub const MAX_SNAPSHOTS: usize = 50;

/// Returns the contract `MarketSnapshotList` of the comma-separated
/// `instrument_ids` query parameter (at most 50, repeats dropped) in
/// request order; each instrument without a snapshot is listed under
/// `failures` with the error `GET /v1/market/snapshot` answers for it.
pub async fn snapshots(
    State(v1): State<Arc<V1>>,
    Query(pairs): Query<Vec<(String, String)>>,
) -> Result<Json<Value>, V1Error> {
    let mut params = Params::new(pairs);
    let raw = params.required("instrument_ids");
    params.finish()?;
    let wanted = super::instruments::split_ids(raw.as_deref());
    if wanted.is_empty() {
        return Err(V1Error::validation("instrument_ids names no instrument"));
    }
    if wanted.len() > MAX_SNAPSHOTS {
        return Err(V1Error::validation(format!(
            "instrument_ids names more than {MAX_SNAPSHOTS} instruments"
        )));
    }
    let results = join_all(wanted.iter().map(|raw| one(&v1, raw))).await;
    let now = v1.clock.now_ms();
    let mut found = Vec::new();
    let mut failures = Vec::new();
    for (raw, result) in wanted.iter().zip(results) {
        match result {
            Ok(snapshot) => found.push(snapshot.to_contract(now, v1.stale_after_ms)),
            Err(err) => failures.push(json!({
                "instrument_id": raw,
                "status": err.status().as_u16(),
                "code": err.code(),
                "message": err.message(),
            })),
        }
    }
    Ok(Json(json!({
        "snapshots": found,
        "failures": failures,
        "as_of_ms": now,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_contracts::FeedState;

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
