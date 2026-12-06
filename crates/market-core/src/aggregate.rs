// SPDX-License-Identifier: MIT
//! Timeframes a venue lacks, folded from a shorter native timeframe that
//! tiles them, as the Python service's `DerivedBarsAdapter` and
//! `domain.aggregation` serve them (Coinbase `4h` from `1h`, Binance `10m`,
//! `45m` and `8h`, ...).
//!
//! [`Aggregated`] wraps a venue provider. A timeframe of one minute or
//! longer that the venue does not publish, but a shorter native one tiles
//! exactly on the UTC grid, is added to its capabilities; the longest such
//! child is used. Bars are folded with the venues' own kline rules:
//!
//! * open of the first child, close of the last, the extreme high and low;
//! * base volume is a sum; quote turnover, trade count and taker buy volume
//!   are sums too, each None unless every child carries it (taker volume
//!   also needs one buy-volume method across the children);
//! * a parent is built only when every child slot of its span up to the
//!   current one holds a child bar, so a missing child leaves a gap instead
//!   of a guess; only the in-progress child slot may be empty;
//! * a parent is final once its span has ended and every child is final;
//! * the source is the newest child's with `.agg{child}` appended.
//!
//! The live stream seeds the current parent's children over REST, then
//! folds every update of the child stream, backfilling missing children at
//! most once per [`RETRY_MISSING_MS`]. Everything else is delegated.

use crate::{
    CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError, Series, Span,
    Volume, calendar, coverage::sort_unique, merge, price_basis::Factors,
};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    BuyVolumeMethod, Candle, FeedState, Instrument, PriceAdjustment, Source, Timeframe, Venue,
};
use rust_decimal::Decimal;
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex, OnceLock},
};

/// Shortest interval between two REST backfills of missing child bars in an
/// aggregated stream, so a child the venue never publishes does not cost a
/// request per update.
pub const RETRY_MISSING_MS: u64 = 10_000;
/// Newest parents an aggregated stream keeps for late child updates.
const KEEP_PARENTS: usize = 2;
/// One UTC day in milliseconds.
const DAY_MS: u64 = 86_400_000;

/// Returns whether bars of `small` nest exactly inside `big` bars on the
/// UTC grid: `small` is shorter and divides `big`, and weeks and months,
/// which start at 00:00 UTC, take any timeframe that divides a day.
pub fn tiles(big: Timeframe, small: Timeframe) -> bool {
    let (Some(small_ms), big_ms) = (small.duration_ms(), big.duration_ms()) else {
        return false;
    };
    if matches!(big, Timeframe::Week | Timeframe::Month) {
        return big != small && small_ms <= DAY_MS && DAY_MS.is_multiple_of(small_ms);
    }
    match big_ms {
        Some(big_ms) => small_ms < big_ms && big_ms.is_multiple_of(small_ms),
        None => false,
    }
}

/// Returns the longest timeframe of `native`, seconds excluded, that tiles
/// `target`, or None when none does.
pub fn source_timeframe(target: Timeframe, native: &[Timeframe]) -> Option<Timeframe> {
    native
        .iter()
        .copied()
        .filter(|tf| !tf.is_seconds() && *tf != target && tiles(target, *tf))
        .max_by_key(|tf| tf.duration_ms().unwrap_or(u64::MAX))
}

/// Maps every minute-and-above timeframe missing from `native` to the
/// native child it is folded from, in timeframe order.
pub fn derived_timeframes(native: &[Timeframe]) -> Vec<(Timeframe, Timeframe)> {
    Timeframe::MINUTE_AND_ABOVE
        .into_iter()
        .filter(|target| !native.contains(target))
        .filter_map(|target| source_timeframe(target, native).map(|child| (target, child)))
        .collect()
}

/// Sums `values` when every one is present, else returns None. Sums are normalized, as Python writes every decimal without trailing zeros.
fn total(values: impl Iterator<Item = Option<Decimal>>) -> Option<Decimal> {
    values.sum::<Option<Decimal>>().map(|sum| sum.normalize())
}

