// SPDX-License-Identifier: MIT
//! Read-through candle cache: a [`MarketDataPort`] decorator that serves
//! closed history from memory and the market store and fetches only what
//! they lack.
//!
//! A history window is split at the current bar (or at the bar still
//! settling on a polled venue). Closed bars come from an in-process memory
//! of recent windows when it holds the whole closed part, else from the
//! store wherever its coverage proves them complete, read while the venue
//! is asked, in one request as Python does, for everything from the first
//! uncovered bar on; fetched final bars are remembered at once and written
//! behind the read. The open bar, the live edge, is served from a
//! short-lived edge cache that the live stream keeps current, and fetched
//! (with the missing closed bars when they reach it) only when the cached
//! edge is older than a twelfth of a bar (between one and ten seconds, as
//! in the Python service) or a bar has closed since. Concurrent identical
//! venue fetches share one request. Final bars of the live stream are
//! remembered at once and written behind the stream through a bounded
//! queue, so a slow database never delays updates. Series are partitioned
//! by provider and price basis ([`TrackedBasis`]); a new basis epoch
//! deletes the cached bars of older epochs before the first read. Store
//! failures fall back to the venue.
//!
//! Equities and rates split closed from open bars on their exchange session
//! calendar, so the bar in progress of a session that opens at 09:30 New
//! York is served as the edge, and nights and weekends are never fetched.
//! Sparse venues (Alpaca, Fugle, the Taiwan reports) publish no bar for a
//! quiet interval; the spans they prove complete are saved and remembered
//! with their bars, so a quiet minute stays a quiet minute, not a gap, and
//! is not fetched again. A bar that is not final yet is served but neither
//! saved nor counted as covered. The cache reports the venue's price basis,
//! volume and coverage, as the venue alone would.

use futures_util::{
    FutureExt, StreamExt,
    future::{BoxFuture, Shared},
};
use joseph_contracts::{Candle, FeedState, Instrument, PriceAdjustment, Source, Timeframe};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError,
    Series, Span as CoreSpan, Volume,
    calendar::{self, ExchangeCalendar},
    coverage, merge,
    price_basis::{BasisTracker, Factors},
};
use joseph_market_store::{Basis, CandleRepository, SeriesKey, Span};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{Arc, Mutex},
};
use tokio::sync::mpsc;

/// Final live bars queued for the store before new ones are dropped.
const WRITE_QUEUE: usize = 1_024;
/// Default number of closed bars kept in memory across all series.
pub const DEFAULT_MEMORY_BARS: usize = 250_000;
/// Shortest time a fetched live edge is served again, in milliseconds.
const EDGE_TTL_MIN_MS: u64 = 1_000;
/// Longest time a fetched live edge is served again, in milliseconds.
const EDGE_TTL_MAX_MS: u64 = 10_000;

/// Returns how long a fetched live edge of a `timeframe` series stays
/// fresh: a twelfth of the bar, between one and ten seconds, as the Python
/// service's `edge_ttl_ms`.
pub fn edge_ttl_ms(timeframe: Timeframe) -> u64 {
    timeframe
        .duration_ms()
        .map_or(EDGE_TTL_MAX_MS, |ms| ms / 12)
        .clamp(EDGE_TTL_MIN_MS, EDGE_TTL_MAX_MS)
}

/// Port naming the price basis of a series, so adjusted and raw history
/// and successive normalization epochs never share cached bars.
pub trait BasisPolicy: Send + Sync {
    /// Returns the current basis of `series`.
    fn basis(&self, series: &Series) -> Basis;
}

/// Basis of venues that deliver raw prices only, such as the crypto venues.
pub struct RawBasis;

impl BasisPolicy for RawBasis {
    /// Returns RAW without a normalization epoch.
    fn basis(&self, _series: &Series) -> Basis {
        Basis::default()
    }
}

/// Basis of a provider's history: its corporate-action adjustment and, for
/// adjusted history, the epoch in which the market's basis tracker last
/// established it. The market checks the basis before it reads history, so
/// a changed basis starts a new partition and the cache drops older bars.
/// The tracker's first check after a start opens a new epoch, so adjusted
/// bars cached by an earlier process are fetched again once.
pub struct TrackedBasis {
    /// Provider reporting the adjustment of each series.
    provider: Arc<dyn MarketDataPort>,
    /// Basis tracker shared with the market (`Market::with_bases`).
    bases: Arc<BasisTracker>,
}

impl TrackedBasis {
    /// Returns the policy reading adjustments from `provider` and epochs from `bases`.
    pub fn new(provider: Arc<dyn MarketDataPort>, bases: Arc<BasisTracker>) -> Self {
        Self { provider, bases }
    }
}

impl BasisPolicy for TrackedBasis {
    /// Returns the provider's adjustment of `series` with the tracker's
    /// epoch for adjusted history, and RAW without an epoch otherwise.
    fn basis(&self, series: &Series) -> Basis {
        let adjustment = self.provider.price_adjustment(series);
        let epoch_ms = if adjustment == PriceAdjustment::Raw {
            None
        } else {
            self.bases.since_ms(&series.instrument)
        };
        Basis {
            adjustment,
            epoch_ms,
        }
    }
}

/// One live bar waiting for the store.
struct PendingWrite {
    /// Partition of the bars.
    key: SeriesKey,
    /// Final bars to write.
    candles: Vec<Candle>,
    /// Spans the bars prove complete.
    covered: Vec<Span>,
}

