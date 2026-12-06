// SPDX-License-Identifier: MIT
//! Read-through cache over exchange-session venues: a store-backed service
//! must report the same history as the venue alone. Sparse sources publish
//! no bar for a quiet minute, adjusted sources report their price basis, and
//! the bar in progress of a session whose bars are offset from the UTC hour
//! must still reach the client. Fugle is served by a local mock speaking its
//! documented JSON; no request leaves the machine.

mod support;

use axum::{
    Json, Router,
    extract::Query,
    http::{HeaderMap, Uri},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{
    Candle, FeedState, Instrument, MarketType, PriceAdjustment, Source, Timeframe, Venue,
};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryQuery, HistoryWindow, LiveMode, Market,
    MarketDataPort, MarketError, Series, price_basis::BasisTracker,
};
use joseph_market_engine::cache::{CachedMarketData, TrackedBasis};
use joseph_market_feeds::{
    credentials::Secret,
    fugle::{Fugle, FugleEndpoints},
};
use joseph_market_store::SqlStore;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use support::TestClock;

/// 2026-12-04 09:00 Taipei (a Friday session open) in UTC milliseconds.
const TPE_OPEN: u64 = 1_796_346_000_000;
/// One minute in milliseconds.
const MINUTE: u64 = 60_000;
/// 2026-12-06 12:00 Taipei, a Sunday: every bar above is closed.
const SUNDAY: u64 = 1_796_529_600_000;

/// Answers Fugle's historical candle requests for 2330 on 2026-12-04: four
/// minutes with the 09:02 minute quiet (no trades, so no row), and the same
/// raw and adjusted daily bar (a factor of one). Records every request's
/// timeframe parameter.
async fn mock_fugle() -> (String, Arc<Mutex<Vec<String>>>) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let app = Router::new().fallback(move |uri: Uri, headers: HeaderMap| {
        let log = log.clone();
        async move {
            let params: HashMap<String, String> = Query::try_from_uri(&uri)
                .map(|query: Query<HashMap<String, String>>| query.0)
                .unwrap_or_default();
            assert_eq!(
                headers.get("x-api-key").and_then(|v| v.to_str().ok()),
                Some("test-key")
            );
            assert_eq!(uri.path(), "/marketdata/v1.0/stock/historical/candles/2330");
            let timeframe = params.get("timeframe").cloned().unwrap_or_default();
            log.lock().unwrap().push(timeframe.clone());
            let adjusted = params.get("adjusted").map(String::as_str) == Some("true");
            let data: Vec<Value> = if timeframe == "1" {
                ["09:00", "09:01", "09:03", "09:04"]
                    .iter()
                    .map(|time| {
                        json!({"date": format!("2026-12-04T{time}:00.000+08:00"),
                            "open": 1000, "high": 1005, "low": 995, "close": 1000, "volume": 2})
                    })
                    .collect()
            } else {
                vec![json!({"date": "2026-12-04", "open": 1000, "high": 1005,
                    "low": 995, "close": 1000, "volume": 8000})]
            };
            let mut body = json!({"symbol": "2330", "exchange": "TWSE", "data": data});
            if adjusted {
                body["adjusted"] = json!(true);
            }
            Json(body)
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (origin, seen)
}

/// Builds a market over `provider` read through a fresh in-memory store,
/// with one basis tracker shared by the market and the cache, at `clock`.
async fn cached_market(provider: Arc<dyn MarketDataPort>, clock: Arc<TestClock>) -> Market {
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let bases = Arc::new(BasisTracker::new());
    let cached: Arc<dyn MarketDataPort> = Arc::new(CachedMarketData::new(
        provider.clone(),
        store,
        Arc::new(TrackedBasis::new(provider, bases.clone())),
        clock.clone(),
    ));
    Market::new(cached, clock).with_bases(bases)
}

/// A quiet minute inside Fugle's delivered span is no gap, the batch keeps
/// Fugle's adjusted basis and its epoch, and a repeated read is served from
/// the store without asking Fugle for the minutes again.
#[tokio::test]
async fn sparse_adjusted_history_reads_through_the_store_like_the_venue() {
    let (origin, seen) = mock_fugle().await;
    let clock = TestClock::at(SUNDAY);
    let fugle = Fugle::new(
        FugleEndpoints { rest: origin },
        Some(Secret::Value("test-key".into())),
        true,
        clock.clone(),
    )
    .unwrap();
    let market = cached_market(Arc::new(fugle), clock).await;
    let series = Series {
        instrument: "twse:stock:2330".parse().unwrap(),
        timeframe: Timeframe::Minute,
    };
    let query = || HistoryQuery {
        from_ms: Some(TPE_OPEN),
        to_ms: Some(TPE_OPEN + 5 * MINUTE),
        limit: None,
    };
    let first = market.history(series.clone(), query()).await.unwrap();
    let starts: Vec<u64> = first.candles.iter().map(|bar| bar.start_ms).collect();
    assert_eq!(
        starts,
        [0, 1, 3, 4].map(|minute| TPE_OPEN + minute * MINUTE)
    );
    assert!(
        first.complete,
        "a quiet minute is not a gap: {:?}",
        first.gaps
    );
    assert_eq!(first.price_adjustment, PriceAdjustment::All);
    assert!(first.price_adjustment_epoch_ms.is_some());
    let minutes =
        |seen: &Mutex<Vec<String>>| seen.lock().unwrap().iter().filter(|tf| *tf == "1").count();
    assert_eq!(minutes(&seen), 1);
    let second = market.history(series, query()).await.unwrap();
    assert_eq!(second.candles, first.candles);
    assert!(second.complete);
    assert_eq!(second.price_adjustment, PriceAdjustment::All);
    assert_eq!(minutes(&seen), 1, "the store proves the quiet minute");
}

/// 2026-12-04 10:00 New York (15:00 UTC), during the session.
const NY_MORNING: u64 = 1_796_396_400_000;
/// 2026-12-03 09:30 New York (14:30 UTC), the previous session's open.
const NY_PREVIOUS_OPEN: u64 = 1_796_308_200_000;
/// One hour in milliseconds.
const HOUR: u64 = 3_600_000;

/// Nasdaq provider of one-hour session bars: the previous session's seven
/// final bars and the bar in progress since 09:30 today.
struct SessionBars {
    /// Bars served, filtered to each requested window.
    bars: Vec<Candle>,
    /// Requested windows.
    requests: Mutex<Vec<(u64, u64)>>,
}

impl SessionBars {
    /// Builds the bars of the scenario.
    fn new() -> Self {
        let mut bars: Vec<Candle> = (0..7)
            .map(|hour| {
                let start = NY_PREVIOUS_OPEN + hour * HOUR;
                session_bar(
                    start,
                    (start + HOUR).min(NY_PREVIOUS_OPEN + 6 * HOUR + HOUR / 2),
                    true,
                )
            })
            .collect();
        let today_open = NY_PREVIOUS_OPEN + 24 * HOUR;
        bars.push(session_bar(today_open, today_open + HOUR, false));
        Self {
            bars,
            requests: Mutex::default(),
        }
    }
}

/// Returns a Nasdaq AAPL one-hour bar from `start_ms` to `end_ms`.
fn session_bar(start_ms: u64, end_ms: u64, is_final: bool) -> Candle {
    let aligned = start_ms - start_ms % HOUR;
    let mut candle = support::bar(
        "binance:spot:BTCUSDT",
        Timeframe::Hour,
        aligned,
        "200",
        is_final,
    );
    candle.start_ms = start_ms;
    candle.received_at_ms = start_ms + 1;
    candle.instrument_id = "nasdaq:stock:AAPL".parse().unwrap();
    candle.end_ms = end_ms;
    candle
}

impl MarketDataPort for SessionBars {
    /// Serves Nasdaq stocks at one hour.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        if instrument.venue() != Venue::Nasdaq || instrument.market_type() != MarketType::Stock {
            return Err(MarketError::InvalidRequest("unrouted venue"));
        }
        Ok(Capabilities {
            timeframes: &[Timeframe::Hour],
            history_page: 5_000,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports live REST provenance.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Live, Source::BINANCE_REST)
    }

    /// Returns the bars starting inside the window.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        self.requests
            .lock()
            .unwrap()
            .push((window.from_ms, window.to_ms));
        let rows = self
            .bars
            .iter()
            .filter(|bar| bar.start_ms >= window.from_ms && bar.start_ms < window.to_ms)
            .cloned()
            .collect();
        Box::pin(async move { Ok(rows) })
    }

    /// Never connects; the test reads history only.
    fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async { Err(MarketError::Unavailable) })
    }
}