/// Returns how the buy volume of `candle` was obtained: None without a buy
/// volume, its label, or taker for an unlabelled one.
fn buy_volume_method(candle: &Candle) -> Option<BuyVolumeMethod> {
    candle
        .taker_buy_base_volume
        .map(|_| candle.taker_buy_method.unwrap_or(BuyVolumeMethod::Taker))
}

/// Sums the buy volume of `children` when they share one method and keeps
/// their own label when they agree, so folding unlabelled bars yields an
/// unlabelled parent like a native one.
fn buy_volume(children: &[Candle]) -> (Option<Decimal>, Option<BuyVolumeMethod>) {
    let Some(taker) = total(children.iter().map(|c| c.taker_buy_base_volume)) else {
        return (None, None);
    };
    let first = &children[0];
    if children
        .iter()
        .any(|c| buy_volume_method(c) != buy_volume_method(first))
    {
        return (None, None);
    }
    if children
        .iter()
        .all(|c| c.taker_buy_method == first.taker_buy_method)
    {
        (Some(taker), first.taker_buy_method)
    } else {
        (Some(taker), buy_volume_method(first))
    }
}

/// Folds the non-empty, ascending `children` into one `timeframe` bar over
/// `[start_ms, end_ms)` with finality `is_final`.
pub fn fold(
    children: &[Candle],
    timeframe: Timeframe,
    start_ms: u64,
    end_ms: u64,
    is_final: bool,
) -> Option<Candle> {
    let (first, last) = (children.first()?, children.last()?);
    let (taker, method) = buy_volume(children);
    Some(Candle {
        instrument_id: first.instrument_id.clone(),
        timeframe,
        start_ms,
        end_ms,
        open: first.open,
        high: children.iter().map(|c| c.high).max()?,
        low: children.iter().map(|c| c.low).min()?,
        close: last.close,
        base_volume: children
            .iter()
            .map(|c| c.base_volume)
            .sum::<Decimal>()
            .normalize(),
        quote_turnover: total(children.iter().map(|c| c.quote_turnover)),
        trade_count: children.iter().map(|c| c.trade_count).sum(),
        taker_buy_base_volume: taker,
        taker_buy_method: method,
        is_final,
        revision: children.iter().map(|c| c.revision).max()?,
        source: last.source.aggregated(last.timeframe),
        feed_state: last.feed_state,
        received_at_ms: children.iter().map(|c| c.received_at_ms).max()?,
        event_ts_ms: children.iter().filter_map(|c| c.event_ts_ms).max(),
    })
}

/// Returns the ascending `child` starts that tile the `target` bar opening
/// at `parent_start`.
pub fn child_slots(target: Timeframe, child: Timeframe, parent_start: u64) -> Vec<u64> {
    let Some(parent_end) = target.end_of(parent_start) else {
        return Vec::new();
    };
    let mut slots = Vec::new();
    let mut cursor = parent_start;
    while cursor < parent_end {
        slots.push(cursor);
        match child.end_of(cursor) {
            Some(next) => cursor = next,
            None => break,
        }
    }
    slots
}

/// Builds the `target` bar opening at `parent_start` from its `children`
/// (any order, one per start) at `now_ms`, or returns None when a closed
/// child slot is missing.
pub fn aggregate_one(
    children: &[Candle],
    target: Timeframe,
    child: Timeframe,
    parent_start: u64,
    now_ms: u64,
) -> Option<Candle> {
    let parent_end = target.end_of(parent_start)?;
    let by_start: HashMap<u64, &Candle> = children.iter().map(|c| (c.start_ms, c)).collect();
    let current = child.floor(now_ms)?;
    let mut ordered = Vec::new();
    let mut complete = true;
    for slot in child_slots(target, child, parent_start) {
        match by_start.get(&slot) {
            Some(bar) => ordered.push((*bar).clone()),
            None if slot < current || child.end_of(slot).is_some_and(|end| end <= now_ms) => {
                return None;
            }
            None => complete = false,
        }
    }
    let is_final = complete && parent_end <= now_ms && ordered.iter().all(|bar| bar.is_final);
    fold(&ordered, target, parent_start, parent_end, is_final)
}