/// Merges `spans` into ascending, disjoint spans, joining touching ones.
fn merge_spans(mut spans: Vec<Span>) -> Vec<Span> {
    spans.sort_unstable();
    let mut merged: Vec<Span> = Vec::with_capacity(spans.len());
    for span in spans.into_iter().filter(|span| span.from_ms < span.to_ms) {
        match merged.last_mut() {
            Some(last) if span.from_ms <= last.to_ms => last.to_ms = last.to_ms.max(span.to_ms),
            _ => merged.push(span),
        }
    }
    merged
}

/// Closed bars and proven coverage of one series held in memory.
#[derive(Default)]
struct Recent {
    /// Final bars by start, as the store holds them.
    bars: BTreeMap<u64, Candle>,
    /// Ascending, disjoint spans in which `bars` hold every bar the store
    /// proved complete.
    covered: Vec<Span>,
    /// Use counter of the last read or write, for eviction.
    used: u64,
}

impl Recent {
    /// Returns whether one covered span contains `[from_ms, to_ms)`.
    fn covers(&self, from_ms: u64, to_ms: u64) -> bool {
        self.covered
            .iter()
            .any(|span| span.from_ms <= from_ms && to_ms <= span.to_ms)
    }

    /// Drops bars and coverage before `before_ms`.
    fn trim_before(&mut self, before_ms: u64) {
        self.bars = self.bars.split_off(&before_ms);
        self.covered.retain(|span| span.to_ms > before_ms);
        if let Some(first) = self.covered.first_mut() {
            first.from_ms = first.from_ms.max(before_ms);
        }
    }
}

/// Bounded in-process memory of recent closed windows across series.
struct Memory {
    /// Remembered series.
    series: HashMap<SeriesKey, Recent>,
    /// Bars held across all series.
    bars: usize,
    /// Most bars held before least recently used series are evicted.
    budget: usize,
    /// Monotonic use counter.
    tick: u64,
}

impl Memory {
    /// Creates an empty memory holding at most `budget` bars.
    fn new(budget: usize) -> Self {
        Self {
            series: HashMap::new(),
            bars: 0,
            budget,
            tick: 0,
        }
    }

    /// Returns the bars of `key` starting in `[from_ms, to_ms)` when the
    /// memory proves that range complete, or None.
    #[cfg(test)]
    fn read(&mut self, key: &SeriesKey, from_ms: u64, to_ms: u64) -> Option<Vec<Candle>> {
        self.read_proven(key, from_ms, to_ms, None)
            .map(|(bars, _)| bars)
    }

    /// Returns the bars of `key` starting in `[from_ms, to_ms)` and the
    /// covered spans overlapping it when the memory proves that range
    /// complete, or None. Without a `calendar` one covered span must contain
    /// the range; on an exchange calendar every session bar of it must lie
    /// in a covered span or be held.
    fn read_proven(
        &mut self,
        key: &SeriesKey,
        from_ms: u64,
        to_ms: u64,
        calendar: Option<&ExchangeCalendar>,
    ) -> Option<(Vec<Candle>, Vec<Span>)> {
        self.tick += 1;
        let tick = self.tick;
        let recent = self.series.get_mut(key)?;
        let proven = match calendar {
            None => recent.covers(from_ms, to_ms),
            Some(calendar) => {
                recent
                    .covered
                    .iter()
                    .any(|span| span.from_ms < to_ms && span.to_ms > from_ms)
                    && session_missing(calendar, key.timeframe, from_ms, to_ms, &recent.covered)
                        .is_empty()
            }
        };
        if !proven {
            return None;
        }
        recent.used = tick;
        let bars = recent
            .bars
            .range(from_ms..to_ms)
            .map(|(_, bar)| bar.clone())
            .collect();
        let spans = recent
            .covered
            .iter()
            .filter(|span| span.from_ms < to_ms && span.to_ms > from_ms)
            .copied()
            .collect();
        Some((bars, spans))
    }

    /// Returns the bars of `key` in `[from_ms, to_ms)` and the covered spans
    /// overlapping it, whether or not they prove the whole range.
    fn proven(&self, key: &SeriesKey, from_ms: u64, to_ms: u64) -> (Vec<Candle>, Vec<Span>) {
        let Some(recent) = self.series.get(key) else {
            return (Vec::new(), Vec::new());
        };
        let bars = recent
            .bars
            .range(from_ms..to_ms)
            .map(|(_, bar)| bar.clone())
            .collect();
        let spans = recent
            .covered
            .iter()
            .filter(|span| span.from_ms < to_ms && span.to_ms > from_ms)
            .copied()
            .collect();
        (bars, spans)
    }

    /// Replaces the bars of `key` in `[from_ms, to_ms)` with `rows` read from
    /// the store, whose coverage in that range is `covered`.
    fn remember(
        &mut self,
        key: &SeriesKey,
        from_ms: u64,
        to_ms: u64,
        rows: &[Candle],
        covered: &[Span],
    ) {
        if self.budget == 0 {
            return;
        }
        self.tick += 1;
        let tick = self.tick;
        let recent = self.series.entry(key.clone()).or_default();
        let before = recent.bars.len();
        let tail = recent.bars.split_off(&from_ms);
        recent
            .bars
            .extend(tail.into_iter().filter(|(start, _)| *start >= to_ms));
        recent
            .bars
            .extend(rows.iter().map(|bar| (bar.start_ms, bar.clone())));
        let clipped = covered.iter().filter_map(|span| {
            let span = Span::new(span.from_ms.max(from_ms), span.to_ms.min(to_ms));
            (span.from_ms < span.to_ms).then_some(span)
        });
        let mut spans = std::mem::take(&mut recent.covered);
        spans.extend(clipped);
        recent.covered = merge_spans(spans);
        recent.used = tick;
        let after = recent.bars.len();
        self.bars = self.bars.saturating_sub(before) + after;
        self.evict(key);
    }

