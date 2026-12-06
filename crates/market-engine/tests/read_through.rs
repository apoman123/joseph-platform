// SPDX-License-Identifier: MIT
//! Read-through candle cache: history is served from memory and the market
//! store first, only uncovered spans and a stale open bar reach the venue,
//! concurrent fetches share one request, the live stream keeps the open bar
//! current, live final bars are persisted and a new price-basis epoch never
//! mixes with cached bars.

mod support;

use futures_util::future::BoxFuture;
use joseph_contracts::{Candle, FeedState, Instrument, PriceAdjustment, Source, Timeframe};
use joseph_market_core::{
    CandleStream, Capabilities, HistoryQuery, HistoryWindow, Market, MarketDataPort, MarketError,
    Series,
};
use joseph_market_engine::cache::{BasisPolicy, CachedMarketData, RawBasis};
use joseph_market_store::{Basis, CandleRepository, SeriesKey, SqlStore};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use support::{ScriptedProvider, TestClock, bar};

/// Start of the current five-minute bar at the test clock.
const CURRENT: u64 = 1_795_277_400_000;
/// Five minutes in milliseconds.
const STEP: u64 = 300_000;
/// Instrument of the tests.
const BTC: &str = "binance:perp:BTCUSDT";

/// Split-adjusted basis whose epoch the test can advance.
struct SteppedBasis(AtomicU64);

impl BasisPolicy for SteppedBasis {
    /// Returns SPLIT at the stored epoch.
    fn basis(&self, _series: &Series) -> Basis {
        Basis {
            adjustment: PriceAdjustment::Split,
            epoch_ms: Some(self.0.load(Ordering::SeqCst)),
        }
    }
}

/// Returns six closed five-minute bars before the current one and the
/// open current bar.
fn scripted_bars() -> Vec<Candle> {
    let mut bars: Vec<_> = (1..=6)
        .rev()
        .map(|back| {
            bar(
                BTC,
                Timeframe::FiveMinutes,
                CURRENT - back * STEP,
                "100",
                true,
            )
        })
        .collect();
    bars.push(bar(BTC, Timeframe::FiveMinutes, CURRENT, "101", false));
    bars
}

/// Builds a market over a cached provider holding six closed bars and an
/// open bar, with the store, `basis` and the test clock.
async fn setup_with_clock(
    basis: Arc<dyn BasisPolicy>,
) -> (Market, Arc<ScriptedProvider>, Arc<SqlStore>, Arc<TestClock>) {
    let provider = Arc::new(ScriptedProvider::default());
    *provider.bars.lock().unwrap() = scripted_bars();
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let clock = TestClock::at(CURRENT + 1_000);
    let cached: Arc<dyn MarketDataPort> = Arc::new(CachedMarketData::new(
        provider.clone(),
        store.clone(),
        basis,
        clock.clone(),
    ));
    (Market::new(cached, clock.clone()), provider, store, clock)
}

/// Builds a market over a cached provider holding six closed bars and an
/// open bar, with the store and `basis`.
async fn setup(basis: Arc<dyn BasisPolicy>) -> (Market, Arc<ScriptedProvider>, Arc<SqlStore>) {
    let (market, provider, store, _) = setup_with_clock(basis).await;
    (market, provider, store)
}

/// Returns the five-minute series of the tests.
fn series() -> Series {
    Series {
        instrument: BTC.parse().unwrap(),
        timeframe: Timeframe::FiveMinutes,
    }
}

/// Returns the windows `provider` was asked for, in time order: the closed
/// part and the live edge of a read are fetched at once.
fn requests(provider: &ScriptedProvider) -> Vec<(u64, u64)> {
    let mut requests = provider.requests.lock().unwrap().clone();
    requests.sort_unstable();
    requests
}

/// Requests the newest `limit` bars of the test series.
fn newest(limit: u64) -> HistoryQuery {
    HistoryQuery {
        limit: Some(limit),
        ..HistoryQuery::default()
    }
}