/// Folds the `child` bars of one series into every complete `target` bar
/// at `now_ms`, ascending; duplicate children are merged.
pub fn aggregate(
    children: impl IntoIterator<Item = Candle>,
    target: Timeframe,
    child: Timeframe,
    now_ms: u64,
) -> Vec<Candle> {
    let mut groups: BTreeMap<u64, Vec<Candle>> = BTreeMap::new();
    for bar in sort_unique(children) {
        if bar.timeframe != child {
            continue;
        }
        if let Some(parent) = target.floor(bar.start_ms) {
            groups.entry(parent).or_default().push(bar);
        }
    }
    groups
        .into_iter()
        .filter_map(|(parent, bars)| aggregate_one(&bars, target, child, parent, now_ms))
        .collect()
}

/// Values of a parent bar whose change makes it worth emitting again.
type EmitKey = (
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Decimal,
    Option<Decimal>,
    Option<u64>,
    Option<Decimal>,
    bool,
);

/// Returns the values of `candle` whose change makes it worth emitting.
fn emit_key(candle: &Candle) -> EmitKey {
    (
        candle.open,
        candle.high,
        candle.low,
        candle.close,
        candle.base_volume,
        candle.quote_turnover,
        candle.trade_count,
        candle.taker_buy_base_volume,
        candle.is_final,
    )
}

/// Live parent bars maintained from a stream of child bar updates.
pub struct LiveAggregator {
    /// Parent timeframe.
    target: Timeframe,
    /// Child timeframe.
    child: Timeframe,
    /// Held children by parent start and child start.
    children: BTreeMap<u64, BTreeMap<u64, Candle>>,
    /// Values last emitted per parent start.
    emitted: HashMap<u64, EmitKey>,
}

impl LiveAggregator {
    /// Creates an aggregator folding `child` updates into `target` bars.
    pub fn new(target: Timeframe, child: Timeframe) -> Self {
        Self {
            target,
            child,
            children: BTreeMap::new(),
            emitted: HashMap::new(),
        }
    }

    /// Returns the earlier child slots of the parent of `child_start` that
    /// are not held yet.
    pub fn missing_before(&self, child_start: u64) -> Vec<u64> {
        let Some(parent) = self.target.floor(child_start) else {
            return Vec::new();
        };
        let held = self.children.get(&parent);
        child_slots(self.target, self.child, parent)
            .into_iter()
            .filter(|slot| *slot < child_start && !held.is_some_and(|h| h.contains_key(slot)))
            .collect()
    }

    /// Merges the child `updates` at `now_ms` and returns the parents whose
    /// values or finality changed, ascending; incomplete parents are left out.
    pub fn update(
        &mut self,
        updates: impl IntoIterator<Item = Candle>,
        now_ms: u64,
    ) -> Vec<Candle> {
        let mut touched = Vec::new();
        for bar in updates {
            if bar.timeframe != self.child {
                continue;
            }
            let Some(parent) = self.target.floor(bar.start_ms) else {
                continue;
            };
            // A parent older than every held one was already evicted.
            if self
                .children
                .first_key_value()
                .is_some_and(|(oldest, _)| parent < *oldest)
            {
                continue;
            }
            let held = self.children.entry(parent).or_default();
            if let Some(merged) = merge(held.get(&bar.start_ms), bar) {
                held.insert(merged.start_ms, merged);
                touched.push(parent);
            }
        }
        // Finality depends on time, so parents never emitted and parents
        // whose span has ended since their last non-final emission are
        // rebuilt too.
        for parent in self.children.keys() {
            let ended = self.target.end_of(*parent).is_some_and(|end| end <= now_ms);
            match self.emitted.get(parent) {
                None => touched.push(*parent),
                Some(key) if ended && !key.8 => touched.push(*parent),
                Some(_) => {}
            }
        }
        touched.sort_unstable();
        touched.dedup();
        let mut out = Vec::new();
        for parent in touched {
            let Some(held) = self.children.get(&parent) else {
                continue;
            };
            let bars: Vec<Candle> = held.values().cloned().collect();
            let Some(candle) = aggregate_one(&bars, self.target, self.child, parent, now_ms) else {
                continue;
            };
            let key = emit_key(&candle);
            if self.emitted.get(&parent) == Some(&key) {
                continue;
            }
            self.emitted.insert(parent, key);
            out.push(candle);
        }
        while self.children.len() > KEEP_PARENTS {
            if let Some((oldest, _)) = self.children.pop_first() {
                self.emitted.remove(&oldest);
            }
        }
        out
    }
}