    /// Records the final live `candle` of `key` and the span it proves, when
    /// the series is remembered, merged like the store merges it.
    fn record_final(&mut self, key: &SeriesKey, candle: &Candle) {
        let Some(recent) = self.series.get_mut(key) else {
            return;
        };
        let Some(merged) = merge(recent.bars.get(&candle.start_ms), candle.clone()) else {
            return;
        };
        let span = Span::new(merged.start_ms, merged.end_ms);
        if recent.bars.insert(merged.start_ms, merged).is_none() {
            self.bars += 1;
        }
        let mut spans = std::mem::take(&mut recent.covered);
        spans.push(span);
        recent.covered = merge_spans(spans);
        self.evict(key);
    }

    /// Evicts least recently used series other than `keep`, then the oldest
    /// bars of `keep`, until the memory is within its budget.
    fn evict(&mut self, keep: &SeriesKey) {
        while self.bars > self.budget {
            let oldest = self
                .series
                .iter()
                .filter(|(key, _)| *key != keep)
                .min_by_key(|(_, recent)| recent.used)
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => {
                    if let Some(recent) = self.series.remove(&key) {
                        self.bars -= recent.bars.len();
                    }
                }
                None => {
                    let Some(recent) = self.series.get_mut(keep) else {
                        self.bars = 0;
                        return;
                    };
                    let excess = self.bars - self.budget;
                    let cut = recent.bars.keys().nth(excess).copied();
                    let before = recent.bars.len();
                    match cut {
                        Some(cut) => recent.trim_before(cut),
                        None => *recent = Recent::default(),
                    }
                    self.bars -= before - recent.bars.len();
                    return;
                }
            }
        }
    }

    /// Forgets every series of `instrument` and `provider` on another basis
    /// than `basis`.
    fn retain_basis(&mut self, instrument: &Instrument, provider: &str, basis: Basis) {
        let mut dropped = 0;
        self.series.retain(|key, recent| {
            let keep =
                key.instrument != *instrument || key.provider != provider || key.basis == basis;
            if !keep {
                dropped += recent.bars.len();
            }
            keep
        });
        self.bars -= dropped.min(self.bars);
    }
}

/// The live edge of one series last seen: the open bars of a window ending
/// after the current bar's start.
#[derive(Clone)]
struct Edge {
    /// When the edge was fetched or streamed, epoch milliseconds.
    at_ms: u64,
    /// Start of the bar that was current then.
    current: u64,
    /// Exclusive end of the window the edge answers.
    to_ms: u64,
    /// Bars from `current` to `to_ms`.
    bars: Vec<Candle>,
}

/// Identity of one venue history request.
#[derive(Clone, Eq, Hash, PartialEq)]
struct FlightKey {
    /// Requested series.
    series: Series,
    /// Inclusive start.
    from_ms: u64,
    /// Exclusive end.
    to_ms: u64,
    /// Bar limit.
    limit: u64,
}

/// Closed bars of a window with the spans they prove complete.
struct Closed {
    /// Closed bars, final or still settling.
    bars: Vec<Candle>,
    /// Spans in which every closed bar is held.
    covered: Vec<Span>,
    /// False when a venue fetch was truncated.
    complete: bool,
}

/// Closed part of a window and, when fetched with it, its live edge.
type Loaded = (Closed, Option<Vec<Candle>>);

/// A venue history request that concurrent callers share.
type Flight = Shared<BoxFuture<'static, Result<CandleCoverage, MarketError>>>;

/// Market data port that reads through memory and the candle store.
pub struct CachedMarketData {
    /// Venue adapter or router behind the cache.
    inner: Arc<dyn MarketDataPort>,
    /// Candle cache.
    store: Arc<dyn CandleRepository>,
    /// Price basis of each series.
    basis: Arc<dyn BasisPolicy>,
    /// Clock separating closed bars from the open bar.
    clock: Arc<dyn Clock>,
    /// Latest basis seen per instrument and provider.
    epochs: Mutex<HashMap<(Instrument, String), Basis>>,
    /// Queue to the background writer of live bars.
    writes: mpsc::Sender<PendingWrite>,
    /// Recent closed windows.
    memory: Arc<Mutex<Memory>>,
    /// Live edge of each series.
    edges: Arc<Mutex<HashMap<SeriesKey, Edge>>>,
    /// Venue requests in flight.
    flights: Arc<Mutex<HashMap<FlightKey, Flight>>>,
}