/// The bar in progress of a session whose hours start at :30 UTC reaches
/// the client, and the previous session is cached.
#[tokio::test]
async fn session_bar_in_progress_is_served_through_the_store() {
    let provider = Arc::new(SessionBars::new());
    let clock = TestClock::at(NY_MORNING);
    let market = cached_market(provider.clone(), clock.clone()).await;
    let series = Series {
        instrument: "nasdaq:stock:AAPL".parse().unwrap(),
        timeframe: Timeframe::Hour,
    };
    let end = NY_MORNING + 12 * HOUR;
    let query = || HistoryQuery {
        from_ms: Some(NY_PREVIOUS_OPEN - 10 * HOUR),
        to_ms: Some(end),
        limit: None,
    };
    let batch = market.history(series.clone(), query()).await.unwrap();
    assert_eq!(batch.candles.len(), 8, "{:?}", batch.candles);
    let last = batch.candles.last().unwrap();
    assert_eq!(last.start_ms, NY_PREVIOUS_OPEN + 24 * HOUR);
    assert!(!last.is_final);
    assert!(batch.complete, "{:?}", batch.gaps);
    provider.requests.lock().unwrap().clear();
    let again = market.history(series.clone(), query()).await.unwrap();
    assert_eq!(again.candles, batch.candles);
    assert!(
        provider.requests.lock().unwrap().is_empty(),
        "memory and the fresh live edge serve a repeated read"
    );
    // Once the edge is stale, only the part after the last closed bar
    // reaches the venue.
    clock
        .0
        .fetch_add(11_000, std::sync::atomic::Ordering::SeqCst);
    let later = market.history(series, query()).await.unwrap();
    assert_eq!(later.candles, batch.candles);
    let close = NY_PREVIOUS_OPEN + 6 * HOUR + HOUR / 2;
    assert_eq!(
        *provider.requests.lock().unwrap(),
        [(close, end)],
        "only the part after the last closed bar reaches the venue"
    );
    assert!(clock.now_ms() > close);
}