/// Returns `native` extended with the `derived` timeframes, in contract
/// order, as one interned static slice per distinct result.
fn extended(native: &[Timeframe], derived: &[(Timeframe, Timeframe)]) -> &'static [Timeframe] {
    /// Interned timeframe lists; the adapters' lists are few and fixed.
    static INTERNED: OnceLock<Mutex<HashMap<Vec<Timeframe>, &'static [Timeframe]>>> =
        OnceLock::new();
    let list: Vec<Timeframe> = Timeframe::ALL
        .into_iter()
        .filter(|tf| native.contains(tf) || derived.iter().any(|(target, _)| target == tf))
        .collect();
    let mut interned = INTERNED
        .get_or_init(Mutex::default)
        .lock()
        .expect("interned timeframe lock is never poisoned");
    if let Some(found) = interned.get(&list) {
        return found;
    }
    let leaked: &'static [Timeframe] = Box::leak(list.clone().into_boxed_slice());
    interned.insert(list, leaked);
    leaked
}

/// Returns whether the engine folds timeframes for `instrument`: venues on
/// the continuous UTC grid, but not the DEMO venue, whose bars are a pure
/// function of time, nor exchange or rate venues, whose own adapters build
/// their session bars.
fn aggregates(instrument: &Instrument) -> bool {
    instrument.venue() != Venue::Mock && calendar::for_instrument(instrument).is_none()
}

/// Market data port adding the timeframes the engine folds from shorter
/// native ones.
pub struct Aggregated {
    /// Venue provider, router or cache behind the decorator.
    inner: Arc<dyn MarketDataPort>,
    /// Clock deciding which child slots have closed.
    clock: Arc<dyn Clock>,
}

impl Aggregated {
    /// Wraps `inner`, deciding closed slots and finality with `clock`.
    pub fn new(inner: Arc<dyn MarketDataPort>, clock: Arc<dyn Clock>) -> Self {
        Self { inner, clock }
    }

    /// Returns the native child of `series` when the engine folds its
    /// timeframe, or None when the venue publishes it or nothing tiles it.
    pub fn child_of(&self, series: &Series) -> Option<Timeframe> {
        if !aggregates(&series.instrument) {
            return None;
        }
        let native = self.inner.capabilities(&series.instrument).ok()?.timeframes;
        if native.contains(&series.timeframe) {
            return None;
        }
        source_timeframe(series.timeframe, native)
            .filter(|_| Timeframe::MINUTE_AND_ABOVE.contains(&series.timeframe))
    }

    /// Returns the folded `target` bars of `window` from `child` bars.
    async fn folded_history(
        &self,
        window: HistoryWindow,
        child: Timeframe,
    ) -> Result<Vec<Candle>, MarketError> {
        let target = window.series.timeframe;
        let invalid = || MarketError::InvalidRequest("invalid candle time range");
        let mut first = target.floor(window.from_ms).ok_or_else(invalid)?;
        let last = target
            .floor(window.to_ms.saturating_sub(1))
            .ok_or_else(invalid)?;
        let lookback = i64::try_from(window.limit.saturating_sub(1)).map_err(|_| invalid())?;
        if let Some(newest) = target.shift(last, -lookback) {
            first = first.max(newest);
        }
        let end = target.end_of(last).ok_or_else(invalid)?;
        let limit = child.count(first, end).ok_or_else(invalid)?.max(1);
        let children = self
            .inner
            .history(HistoryWindow {
                series: Series {
                    instrument: window.series.instrument.clone(),
                    timeframe: child,
                },
                from_ms: first,
                to_ms: end,
                limit,
            })
            .await?;
        let parents = aggregate(children, target, child, self.clock.now_ms());
        let mut rows: Vec<Candle> = parents
            .into_iter()
            .filter(|bar| bar.start_ms >= window.from_ms && bar.start_ms < window.to_ms)
            .collect();
        let keep = usize::try_from(window.limit).unwrap_or(usize::MAX);
        if rows.len() > keep {
            rows.drain(..rows.len() - keep);
        }
        Ok(rows)
    }

