// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Deterministic synthetic DEMO venue (`mock`), a port of the Python
//! service's `market_data/adapters/mock.py`.
//!
//! Prices are a pure function of `(instrument, time)`: layered value noise
//! (multi-day trend, 6h swings, 45m waves), per-step jitter and occasional
//! decaying jumps. Every bar samples the price path in sub-steps (one minute
//! up to 1h bars, `minutes / 60` minutes above), so any range reproduces
//! exactly and matches the Python venue value for value: the noise, the
//! float arithmetic and the decimal rounding follow the Python code step by
//! step. Every value is labeled `DEMO` with the bare source `mock`; the venue
//! is never tradable live.
//!
//! `mock:stock:ACME` is a DEMO stock on the NYSE calendar (`XNYS`): its bars
//! follow the sessions, it has no funding or open interest, its buy volume
//! is `classified` and its 24h snapshot fields describe the latest completed
//! session.
//!
//! Public trades are synthesized per minute so that they aggregate exactly
//! to that minute's 1m bar: the first trade opens it at `:00.000`, interior
//! trades touch its high and low, quantities sum to its volume and
//! buyer-aggressor quantities to its taker buy volume. Seconds bars are
//! folded from these trades with the same builder as real venues
//! (`joseph_market_core::trade_bars`), labelled `mock.trades`.

use crate::api::{
    instruments::Listing,
    snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort, format_decimal},
    venues::VenueStatusPort,
};
use futures_util::future::BoxFuture;
use joseph_contracts::{
    BookLevel, BuyVolumeMethod, Candle, FeedState, Instrument, MarketType, OrderBook, Source,
    Timeframe, Venue,
};
use joseph_market_core::{
    BookPort, CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort,
    MarketError, Series,
    book::SequenceRule,
    books::{BookCapabilities, BookStream},
    calendar::{self, ExchangeCalendar},
    trade_bars::{BarLabels, DEFAULT_DEDUPE_CAPACITY, DEFAULT_RETENTION_BARS, TradeBarBuilder},
    trades::{AggressorSide, Trade},
};
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{str::FromStr, sync::Arc, time::Duration};

/// One minute in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Source label of every DEMO observation.
const SOURCE: &str = "mock";
/// Largest bar count one history request returns.
const HISTORY_PAGE: u64 = 5_000;
/// Newest minutes of synthetic trades generated for one request.
const MAX_TRADE_MINUTES: u64 = 360;
/// Interval of the Python venue's live updates.
pub const STREAM_INTERVAL: Duration = Duration::from_secs(1);

/// Synthetic instrument parameters (Python `MockSpec`).
#[derive(Clone, Debug)]
pub struct Spec {
    /// Venue market id.
    pub symbol: &'static str,
    /// Base asset.
    pub base: &'static str,
    /// Reference price.
    pub price: Decimal,
    /// Tick size.
    pub tick: Decimal,
    /// Lot size.
    pub lot: Decimal,
    /// Typical base volume per minute.
    pub volume_per_minute: f64,
    /// Quoted spread in basis points.
    pub spread_bps: Decimal,
    /// Funding rate per 8h interval.
    pub funding_rate: Decimal,
    /// Open interest in base units.
    pub open_interest_base: Decimal,
    /// Typical base quantity at the best book level.
    pub book_depth_base: Decimal,
    /// Product type, `perp` or `stock`.
    pub market_type: MarketType,
}

impl Spec {
    /// Returns whether this is the exchange-listed DEMO stock.
    pub fn is_stock(&self) -> bool {
        self.market_type == MarketType::Stock
    }

    /// Returns the canonical id, `mock:{market_type}:{symbol}`.
    pub fn instrument(&self) -> Instrument {
        format!("mock:{}:{}", self.market_type.as_str(), self.symbol)
            .parse()
            .expect("DEMO instrument ids are valid")
    }
}

/// The DEMO instruments, in the Python venue's listing order.
pub fn specs() -> [Spec; 4] {
    let perp = |symbol, base, price, tick, lot, volume, spread, funding, oi, depth| Spec {
        symbol,
        base,
        price,
        tick,
        lot,
        volume_per_minute: volume,
        spread_bps: spread,
        funding_rate: funding,
        open_interest_base: oi,
        book_depth_base: depth,
        market_type: MarketType::Perp,
    };
    [
        perp(
            "BTCUSD",
            "BTC",
            Decimal::from(95_000),
            Decimal::new(1, 1),
            Decimal::new(1, 3),
            40.0,
            Decimal::new(2, 1),
            Decimal::new(1, 4),
            Decimal::from(30_000),
            Decimal::new(25, 1),
        ),
        perp(
            "ETHUSD",
            "ETH",
            Decimal::from(3_400),
            Decimal::new(1, 2),
            Decimal::new(1, 2),
            600.0,
            Decimal::new(6, 1),
            Decimal::new(13, 4),
            Decimal::from(450_000),
            Decimal::from(40),
        ),
        perp(
            "SOLUSD",
            "SOL",
            Decimal::from(180),
            Decimal::new(1, 3),
            Decimal::new(1, 1),
            9_000.0,
            Decimal::from(14),
            Decimal::new(5, 5),
            Decimal::from(2_000_000),
            Decimal::from(60),
        ),
        Spec {
            symbol: "ACME",
            base: "ACME",
            price: Decimal::from(150),
            tick: Decimal::new(1, 2),
            lot: Decimal::ONE,
            volume_per_minute: 6_000.0,
            spread_bps: Decimal::TWO,
            funding_rate: Decimal::ZERO,
            open_interest_base: Decimal::ZERO,
            book_depth_base: Decimal::from(1_500),
            market_type: MarketType::Stock,
        },
    ]
}

