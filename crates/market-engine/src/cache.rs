// SPDX-License-Identifier: AGPL-3.0-only
//! Read-through candle cache: a [`MarketDataPort`] decorator that serves
//! closed history from the market store and fetches only what it lacks.
//!
//! A history window is split at the current bar. Closed bars come from the
//! store wherever its coverage proves them complete; each uncovered span is
//! fetched from the venue, written with the coverage its final bars prove
//! and read back. The open bar is always fetched. Final bars of the live
//! stream are written behind the stream through a bounded queue, so a slow
//! database never delays updates. Series are partitioned by provider and
//! price basis; a new basis epoch deletes the cached bars of older epochs
//! before the first read. Store failures fall back to the venue.

use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Candle, FeedState, Instrument, Source};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError, Series,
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

    /// Serves `window` from the store, fetching uncovered closed spans and
    /// the open bar from the venue. Store errors are returned to the caller,
    /// which falls back to the venue.
    async fn read_through(
        &self,
        window: &HistoryWindow,
        key: &SeriesKey,
    ) -> Result<Result<Vec<Candle>, MarketError>, joseph_market_store::StoreError> {
        let timeframe = window.series.timeframe;
        let current = timeframe.floor(self.clock.now_ms()).unwrap_or(window.to_ms);
        let closed_end = window.to_ms.min(current).max(window.from_ms);
        self.retain_epoch(key).await?;
        if window.from_ms < closed_end {
            let covered = self.store.coverage(key, window.from_ms, closed_end).await?;
            let missing = uncovered(window.from_ms, closed_end, &covered);
            for span in fetch_plan(&missing) {
                let limit = timeframe
                    .count(span.from_ms, span.to_ms)
                    .unwrap_or(window.limit)
                    .clamp(1, window.limit.max(1));
                let fetched = match self
                    .inner
                    .history(HistoryWindow {
                        series: window.series.clone(),
                        from_ms: span.from_ms,
                        to_ms: span.to_ms,
                        limit,
                    })
                    .await
                {
                    Ok(fetched) => fetched,
                    Err(err) => return Ok(Err(err)),
                };
                let finals: Vec<Candle> = fetched
                    .into_iter()
                    .filter(|bar| {
                        bar.is_final && bar.start_ms >= span.from_ms && bar.end_ms <= span.to_ms
                    })
                    .collect();
                let proven: Vec<Span> = finals
                    .iter()
                    .map(|bar| Span {
                        from_ms: bar.start_ms,
                        to_ms: bar.end_ms,
                    })
                    .collect();
                if !finals.is_empty() {
                    self.store.upsert(key, &finals, &proven).await?;
                }
            }
        }
        let mut bars: BTreeMap<u64, Candle> = if window.from_ms < closed_end {
            self.store
                .range(key, window.from_ms, closed_end)
                .await?
                .into_iter()
                .map(|bar| (bar.start_ms, bar))
                .collect()
        } else {
            BTreeMap::new()
        };
        if closed_end < window.to_ms {
            let limit = timeframe
                .count(closed_end, window.to_ms)
                .unwrap_or(1)
                .clamp(1, window.limit.max(1));
            let open = match self
                .inner
                .history(HistoryWindow {
                    series: window.series.clone(),
                    from_ms: closed_end,
                    to_ms: window.to_ms,
                    limit,
                })
                .await
            {
                Ok(open) => open,
                Err(err) => return Ok(Err(err)),
            };
            let finals: Vec<Candle> = open.iter().filter(|bar| bar.is_final).cloned().collect();
            if !finals.is_empty() {
                let proven: Vec<Span> = finals
                    .iter()
                    .map(|bar| Span {
                        from_ms: bar.start_ms,
                        to_ms: bar.end_ms,
                    })
                    .collect();
                self.store.upsert(key, &finals, &proven).await?;
            }
            for bar in open {
                bars.insert(bar.start_ms, bar);
            }
        }
        let limit = usize::try_from(window.limit).unwrap_or(usize::MAX);
        let mut rows: Vec<Candle> = bars
            .into_values()
            .filter(|bar| bar.start_ms >= window.from_ms && bar.start_ms < window.to_ms)
            .collect();
        if rows.len() > limit {
            rows.drain(..rows.len() - limit);
        }
        Ok(Ok(rows))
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
            let key = self.key(&window.series);
            match self.read_through(&window, &key).await {
                Ok(result) => result,
                Err(err) => {
                    eprintln!("candle cache read failed; using the venue: {err}");
                    self.inner.history(window).await
                }
            }
        })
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
