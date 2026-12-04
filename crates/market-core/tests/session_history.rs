// SPDX-License-Identifier: AGPL-3.0-only
//! Session-calendar history batches: coverage, true gaps, closed markets,
//! bounded repair, price-basis epochs and live recovery over a fake clock.

use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{
    Candle, FeedState, Instrument, PriceAdjustment, Provider, Source, Timeframe, Transport,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryQuery, HistoryWindow, LiveMode,
    Market, MarketDataPort, MarketError, Series,
    calendar::XNYS,
    price_basis::{Factors, REFRESH_MS},
};
use rust_decimal::Decimal;
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

/// 2026-11-20 09:30 New York (EST), a Friday session open.
const OPEN: u64 = 1_795_185_000_000;
/// 2026-11-20 16:00 New York, the session close.
const CLOSE: u64 = OPEN + 390 * MINUTE;
/// 2026-11-23 09:30 New York, the next session open.
const MONDAY: u64 = 1_795_444_200_000;
/// One minute in milliseconds.
const MINUTE: u64 = 60_000;
/// Provenance of the fake sparse source.
const SOURCE: Source = Source::provider(Provider::Alpaca, Transport::Rest);

/// Manually advanced UTC clock.
struct ManualClock(AtomicU64);

impl Clock for ManualClock {
    /// Returns the manually set time.
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// Sparse minute source with recorded requests, fixed coverage and factors.
struct Sparse {
    /// Bar starts the source has trades for.
    starts: Mutex<BTreeSet<u64>>,
    /// Spans the source proves complete in every fetch.
    covered: Mutex<Vec<(u64, u64)>>,
    /// Requested `(from_ms, to_ms)` windows.
    requests: Mutex<Vec<(u64, u64)>>,
    /// Basis of the historical OHLC.
    adjustment: PriceAdjustment,
    /// Factors the source reports.
    factors: Mutex<Factors>,
    /// Factor reads.
    basis_reads: AtomicUsize,
    /// Whether factor reads fail.
    basis_down: AtomicBool,
    /// Connections opened.
    connections: AtomicUsize,
    /// Bars one fetch returns before reporting itself truncated, if capped.
    page: Option<usize>,
    /// Receipt clock.
    clock: Arc<ManualClock>,
}

impl Sparse {
    /// Creates a source with trades in the minutes `starts` and the proven
    /// `covered` spans, reporting `adjustment`.
    fn new(
        clock: Arc<ManualClock>,
        starts: &[u64],
        covered: &[(u64, u64)],
        adjustment: PriceAdjustment,
    ) -> Self {
        Self {
            starts: Mutex::new(starts.iter().copied().collect()),
            covered: Mutex::new(covered.to_vec()),
            requests: Mutex::default(),
            adjustment,
            factors: Mutex::default(),
            basis_reads: AtomicUsize::new(0),
            basis_down: AtomicBool::new(false),
            connections: AtomicUsize::new(0),
            page: None,
            clock,
        }
    }

    /// Builds the minute bar of `series` at `start`.
    fn bar(&self, series: &Series, start: u64) -> Candle {
        let now = self.clock.now_ms();
        Candle {
            instrument_id: series.instrument.clone(),
            timeframe: series.timeframe,
            start_ms: start,
            end_ms: XNYS.end_of(series.timeframe, start).unwrap(),
            open: Decimal::ONE,
            high: Decimal::ONE,
            low: Decimal::ONE,
            close: Decimal::ONE,
            base_volume: Decimal::ONE,
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final: start + MINUTE <= now,
            revision: 0,
            source: SOURCE,
            feed_state: FeedState::Live,
            received_at_ms: now,
            event_ts_ms: None,
        }
    }
}

impl MarketDataPort for Sparse {
    /// Serves one-minute bars of any instrument with polled live updates.
    fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
        Ok(Capabilities {
            timeframes: &[Timeframe::Minute],
            history_page: 10_000,
            live: LiveMode::Polling {
                interval: Duration::from_secs(1),
            },
        })
    }

    /// Labels history as live Alpaca REST data.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, SOURCE)
    }

    /// Returns the candles of `history_coverage`.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move { Ok(self.history_coverage(window).await?.candles) })
    }

    /// Serves the recorded minutes in the window with the fixed coverage.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        self.requests
            .lock()
            .unwrap()
            .push((window.from_ms, window.to_ms));
        let mut candles: Vec<Candle> = self
            .starts
            .lock()
            .unwrap()
            .range(window.from_ms..window.to_ms)
            .map(|start| self.bar(&window.series, *start))
            .collect();
        let truncated = self.page.is_some_and(|page| candles.len() > page);
        if let Some(page) = self.page {
            candles.truncate(page);
        }
        let covered = self
            .covered
            .lock()
            .unwrap()
            .iter()
            .map(|&(low, high)| (low.max(window.from_ms), high.min(window.to_ms)))
            .filter(|(low, high)| high > low)
            .collect();
        Box::pin(async move {
            Ok(CandleCoverage {
                candles,
                covered,
                complete: !truncated,
            })
        })
    }

    /// Streams nothing until dropped, counting connections.
    fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        self.connections.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {
            let stream: CandleStream = Box::pin(futures_util::stream::pending());
            Ok(stream)
        })
    }

    /// Reports the configured basis.
    fn price_adjustment(&self, _series: &Series) -> PriceAdjustment {
        self.adjustment
    }

    /// Reports the configured factors in the window, or fails while down.
    fn price_basis(
        &self,
        _instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.basis_reads.fetch_add(1, Ordering::SeqCst);
        let result = if self.basis_down.load(Ordering::SeqCst) {
            Err(MarketError::Unavailable)
        } else {
            Ok(self
                .factors
                .lock()
                .unwrap()
                .range(start_ms..end_ms)
                .map(|(start, factor)| (*start, *factor))
                .collect())
        };
        Some(Box::pin(async move { result }))
    }
}

