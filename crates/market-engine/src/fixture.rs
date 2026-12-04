// SPDX-License-Identifier: AGPL-3.0-only
//! Synthetic clock and feed for local browser testing.

use futures_util::future::BoxFuture;
use joseph_contracts::{Candle, FeedState, Instrument, MarketType, Source, Timeframe, Venue};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError, Series,
};
use rust_decimal::Decimal;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

const FIXTURE_START: u64 = 1_795_277_410_000;
const CLOCK_FACTOR: u64 = 60;

/// Produces deterministic synthetic history plus accelerated native-style updates.
/// The first connection to each market closes once so the spike exercises repair.
pub struct FixtureFeed {
    /// Instant corresponding to the first fixture timestamp.
    start: Instant,
    /// Time advanced artificially when the first connection drops.
    skipped_ms: Arc<AtomicU64>,
    /// Whether the spot fixture has opened its first connection.
    spot_interrupted: AtomicBool,
    /// Whether the perpetual fixture has opened its first connection.
    perp_interrupted: AtomicBool,
}

impl FixtureFeed {
    /// Starts the simulated clock at the fixed fixture epoch.
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
            skipped_ms: Arc::new(AtomicU64::new(0)),
            spot_interrupted: AtomicBool::new(false),
            perp_interrupted: AtomicBool::new(false),
        }
    }
}

impl Default for FixtureFeed {
    /// Creates a fixture feed at the fixed epoch.
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FixtureFeed {
    /// Returns UTC fixture time in milliseconds, advanced at 60× wall time.
    fn now_ms(&self) -> u64 {
        fixture_time(self.start, &self.skipped_ms)
    }
}

impl MarketDataPort for FixtureFeed {
    /// Serves synthetic Binance spot and perpetual series at every interval.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        if instrument.venue() != Venue::Binance
            || !matches!(
                instrument.market_type(),
                MarketType::Spot | MarketType::Perp
            )
        {
            return Err(MarketError::InvalidRequest(
                "the fixture serves Binance spot and perpetual series",
            ));
        }
        Ok(Capabilities {
            timeframes: &Timeframe::ALL,
            history_page: 5_000,
            live: LiveMode::NativeWebSocket,
        })
    }

    /// Reports synthetic feed provenance for history requests.
    fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
        (FeedState::Demo, Source::MOCK_REST)
    }

    /// Builds the synthetic candles requested in the bounded `window`.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let timeframe = window.series.timeframe;
            let now = self.now_ms();
            std::iter::successors(Some(window.from_ms), |start| timeframe.end_of(*start))
                .take_while(|start| *start < window.to_ms && *start <= now)
                .take(window.limit as usize)
                .map(|start| fixture_bar(&window.series, start, now, Source::MOCK_REST))
                .collect()
        })
    }

    /// Opens a synthetic progression of the requested `series`.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let first = if series.instrument.market_type() == MarketType::Perp {
                &self.perp_interrupted
            } else {
                &self.spot_interrupted
            };
            let interrupt = !first.swap(true, Ordering::Relaxed);
            let start = self.start;
            let skipped_ms = self.skipped_ms.clone();
            let stream: CandleStream = Box::pin(async_stream::stream! {
                let timeframe = series.timeframe;
                let mut prior = None;
                let mut ticks = 0;
                loop {
                    let now = fixture_time(start, &skipped_ms);
                    let Some(cursor) = timeframe.floor(now) else {
                        yield Err(MarketError::Unavailable);
                        break;
                    };
                    if let Some(previous) = prior.filter(|&previous| previous < cursor) {
                        yield fixture_bar(&series, previous, now, Source::MOCK_WS);
                    }
                    yield fixture_bar(&series, cursor, now, Source::MOCK_WS);
                    prior = Some(cursor);
                    ticks += 1;
                    if interrupt && ticks == 3 {
                        if let Some(jump) = timeframe.shift(cursor, 2) {
                            skipped_ms.fetch_add(jump.saturating_sub(cursor), Ordering::Relaxed);
                        }
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(350)).await;
                }
            });
            Ok(stream)
        })
    }
}

/// Returns the fixture's UTC milliseconds using wall elapsed time since
/// `start` and the simulation's additional `skipped_ms` offset.
fn fixture_time(start: Instant, skipped_ms: &AtomicU64) -> u64 {
    FIXTURE_START
        + CLOCK_FACTOR * start.elapsed().as_millis() as u64
        + skipped_ms.load(Ordering::Relaxed)
}

/// Builds one synthetic `series` bar from UTC timestamps with the requested provenance.
fn fixture_bar(
    series: &Series,
    start: u64,
    now: u64,
    source: Source,
) -> Result<Candle, MarketError> {
    let end = series
        .timeframe
        .end_of(start)
        .ok_or(MarketError::Unavailable)?;
    let span = end - start;
    let position = (start / span % 100) as i64;
    let offset = i64::from(series.instrument.market_type() == MarketType::Perp) * 45;
    let open = Decimal::from(60_000 + offset + position * 12 + (position * 7 % 29) * 15);
    let variation = Decimal::from((position * 13 % 29 - 14) * 8);
    let progress = Decimal::from(now.saturating_sub(start).min(span)) / Decimal::from(span);
    let close = (open + variation * progress).round_dp(2).normalize();
    Ok(Candle {
        instrument_id: series.instrument.clone(),
        timeframe: series.timeframe,
        start_ms: start,
        end_ms: end,
        open,
        high: open.max(close) + Decimal::from(45),
        low: open.min(close) - Decimal::from(38),
        close,
        base_volume: (progress * Decimal::from(30 + position))
            .round_dp(3)
            .normalize(),
        quote_turnover: None,
        trade_count: None,
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final: end <= now,
        revision: 0,
        source,
        feed_state: FeedState::Demo,
        received_at_ms: now,
        event_ts_ms: (source == Source::MOCK_WS).then_some(now),
    })
}