impl CachedMarketData {
    /// Wraps `inner` with `store`, partitioned by `basis` and split at the
    /// current bar by `clock`, remembering up to [`DEFAULT_MEMORY_BARS`]
    /// closed bars. Spawns the live-bar writer, so call it within a Tokio
    /// runtime.
    pub fn new(
        inner: Arc<dyn MarketDataPort>,
        store: Arc<dyn CandleRepository>,
        basis: Arc<dyn BasisPolicy>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        let (writes, mut queue) = mpsc::channel::<PendingWrite>(WRITE_QUEUE);
        let writer = store.clone();
        tokio::spawn(async move {
            while let Some(write) = queue.recv().await {
                if let Err(err) = writer
                    .upsert(&write.key, &write.candles, &write.covered)
                    .await
                {
                    eprintln!("candle cache write failed: {err}");
                }
            }
        });
        Self {
            inner,
            store,
            basis,
            clock,
            epochs: Mutex::default(),
            writes,
            memory: Arc::new(Mutex::new(Memory::new(DEFAULT_MEMORY_BARS))),
            edges: Arc::default(),
            flights: Arc::default(),
        }
    }

    /// Returns the cache remembering at most `bars` closed bars in memory;
    /// zero turns the memory off.
    #[must_use]
    pub fn with_memory_bars(self, bars: usize) -> Self {
        *self
            .memory
            .lock()
            .expect("candle memory lock is never poisoned") = Memory::new(bars);
        self
    }

    /// Returns the store partition of `series`, named after the venue or
    /// data provider of its history source so synthetic, venue and provider
    /// bars never mix.
    fn key(&self, series: &Series) -> SeriesKey {
        let (_, source) = self.inner.history_provenance(series);
        SeriesKey {
            instrument: series.instrument.clone(),
            timeframe: series.timeframe,
            provider: source.origin().as_str().to_string(),
            basis: self.basis.basis(series),
        }
    }

    /// Deletes cached bars of other epochs when `key` starts a new basis epoch.
    async fn retain_epoch(&self, key: &SeriesKey) -> Result<(), joseph_market_store::StoreError> {
        let partition = (key.instrument.clone(), key.provider.clone());
        let known = self
            .epochs
            .lock()
            .expect("basis epoch lock is never poisoned")
            .get(&partition)
            .copied();
        if known != Some(key.basis) {
            self.store
                .retain_basis(&key.instrument, &key.provider, key.basis)
                .await?;
            self.memory
                .lock()
                .expect("candle memory lock is never poisoned")
                .retain_basis(&key.instrument, &key.provider, key.basis);
            self.epochs
                .lock()
                .expect("basis epoch lock is never poisoned")
                .insert(partition, key.basis);
        }
        Ok(())
    }

    /// Fetches `window` from the venue with the spans it proves, sharing a
    /// request in flight for the same window with concurrent callers.
    async fn fetch(&self, window: HistoryWindow) -> Result<CandleCoverage, MarketError> {
        let key = FlightKey {
            series: window.series.clone(),
            from_ms: window.from_ms,
            to_ms: window.to_ms,
            limit: window.limit,
        };
        let flight = {
            let mut flights = self
                .flights
                .lock()
                .expect("venue flight lock is never poisoned");
            flights
                .entry(key.clone())
                .or_insert_with(|| {
                    let inner = self.inner.clone();
                    let flights = self.flights.clone();
                    async move {
                        let result = inner.history_coverage(window).await;
                        flights
                            .lock()
                            .expect("venue flight lock is never poisoned")
                            .remove(&key);
                        result
                    }
                    .boxed()
                    .shared()
                })
                .clone()
        };
        flight.await
    }

    /// Serves `window` from memory and the store with the spans they prove,
    /// fetching uncovered closed spans and a stale live edge from the venue.
    /// Series on an exchange session calendar split closed from open bars on
    /// that calendar. Store errors are returned to the caller, which falls
    /// back to the venue.
    async fn read_through(
        &self,
        window: &HistoryWindow,
        key: &SeriesKey,
    ) -> Result<Result<CandleCoverage, MarketError>, joseph_market_store::StoreError> {
        let timeframe = window.series.timeframe;
        let now = self.clock.now_ms();
        // A bar whose venue data is still settling is served like the open
        // bar, from the live edge.
        let settled = now.saturating_sub(self.inner.settle_ms(&window.series.instrument));
        let session = calendar::for_instrument(&window.series.instrument);
        let (closed_end, open) = match session {
            Some(calendar) => {
                let closed = calendar.closed_through(timeframe, settled).0;
                let closed_end = window.to_ms.min(closed).max(window.from_ms);
                let in_progress = calendar
                    .floor(timeframe, now)
                    .is_some_and(|start| start >= closed && start < window.to_ms);
                (closed_end, in_progress)
            }
            None => {
                let current = timeframe.floor(settled).unwrap_or(window.to_ms);
                let closed_end = window.to_ms.min(current).max(window.from_ms);
                (closed_end, closed_end < window.to_ms)
            }
        };
        self.retain_epoch(key).await?;
        let cached = if open {
            self.cached_edge(key, closed_end, window.to_ms, now)
        } else {
            Some(Vec::new())
        };
        let remembered = if window.from_ms < closed_end {
            self.memory
                .lock()
                .expect("candle memory lock is never poisoned")
                .read_proven(key, window.from_ms, closed_end, session)
                .map(|(bars, covered)| Closed {
                    bars,
                    covered,
                    complete: true,
                })
        } else {
            Some(Closed {
                bars: Vec::new(),
                covered: Vec::new(),
                complete: true,
            })
        };
        let (closed, open) = match (remembered, cached) {
            (Some(closed), Some(open)) => (closed, open),
            (Some(closed), None) => match self.live_edge(window, key, closed_end, now).await? {
                Ok(open) => (closed, open),
                Err(err) => return Ok(Err(err)),
            },
            // A cold read fetches the missing closed bars and a stale edge in
            // one venue request, as Python refreshes from the first gap to
            // the window's end.
            (None, cached) => {
                let wants_edge = cached.is_none();
                let (closed, fetched) = match self
                    .load_closed(window, key, closed_end, wants_edge, now)
                    .await?
                {
                    Ok(loaded) => loaded,
                    Err(err) => return Ok(Err(err)),
                };
                let open = match (cached, fetched) {
                    (Some(open), _) | (None, Some(open)) => open,
                    (None, None) => match self.live_edge(window, key, closed_end, now).await? {
                        Ok(open) => open,
                        Err(err) => return Ok(Err(err)),
                    },
                };
                (closed, open)
            }
        };
        let mut covered: Vec<CoreSpan> = coverage::clip_spans(
            &closed
                .covered
                .iter()
                .map(|span| (span.from_ms, span.to_ms))
                .collect::<Vec<_>>(),
            window.from_ms,
            closed_end,
        );
        let mut bars: BTreeMap<u64, Candle> = closed
            .bars
            .into_iter()
            .map(|bar| (bar.start_ms, bar))
            .collect();
        for bar in open {
            if bar.is_final {
                covered.push((bar.start_ms, bar.end_ms));
            }
            bars.insert(bar.start_ms, bar);
        }
        Ok(Ok(coverage::candle_coverage(
            bars.into_values().collect(),
            window.from_ms,
            window.to_ms,
            Some(window.limit),
            covered,
            closed.complete,
        )))
    }

