// SPDX-License-Identifier: MIT
//! Read-through candle cache: a [`MarketDataPort`] decorator that serves
//! closed history from the market store and fetches only what it lacks.
//!
//! A history window is split at the current bar, on the instrument's
//! exchange session calendar where it has one. Closed bars come from the
//! store wherever its coverage proves them complete; each uncovered span is
//! fetched from the venue, written with the coverage its final bars and the
//! venue's proven spans establish, and read back. Sparse venues (Alpaca,
//! Fugle, the Taiwan reports) publish no bar for a quiet interval, so their
//! proven spans keep such an interval from being a gap or a refetch, as the
//! venue reported it. The bar in progress is always fetched. Final bars of
//! the live stream are written behind the stream through a bounded queue,
//! so a slow database never delays updates. Series are partitioned by
//! provider and price basis ([`TrackedBasis`]); a new basis epoch deletes
//! the cached bars of older epochs before the first read. Store failures
//! fall back to the venue.

use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Candle, FeedState, Instrument, PriceAdjustment, Source, Timeframe};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError,
    Series, Span as CoreSpan, Volume,
    calendar::{self, ExchangeCalendar},
    coverage,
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
/// Most uncovered spans fetched separately; more are fetched as one span.
const MAX_FETCH_SPANS: usize = 8;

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
    /// Partition of the bar.
    key: SeriesKey,
    /// Final bar to write.
    candle: Candle,
}

/// Market data port that reads through the candle store.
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
}

impl CachedMarketData {
    /// Wraps `inner` with `store`, partitioned by `basis` and split at the
    /// current bar by `clock`. Spawns the live-bar writer, so call it within
    /// a Tokio runtime.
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
                let span = Span {
                    from_ms: write.candle.start_ms,
                    to_ms: write.candle.end_ms,
                };
                if let Err(err) = writer
                    .upsert(&write.key, std::slice::from_ref(&write.candle), &[span])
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
        }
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
            self.epochs
                .lock()
                .expect("basis epoch lock is never poisoned")
                .insert(partition, key.basis);
        }
        Ok(())
    }

    /// Serves `window` from the store with the spans it proves complete,
    /// fetching uncovered closed spans and the bar in progress from the
    /// venue. Series on an exchange session calendar fetch only the session
    /// bars the store lacks, and the bar in progress only while a session is
    /// open. Store errors are returned to the caller, which falls back to the
    /// venue.
    async fn read_through(
        &self,
        window: &HistoryWindow,
        key: &SeriesKey,
    ) -> Result<Result<CandleCoverage, MarketError>, joseph_market_store::StoreError> {
        let timeframe = window.series.timeframe;
        let now = self.clock.now_ms();
        let session = calendar::for_instrument(&window.series.instrument);
        let (closed_end, open) = match session {
            Some(calendar) => {
                let closed = calendar.closed_through(timeframe, now).0;
                let closed_end = window.to_ms.min(closed).max(window.from_ms);
                let in_progress = calendar
                    .floor(timeframe, now)
                    .is_some_and(|start| start >= closed && start < window.to_ms);
                (closed_end, in_progress)
            }
            None => {
                let current = timeframe.floor(now).unwrap_or(window.to_ms);
                let closed_end = window.to_ms.min(current).max(window.from_ms);
                (closed_end, closed_end < window.to_ms)
            }
        };
        self.retain_epoch(key).await?;
        let mut complete = true;
        let mut unsettled = Vec::new();
        if window.from_ms < closed_end {
            let stored = self.store.coverage(key, window.from_ms, closed_end).await?;
            let missing = match session {
                Some(calendar) => {
                    session_missing(calendar, timeframe, window.from_ms, closed_end, &stored)
                }
                None => uncovered(window.from_ms, closed_end, &stored),
            };
            for span in fetch_plan(&missing) {
                let fetched = match self.fetch(window, span.from_ms, span.to_ms).await {
                    Ok(fetched) => fetched,
                    Err(err) => return Ok(Err(err)),
                };
                complete &= fetched.complete;
                let settled = settle(fetched, span.from_ms, span.to_ms);
                if !settled.proven.is_empty() {
                    self.store
                        .upsert(key, &settled.finals, &settled.proven)
                        .await?;
                }
                unsettled.extend(settled.pending);
            }
        }
        let mut bars: BTreeMap<u64, Candle> = BTreeMap::new();
        let mut covered: Vec<CoreSpan> = Vec::new();
        if window.from_ms < closed_end {
            bars.extend(
                self.store
                    .range(key, window.from_ms, closed_end)
                    .await?
                    .into_iter()
                    .map(|bar| (bar.start_ms, bar)),
            );
            covered.extend(
                self.store
                    .coverage(key, window.from_ms, closed_end)
                    .await?
                    .iter()
                    .map(|span| (span.from_ms, span.to_ms)),
            );
        }
        for bar in unsettled {
            bars.entry(bar.start_ms).or_insert(bar);
        }
        if open {
            let fetched = match self.fetch(window, closed_end, window.to_ms).await {
                Ok(fetched) => fetched,
                Err(err) => return Ok(Err(err)),
            };
            complete &= fetched.complete;
            let settled = settle(fetched, closed_end, window.to_ms);
            if !settled.proven.is_empty() {
                self.store
                    .upsert(key, &settled.finals, &settled.proven)
                    .await?;
            }
            covered.extend(settled.proven.iter().map(|span| (span.from_ms, span.to_ms)));
            for bar in settled.finals.into_iter().chain(settled.pending) {
                bars.insert(bar.start_ms, bar);
            }
        }
        Ok(Ok(coverage::candle_coverage(
            bars.into_values().collect(),
            window.from_ms,
            window.to_ms,
            Some(window.limit),
            covered,
            complete,
        )))
    }

    /// Fetches `[from_ms, to_ms)` of `window`'s series from the venue with
    /// the spans the venue proves, asking for at most the bars that fit.
    async fn fetch(
        &self,
        window: &HistoryWindow,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<CandleCoverage, MarketError> {
        let limit = window
            .series
            .timeframe
            .count(from_ms, to_ms)
            .unwrap_or(window.limit)
            .clamp(1, window.limit.max(1));
        self.inner
            .history_coverage(HistoryWindow {
                series: window.series.clone(),
                from_ms,
                to_ms,
                limit,
            })
            .await
    }
}