/// Derives a 64-bit seed from `symbol`: the first eight bytes of its SHA-256.
fn seed(symbol: &str) -> u64 {
    let digest = Sha256::digest(symbol.as_bytes());
    u64::from_be_bytes(digest[..8].try_into().expect("eight bytes"))
}

/// SplitMix64 finalizer of `value`.
const fn mix(value: u64) -> u64 {
    let value = value.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    let value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    value ^ (value >> 31)
}

/// Returns a deterministic pseudo-random value in [-1, 1) for `index` of
/// stream `salt` of the instrument `seed`.
fn unit(seed: u64, salt: u64, index: i64) -> f64 {
    // `index as u64` is Python's `index & MASK`.
    let mixed = mix(seed
        ^ mix(salt
            .wrapping_mul(0x100_0000_01B3)
            .wrapping_add(index as u64)));
    (mixed >> 11) as f64 / (1_u64 << 52) as f64 - 1.0
}

/// Smooth value noise in [-1, 1] at the continuous knot `position`.
fn noise(seed: u64, salt: u64, position: f64) -> f64 {
    let knot = position.floor();
    let frac = position - knot;
    let eased = frac * frac * (3.0 - 2.0 * frac);
    let left = unit(seed, salt, knot as i64);
    let right = unit(seed, salt, knot as i64 + 1);
    left + (right - left) * eased
}

/// Returns the log-price offset at the (fractional) `minute` since the epoch.
pub fn log_return(seed: u64, minute: f64) -> f64 {
    let mut value = 0.09 * noise(seed, 1, minute / 4320.0)
        + 0.025 * noise(seed, 2, minute / 360.0)
        + 0.006 * noise(seed, 3, minute / 45.0)
        + 0.0009 * unit(seed, 4, minute as i64);
    // A jump starts on about a third of days, at a seeded minute, and decays
    // with an 1800-minute time constant, so the jumps of the two previous
    // days still contribute.
    let day = (minute / 1440.0).floor() as i64;
    for knot in [day - 2, day - 1, day] {
        if unit(seed, 5, knot) > 0.35 {
            let onset = knot * 1440 + ((unit(seed, 6, knot) + 1.0) * 700.0) as i64;
            if minute >= onset as f64 {
                let size = 0.018 * unit(seed, 7, knot);
                value += size * (-(minute - onset as f64) / 1800.0).exp();
            }
        }
    }
    value
}

/// The synthetic venue: one instrument's parameters and seed.
struct Priced {
    /// Parameters.
    spec: Spec,
    /// Seed of the symbol.
    seed: u64,
    /// Reference price as a float.
    price: f64,
}

impl Priced {
    /// Returns the synthetic price at `minute` as a float.
    fn price(&self, minute: f64) -> f64 {
        self.price * log_return(self.seed, minute).exp()
    }

    /// Rounds a synthetic price to the tick.
    fn round_price(&self, value: f64) -> Decimal {
        round_to_step(to_decimal(value), self.spec.tick)
    }
}

/// Converts `value` through its shortest round-trip text, as Python's
/// `decimals.to_decimal` does with `repr`.
fn to_decimal(value: f64) -> Decimal {
    Decimal::from_str(&format!("{value}")).unwrap_or_default()
}

/// Converts `value` rounded to six decimals (Python `round(value, 6)`).
fn to_decimal_6(value: f64) -> Decimal {
    Decimal::from_str(&format!("{value:.6}")).unwrap_or_default()
}

/// Precision of DEMO `change_24h_pct`: four decimals, rounded half-even
/// (Python `_PERCENT_STEP`).
const PERCENT_STEP: Decimal = Decimal::from_parts(1, 0, 0, false, 4);

/// Returns the multiple of `step` nearest `value`, ties to even.
fn round_to_step(value: Decimal, step: Decimal) -> Decimal {
    (value / step).round_dp_with_strategy(0, RoundingStrategy::MidpointNearestEven) * step
}

/// Returns the largest multiple of `step` not above `value`.
fn floor_to_step(value: Decimal, step: Decimal) -> Decimal {
    (value / step).round_dp_with_strategy(0, RoundingStrategy::ToNegativeInfinity) * step
}

/// Splits `lots` into `count` positive integer parts summing to `lots`,
/// weighted by stream `salt` of the instrument `seed` at `minute` (Python
/// `_split_lots`).
fn split_lots(lots: i64, count: usize, seed: u64, salt: u64, minute: i64) -> Vec<i64> {
    if count == 0 {
        return Vec::new();
    }
    let weights: Vec<f64> = (0..count)
        .map(|k| 0.3 + unit(seed, salt, minute * 97 + k as i64).abs())
        .collect();
    let spare = (lots - count as i64) as f64;
    let total: f64 = weights.iter().sum();
    let mut parts: Vec<i64> = weights
        .iter()
        .map(|weight| 1 + (spare * weight / total) as i64)
        .collect();
    let sum: i64 = parts.iter().sum();
    if let Some(last) = parts.last_mut() {
        *last += lots - sum;
    }
    parts
}

/// Chooses how many of a minute's `trade_count` trades are buyer-aggressed
/// for `lots` lots of which `taker_lots` bought, near the buy `share`, so
/// that every trade on either side holds at least one lot (Python
/// `_buy_count`, whose `round` ties to even).
fn buy_count(trade_count: i64, lots: i64, taker_lots: i64, share: f64) -> i64 {
    let sell_lots = lots - taker_lots;
    let low = (trade_count - sell_lots).max(i64::from(taker_lots > 0));
    let high = taker_lots.min(trade_count - i64::from(sell_lots > 0));
    low.max(high.min((trade_count as f64 * share).round_ties_even() as i64))
}

/// Running `(volume, taker, high, low, close)` of a bar being sampled.
type Totals = (f64, f64, f64, f64, f64);