    /// Writes the final `candles` of `key` and the `covered` spans they
    /// prove: behind the read through the writer queue when the memory
    /// serves them meanwhile, else before returning.
    async fn save(
        &self,
        key: &SeriesKey,
        candles: Vec<Candle>,
        covered: Vec<Span>,
    ) -> Result<(), joseph_market_store::StoreError> {
        if candles.is_empty() && covered.is_empty() {
            return Ok(());
        }
        let remembered = self
            .memory
            .lock()
            .expect("candle memory lock is never poisoned")
            .budget
            > 0;
        if remembered {
            let write = PendingWrite {
                key: key.clone(),
                candles,
                covered,
            };
            // The writer only stops with the cache; then write directly.
            let Err(unsent) = self.writes.send(write).await else {
                return Ok(());
            };
            let write = unsent.0;
            self.store
                .upsert(&write.key, &write.candles, &write.covered)
                .await?;
            return Ok(());
        }
        self.store.upsert(key, &candles, &covered).await?;
        Ok(())
    }

    /// Loads the closed part `[window.from_ms, closed_end)` of `window` from
    /// the store, fetching from the first span its coverage lacks (on an
    /// exchange calendar, the first session bar it lacks) from the venue
    /// while it reads, and remembers it with the spans it proves. When
    /// `wants_edge` and the fetch reaches `closed_end`, it continues to the
    /// window's end and also returns the live edge, recorded at `now`.
    /// Fetched final bars and the spans the venue proves are written behind
    /// the read; bars a fetch returned that are not final yet are served but
    /// neither stored nor counted as covered.
    async fn load_closed(
        &self,
        window: &HistoryWindow,
        key: &SeriesKey,
        closed_end: u64,
        wants_edge: bool,
        now: u64,
    ) -> Result<Result<Loaded, MarketError>, joseph_market_store::StoreError> {
        let timeframe = window.series.timeframe;
        let mut covered = self.store.coverage(key, window.from_ms, closed_end).await?;
        // Bars written behind earlier reads may not have reached the store
        // yet; the memory already proves them.
        let remembered = self
            .memory
            .lock()
            .expect("candle memory lock is never poisoned")
            .proven(key, window.from_ms, closed_end);
        covered.extend(remembered.1.iter().copied());
        let covered_now = merge_spans(covered.clone());
        let missing = match calendar::for_instrument(&window.series.instrument) {
            Some(calendar) => session_missing(
                calendar,
                timeframe,
                window.from_ms,
                closed_end,
                &covered_now,
            ),
            None => uncovered(window.from_ms, closed_end, &covered_now),
        };
        let mut plan = fetch_plan(&missing);
        let with_edge = wants_edge
            && closed_end < window.to_ms
            && plan.is_some_and(|span| span.to_ms == closed_end);
        if with_edge && let Some(span) = plan.as_mut() {
            span.to_ms = window.to_ms;
        }
        let fetches = async {
            let Some(span) = plan else {
                return Ok::<_, MarketError>(None);
            };
            let limit = timeframe
                .count(span.from_ms, span.to_ms)
                .unwrap_or(window.limit)
                .clamp(1, window.limit.max(1));
            let mut fetched = self
                .fetch(HistoryWindow {
                    series: window.series.clone(),
                    from_ms: span.from_ms,
                    to_ms: span.to_ms,
                    limit,
                })
                .await?;
            fetched
                .candles
                .retain(|bar| bar.start_ms >= span.from_ms && bar.start_ms < span.to_ms);
            Ok(Some((span, fetched)))
        };
        let (stored, fetched) =
            tokio::join!(self.store.range(key, window.from_ms, closed_end), fetches);
        let stored = stored?;
        let fetched = match fetched {
            Ok(fetched) => fetched,
            Err(err) => return Ok(Err(err)),
        };
        let mut complete = true;
        let mut edge = Vec::new();
        let settled = match fetched {
            Some((span, fetched)) => {
                complete = fetched.complete;
                let (inside, outside): (Vec<Candle>, Vec<Candle>) = fetched
                    .candles
                    .into_iter()
                    .partition(|bar| bar.start_ms < closed_end && bar.end_ms <= closed_end);
                edge = outside;
                settle(
                    CandleCoverage {
                        candles: inside,
                        covered: fetched.covered,
                        complete: fetched.complete,
                    },
                    span.from_ms,
                    closed_end,
                )
            }
            None => Settled::default(),
        };
        let mut by_start: BTreeMap<u64, Candle> =
            stored.into_iter().map(|bar| (bar.start_ms, bar)).collect();
        for bar in remembered.0 {
            let merged = merge(by_start.get(&bar.start_ms), bar);
            if let Some(merged) = merged {
                by_start.insert(merged.start_ms, merged);
            }
        }
        for bar in &settled.finals {
            if let Some(merged) = merge(by_start.get(&bar.start_ms), bar.clone()) {
                by_start.insert(merged.start_ms, merged);
            }
        }
        covered.extend(settled.proven.iter().copied());
        let covered = merge_spans(covered);
        let rows: Vec<Candle> = by_start.values().cloned().collect();
        self.memory
            .lock()
            .expect("candle memory lock is never poisoned")
            .remember(key, window.from_ms, closed_end, &rows, &covered);
        self.save(key, settled.finals, settled.proven).await?;
        for bar in settled.pending {
            by_start.entry(bar.start_ms).or_insert(bar);
        }
        let edge = if with_edge {
            Some(
                self.keep_edge(key, closed_end, window.to_ms, now, edge)
                    .await?,
            )
        } else {
            None
        };
        let closed = Closed {
            bars: by_start.into_values().collect(),
            covered,
            complete,
        };
        Ok(Ok((closed, edge)))
    }