    /// Streams `series` bars folded from the `child` stream: the current
    /// parent's children are seeded over REST, then every child update is
    /// folded, backfilling missing children at most once per
    /// [`RETRY_MISSING_MS`]. A failed backfill leaves the parent a gap.
    async fn folded_stream(
        &self,
        series: Series,
        child: Timeframe,
    ) -> Result<CandleStream, MarketError> {
        let target = series.timeframe;
        let child_series = Series {
            instrument: series.instrument.clone(),
            timeframe: child,
        };
        let now = self.clock.now_ms();
        let parent = target.floor(now).ok_or(MarketError::Unavailable)?;
        let parent_end = target.end_of(parent).ok_or(MarketError::Unavailable)?;
        let seed = self
            .inner
            .history(HistoryWindow {
                series: child_series.clone(),
                from_ms: parent,
                to_ms: parent_end,
                limit: child.count(parent, parent_end).unwrap_or(1).max(1),
            })
            .await?;
        let mut upstream = self.inner.connect(child_series.clone()).await?;
        let inner = self.inner.clone();
        let clock = self.clock.clone();
        Ok(Box::pin(async_stream::stream! {
            let mut live = LiveAggregator::new(target, child);
            for bar in live.update(seed, now) {
                yield Ok(bar);
            }
            let mut retried_ms: Option<u64> = None;
            while let Some(update) = upstream.next().await {
                let update = match update {
                    Ok(update) => update,
                    Err(err) => {
                        yield Err(err);
                        continue;
                    }
                };
                let now = clock.now_ms();
                let missing = live.missing_before(update.start_ms);
                if let Some(from_ms) = missing.first().copied()
                    && retried_ms.is_none_or(|at| now.saturating_sub(at) >= RETRY_MISSING_MS)
                {
                    retried_ms = Some(now);
                    let limit = child.count(from_ms, update.start_ms).unwrap_or(1).max(1);
                    let rows = inner
                        .history(HistoryWindow {
                            series: child_series.clone(),
                            from_ms,
                            to_ms: update.start_ms,
                            limit,
                        })
                        .await
                        .unwrap_or_default();
                    for bar in live.update(rows, now) {
                        yield Ok(bar);
                    }
                }
                for bar in live.update([update], now) {
                    yield Ok(bar);
                }
            }
        }))
    }

    /// Returns `series` with its timeframe replaced by `child`.
    fn with_child(series: &Series, child: Timeframe) -> Series {
        Series {
            instrument: series.instrument.clone(),
            timeframe: child,
        }
    }
}