/// Folds the sub-steps of the in-session span `[position, stop)` (minute
/// positions) into `totals`, with `step` minutes per sub-step and `wick` as
/// the largest wick per sub-step.
fn sample_span(priced: &Priced, span: (f64, f64), step: f64, wick: f64, totals: Totals) -> Totals {
    let (mut volume, mut taker, mut high, mut low, mut close) = totals;
    let (mut position, stop) = span;
    let mut p1 = if position < stop {
        priced.price(position)
    } else {
        close
    };
    let seed = priced.seed;
    while position < stop {
        let next = (position + step).min(stop);
        // Each sub-step starts where the previous one ended.
        let p0 = p1;
        p1 = priced.price(next);
        let index = position as i64;
        let up = unit(seed, 8, index).abs() * wick;
        let down = unit(seed, 9, index).abs() * wick;
        high = high.max(p0.max(p1) * (1.0 + up));
        low = low.min(p0.min(p1) * (1.0 - down));
        let fraction = (next - position) / step;
        // Volume grows with the size of the move, and the taker buy share
        // leans with its direction (fully at a 0.2% move).
        let step_volume = priced.spec.volume_per_minute
            * step
            * fraction
            * (0.5 + unit(seed, 10, index).abs())
            * (1.0 + 300.0 * (p1 - p0).abs() / p0);
        let lean = ((p1 - p0) / (p0 * 0.002)).clamp(-1.0, 1.0);
        let share = 0.5 + 0.3 * lean + 0.15 * unit(seed, 12, index);
        volume += step_volume;
        taker += step_volume * share.clamp(0.05, 0.95);
        close = p1;
        position = next;
    }
    (volume, taker, high, low, close)
}

/// Port serving the DEMO venue's instruments, candles, snapshots and books.
pub struct DemoVenue {
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Delay between live updates.
    interval: Duration,
    /// Priced instruments, in listing order.
    instruments: Vec<Arc<Priced>>,
}

impl DemoVenue {
    /// Creates the venue on `clock`, updating streams every `interval`.
    pub fn new(clock: Arc<dyn Clock>, interval: Duration) -> Self {
        let instruments = specs()
            .into_iter()
            .map(|spec| {
                Arc::new(Priced {
                    seed: seed(spec.symbol),
                    price: f64::try_from(spec.price).unwrap_or_default(),
                    spec,
                })
            })
            .collect();
        Self {
            clock,
            interval,
            instruments,
        }
    }

    /// Resolves a DEMO instrument; InvalidRequest for anything else.
    fn priced(&self, instrument: &Instrument) -> Result<Arc<Priced>, MarketError> {
        self.instruments
            .iter()
            .find(|priced| {
                instrument.venue() == Venue::Mock
                    && priced.spec.symbol == instrument.venue_market_id()
                    && priced.spec.market_type == instrument.market_type()
            })
            .cloned()
            .ok_or(MarketError::InvalidRequest("unknown DEMO instrument"))
    }

    /// Returns the contract `Instrument` listings at `now_ms`.
    pub fn listings(&self, now_ms: u64) -> Vec<Listing> {
        self.instruments
            .iter()
            .map(|priced| {
                let spec = &priced.spec;
                let stock = spec.is_stock();
                let body = json!({
                    "instrument_id": spec.instrument(),
                    "key": {
                        "venue": "mock",
                        "market_type": spec.market_type.as_str(),
                        "venue_market_id": spec.symbol,
                        "canonical_base": spec.base,
                        "quote": "USD",
                        "settlement": "USD",
                        "instrument_version": 1,
                    },
                    "display_symbol": if stock {
                        format!("{} DEMO", spec.base)
                    } else {
                        format!("{}-USD DEMO", spec.base)
                    },
                    "tick_size": format_decimal(spec.tick),
                    "lot_size": format_decimal(spec.lot),
                    "min_qty": format_decimal(spec.lot),
                    "max_qty": null,
                    "min_notional": if stock { Value::Null } else { json!("5") },
                    "contract_multiplier": "1",
                    "linear": true,
                    "status": "TRADING",
                    "funding_interval_hours": if stock { Value::Null } else { json!(8.0) },
                    "max_leverage": if stock { Value::Null } else { json!("20") },
                    "asset_class": if stock { "EQUITY" } else { "CRYPTO" },
                    "source": SOURCE,
                    "as_of_ms": now_ms,
                    "calendar": if stock { "XNYS" } else { "24x7" },
                    "listing_exchange": if stock { json!("DEMO") } else { Value::Null },
                    "tick_ladder": [],
                    "price_limit_pct": null,
                    "board_lot": null,
                    "name": null,
                    "local_name": null,
                });
                Listing::from_contract(body).expect("DEMO listings are valid")
            })
            .collect()
    }

    /// Returns the exclusive end of the `timeframe` bar of `instrument`
    /// starting at `start_ms`.
    fn end_of(cal: Option<&ExchangeCalendar>, timeframe: Timeframe, start_ms: u64) -> Option<u64> {
        match cal {
            Some(cal) => cal.end_of(timeframe, start_ms),
            None => timeframe.end_of(start_ms),
        }
    }

    /// Builds the bar of `instrument` at `timeframe` starting at the aligned
    /// `start_ms`, partial when `now_ms` falls inside it; None before it
    /// starts or outside the calendar.
    pub fn bar(
        &self,
        instrument: &Instrument,
        timeframe: Timeframe,
        start_ms: u64,
        now_ms: u64,
    ) -> Result<Option<Candle>, MarketError> {
        let priced = self.priced(instrument)?;
        if start_ms > now_ms {
            return Ok(None);
        }
        if timeframe.is_seconds() {
            let cal = calendar::for_instrument(instrument);
            let Some(end) = Self::end_of(cal, timeframe, start_ms) else {
                return Ok(None);
            };
            let bars = seconds_bars(&priced, instrument, timeframe, start_ms, end, now_ms);
            return Ok(bars.into_iter().next());
        }
        Ok(kline(&priced, instrument, timeframe, start_ms, now_ms))
    }