    /// Returns the cached live edge of `key` for the open bars of
    /// `[closed_end, to_ms)` while it is fresh at `now` and no bar has closed
    /// since, or None.
    fn cached_edge(
        &self,
        key: &SeriesKey,
        closed_end: u64,
        to_ms: u64,
        now: u64,
    ) -> Option<Vec<Candle>> {
        let ttl = edge_ttl_ms(key.timeframe);
        let edge = self
            .edges
            .lock()
            .expect("live edge lock is never poisoned")
            .get(key)
            .filter(|edge| {
                edge.current == closed_end
                    && edge.to_ms >= to_ms
                    && now.saturating_sub(edge.at_ms) < ttl
            })
            .cloned()?;
        Some(
            edge.bars
                .into_iter()
                .filter(|bar| bar.start_ms >= closed_end && bar.start_ms < to_ms)
                .collect(),
        )
    }

    /// Records the `open` bars fetched at `now` as the live edge of `key`
    /// from `closed_end` to `to_ms`, stores their final bars and returns them.
    async fn keep_edge(
        &self,
        key: &SeriesKey,
        closed_end: u64,
        to_ms: u64,
        now: u64,
        open: Vec<Candle>,
    ) -> Result<Vec<Candle>, joseph_market_store::StoreError> {
        let finals: Vec<Candle> = open.iter().filter(|bar| bar.is_final).cloned().collect();
        let proven: Vec<Span> = finals
            .iter()
            .map(|bar| Span::new(bar.start_ms, bar.end_ms))
            .collect();
        self.save(key, finals, proven).await?;
        self.edges
            .lock()
            .expect("live edge lock is never poisoned")
            .insert(
                key.clone(),
                Edge {
                    at_ms: now,
                    current: closed_end,
                    to_ms,
                    bars: open.clone(),
                },
            );
        Ok(open)
    }

    /// Fetches the open bars of `[closed_end, window.to_ms)` at `now` and
    /// keeps them as the live edge.
    async fn live_edge(
        &self,
        window: &HistoryWindow,
        key: &SeriesKey,
        closed_end: u64,
        now: u64,
    ) -> Result<Result<Vec<Candle>, MarketError>, joseph_market_store::StoreError> {
        let limit = window
            .series
            .timeframe
            .count(closed_end, window.to_ms)
            .unwrap_or(1)
            .clamp(1, window.limit.max(1));
        let open = match self
            .fetch(HistoryWindow {
                series: window.series.clone(),
                from_ms: closed_end,
                to_ms: window.to_ms,
                limit,
            })
            .await
        {
            Ok(open) => open.candles,
            Err(err) => return Ok(Err(err)),
        };
        Ok(Ok(self
            .keep_edge(key, closed_end, window.to_ms, now, open)
            .await?))
    }
}

/// Returns the parts of `[from_ms, to_ms)` outside the ascending, disjoint
/// `covered` spans.
fn uncovered(from_ms: u64, to_ms: u64, covered: &[Span]) -> Vec<Span> {
    let mut missing = Vec::new();
    let mut cursor = from_ms;
    for span in covered {
        if span.to_ms <= cursor {
            continue;
        }
        if span.from_ms >= to_ms {
            break;
        }
        if span.from_ms > cursor {
            missing.push(Span {
                from_ms: cursor,
                to_ms: span.from_ms,
            });
        }
        cursor = cursor.max(span.to_ms);
    }
    if cursor < to_ms {
        missing.push(Span {
            from_ms: cursor,
            to_ms,
        });
    }
    missing
}