/// Returns the AAPL minute series.
fn aapl() -> Series {
    Series {
        instrument: "nasdaq:stock:AAPL".parse().unwrap(),
        timeframe: Timeframe::Minute,
    }
}

/// Builds a market over `source` sharing `clock`.
fn market(source: &Arc<Sparse>, clock: &Arc<ManualClock>) -> Market {
    Market::new(source.clone(), clock.clone())
}

/// A quiet minute in a proven span is neither a gap nor a synthetic bar,
/// while an unproven missing minute stays a reported gap.
#[tokio::test]
async fn separates_quiet_minutes_from_true_gaps() {
    let clock = Arc::new(ManualClock(AtomicU64::new(OPEN + 10 * MINUTE)));
    let starts = [OPEN, OPEN + MINUTE, OPEN + 3 * MINUTE, OPEN + 6 * MINUTE];
    let covered = [(OPEN, OPEN + 5 * MINUTE)];
    let source = Arc::new(Sparse::new(
        clock.clone(),
        &starts,
        &covered,
        PriceAdjustment::Raw,
    ));
    let batch = market(&source, &clock)
        .history(
            aapl(),
            HistoryQuery {
                from_ms: Some(OPEN),
                to_ms: Some(OPEN + 10 * MINUTE),
                limit: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        batch.candles.len(),
        4,
        "no bar is synthesized for quiet minutes"
    );
    let gaps: Vec<(u64, u64)> = batch
        .gaps
        .iter()
        .map(|gap| (gap.from_ms, gap.to_ms))
        .collect();
    assert_eq!(
        gaps,
        [
            (OPEN + 5 * MINUTE, OPEN + 6 * MINUTE),
            (OPEN + 7 * MINUTE, OPEN + 10 * MINUTE)
        ]
    );
    assert!(!batch.complete);
    assert_eq!(batch.price_adjustment, PriceAdjustment::Raw);
    assert_eq!(batch.price_adjustment_epoch_ms, None);
    assert_eq!(batch.source.to_string(), "alpaca.rest");
}

/// Nights, weekends and holidays are closed-market time, not data failures.
#[tokio::test]
async fn closed_market_time_is_never_a_gap() {
    // Monday 09:35: the weekend and Friday night lie inside the window.
    let clock = Arc::new(ManualClock(AtomicU64::new(MONDAY + 5 * MINUTE)));
    let starts = [
        CLOSE - MINUTE,
        MONDAY,
        MONDAY + MINUTE,
        MONDAY + 2 * MINUTE,
        MONDAY + 3 * MINUTE,
        MONDAY + 4 * MINUTE,
    ];
    let source = Arc::new(Sparse::new(
        clock.clone(),
        &starts,
        &[],
        PriceAdjustment::Raw,
    ));
    let batch = market(&source, &clock)
        .history(
            aapl(),
            HistoryQuery {
                from_ms: None,
                to_ms: None,
                limit: Some(7),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        batch
            .candles
            .iter()
            .map(|bar| bar.start_ms)
            .collect::<Vec<_>>(),
        starts.to_vec()
    );
    assert!(batch.complete, "{:?}", batch.gaps);
    // The lookback spans Friday's last minute and the forming Monday minute.
    assert_eq!(
        source.requests.lock().unwrap()[0],
        (CLOSE - MINUTE, MONDAY + 6 * MINUTE)
    );
}

/// Repair is bounded: a source that cannot serve an outage stops the
/// rounds and the outage stays a gap.
#[tokio::test]
async fn unrepairable_outage_stays_a_reported_gap() {
    let clock = Arc::new(ManualClock(AtomicU64::new(OPEN + 30 * MINUTE)));
    let starts = [OPEN, OPEN + 20 * MINUTE];
    let source = Arc::new(Sparse::new(
        clock.clone(),
        &starts,
        &[],
        PriceAdjustment::Raw,
    ));
    let batch = market(&source, &clock)
        .history(
            aapl(),
            HistoryQuery {
                from_ms: Some(OPEN),
                to_ms: Some(OPEN + 21 * MINUTE),
                limit: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        source.requests.lock().unwrap().len(),
        1,
        "a complete fetch ends the repair"
    );
    assert_eq!(batch.gaps.len(), 1);
    assert_eq!(
        (batch.gaps[0].from_ms, batch.gaps[0].to_ms),
        (OPEN + MINUTE, OPEN + 20 * MINUTE)
    );
}

/// A fetch cut short by a page cap continues from the newest bar it
/// reached, so an outage the source can serve is repaired.
#[tokio::test]
async fn truncated_fetches_continue_until_repaired() {
    let clock = Arc::new(ManualClock(AtomicU64::new(OPEN + 10 * MINUTE)));
    let starts: Vec<u64> = (0..10).map(|index| OPEN + index * MINUTE).collect();
    let mut sparse = Sparse::new(clock.clone(), &starts, &[], PriceAdjustment::Raw);
    sparse.page = Some(4);
    let source = Arc::new(sparse);
    let batch = market(&source, &clock)
        .history(
            aapl(),
            HistoryQuery {
                from_ms: Some(OPEN),
                to_ms: Some(OPEN + 10 * MINUTE),
                limit: None,
            },
        )
        .await
        .unwrap();
    assert!(batch.complete, "{:?}", batch.gaps);
    assert_eq!(batch.candles.len(), 10);
    assert_eq!(
        *source.requests.lock().unwrap(),
        [
            (OPEN, OPEN + 10 * MINUTE),
            (OPEN + 4 * MINUTE, OPEN + 10 * MINUTE),
            (OPEN + 8 * MINUTE, OPEN + 10 * MINUTE)
        ]
    );
}

/// Unchanged factors keep the basis epoch across epochs and advance the
/// refresh deadline; a corporate action or unreadable evidence moves it.
#[tokio::test]
async fn adjusted_batches_keep_their_epoch_until_factors_change() {
    let start = OPEN + 10 * MINUTE;
    let clock = Arc::new(ManualClock(AtomicU64::new(start)));
    let starts: Vec<u64> = (0..10).map(|index| OPEN + index * MINUTE).collect();
    let source = Arc::new(Sparse::new(
        clock.clone(),
        &starts,
        &[],
        PriceAdjustment::Split,
    ));
    let yesterday = XNYS.session("2026-11-19".parse().unwrap()).unwrap().open_ms;
    *source.factors.lock().unwrap() = Factors::from([(yesterday, Decimal::ONE)]);
    let market = market(&source, &clock);
    let query = || HistoryQuery {
        from_ms: Some(OPEN),
        to_ms: Some(OPEN + 10 * MINUTE),
        limit: None,
    };
    let first = market.history(aapl(), query()).await.unwrap();
    tokio::task::yield_now().await;
    assert_eq!(first.price_adjustment, PriceAdjustment::Split);
    let epoch = first.price_adjustment_epoch_ms.unwrap();
    assert_eq!(epoch, start / REFRESH_MS * REFRESH_MS);
    assert_eq!(
        first.price_adjustment_refresh_after_ms,
        Some(epoch + REFRESH_MS)
    );
    clock.0.fetch_add(REFRESH_MS, Ordering::SeqCst);
    let kept = market.history(aapl(), query()).await.unwrap();
    assert_eq!(source.basis_reads.load(Ordering::SeqCst), 2);
    assert_eq!(kept.price_adjustment_epoch_ms, Some(epoch));
    assert_eq!(
        kept.price_adjustment_refresh_after_ms,
        Some(epoch + 2 * REFRESH_MS)
    );
    *source.factors.lock().unwrap() = Factors::from([(yesterday, Decimal::new(25, 2))]);
    clock.0.fetch_add(REFRESH_MS, Ordering::SeqCst);
    let rebased = market.history(aapl(), query()).await.unwrap();
    let now = clock.now_ms();
    assert_eq!(
        rebased.price_adjustment_epoch_ms,
        Some(now / REFRESH_MS * REFRESH_MS)
    );
    source.basis_down.store(true, Ordering::SeqCst);
    clock.0.fetch_add(REFRESH_MS, Ordering::SeqCst);
    let unread = market.history(aapl(), query()).await.unwrap();
    assert_eq!(
        unread.price_adjustment_epoch_ms,
        Some(clock.now_ms() / REFRESH_MS * REFRESH_MS)
    );
}

/// A reconnect over the weekend repairs only the closed session bars and
/// treats the closed market as no failure.
#[tokio::test]
async fn live_recovery_follows_the_session_calendar() {
    let clock = Arc::new(ManualClock(AtomicU64::new(MONDAY + 30 * 1_000)));
    let starts = [CLOSE - 2 * MINUTE, CLOSE - MINUTE, MONDAY];
    let source = Arc::new(Sparse::new(
        clock.clone(),
        &starts,
        &[],
        PriceAdjustment::Raw,
    ));
    let mut stream = market(&source, &clock).subscribe(aapl()).unwrap();
    let repaired = tokio::time::timeout(Duration::from_secs(2), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    // The bar before Monday's forming minute is Friday's last minute, so the
    // repair reads one bar instead of a weekend of UTC minutes.
    assert_eq!(repaired.start_ms, CLOSE - MINUTE);
    assert_eq!(*source.requests.lock().unwrap(), [(CLOSE - MINUTE, CLOSE)]);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), stream.next())
            .await
            .is_err()
    );
    assert_eq!(source.connections.load(Ordering::SeqCst), 1);
}