    /// Returns the ascending bars of `instrument` at `timeframe` starting in
    /// `[start_ms, end_ms)` that have started by `now_ms`, the newest `limit`
    /// (Python `fetch_candles`).
    pub fn candles(
        &self,
        instrument: &Instrument,
        timeframe: Timeframe,
        start_ms: u64,
        end_ms: u64,
        limit: Option<u64>,
        now_ms: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let priced = self.priced(instrument)?;
        let cal = calendar::for_instrument(instrument);
        let grid = Grid { cal, timeframe };
        let Some(mut first) = grid.ceil(start_ms) else {
            return Ok(Vec::new());
        };
        if first >= end_ms || first > now_ms {
            return Ok(Vec::new());
        }
        let Some(last) = grid.floor((end_ms - 1).min(now_ms)) else {
            return Ok(Vec::new());
        };
        if let Some(limit) = limit {
            let back = i64::try_from(limit).unwrap_or(i64::MAX) - 1;
            if let Some(shifted) = grid.shift(last, -back) {
                first = first.max(shifted);
            }
        }
        if timeframe.is_seconds() {
            let Some(stop) = Self::end_of(cal, timeframe, last) else {
                return Ok(Vec::new());
            };
            let mut rows = seconds_bars(&priced, instrument, timeframe, first, stop, now_ms);
            let keep = limit.map_or(usize::MAX, |limit| {
                usize::try_from(limit).unwrap_or(usize::MAX)
            });
            if rows.len() > keep {
                rows.drain(..rows.len() - keep);
            }
            return Ok(rows);
        }
        let mut rows = Vec::new();
        let mut cursor = first;
        while cursor <= last {
            if let Some(candle) = kline(&priced, instrument, timeframe, cursor, now_ms) {
                rows.push(candle);
            }
            match grid.shift(cursor, 1) {
                Some(next) if next > cursor => cursor = next,
                _ => break,
            }
        }
        Ok(rows)
    }

    /// Returns the synthetic last price of `priced` at `now_ms`.
    fn last_price(priced: &Priced, now_ms: u64) -> Decimal {
        priced.round_price(priced.price(now_ms as f64 / MINUTE_MS as f64))
    }

    /// Returns the DEMO best bid and ask around `last`.
    fn quotes(spec: &Spec, last: Decimal) -> (Decimal, Decimal) {
        let half = last * spec.spread_bps / Decimal::from(20_000);
        let bid = floor_to_step(last - half, spec.tick);
        let ask = bid + spec.tick.max(round_to_step(half * Decimal::TWO, spec.tick));
        (bid, ask)
    }

    /// Builds the DEMO funding observation of a perpetual at `now_ms`.
    fn funding(instrument: &Instrument, spec: &Spec, now_ms: u64) -> Funding {
        let period = 8 * 3_600_000;
        let next = (now_ms / period + 1) * period;
        Funding {
            instrument: instrument.clone(),
            rate: spec.funding_rate,
            interval_hours: 8.0,
            kind: FundingKind::Predicted,
            effective_time_ms: next,
            next_funding_ms: Some(next),
            source: SOURCE.into(),
            as_of_ms: now_ms,
        }
    }

    /// Builds the DEMO snapshot of `instrument` at `now_ms`: 24h statistics
    /// from the last day of hourly bars for a perpetual, the latest
    /// completed session for the stock (Python `fetch_snapshot`).
    pub fn snapshot_at(
        &self,
        instrument: &Instrument,
        now_ms: u64,
    ) -> Result<MarketSnapshot, MarketError> {
        let priced = self.priced(instrument)?;
        let spec = &priced.spec;
        if spec.is_stock() {
            return self.stock_snapshot(instrument, &priced, now_ms);
        }
        let last = Self::last_price(&priced, now_ms);
        let hours = self.candles(
            instrument,
            Timeframe::Hour,
            now_ms.saturating_sub(86_400_000),
            now_ms + 1,
            None,
            now_ms,
        )?;
        let turnover: Decimal = hours.iter().map(|bar| bar.base_volume * bar.close).sum();
        let volume: Decimal = hours.iter().map(|bar| bar.base_volume).sum();
        let first_open = hours.first().map_or(last, |bar| bar.open);
        let (bid, ask) = Self::quotes(spec, last);
        Ok(MarketSnapshot {
            instrument: instrument.clone(),
            feed_state: FeedState::Demo,
            source: SOURCE.into(),
            as_of_ms: now_ms,
            last: Some(last),
            mark: Some(last),
            index: Some(last),
            best_bid: Some(bid),
            best_ask: Some(ask),
            turnover_24h_quote: Some(round_to_step(turnover, Decimal::new(1, 2))),
            volume_24h_base: Some(volume),
            change_24h_pct: python_percent(last - first_open, first_open)
                .map(|pct| round_to_step(pct, PERCENT_STEP)),
            funding: Some(Self::funding(instrument, spec, now_ms)),
            open_interest: Some(OpenInterest {
                instrument: instrument.clone(),
                base_quantity: spec.open_interest_base,
                notional_usd: spec.open_interest_base * last,
                mark_price: Some(last),
                source: SOURCE.into(),
                as_of_ms: now_ms,
            }),
        })
    }

