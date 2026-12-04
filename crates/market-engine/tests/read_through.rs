// SPDX-License-Identifier: AGPL-3.0-only
//! Read-through candle cache: history is served from the market store first,
//! only uncovered spans and the open bar reach the venue, live final bars
//! are persisted and a new price-basis epoch never mixes with cached bars.

mod support;

use joseph_contracts::{PriceAdjustment, Timeframe};
use joseph_market_core::{HistoryQuery, Market, MarketDataPort, Series};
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

/// Builds a market over a cached provider holding six closed bars and an
/// open bar, with the store and `basis`.
async fn setup(basis: Arc<dyn BasisPolicy>) -> (Market, Arc<ScriptedProvider>, Arc<SqlStore>) {
    let provider = Arc::new(ScriptedProvider::default());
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
    *provider.bars.lock().unwrap() = bars;
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let clock = TestClock::at(CURRENT + 1_000);
    let cached: Arc<dyn MarketDataPort> = Arc::new(CachedMarketData::new(
        provider.clone(),
        store.clone(),
        basis,
        clock.clone(),
    ));
    (Market::new(cached, clock), provider, store)
}

/// Returns the five-minute series of the tests.
fn series() -> Series {
    Series {
        instrument: BTC.parse().unwrap(),
        timeframe: Timeframe::FiveMinutes,
    }
}

/// Requests the newest `limit` bars of the test series.
fn newest(limit: u64) -> HistoryQuery {
    HistoryQuery {
        limit: Some(limit),
        ..HistoryQuery::default()
    }
}

/// Serves a repeated window from the store, fetching only the open bar.
#[tokio::test]
async fn serves_closed_history_from_the_store() {
    let (market, provider, _) = setup(Arc::new(RawBasis)).await;
    let first = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(first.candles.len(), 7);
    assert!(first.complete);
    assert_eq!(
        *provider.requests.lock().unwrap(),
        [(CURRENT - 6 * STEP, CURRENT), (CURRENT, CURRENT + STEP)]
    );
    provider.bars.lock().unwrap()[0].close = "99".parse().unwrap();
    provider.requests.lock().unwrap().clear();
    let second = market.history(series(), newest(7)).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(
        *provider.requests.lock().unwrap(),
        [(CURRENT, CURRENT + STEP)]
    );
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
    assert_eq!(
        *provider.requests.lock().unwrap(),
        [(missing, missing + STEP), (CURRENT, CURRENT + STEP)]
    );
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
    assert_eq!(
        store
            .range(&key(1_000), 0, i64::MAX as u64)
            .await
            .unwrap()
            .len(),
        6
    );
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
    assert!(
        store
            .range(&key(1_000), 0, i64::MAX as u64)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        store
            .range(&key(2_000), 0, i64::MAX as u64)
            .await
            .unwrap()
            .len(),
        6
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