/// Serves a repeated window from memory and a fresh live edge without
/// the venue or the store, and refetches the open bar once its edge is a
/// twelfth of a bar old (ten seconds at most).
#[tokio::test]
async fn serves_closed_history_from_memory_and_the_edge_cache() {
    let (market, provider, store, clock) = setup_with_clock(Arc::new(RawBasis)).await;
    let first = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(first.candles.len(), 7);
    assert!(first.complete);
    assert_eq!(
        requests(&provider),
        [(CURRENT - 6 * STEP, CURRENT), (CURRENT, CURRENT + STEP)]
    );
    provider.bars.lock().unwrap()[0].close = "99".parse().unwrap();
    provider.requests.lock().unwrap().clear();
    // The store loses its bars: only the memory can serve them now.
    store.prune(u64::MAX >> 1).await.unwrap();
    let second = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(second, first);
    assert!(provider.requests.lock().unwrap().is_empty());
    clock.0.store(CURRENT + 1_000 + 10_000, Ordering::SeqCst);
    let third = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(third.candles, first.candles);
    assert_eq!(requests(&provider), [(CURRENT, CURRENT + STEP)]);
}

/// Reads the closed bars from the store once the memory is off, fetching
/// only the open bar.
#[tokio::test]
async fn serves_closed_history_from_the_store() {
    let provider = Arc::new(ScriptedProvider::default());
    *provider.bars.lock().unwrap() = scripted_bars();
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let clock = TestClock::at(CURRENT + 1_000);
    let cached: Arc<dyn MarketDataPort> = Arc::new(
        CachedMarketData::new(
            provider.clone(),
            store.clone(),
            Arc::new(RawBasis),
            clock.clone(),
        )
        .with_memory_bars(0),
    );
    let market = Market::new(cached, clock.clone());
    let first = market.history(series(), newest(7)).await.unwrap();
    provider.bars.lock().unwrap()[0].close = "99".parse().unwrap();
    provider.requests.lock().unwrap().clear();
    clock.0.store(CURRENT + 20_000, Ordering::SeqCst);
    let second = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(second.candles, first.candles);
    assert_eq!(requests(&provider), [(CURRENT, CURRENT + STEP)]);
}

/// Venue whose history answers after a delay, so concurrent reads overlap.
struct Slow(Arc<ScriptedProvider>);

impl MarketDataPort for Slow {
    /// Returns the scripted capabilities of `instrument`.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.0.capabilities(instrument)
    }

    /// Returns the scripted provenance of `series`.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.0.history_provenance(series)
    }

    /// Returns the scripted bars of `window` after 100 ms.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let rows = self.0.history(window);
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            rows.await
        })
    }

    /// Opens the scripted stream of `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        self.0.connect(series)
    }
}

/// Shares one venue request between concurrent reads of the same window.
#[tokio::test]
async fn coalesces_concurrent_venue_fetches() {
    let provider = Arc::new(ScriptedProvider::default());
    *provider.bars.lock().unwrap() = scripted_bars();
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let clock = TestClock::at(CURRENT + 1_000);
    let cached: Arc<dyn MarketDataPort> = Arc::new(CachedMarketData::new(
        Arc::new(Slow(provider.clone())),
        store,
        Arc::new(RawBasis),
        clock.clone(),
    ));
    let market = Market::new(cached, clock);
    let reads: Vec<_> = (0..8)
        .map(|_| {
            let market = market.clone();
            tokio::spawn(async move { market.history(series(), newest(7)).await.unwrap() })
        })
        .collect();
    for read in reads {
        assert_eq!(read.await.unwrap().candles.len(), 7);
    }
    assert_eq!(
        requests(&provider),
        [(CURRENT - 6 * STEP, CURRENT), (CURRENT, CURRENT + STEP)]
    );
}

/// Serves the open bar from the live stream instead of the venue.
#[tokio::test]
async fn serves_the_open_bar_from_the_live_stream() {
    let (market, provider, _, clock) = setup_with_clock(Arc::new(RawBasis)).await;
    let live = provider.stream("binance:perp:BTCUSDT@5m");
    let mut updates = market.subscribe(series()).unwrap();
    use futures_util::StreamExt;
    clock.0.store(CURRENT + 60_000, Ordering::SeqCst);
    let mut open = bar(BTC, Timeframe::FiveMinutes, CURRENT, "103", false);
    open.received_at_ms = CURRENT + 60_000;
    open.base_volume = "5".parse().unwrap();
    live.send(Ok(open)).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let update = updates.next().await.unwrap().unwrap();
            if update.close == "103".parse().unwrap() {
                break;
            }
        }
    })
    .await
    .unwrap();
    let first = market.history(series(), newest(7)).await.unwrap();
    provider.requests.lock().unwrap().clear();
    let second = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(second.candles, first.candles);
    assert_eq!(second.candles.last().unwrap().close, "103".parse().unwrap());
    assert!(provider.requests.lock().unwrap().is_empty());
}