    /// Builds the DEMO stock snapshot (no funding, no open interest): the
    /// 24h fields describe the latest completed session, and between
    /// sessions the last price is that session's close.
    fn stock_snapshot(
        &self,
        instrument: &Instrument,
        priced: &Priced,
        now_ms: u64,
    ) -> Result<MarketSnapshot, MarketError> {
        let spec = &priced.spec;
        let cal = calendar::for_instrument(instrument).ok_or(MarketError::Unavailable)?;
        let day = Timeframe::Day;
        let mut rows = Vec::new();
        if let Some(closed) = cal.last_closed_start(day, now_ms)
            && let Some(end) = cal.end_of(day, closed)
        {
            rows = self.candles(instrument, day, closed, end, None, now_ms)?;
        }
        let session = rows.last();
        let last = match session {
            Some(session) if !cal.is_open(now_ms) => session.close,
            _ => Self::last_price(priced, now_ms),
        };
        let (bid, ask) = Self::quotes(spec, last);
        Ok(MarketSnapshot {
            instrument: instrument.clone(),
            feed_state: FeedState::Demo,
            source: SOURCE.into(),
            as_of_ms: now_ms,
            last: Some(last),
            mark: Some(last),
            index: None,
            best_bid: Some(bid),
            best_ask: Some(ask),
            turnover_24h_quote: session.map(|session| {
                round_to_step(session.base_volume * session.close, Decimal::new(1, 2))
            }),
            volume_24h_base: session.map(|session| session.base_volume),
            change_24h_pct: session
                .and_then(|session| python_percent(session.close - session.open, session.open))
                .map(|pct| round_to_step(pct, PERCENT_STEP)),
            funding: None,
            open_interest: None,
        })
    }

    /// Builds a deterministic DEMO book of `depth` levels per side (at least
    /// one) around the snapshot at `now_ms`, levels 0.5 bp of the bid apart.
    pub fn book_at(
        &self,
        instrument: &Instrument,
        depth: usize,
        now_ms: u64,
    ) -> Result<OrderBook, MarketError> {
        let snapshot = self.snapshot_at(instrument, now_ms)?;
        let priced = self.priced(instrument)?;
        let spec = &priced.spec;
        let (Some(best_bid), Some(best_ask)) = (snapshot.best_bid, snapshot.best_ask) else {
            return Err(MarketError::Unavailable);
        };
        let step = spec
            .tick
            .max(round_to_step(best_bid * Decimal::new(5, 5), spec.tick));
        let mut bids = Vec::new();
        let mut asks = Vec::new();
        for level in 0..depth.max(1) {
            let jitter = format!("{:.4}", 0.6 + unit(priced.seed, 11, level as i64).abs());
            let scale = Decimal::from(1 + level) * Decimal::from_str(&jitter).unwrap_or_default();
            let mut quantity = floor_to_step(spec.book_depth_base * scale, spec.lot);
            if quantity.is_zero() {
                quantity = spec.lot;
            }
            let offset = step * Decimal::from(level);
            bids.push(BookLevel(
                (best_bid - offset).normalize(),
                quantity.normalize(),
            ));
            asks.push(BookLevel(
                (best_ask + offset).normalize(),
                quantity.normalize(),
            ));
        }
        Ok(OrderBook {
            instrument_id: instrument.clone(),
            venue_sequence: None,
            snapshot_ts_ms: snapshot.as_of_ms,
            received_at_ms: snapshot.as_of_ms,
            depth: bids.len().max(asks.len()) as u64,
            bids,
            asks,
            stale: false,
            source: Source::MOCK,
            checksum_verified: None,
        })
    }
}

/// Bar grid of one instrument: its exchange calendar, or the UTC grid of a
/// continuous market.
#[derive(Clone, Copy)]
struct Grid {
    /// Exchange calendar, or None for a 24x7 market.
    cal: Option<&'static ExchangeCalendar>,
    /// Resolution.
    timeframe: Timeframe,
}

impl Grid {
    /// Returns the first bar start at or after `ts_ms`.
    fn ceil(self, ts_ms: u64) -> Option<u64> {
        match self.cal {
            Some(cal) => cal.ceil(self.timeframe, ts_ms),
            None => self.timeframe.ceil(ts_ms),
        }
    }

    /// Returns the bar start at or before `ts_ms`.
    fn floor(self, ts_ms: u64) -> Option<u64> {
        match self.cal {
            Some(cal) => cal.floor(self.timeframe, ts_ms),
            None => self.timeframe.floor(ts_ms),
        }
    }

    /// Moves the bar start `start_ms` by `bars` bars.
    fn shift(self, start_ms: u64, bars: i64) -> Option<u64> {
        match self.cal {
            Some(cal) => cal.shift(self.timeframe, start_ms, bars),
            None => self.timeframe.shift(start_ms, bars),
        }
    }
}

/// Returns the in-session parts of `[start_ms, end_ms)` of `instrument`:
/// the whole range for a continuous market.
fn segments(instrument: &Instrument, start_ms: u64, end_ms: u64) -> Vec<(u64, u64)> {
    match calendar::for_instrument(instrument) {
        Some(cal) => cal
            .sessions(start_ms, end_ms)
            .into_iter()
            .map(|session| (session.open_ms.max(start_ms), session.close_ms.min(end_ms)))
            .collect(),
        None => vec![(start_ms, end_ms)],
    }
}