impl MarketDataPort for Aggregated {
    /// Returns the wrapped capabilities of `instrument` plus the timeframes
    /// the engine folds for its venue.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        let capabilities = self.inner.capabilities(instrument)?;
        if !aggregates(instrument) {
            return Ok(capabilities);
        }
        let derived = derived_timeframes(capabilities.timeframes);
        if derived.is_empty() {
            return Ok(capabilities);
        }
        Ok(Capabilities {
            timeframes: extended(capabilities.timeframes, &derived),
            ..capabilities
        })
    }

    /// Checks `series` against the native or folded timeframes.
    fn validate(&self, series: &Series) -> Result<Capabilities, MarketError> {
        match self.child_of(series) {
            Some(child) => {
                self.inner.validate(&Self::with_child(series, child))?;
                self.capabilities(&series.instrument)
            }
            None => self.inner.validate(series),
        }
    }

    /// Returns the wrapped provider's volume reporting for `instrument`.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        self.inner.volume(instrument)
    }

    /// Returns the wrapped provider's settle delay for `instrument`.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.inner.settle_ms(instrument)
    }

    /// Returns the provenance of `series`, or of its child series when it is
    /// folded: the batch keeps the venue's label, as in Python, while each
    /// folded bar names its child timeframe.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        match self.child_of(series) {
            Some(child) => self
                .inner
                .history_provenance(&Self::with_child(series, child)),
            None => self.inner.history_provenance(series),
        }
    }

    /// Serves native windows from the wrapped provider and folds the others.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        match self.child_of(&window.series) {
            Some(child) => Box::pin(self.folded_history(window, child)),
            None => self.inner.history(window),
        }
    }

    /// Opens the native stream of `series`, or folds its child stream.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        match self.child_of(&series) {
            Some(child) => Box::pin(self.folded_stream(series, child)),
            None => self.inner.connect(series),
        }
    }

    /// Returns the wrapped closed-market spans, asked of the child series of
    /// a folded `series`.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        match self.child_of(series) {
            Some(child) => {
                self.inner
                    .closed_spans(&Self::with_child(series, child), from_ms, to_ms)
            }
            None => self.inner.closed_spans(series, from_ms, to_ms),
        }
    }

    /// Returns the wrapped price basis of `series` or of its child series.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        match self.child_of(series) {
            Some(child) => self
                .inner
                .price_adjustment(&Self::with_child(series, child)),
            None => self.inner.price_adjustment(series),
        }
    }

    /// Returns the wrapped provider's factors of `instrument`.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::LiveMode;
    use joseph_contracts::Transport;
    use std::{
        str::FromStr,
        sync::atomic::{AtomicU64, AtomicUsize, Ordering},
        time::Duration,
    };

    const HOUR: u64 = 3_600_000;

    /// Clock reading a shared millisecond counter.
    struct TestClock(AtomicU64);

    impl Clock for TestClock {
        /// Returns the counter.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Returns a `timeframe` bar of `instrument` at `start_ms` with `close`,
    /// unit volume and the given finality.
    fn bar(tf: Timeframe, start_ms: u64, close: i64, is_final: bool) -> Candle {
        let price = Decimal::from(close);
        Candle {
            instrument_id: Instrument::from_str("coinbase:spot:BTC-USD").unwrap(),
            timeframe: tf,
            start_ms,
            end_ms: tf.end_of(start_ms).unwrap(),
            open: price - Decimal::ONE,
            high: price + Decimal::TWO,
            low: price - Decimal::TWO,
            close: price,
            base_volume: Decimal::ONE,
            quote_turnover: Some(price),
            trade_count: Some(3),
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final,
            revision: 0,
            source: Source::new(Venue::Coinbase, Transport::Rest),
            feed_state: FeedState::Poll,
            received_at_ms: start_ms + 1,
            event_ts_ms: None,
        }
    }

    /// Maps each venue's native list to Python's derived timeframes.
    #[test]
    fn derives_like_python() {
        use Timeframe::*;
        let text = |native: &[Timeframe]| -> String {
            derived_timeframes(native)
                .iter()
                .map(|(target, child)| format!("{target}<-{child}"))
                .collect::<Vec<_>>()
                .join(",")
        };
        assert_eq!(
            text(&[Minute, FiveMinutes, FifteenMinutes, Hour, SixHours, Day]),
            "3m<-1m,10m<-5m,30m<-15m,45m<-15m,2h<-1h,4h<-1h,8h<-1h,12h<-6h,1w<-1d,1M<-1d"
        );
        assert_eq!(
            text(&[
                Minute,
                ThreeMinutes,
                FiveMinutes,
                FifteenMinutes,
                ThirtyMinutes,
                Hour,
                TwoHours,
                FourHours,
                SixHours,
                TwelveHours,
                Day,
                Week,
                Month
            ]),
            "10m<-5m,45m<-15m,8h<-4h"
        );
        assert_eq!(
            text(&[
                Minute,
                FiveMinutes,
                FifteenMinutes,
                ThirtyMinutes,
                Hour,
                FourHours,
                Day
            ]),
            "3m<-1m,10m<-5m,45m<-15m,2h<-1h,6h<-1h,8h<-4h,12h<-4h,1w<-1d,1M<-1d"
        );
        assert_eq!(
            text(&[
                Minute,
                ThreeMinutes,
                FiveMinutes,
                FifteenMinutes,
                ThirtyMinutes,
                Hour,
                TwoHours,
                FourHours,
                TwelveHours,
                Day
            ]),
            "10m<-5m,45m<-15m,6h<-2h,8h<-4h,1w<-1d,1M<-1d"
        );
        assert!(!tiles(Month, Week));
        assert!(tiles(Week, Day) && tiles(Month, TwelveHours));
        assert!(!tiles(EightHours, SixHours));
    }

    /// Folds complete periods, sums optional fields only when every child
    /// has them, leaves a period with a missing closed child out and keeps
    /// the open parent unfinal.
    #[test]
    fn folds_complete_periods() {
        let now = 9 * HOUR + 30 * 60_000;
        let mut children: Vec<Candle> = (0..4)
            .map(|h| bar(Timeframe::Hour, h * HOUR, 10 + h as i64, true))
            .collect();
        // 04:00-08:00 misses 05:00.
        children.push(bar(Timeframe::Hour, 4 * HOUR, 20, true));
        children.push(bar(Timeframe::Hour, 6 * HOUR, 21, true));
        children.push(bar(Timeframe::Hour, 7 * HOUR, 22, true));
        // 08:00-12:00 is open: 08:00 closed, 09:00 forming.
        children.push(bar(Timeframe::Hour, 8 * HOUR, 30, true));
        let mut forming = bar(Timeframe::Hour, 9 * HOUR, 31, false);
        forming.trade_count = None;
        children.push(forming);
        let parents = aggregate(children, Timeframe::FourHours, Timeframe::Hour, now);
        assert_eq!(parents.len(), 2);
        let first = &parents[0];
        assert_eq!((first.start_ms, first.end_ms), (0, 4 * HOUR));
        assert_eq!(first.open, Decimal::from(9));
        assert_eq!(first.close, Decimal::from(13));
        assert_eq!(first.high, Decimal::from(15));
        assert_eq!(first.low, Decimal::from(8));
        assert_eq!(first.base_volume, Decimal::from(4));
        assert_eq!(first.quote_turnover, Some(Decimal::from(46)));
        assert_eq!(first.trade_count, Some(12));
        assert!(first.is_final);
        assert_eq!(first.source.to_string(), "coinbase.rest.agg1h");
        let open = &parents[1];
        assert_eq!(open.start_ms, 8 * HOUR);
        assert!(!open.is_final);
        assert_eq!(open.trade_count, None);
        assert_eq!(open.close, Decimal::from(31));
    }

    /// Emits a live parent on each changed child and finalizes it once its
    /// span ended and every child is final.
    #[test]
    fn live_parents_follow_children() {
        let mut live = LiveAggregator::new(Timeframe::TwoHours, Timeframe::Hour);
        let out = live.update([bar(Timeframe::Hour, 0, 10, false)], 1_000);
        assert_eq!(out.len(), 1);
        assert!(!out[0].is_final);
        assert!(
            live.update([bar(Timeframe::Hour, 0, 10, false)], 2_000)
                .is_empty()
        );
        assert_eq!(live.missing_before(HOUR), Vec::<u64>::new());
        let out = live.update(
            [
                bar(Timeframe::Hour, 0, 10, true),
                bar(Timeframe::Hour, HOUR, 12, false),
            ],
            HOUR + 5,
        );
        assert_eq!(out.last().unwrap().close, Decimal::from(12));
        let out = live.update([bar(Timeframe::Hour, HOUR, 12, true)], 2 * HOUR + 1);
        assert!(out[0].is_final);
        assert_eq!(live.missing_before(3 * HOUR), vec![2 * HOUR]);
    }

    /// Venue whose native timeframes are Coinbase's, serving hourly bars
    /// and a child stream, counting history calls.
    struct Hourly {
        /// Shared clock of the fixture.
        clock: Arc<TestClock>,
        /// History calls made.
        calls: AtomicUsize,
    }

    impl MarketDataPort for Hourly {
        /// Returns Coinbase's six granularities.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[
                    Timeframe::Minute,
                    Timeframe::FiveMinutes,
                    Timeframe::FifteenMinutes,
                    Timeframe::Hour,
                    Timeframe::SixHours,
                    Timeframe::Day,
                ],
                history_page: 300,
                live: LiveMode::Polling {
                    interval: Duration::from_secs(5),
                },
            })
        }

        /// Reports polled REST data.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (
                FeedState::Poll,
                Source::new(Venue::Coinbase, Transport::Rest),
            )
        }

        /// Returns every hour of the window up to the clock.
        fn history(
            &self,
            window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            assert_eq!(window.series.timeframe, Timeframe::Hour);
            let now = self.clock.now_ms();
            let bars = (window.from_ms / HOUR..window.to_ms.div_ceil(HOUR))
                .map(|h| h * HOUR)
                .filter(|start| *start <= now)
                .map(|start| {
                    bar(
                        Timeframe::Hour,
                        start,
                        start as i64 / 1_000,
                        start + HOUR <= now,
                    )
                })
                .collect();
            Box::pin(async move { Ok(bars) })
        }

        /// Streams the forming hour, then its final.
        fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            assert_eq!(series.timeframe, Timeframe::Hour);
            let clock = self.clock.clone();
            Box::pin(async move {
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    let mut forming = bar(Timeframe::Hour, 5 * HOUR, 99, false);
                    forming.close = Decimal::from(99);
                    yield Ok(forming.clone());
                    clock.0.store(6 * HOUR + 1, Ordering::SeqCst);
                    forming.is_final = true;
                    yield Ok(forming);
                });
                Ok(stream)
            })
        }
    }

    /// Serves Coinbase `4h` from hourly bars with the aggregated label and
    /// streams the live parent from the hourly stream.
    #[tokio::test]
    async fn serves_coinbase_four_hours() {
        let clock = Arc::new(TestClock(AtomicU64::new(5 * HOUR + 10)));
        let venue = Arc::new(Hourly {
            clock: clock.clone(),
            calls: AtomicUsize::new(0),
        });
        let port = Aggregated::new(venue.clone(), clock.clone());
        let series = Series {
            instrument: Instrument::from_str("coinbase:spot:BTC-USD").unwrap(),
            timeframe: Timeframe::FourHours,
        };
        let caps = port.validate(&series).unwrap();
        assert!(caps.timeframes.contains(&Timeframe::FourHours));
        assert!(caps.timeframes.contains(&Timeframe::FortyFiveMinutes));
        assert_eq!(
            port.history_provenance(&series).1.to_string(),
            "coinbase.rest"
        );
        let rows = port
            .history(HistoryWindow {
                series: series.clone(),
                from_ms: 0,
                to_ms: 8 * HOUR,
                limit: 500,
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows[0].is_final && !rows[1].is_final);
        assert_eq!(rows[0].source.to_string(), "coinbase.rest.agg1h");
        let updates: Vec<Candle> = port
            .connect(series.clone())
            .await
            .unwrap()
            .filter_map(|update| async move { update.ok() })
            .collect()
            .await;
        assert_eq!(updates[0].start_ms, 4 * HOUR);
        assert_eq!(updates.last().unwrap().close, Decimal::from(99));
        assert!(updates.iter().all(|bar| !bar.is_final));
        let native = Series {
            timeframe: Timeframe::Hour,
            ..series
        };
        assert_eq!(port.child_of(&native), None);
        assert!(
            port.validate(&Series {
                timeframe: Timeframe::Second,
                ..native
            })
            .is_err()
        );
    }
}
