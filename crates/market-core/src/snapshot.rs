// SPDX-License-Identifier: MIT
//! The contract `MarketSnapshot` with Python's serializer, its snapshot
//! port and the venue snapshot router.
//!
//! Venue ticker adapters in `joseph-market-feeds` implement
//! [`SnapshotPort`] with the same REST endpoints and field mapping as the
//! Python adapters' `fetch_snapshot`. [`SnapshotRouter`] serves each venue
//! from its provider and the rest from a fallback, and [`BookTopSnapshots`]
//! caches them for a second and replaces the best bid and ask with the top
//! of a live order book while one is open, as the Python service does.

use crate::{Clock, MarketError, OrderBooks};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument, Venue};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
};

/// How long a fetched snapshot is reused, as in the Python service.
pub const SNAPSHOT_TTL_MS: u64 = 1_000;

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

/// Routes snapshot requests by venue, falling back for other venues.
#[derive(Clone)]
pub struct SnapshotRouter {
    /// Provider of each venue.
    routes: HashMap<Venue, Arc<dyn SnapshotPort>>,
    /// Provider of venues without a route.
    fallback: Arc<dyn SnapshotPort>,
}

impl SnapshotRouter {
    /// Creates a router that sends every venue to `fallback`.
    pub fn new(fallback: Arc<dyn SnapshotPort>) -> Self {
        Self {
            routes: HashMap::new(),
            fallback,
        }
    }

    /// Returns the router with `provider` serving `venue`.
    pub fn route(mut self, venue: Venue, provider: Arc<dyn SnapshotPort>) -> Self {
        self.routes.insert(venue, provider);
        self
    }
}

impl SnapshotPort for SnapshotRouter {
    /// Forwards to the venue's provider, or to the fallback for venues
    /// without one and for market types the provider rejects as invalid
    /// (such as Binance spot, which only the candles serve).
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move {
            match self.routes.get(&instrument.venue()) {
                Some(provider) => match provider.snapshot(instrument).await {
                    Err(MarketError::InvalidRequest(_)) => self.fallback.snapshot(instrument).await,
                    outcome => outcome,
                },
                None => self.fallback.snapshot(instrument).await,
            }
        })
    }
}

/// Recent snapshots and the time each was fetched.
type SnapshotCache = Mutex<HashMap<Instrument, (u64, MarketSnapshot)>>;

/// Caches the snapshots of a provider for [`SNAPSHOT_TTL_MS`], like the
/// Python service, and replaces their best bid and ask with the top of the
/// instrument's live order book while one is open, synced and fresh. It
/// never opens a book.
pub struct BookTopSnapshots {
    /// Venue snapshots.
    inner: Arc<dyn SnapshotPort>,
    /// Live order books, if the server runs them.
    books: Option<OrderBooks>,
    /// Clock of the cache.
    clock: Arc<dyn Clock>,
    /// Recent venue snapshots.
    cache: SnapshotCache,
}

impl BookTopSnapshots {
    /// Wraps `inner`, reading book tops from `books` and caching by `clock`.
    pub fn new(
        inner: Arc<dyn SnapshotPort>,
        books: Option<OrderBooks>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner,
            books,
            clock,
            cache: Mutex::default(),
        }
    }
}

impl SnapshotPort for BookTopSnapshots {
    /// Returns the cached or fetched snapshot with the live book's top.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move {
            let now = self.clock.now_ms();
            let cached = self
                .cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .get(instrument)
                .filter(|(at, _)| now.saturating_sub(*at) < SNAPSHOT_TTL_MS)
                .map(|(_, snapshot)| snapshot.clone());
            let mut snapshot = match cached {
                Some(snapshot) => snapshot,
                None => {
                    let snapshot = self.inner.snapshot(instrument).await?;
                    let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
                    cache.retain(|_, (at, _)| now.saturating_sub(*at) < SNAPSHOT_TTL_MS);
                    cache.insert(instrument.clone(), (now, snapshot.clone()));
                    snapshot
                }
            };
            if let Some((bid, ask)) = self
                .books
                .as_ref()
                .and_then(|books| books.live_top(instrument))
            {
                snapshot.best_bid = Some(bid);
                snapshot.best_ask = Some(ask);
            }
            Ok(snapshot)
        })
    }
}