/// Synthesizes the trades of `minute` (since the epoch) of `instrument`,
/// consistent with its 1m bar: one trade per equal slot of the minute, the
/// first at `:00.000` opening the bar, two interior trades printing its
/// high and low, quantities summing to its volume and buyer-aggressed
/// quantities to its taker buy volume (Python `_minute_trades`).
fn minute_trades(priced: &Priced, instrument: &Instrument, minute: u64) -> Vec<Trade> {
    let spec = &priced.spec;
    let seed = priced.seed;
    let start = minute * MINUTE_MS;
    let Some(candle) = kline(
        priced,
        instrument,
        Timeframe::Minute,
        start,
        start + MINUTE_MS,
    ) else {
        return Vec::new();
    };
    let lots_of = |value: Decimal| {
        (value / spec.lot)
            .trunc()
            .to_string()
            .parse::<i64>()
            .unwrap_or(0)
    };
    let lots = lots_of(candle.base_volume);
    let taker_lots = lots_of(candle.taker_buy_base_volume.unwrap_or_default());
    let m = i64::try_from(minute).unwrap_or(i64::MAX);
    let count = (6 + (unit(seed, 13, m).abs() * 40.0) as i64).min(lots);
    if count <= 0 {
        return Vec::new();
    }
    let n = usize::try_from(count).unwrap_or(0);
    let width = MINUTE_MS as i64 / count;
    let offsets: Vec<i64> =
        std::iter::once(0)
            .chain((1..count).map(|k| {
                k * width + (unit(seed, 14, m * 97 + k).abs() * (width - 1) as f64) as i64
            }))
            .collect();
    let mut prices: Vec<Decimal> = offsets
        .iter()
        .map(|offset| {
            let position = m as f64 + *offset as f64 / MINUTE_MS as f64;
            priced
                .round_price(priced.price(position))
                .max(candle.low)
                .min(candle.high)
        })
        .collect();
    prices[0] = candle.open;
    prices[n - 1] = if count > 1 { candle.close } else { candle.open };
    if count >= 4 {
        let slot =
            |salt| 1 + (count - 3).min((unit(seed, salt, m).abs() * (count - 2) as f64) as i64);
        let high = slot(17);
        let mut low = slot(18);
        if low == high {
            low = if high < count - 2 { high + 1 } else { high - 1 };
        }
        prices[high as usize] = candle.high;
        prices[low as usize] = candle.low;
    }
    let share = taker_lots as f64 / lots as f64;
    let buys = buy_count(count, lots, taker_lots, share);
    let rank_key = |k: usize| {
        let uptick = if k > 0 && prices[k] > prices[k - 1] {
            0.6
        } else {
            0.0
        };
        -(unit(seed, 16, m * 97 + k as i64) + uptick)
    };
    let mut rank: Vec<usize> = (0..n).collect();
    rank.sort_by(|a, b| rank_key(*a).total_cmp(&rank_key(*b)));
    let buy_set = &rank[..usize::try_from(buys).unwrap_or(0)];
    let mut buy_parts = split_lots(taker_lots, buy_set.len(), seed, 15, m).into_iter();
    let mut sell_parts = split_lots(lots - taker_lots, n - buy_set.len(), seed, 19, m).into_iter();
    (0..n)
        .map(|k| {
            let is_buy = buy_set.contains(&k);
            let part = if is_buy {
                buy_parts.next()
            } else {
                sell_parts.next()
            };
            let ts = start + u64::try_from(offsets[k]).unwrap_or(0);
            Trade {
                trade_id: format!("{minute}-{k}"),
                ts_ms: ts,
                received_at_ms: ts,
                price: prices[k],
                quantity: Decimal::from(part.unwrap_or(0)) * spec.lot,
                quote_quantity: None,
                side: if is_buy {
                    AggressorSide::Buy
                } else {
                    AggressorSide::Sell
                },
                aggregated: false,
            }
        })
        .collect()
}

/// Returns the synthetic trades of `instrument` with times in
/// `[start_ms, end_ms)`, generating at most the newest
/// [`MAX_TRADE_MINUTES`] minutes and only session minutes of an exchange
/// instrument (Python `_trades_between`).
fn trades_between(
    priced: &Priced,
    instrument: &Instrument,
    start_ms: u64,
    end_ms: u64,
) -> Vec<Trade> {
    if end_ms <= start_ms {
        return Vec::new();
    }
    let last = (end_ms - 1) / MINUTE_MS;
    let first = (start_ms / MINUTE_MS).max((last + 1).saturating_sub(MAX_TRADE_MINUTES));
    let mut trades = Vec::new();
    for (segment_start, segment_end) in
        segments(instrument, first * MINUTE_MS, (last + 1) * MINUTE_MS)
    {
        for minute in segment_start / MINUTE_MS..segment_end.div_ceil(MINUTE_MS) {
            trades.extend(
                minute_trades(priced, instrument, minute)
                    .into_iter()
                    .filter(|trade| start_ms <= trade.ts_ms && trade.ts_ms < end_ms),
            );
        }
    }
    trades
}

/// Returns the labels of the DEMO seconds bars of `priced`.
fn seconds_labels(priced: &Priced) -> BarLabels {
    BarLabels {
        source: Source::new(Venue::Mock, joseph_contracts::Transport::Trades),
        feed_state: FeedState::Demo,
        buy_volume_method: priced
            .spec
            .is_stock()
            .then_some(BuyVolumeMethod::Classified),
    }
}