/// Bars of one venue fetch, sorted into what the store may keep.
#[derive(Default)]
struct Settled {
    /// Final bars inside the fetched span.
    finals: Vec<Candle>,
    /// Spans the final bars and the venue's coverage prove complete.
    proven: Vec<Span>,
    /// Bars inside the span that are still open, served but not stored.
    pending: Vec<Candle>,
}

/// Sorts the bars of `fetched` starting in `[from_ms, to_ms)` into final
/// and still-open bars. Proven are the final bars' slots and the venue's
/// covered spans inside the fetched span, minus the slots of open bars: a
/// slot is never recorded as complete while its bar may still change.
fn settle(fetched: CandleCoverage, from_ms: u64, to_ms: u64) -> Settled {
    let mut finals = Vec::new();
    let mut pending = Vec::new();
    for bar in fetched.candles {
        if bar.start_ms < from_ms || bar.start_ms >= to_ms {
            continue;
        }
        if bar.is_final && bar.end_ms <= to_ms {
            finals.push(bar);
        } else {
            pending.push(bar);
        }
    }
    let slots = finals.iter().map(|bar| (bar.start_ms, bar.end_ms));
    let venue = coverage::clip_spans(&fetched.covered, from_ms, to_ms);
    let proven = coverage::subtract_spans(
        slots.chain(venue),
        pending.iter().map(|bar| (bar.start_ms, bar.end_ms)),
    )
    .into_iter()
    .map(|(from_ms, to_ms)| Span { from_ms, to_ms })
    .collect();
    Settled {
        finals,
        proven,
        pending,
    }
}

/// Returns the spans of `[from_ms, to_ms)` holding `timeframe` session bars
/// of `calendar` outside the `stored` coverage. The time between sessions
/// holds no bar and is never fetched.
fn session_missing(
    calendar: &ExchangeCalendar,
    timeframe: Timeframe,
    from_ms: u64,
    to_ms: u64,
    stored: &[Span],
) -> Vec<Span> {
    let covered: Vec<CoreSpan> = stored
        .iter()
        .map(|span| (span.from_ms, span.to_ms))
        .collect();
    coverage::merge_spans(coverage::find_gaps(
        std::iter::empty(),
        timeframe,
        from_ms,
        to_ms,
        calendar,
        &covered,
    ))
    .into_iter()
    .map(|(from_ms, to_ms)| Span { from_ms, to_ms })
    .collect()
}

/// Returns the one span to fetch for the ascending `missing` spans: from
/// the first gap to the end of the last, as Python's refresh fetches from
/// its first gap, so a window costs one paged venue request.
fn fetch_plan(missing: &[Span]) -> Option<Span> {
    Some(Span {
        from_ms: missing.first()?.from_ms,
        to_ms: missing.last()?.to_ms,
    })
}