/// Bars of one venue fetch, sorted into what the store may keep.
struct Settled {
    /// Final bars inside the fetched span.
    finals: Vec<Candle>,
    /// Spans the final bars and the venue's coverage prove complete.
    proven: Vec<Span>,
    /// Bars inside the span that are still open, returned but not stored.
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

/// Returns the spans to fetch for `missing`: each span, or one span from the
/// first to the last when there are too many to fetch separately.
fn fetch_plan(missing: &[Span]) -> Vec<Span> {
    match (missing.first(), missing.last()) {
        (Some(first), Some(last)) if missing.len() > MAX_FETCH_SPANS => vec![Span {
            from_ms: first.from_ms,
            to_ms: last.to_ms,
        }],
        _ => missing.to_vec(),
    }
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

    /// Serves `window` through the store, or straight from the provider
    /// when the store fails.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            self.history_coverage(window)
                .await
                .map(|fetched| fetched.candles)
        })
    }

    /// Serves `window` through the store with the spans the store and the
    /// provider prove complete, or straight from the provider when the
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
                    self.inner.history_coverage(window).await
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

    /// Opens the provider stream for `series` and queues its final bars for
    /// the store without delaying the updates.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let key = self.key(&series);
            let upstream = self.inner.connect(series).await?;
            let writes = self.writes.clone();
            let stream: CandleStream = Box::pin(upstream.inspect(move |update| {
                if let Ok(candle) = update
                    && candle.is_final
                {
                    let _ = writes.try_send(PendingWrite {
                        key: key.clone(),
                        candle: candle.clone(),
                    });
                }
            }));
            Ok(stream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(fetch_plan(&many), [span(0, 95)]);
        assert_eq!(fetch_plan(&many[..2]), many[..2]);
    }
}