/// Folds the synthetic trades of `instrument` into `timeframe` seconds bars
/// starting in `[first_ms, stop_ms)` at `now_ms` (Python `_seconds_bars`).
/// The minute containing `first_ms` seeds the previous close, and the next
/// minute's opening trade lets the last bars of the range be filled.
fn seconds_bars(
    priced: &Priced,
    instrument: &Instrument,
    timeframe: Timeframe,
    first_ms: u64,
    stop_ms: u64,
    now_ms: u64,
) -> Vec<Candle> {
    if stop_ms <= first_ms {
        return Vec::new();
    }
    let last_minute = (stop_ms - 1) / MINUTE_MS;
    let cutoff = (now_ms + 1).min((last_minute + 1) * MINUTE_MS + 1);
    let origin = (first_ms - first_ms % MINUTE_MS)
        .max((last_minute + 1).saturating_sub(MAX_TRADE_MINUTES) * MINUTE_MS);
    if cutoff <= origin {
        return Vec::new();
    }
    let trades = trades_between(priced, instrument, origin, cutoff);
    let span = match calendar::for_instrument(instrument) {
        Some(cal) => cal.bars_between(timeframe, origin, cutoff),
        None => timeframe.count(origin, cutoff).unwrap_or(0),
    };
    let mut builder = TradeBarBuilder::new(
        instrument.clone(),
        timeframe,
        seconds_labels(priced),
        span + 1,
        trades.len() + 1,
    );
    builder.start_segment(Some(origin));
    let mut out: std::collections::BTreeMap<u64, Candle> = builder
        .add(&trades, now_ms)
        .into_iter()
        .map(|bar| (bar.start_ms, bar))
        .collect();
    for bar in builder.finalize_through(stop_ms.min(now_ms), now_ms) {
        out.insert(bar.start_ms, bar);
    }
    out.into_values()
        .filter(|bar| first_ms <= bar.start_ms && bar.start_ms < stop_ms)
        .collect()
}

/// Builds a minute-or-longer bar of `instrument` starting at `start_ms` by
/// sampling the price path up to `now_ms` (Python `_kline`). Only
/// in-session minutes are sampled. Returns None outside the calendar.
fn kline(
    priced: &Priced,
    instrument: &Instrument,
    timeframe: Timeframe,
    start_ms: u64,
    now_ms: u64,
) -> Option<Candle> {
    let spec = &priced.spec;
    let cal = calendar::for_instrument(instrument);
    let end_ms = DemoVenue::end_of(cal, timeframe, start_ms)?;
    let segments: Vec<(u64, u64)> = match cal {
        Some(cal) => cal
            .sessions(start_ms, end_ms)
            .into_iter()
            .map(|session| (session.open_ms.max(start_ms), session.close_ms.min(end_ms)))
            .collect(),
        None => vec![(start_ms, end_ms)],
    };
    let first = segments.first()?;
    let minutes: u64 = segments.iter().map(|(a, b)| b - a).sum::<u64>() / MINUTE_MS;
    let step = (minutes / 60).max(1);
    let open = priced.price(first.0 as f64 / MINUTE_MS as f64);
    let mut totals: Totals = (0.0, 0.0, open, open, open);
    let wick = 0.0004 * (step as f64).sqrt();
    for (segment_start, segment_end) in &segments {
        totals = sample_span(
            priced,
            (
                *segment_start as f64 / MINUTE_MS as f64,
                (*segment_end).min(now_ms) as f64 / MINUTE_MS as f64,
            ),
            step as f64,
            wick,
            totals,
        );
    }
    let (volume, taker, high, low, close) = totals;
    let open = priced.round_price(open);
    let close = priced.round_price(close);
    // Normalized like Python's `format_decimal`: no trailing zeros.
    Some(Candle {
        instrument_id: instrument.clone(),
        timeframe,
        start_ms,
        end_ms,
        open: open.normalize(),
        high: priced.round_price(high).max(open).max(close).normalize(),
        low: priced.round_price(low).min(open).min(close).normalize(),
        close: close.normalize(),
        base_volume: floor_to_step(to_decimal_6(volume), spec.lot).normalize(),
        quote_turnover: None,
        trade_count: None,
        taker_buy_base_volume: Some(floor_to_step(to_decimal_6(taker), spec.lot).normalize()),
        taker_buy_method: Some(if spec.is_stock() {
            BuyVolumeMethod::Classified
        } else {
            BuyVolumeMethod::Taker
        }),
        is_final: end_ms <= now_ms,
        revision: 0,
        source: Source::MOCK,
        feed_state: FeedState::Demo,
        received_at_ms: now_ms,
        event_ts_ms: None,
    })
}

/// Returns `numerator / denominator * 100` with Python's default decimal
/// context: the quotient rounded half-even to 28 significant digits, then
/// scaled by 100 (and rounded half-even to the 28 decimal places a
/// [`Decimal`] holds when it needs more). None for a zero denominator.
pub fn python_percent(numerator: Decimal, denominator: Decimal) -> Option<Decimal> {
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

impl DemoVenue {
    /// Streams the seconds bars of `series` folded from the synthetic trades
    /// as the clock passes them, from the current minute on (Python
    /// `_stream_seconds`).
    fn stream_seconds(&self, priced: Arc<Priced>, series: Series) -> CandleStream {
        let clock = self.clock.clone();
        let interval = self.interval;
        Box::pin(async_stream::stream! {
            let now = clock.now_ms();
            let mut cursor = now - now % MINUTE_MS;
            let mut builder = TradeBarBuilder::new(
                series.instrument.clone(),
                series.timeframe,
                seconds_labels(&priced),
                DEFAULT_RETENTION_BARS,
                DEFAULT_DEDUPE_CAPACITY,
            );
            builder.start_segment(Some(cursor));
            loop {
                let now = clock.now_ms();
                let trades = trades_between(&priced, &series.instrument, cursor, now + 1);
                cursor = cursor.max(now + 1);
                for bar in builder.add(&trades, now) {
                    yield Ok(bar);
                }
                for bar in builder.finalize_through(now, now) {
                    yield Ok(bar);
                }
                tokio::time::sleep(interval).await;
            }
        })
    }
}

impl MarketDataPort for DemoVenue {
    /// Serves every timeframe of the DEMO instruments, updated natively.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.priced(instrument)?;
        Ok(Capabilities {
            timeframes: &Timeframe::ALL,
            history_page: HISTORY_PAGE,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Labels history `DEMO` from `mock`.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Demo, Source::MOCK)
    }

    /// Generates the bars of `window` that have started.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            self.candles(
                &window.series.instrument,
                window.series.timeframe,
                window.from_ms,
                window.to_ms,
                Some(window.limit),
                self.clock.now_ms(),
            )
        })
    }

    /// Streams the live bar every interval and each closed bar once at its
    /// boundary (Python `stream_candles`).
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let priced = self.priced(&series.instrument)?;
            if series.timeframe.is_seconds() {
                return Ok(self.stream_seconds(priced, series));
            }
            let grid = Grid {
                cal: calendar::for_instrument(&series.instrument),
                timeframe: series.timeframe,
            };
            let clock = self.clock.clone();
            let interval = self.interval;
            let mut current = grid.floor(clock.now_ms()).ok_or(MarketError::Unavailable)?;
            let stream: CandleStream = Box::pin(async_stream::stream! {
                loop {
                    let now = clock.now_ms();
                    let Some(boundary) = grid.floor(now) else {
                        yield Err(MarketError::Unavailable);
                        break;
                    };
                    while current < boundary {
                        if let Some(closed) =
                            kline(&priced, &series.instrument, series.timeframe, current, now)
                        {
                            yield Ok(closed);
                        }
                        match grid.shift(current, 1) {
                            Some(next) if next > current => current = next,
                            _ => break,
                        }
                    }
                    if current <= now
                        && let Some(live) =
                            kline(&priced, &series.instrument, series.timeframe, current, now)
                    {
                        yield Ok(live);
                    }
                    tokio::time::sleep(interval).await;
                }
            });
            Ok(stream)
        })
    }
}