impl MarketDataPort for CachedMarketData {
    /// Returns the capabilities of the wrapped provider for `instrument`.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.inner.capabilities(instrument)
    }

    /// Returns the wrapped provider's validation of `series`.
    fn validate(&self, series: &Series) -> Result<Capabilities, MarketError> {
        self.inner.validate(series)
    }

    /// Returns the wrapped provider's history provenance for `series`.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.inner.history_provenance(series)
    }

    /// Returns the wrapped provider's settle delay for `instrument`.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.inner.settle_ms(instrument)
    }

    /// Serves `window` through memory and the store, or straight from the
    /// provider when the store fails.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            self.history_coverage(window)
                .await
                .map(|fetched| fetched.candles)
        })
    }

    /// Serves `window` through memory and the store with the spans they and
    /// the provider prove complete, or straight from the provider when the
    /// store fails.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        Box::pin(async move {
            let key = self.key(&window.series);
            match self.read_through(&window, &key).await {
                Ok(result) => result,
                Err(err) => {
                    eprintln!("candle cache read failed; using the venue: {err}");
                    self.fetch(window).await
                }
            }
        })
    }

    /// Returns the wrapped provider's volume disclosure for `instrument`.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        self.inner.volume(instrument)
    }

    /// Returns the wrapped provider's corporate-action basis of `series`.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        self.inner.price_adjustment(series)
    }

    /// Forwards the factor read of `instrument` in `[start_ms, end_ms)`.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }

    /// Returns the wrapped provider's closed-market spans of `series` in
    /// `[from_ms, to_ms)`; the store records bars, not closures.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<joseph_market_core::Span>, MarketError>>> {
        self.inner.closed_spans(series, from_ms, to_ms)
    }

    /// Opens the provider stream for `series`: open-bar updates keep the
    /// live edge current, and final bars are remembered and queued for the
    /// store without delaying the updates.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let key = self.key(&series);
            let upstream = self.inner.connect(series).await?;
            let writes = self.writes.clone();
            let memory = self.memory.clone();
            let edges = self.edges.clone();
            let clock = self.clock.clone();
            let stream: CandleStream = Box::pin(upstream.inspect(move |update| {
                let Ok(candle) = update else {
                    return;
                };
                if candle.is_final {
                    memory
                        .lock()
                        .expect("candle memory lock is never poisoned")
                        .record_final(&key, candle);
                    let _ = writes.try_send(PendingWrite {
                        key: key.clone(),
                        candles: vec![candle.clone()],
                        covered: vec![Span::new(candle.start_ms, candle.end_ms)],
                    });
                } else {
                    edges
                        .lock()
                        .expect("live edge lock is never poisoned")
                        .insert(
                            key.clone(),
                            Edge {
                                at_ms: clock.now_ms(),
                                current: candle.start_ms,
                                to_ms: candle.end_ms,
                                bars: vec![candle.clone()],
                            },
                        );
                }
            }));
            Ok(stream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;
    use std::str::FromStr;

    /// Returns a final one-minute bar of BTC at `start_ms` with `close`.
    fn bar(start_ms: u64, close: i64) -> Candle {
        Candle {
            instrument_id: Instrument::from_str("binance:perp:BTCUSDT").unwrap(),
            timeframe: Timeframe::Minute,
            start_ms,
            end_ms: start_ms + 60_000,
            open: Decimal::from(close),
            high: Decimal::from(close),
            low: Decimal::from(close),
            close: Decimal::from(close),
            base_volume: Decimal::ONE,
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: true,
            revision: 0,
            source: Source::BINANCE_REST,
            feed_state: FeedState::Live,
            received_at_ms: start_ms + 60_000,
            event_ts_ms: None,
        }
    }

    /// Returns the one-minute series key of `instrument`.
    fn key(instrument: &str) -> SeriesKey {
        SeriesKey {
            instrument: instrument.parse().unwrap(),
            timeframe: Timeframe::Minute,
            provider: "binance".into(),
            basis: Basis::default(),
        }
    }

    /// Splits a range around covered spans and merges long fetch plans.
    #[test]
    fn plans_fetches_around_coverage() {
        let span = |from_ms, to_ms| Span { from_ms, to_ms };
        assert_eq!(uncovered(0, 10, &[]), [span(0, 10)]);
        assert_eq!(
            uncovered(0, 10, &[span(2, 4), span(6, 12)]),
            [span(0, 2), span(4, 6)]
        );
        assert_eq!(uncovered(5, 10, &[span(0, 10)]), []);
        let many: Vec<Span> = (0..10).map(|i| span(i * 10, i * 10 + 5)).collect();
        assert_eq!(fetch_plan(&many), Some(span(0, 95)));
        assert_eq!(fetch_plan(&many[..1]), Some(many[0]));
        assert_eq!(fetch_plan(&[]), None);
        assert_eq!(
            merge_spans(vec![span(5, 8), span(0, 5), span(9, 9), span(10, 12)]),
            [span(0, 8), span(10, 12)]
        );
    }

    /// Serves only proven ranges, extends them with live finals and evicts
    /// the least recently used series beyond the budget.
    #[test]
    fn remembers_proven_ranges_within_a_budget() {
        let mut memory = Memory::new(5);
        let btc = key("binance:perp:BTCUSDT");
        let eth = key("binance:perp:ETHUSDT");
        let rows: Vec<Candle> = (0..3).map(|i| bar(i * 60_000, 100 + i as i64)).collect();
        memory.remember(&btc, 0, 180_000, &rows, &[Span::new(0, 180_000)]);
        assert_eq!(memory.read(&btc, 60_000, 180_000).unwrap().len(), 2);
        assert!(memory.read(&btc, 0, 240_000).is_none());
        memory.record_final(&btc, &bar(180_000, 104));
        assert_eq!(memory.read(&btc, 0, 240_000).unwrap().len(), 4);
        let mut revised = bar(180_000, 105);
        revised.received_at_ms += 1;
        memory.record_final(&btc, &revised);
        let read = memory.read(&btc, 180_000, 240_000).unwrap();
        assert_eq!((read[0].close, read[0].revision), (Decimal::from(105), 1));
        // An uncovered store read is remembered but never served.
        memory.remember(&eth, 0, 120_000, &rows[..1], &[Span::new(0, 60_000)]);
        assert!(memory.read(&eth, 0, 120_000).is_none());
        assert_eq!(memory.read(&eth, 0, 60_000).unwrap().len(), 1);
        assert_eq!(memory.bars, 5);
        memory.remember(
            &eth,
            60_000,
            120_000,
            &rows[1..2],
            &[Span::new(60_000, 120_000)],
        );
        // Over budget: BTC, the least recently used series, is evicted.
        assert!(memory.read(&btc, 0, 60_000).is_none());
        assert_eq!(memory.bars, 2);
        assert_eq!(memory.read(&eth, 0, 120_000).unwrap().len(), 2);
        let long: Vec<Candle> = (0..8).map(|i| bar(i * 60_000, 1)).collect();
        memory.remember(&btc, 0, 480_000, &long, &[Span::new(0, 480_000)]);
        assert_eq!(memory.bars, 5);
        assert!(memory.read(&btc, 0, 480_000).is_none());
        assert_eq!(memory.read(&btc, 180_000, 480_000).unwrap().len(), 5);
    }

    /// Keeps an edge fresh for a twelfth of a bar within one and ten seconds.
    #[test]
    fn bounds_the_edge_lifetime() {
        assert_eq!(edge_ttl_ms(Timeframe::Second), 1_000);
        assert_eq!(edge_ttl_ms(Timeframe::Minute), 5_000);
        assert_eq!(edge_ttl_ms(Timeframe::Hour), 10_000);
        assert_eq!(edge_ttl_ms(Timeframe::Month), 10_000);
    }
}