/// Fetches only the uncovered gap and keeps refetching a missing bar.
#[tokio::test]
async fn fetches_only_uncovered_spans() {
    let (market, provider, _) = setup(Arc::new(RawBasis)).await;
    let missing = CURRENT - 3 * STEP;
    let removed = {
        let mut bars = provider.bars.lock().unwrap();
        let index = bars.iter().position(|bar| bar.start_ms == missing).unwrap();
        bars.remove(index)
    };
    let first = market.history(series(), newest(7)).await.unwrap();
    assert!(!first.complete);
    provider.bars.lock().unwrap().push(removed);
    provider.requests.lock().unwrap().clear();
    let second = market.history(series(), newest(7)).await.unwrap();
    assert!(second.complete);
    // The open bar's edge is still fresh; only the gap reaches the venue.
    assert_eq!(requests(&provider), [(missing, missing + STEP)]);
}

/// Returns how many bars of `key` the store holds once it holds `expected`,
/// or after five seconds: fetched bars are written behind the read.
async fn stored(store: &SqlStore, key: &SeriesKey, expected: usize) -> usize {
    let mut count = 0;
    for _ in 0..500 {
        count = store.range(key, 0, i64::MAX as u64).await.unwrap().len();
        if count == expected {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    count
}

/// Drops cached bars of an older basis epoch before serving the new one.
#[tokio::test]
async fn isolates_price_basis_epochs() {
    let basis = Arc::new(SteppedBasis(AtomicU64::new(1_000)));
    let (market, provider, store) = setup(basis.clone()).await;
    market.history(series(), newest(7)).await.unwrap();
    let key = |epoch_ms| SeriesKey {
        instrument: BTC.parse().unwrap(),
        timeframe: Timeframe::FiveMinutes,
        provider: "binance".into(),
        basis: Basis {
            adjustment: PriceAdjustment::Split,
            epoch_ms: Some(epoch_ms),
        },
    };
    assert_eq!(stored(&store, &key(1_000), 6).await, 6);
    for bar in provider.bars.lock().unwrap().iter_mut() {
        bar.close = "50".parse().unwrap();
    }
    basis.0.store(2_000, Ordering::SeqCst);
    let adjusted = market.history(series(), newest(7)).await.unwrap();
    assert!(
        adjusted
            .candles
            .iter()
            .all(|bar| bar.close == "50".parse().unwrap())
    );
    assert_eq!(stored(&store, &key(2_000), 6).await, 6);
    assert!(
        store
            .range(&key(1_000), 0, i64::MAX as u64)
            .await
            .unwrap()
            .is_empty()
    );
}

/// Persists final bars of the live stream without delaying the stream.
#[tokio::test]
async fn persists_final_live_bars() {
    let (market, provider, store) = setup(Arc::new(RawBasis)).await;
    let live = provider.stream("binance:perp:BTCUSDT@5m");
    let mut updates = market.subscribe(series()).unwrap();
    let closed = bar(BTC, Timeframe::FiveMinutes, CURRENT, "102", true);
    live.send(Ok(closed.clone())).await.unwrap();
    use futures_util::StreamExt;
    let delivered = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let update = updates.next().await.unwrap().unwrap();
            if update.start_ms == CURRENT {
                break update;
            }
        }
    })
    .await
    .unwrap();
    assert!(delivered.is_final);
    let key = SeriesKey {
        instrument: BTC.parse().unwrap(),
        timeframe: Timeframe::FiveMinutes,
        provider: "binance".into(),
        basis: Basis::default(),
    };
    let stored = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(bar) = store.latest(&key).await.unwrap()
                && bar.start_ms == CURRENT
            {
                break bar;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(stored.close, closed.close);
    assert!(
        store
            .coverage(&key, CURRENT, CURRENT + STEP)
            .await
            .unwrap()
            .iter()
            .any(|span| span.from_ms == CURRENT && span.to_ms == CURRENT + STEP)
    );
}