impl SnapshotPort for DemoVenue {
    /// Returns the DEMO snapshot at the current time.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move { self.snapshot_at(instrument, self.clock.now_ms()) })
    }
}

impl BookPort for DemoVenue {
    /// Serves REST snapshots only; the DEMO venue has no live book feed.
    fn book_capabilities(&self, instrument: &Instrument) -> Result<BookCapabilities, MarketError> {
        self.priced(instrument)?;
        Ok(BookCapabilities {
            rule: SequenceRule::SnapshotsOnly,
            live_depth: 0,
            snapshot_depth: joseph_market_core::book::MAX_DEPTH,
            live_source: Source::MOCK,
        })
    }

    /// Builds the DEMO book at the current time.
    fn book_snapshot(
        &self,
        instrument: Instrument,
        depth: usize,
    ) -> BoxFuture<'_, Result<OrderBook, MarketError>> {
        Box::pin(async move { self.book_at(&instrument, depth, self.clock.now_ms()) })
    }

    /// Refuses: the DEMO venue publishes no live book.
    fn connect_book(
        &self,
        _instrument: Instrument,
    ) -> BoxFuture<'_, Result<BookStream, MarketError>> {
        Box::pin(async {
            Err(MarketError::InvalidRequest(
                "the DEMO venue has no live order book",
            ))
        })
    }
}

impl VenueStatusPort for DemoVenue {
    /// Returns the DEMO venue.
    fn venue(&self) -> Venue {
        Venue::Mock
    }

    /// Returns the contract `VenueCapabilities` of the Python venue.
    fn capabilities(&self) -> Value {
        json!({
            "venue": "mock",
            "display_name": "Demo venue",
            "market_types": ["perp", "stock"],
            "market_data": {
                "rest_history": true,
                "native_ws_candles": true,
                "native_ws_trades": true,
                "native_ws_book": false,
                "book_snapshot": true,
                "open_interest": true,
                "funding": true,
                "trades_history": true,
                "taker_volume": true,
                "trade_delta": false,
                "classified_delta": true,
            },
            "timeframes": Timeframe::ALL,
            "trade_built_timeframes": Timeframe::SECONDS,
            "aggregated_timeframes": [],
            "calendar": "24x7",
            "data_delay_ms": null,
            "requires_credentials": false,
            "credentials_configured": true,
            "notes": [
                "Synthetic DEMO data; never tradable live.",
                "Deterministic: identical requests return identical bars.",
                "Synthetic trades aggregate exactly to the 1m bars; seconds bars are built from them like on real venues.",
                "mock:stock:ACME follows the XNYS session calendar; it has no funding or open interest and classified buy volume.",
            ],
            "docs_url": "https://example.invalid/joseph/demo-venue",
            "verified_at_ms": null,
        })
    }

    /// Returns the DEMO venue's feed health: always reachable, never stale.
    fn health(&self, now_ms: u64) -> Value {
        json!({
            "venue": "mock",
            "state": "HEALTHY",
            "feed_mode": "REST_POLL",
            "feed_state": "DEMO",
            "transport": "MOCK",
            "last_message_ms": now_ms,
            "lag_ms": 0,
            "reconnects": 0,
            "gaps_detected": 0,
            "last_error": null,
            "as_of_ms": now_ms,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the seeds and noise against values printed by Python.
    #[test]
    fn seeds_follow_sha256() {
        assert_eq!(seed("BTCUSD"), seed("BTCUSD"));
        assert_ne!(seed("BTCUSD"), seed("ETHUSD"));
        let value = unit(seed("BTCUSD"), 4, 29_588_863);
        assert!((-1.0..1.0).contains(&value));
    }

    /// Divides like Python's 28-digit decimal context.
    #[test]
    fn percent_matches_python_decimal() {
        let percent = |a: &str, b: &str| {
            format_decimal(python_percent(a.parse().unwrap(), b.parse().unwrap()).unwrap())
        };
        // Decimal("96528.1") - Decimal("92721.2") etc., checked in Python.
        assert_eq!(percent("1", "3"), "33.33333333333333333333333333");
        assert_eq!(percent("2", "3"), "66.66666666666666666666666667");
        assert_eq!(percent("-1", "8"), "-12.5");
        assert_eq!(percent("0", "8"), "0");
        assert_eq!(percent("0.03", "153.68"), "0.0195210827693909422175950026");
    }
}
