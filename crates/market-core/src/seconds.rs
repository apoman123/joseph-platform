// SPDX-License-Identifier: MIT
//! Seconds bars built from public trades, layered over a venue adapter.
//!
//! No crypto venue publishes sub-minute klines, so the Python service builds
//! `1s`, `5s`, `15s` and `30s` bars from public trades
//! (`BaseVenueAdapter._fetch_trade_candles` and `_stream_trade_candles`).
//! [`SecondsBars`] does the same for any venue that implements
//! [`TradePort`]:
//!
//! * capabilities gain [`Timeframe::SECONDS`];
//! * history is folded from the REST trade history where the venue has one:
//!   only the fully covered part, at most [`MAX_TRADE_BARS`] bars, the bar
//!   straddling the live edge non-final, labelled `{venue}.trades.rest`.
//!   Without a trade history, seconds exist only from a live trade-stream
//!   session: history serves the bars its sessions built and the rest is
//!   reported as gaps;
//! * the live stream folds the venue's trade stream (`{venue}.trades`). The
//!   first connection is primed from the previous bar over REST when the
//!   venue has a trade history, reconnects are backfilled from the last
//!   trade seen, a venue that replays recent trades on subscribe proves
//!   continuity with an overlap, and anything else starts a new coverage
//!   segment, so nothing is filled across an outage. A frame finalizes the
//!   bars that ended [`GRACE_MS`] before it.
//!
//! Every other timeframe and method is delegated unchanged.

use crate::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    Series, Span,
    trade_bars::{
        BarLabels, DEFAULT_DEDUPE_CAPACITY, DEFAULT_RETENTION_BARS, Grid, TradeBarBuilder,
        bars_from_coverage,
    },
    trades::{RecentIds, Trade, TradeCoverage},
};
use futures_util::{Stream, StreamExt, future::BoxFuture};
use joseph_contracts::{
    BuyVolumeMethod, Candle, FeedState, Instrument, PriceAdjustment, Source, Timeframe, Transport,
    Venue,
};
use std::{
    collections::{BTreeMap, HashMap},
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Milliseconds the REST trade history may trail real time (never covered).
pub const TRADE_PUBLISH_LAG_MS: u64 = 1_000;
/// Milliseconds of trades fetched before a seconds range to seed its close.
const SEED_MS: u64 = 10_000;
/// Newest seconds bars built per history call, and kept per live series.
pub const MAX_TRADE_BARS: u64 = 10_000;
/// Milliseconds a frame must trail a quiet bar's end before it finalizes it.
pub const GRACE_MS: u64 = 1_500;
/// Wait for the first frame of a connection (subscription live) before backfill.
const FIRST_FRAME_WAIT: Duration = Duration::from_secs(2);
/// Milliseconds a backfill asks past local now, for a clock behind the venue.
const BACKFILL_SKEW_MS: u64 = 5_000;
/// Consecutive failed connections before the stream reports the venue down.
const MAX_FAILURES: u32 = 5;
/// A connection up this long was healthy even without trades (a quiet market).
const HEALTHY_CONNECTION_MS: u64 = 30_000;
/// Trade IDs remembered across reconnects for de-duplication.
const STREAM_DEDUPE: usize = 50_000;

/// One frame of a venue's public trade stream.
#[derive(Debug)]
pub enum TradeFrame {
    /// The frame's trades, possibly none (an acknowledgement or heartbeat
    /// reply, which still proves delivery of every earlier trade).
    Trades(Vec<Trade>),
    /// A trade frame that does not parse: its trades are lost.
    Malformed,
}

/// The frames of one venue trade connection, ending when it closes.
pub type TradeFrames = Pin<Box<dyn Stream<Item = Result<TradeFrame, MarketError>> + Send>>;

/// What a venue offers for building seconds bars of one instrument.
#[derive(Clone, Copy, Debug)]
pub struct TradeSupport {
    /// Venue naming the `{venue}.trades` labels.
    pub venue: Venue,
    /// Whether the venue serves a time-range REST trade history.
    pub history: bool,
    /// REST requests per trade-history call.
    pub max_pages: u32,
    /// Whether the venue replays its latest trades on subscribe, contiguous
    /// with the live feed, so an overlap proves no trade was missed.
    pub replays_recent: bool,
    /// Origin of the aggressor side (None for the venue's taker flag).
    pub buy_volume_method: Option<BuyVolumeMethod>,
}

/// Public trades of a venue: history and a live stream.
pub trait TradePort: Send + Sync {
    /// Returns how seconds bars of `instrument` are built, or None when the
    /// venue has no public trade stream for it.
    fn trade_support(&self, instrument: &Instrument) -> Option<TradeSupport>;

    /// Collects the newest complete trades of `[start_ms, end_ms)` of
    /// `instrument` within `max_pages` requests: a complete suffix of the
    /// range. Venues without a trade history keep this default, which
    /// proves nothing.
    fn trade_history(
        &self,
        _instrument: &Instrument,
        _start_ms: u64,
        end_ms: u64,
        _max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        Box::pin(async move { Ok(TradeCoverage::empty(end_ms)) })
    }

    /// Opens one connection to the public trade stream of `instrument`.
    fn connect_trades(
        &self,
        instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>>;
}

/// Returns the paging start that still yields the newest `limit` bars of
/// `[start_ms, end_ms)` on `grid`, as Python's `newest_window_start`.
fn newest_window_start(grid: Grid, start_ms: u64, end_ms: u64, limit: u64) -> Option<u64> {
    let first = grid.ceil(start_ms)?;
    if first >= end_ms {
        return Some(first);
    }
    let newest = grid.floor(end_ms - 1)?;
    let back = i64::try_from(limit.saturating_sub(1)).ok()?;
    Some(first.max(grid.shift(newest, -back).unwrap_or(first)))
}

/// Keeps the `rows` starting in `[start_ms, end_ms)`, one per start (the
/// last wins), ascending and at most the newest `limit`.
fn clip(
    rows: impl IntoIterator<Item = Candle>,
    start_ms: u64,
    end_ms: u64,
    limit: u64,
) -> Vec<Candle> {
    let by_start: BTreeMap<u64, Candle> = rows
        .into_iter()
        .filter(|bar| start_ms <= bar.start_ms && bar.start_ms < end_ms)
        .map(|bar| (bar.start_ms, bar))
        .collect();
    let mut out: Vec<Candle> = by_start.into_values().collect();
    let keep = usize::try_from(limit).unwrap_or(usize::MAX);
    if out.len() > keep {
        out.drain(..out.len() - keep);
    }
    out
}

/// Returns the consecutive-failure count after a connection ended at
/// `now_ms`: zero when it delivered trades or stayed up since
/// `connected_at_ms` for [`HEALTHY_CONNECTION_MS`], else one more.
fn failures_after(
    failures: u32,
    connected_at_ms: Option<u64>,
    delivered: bool,
    now_ms: u64,
) -> u32 {
    let healthy = delivered
        || connected_at_ms.is_some_and(|at| now_ms.saturating_sub(at) >= HEALTHY_CONNECTION_MS);
    if healthy { 0 } else { failures + 1 }
}

/// Bars the live sessions of each series built, for venues without history.
type Recent = Arc<Mutex<HashMap<Series, BTreeMap<u64, Candle>>>>;

/// Live trade-stream sessions per series.
type Sessions = Arc<Mutex<HashMap<Series, usize>>>;

/// Marks a live session of a series while its stream runs.
struct SessionLease {
    /// Session counts shared with the decorator.
    sessions: Sessions,
    /// Series of the session.
    series: Series,
}

impl SessionLease {
    /// Registers a session of `series` in `sessions`.
    fn new(sessions: Sessions, series: Series) -> Self {
        *sessions
            .lock()
            .expect("session lock is never poisoned")
            .entry(series.clone())
            .or_default() += 1;
        Self { sessions, series }
    }
}

impl Drop for SessionLease {
    /// Removes the session when its stream is dropped.
    fn drop(&mut self) {
        let mut sessions = self
            .sessions
            .lock()
            .expect("session lock is never poisoned");
        if let Some(count) = sessions.get_mut(&self.series) {
            *count -= 1;
            if *count == 0 {
                sessions.remove(&self.series);
            }
        }
    }
}

/// Records `bars` built by a live session of `series` in `recent`, keeping
/// the newest [`MAX_TRADE_BARS`].
fn remember(recent: &Recent, series: &Series, bars: &[Candle]) {
    let mut recent = recent.lock().expect("recent bars lock is never poisoned");
    let kept = recent.entry(series.clone()).or_default();
    for bar in bars {
        kept.insert(bar.start_ms, bar.clone());
    }
    while kept.len() as u64 > MAX_TRADE_BARS {
        kept.pop_first();
    }
}

/// [`MarketDataPort`] decorator adding seconds bars built from trades.
pub struct SecondsBars {
    /// Venue adapter serving everything but seconds bars.
    inner: Arc<dyn MarketDataPort>,
    /// The same venue's public trades.
    trades: Arc<dyn TradePort>,
    /// Clock of bar finality and receipt times.
    clock: Arc<dyn Clock>,
    /// Live trade-stream sessions per series.
    sessions: Sessions,
    /// Bars built by live sessions, served by venues without a history.
    recent: Recent,
    /// Interned timeframe lists with the seconds added, by inner list.
    timeframes: Mutex<HashMap<usize, &'static [Timeframe]>>,
}

impl SecondsBars {
    /// Wraps the venue `adapter`, which also serves its public trades, and
    /// times bars with `clock`.
    pub fn new<A>(adapter: Arc<A>, clock: Arc<dyn Clock>) -> Self
    where
        A: MarketDataPort + TradePort + 'static,
    {
        Self {
            inner: adapter.clone(),
            trades: adapter,
            clock,
            sessions: Arc::default(),
            recent: Arc::default(),
            timeframes: Mutex::default(),
        }
    }

    /// Returns `native` with the seconds timeframes first, interned so that
    /// one leaked list exists per distinct native list.
    fn with_seconds(&self, native: &'static [Timeframe]) -> &'static [Timeframe] {
        let mut lists = self
            .timeframes
            .lock()
            .expect("timeframe lock is never poisoned");
        lists.entry(native.as_ptr() as usize).or_insert_with(|| {
            let mut all: Vec<Timeframe> = Timeframe::SECONDS.to_vec();
            all.extend(native.iter().filter(|tf| !tf.is_seconds()));
            Box::leak(all.into_boxed_slice())
        })
    }

    /// Returns the trade support of a seconds `series`, or None for any
    /// other series.
    fn support(&self, series: &Series) -> Option<TradeSupport> {
        if !series.timeframe.is_seconds() {
            return None;
        }
        self.trades.trade_support(&series.instrument)
    }

    /// Returns whether a live session of `series` is running.
    fn live(&self, series: &Series) -> bool {
        self.sessions
            .lock()
            .expect("session lock is never poisoned")
            .contains_key(series)
    }

    /// Returns the bars live sessions built for `window`.
    fn recent_bars(&self, window: &HistoryWindow) -> Vec<Candle> {
        let recent = self
            .recent
            .lock()
            .expect("recent bars lock is never poisoned");
        recent
            .get(&window.series)
            .map(|bars| {
                bars.range(window.from_ms..window.to_ms)
                    .map(|(_, bar)| bar.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Builds the seconds bars of `window` from the REST trade history:
    /// only the fully covered part, at most [`MAX_TRADE_BARS`] bars.
    async fn history_bars(
        &self,
        window: &HistoryWindow,
        support: TradeSupport,
    ) -> Result<Vec<Candle>, MarketError> {
        let series = &window.series;
        let grid = Grid::of(&series.instrument, series.timeframe);
        let now = self.clock.now_ms();
        let Some(mut first) = grid.ceil(window.from_ms) else {
            return Ok(Vec::new());
        };
        let live_end = grid
            .floor(now)
            .and_then(|current| grid.end_of(current))
            .unwrap_or(window.to_ms);
        let stop = window.to_ms.min(live_end);
        if stop > first {
            let wanted = window.limit.clamp(1, MAX_TRADE_BARS);
            first = first.max(newest_window_start(grid, first, stop, wanted).unwrap_or(first));
        }
        let cover_to = stop.min(now.saturating_sub(TRADE_PUBLISH_LAG_MS));
        if cover_to <= first {
            return Ok(self.recent_bars(window));
        }
        let seed_from = grid.floor(first.saturating_sub(SEED_MS)).unwrap_or(first);
        let coverage = self
            .trades
            .trade_history(&series.instrument, seed_from, cover_to, support.max_pages)
            .await?;
        let labels = BarLabels {
            source: Source::new(support.venue, Transport::TradesRest),
            feed_state: FeedState::Live,
            buy_volume_method: support.buy_volume_method,
        };
        let built =
            bars_from_coverage(&coverage, &series.instrument, series.timeframe, labels, now);
        let session = self.recent_bars(window);
        Ok(clip(
            session.into_iter().chain(built),
            first,
            stop,
            window.limit,
        ))
    }

    /// Streams live seconds bars of `series` from the trade stream.
    fn stream(&self, series: Series, support: TradeSupport) -> CandleStream {
        let trades = self.trades.clone();
        let clock = self.clock.clone();
        let recent = self.recent.clone();
        let lease = SessionLease::new(self.sessions.clone(), series.clone());
        let labels = BarLabels {
            source: Source::new(support.venue, Transport::Trades),
            feed_state: FeedState::Live,
            buy_volume_method: support.buy_volume_method,
        };
        let grid = Grid::of(&series.instrument, series.timeframe);
        Box::pin(async_stream::stream! {
            let _lease = lease;
            let instrument = series.instrument.clone();
            let mut builder = TradeBarBuilder::new(
                instrument.clone(),
                series.timeframe,
                labels,
                DEFAULT_RETENTION_BARS,
                DEFAULT_DEDUPE_CAPACITY,
            );
            let mut seen = RecentIds::new(STREAM_DEDUPE);
            let mut failures = 0;
            let mut connected_before = false;
            let mut last_trade_ms: Option<u64> = None;
            loop {
                let mut connected_at = None;
                let mut delivered = false;
                let failure = match trades.connect_trades(&instrument).await {
                    Err(err) => err,
                    Ok(mut frames) => {
                        connected_at = Some(clock.now_ms());
                        let mut pending = tokio::time::timeout(FIRST_FRAME_WAIT, frames.next())
                            .await
                            .ok()
                            .flatten();
                        let now = clock.now_ms();
                        let start = if connected_before {
                            last_trade_ms
                        } else if support.history {
                            grid.floor(now).and_then(|current| grid.shift(current, -1))
                        } else {
                            None
                        };
                        let mut recovered = false;
                        if let Some(start) = start.filter(|_| support.history) {
                            let end = now.max(start) + BACKFILL_SKEW_MS;
                            if let Ok(coverage) = trades
                                .trade_history(&instrument, start, end, support.max_pages)
                                .await
                                && coverage.from_ms <= start
                            {
                                recovered = true;
                                if !connected_before {
                                    builder.start_segment(Some(start));
                                }
                                let fresh = seen.fresh(coverage.trades);
                                if let Some(newest) = fresh.iter().map(|t| t.ts_ms).max() {
                                    last_trade_ms = Some(last_trade_ms.map_or(newest, |l| l.max(newest)));
                                    let bars = builder.add(&fresh, now);
                                    remember(&recent, &series, &bars);
                                    for bar in bars {
                                        yield Ok(bar);
                                    }
                                }
                            }
                        }
                        let mut awaiting_overlap =
                            !recovered && connected_before && support.replays_recent;
                        if !recovered && !awaiting_overlap {
                            builder.start_segment(None);
                        }
                        connected_before = true;
                        loop {
                            let item = match pending.take() {
                                Some(item) => Some(item),
                                None => frames.next().await,
                            };
                            let now = clock.now_ms();
                            let parsed = match item {
                                None => break MarketError::Disconnected,
                                Some(Err(err)) => break err,
                                Some(Ok(TradeFrame::Malformed)) => {
                                    awaiting_overlap = false;
                                    builder.start_segment(None);
                                    continue;
                                }
                                Some(Ok(TradeFrame::Trades(parsed))) => parsed,
                            };
                            if awaiting_overlap && !parsed.is_empty() {
                                awaiting_overlap = false;
                                if !parsed.iter().any(|t| seen.contains(&t.trade_id)) {
                                    builder.start_segment(None);
                                }
                            }
                            let fresh = seen.fresh(parsed);
                            let mut bars = Vec::new();
                            if let Some(newest) = fresh.iter().map(|t| t.ts_ms).max() {
                                delivered = true;
                                last_trade_ms = Some(last_trade_ms.map_or(newest, |l| l.max(newest)));
                                bars = builder.add(&fresh, now);
                            }
                            if !awaiting_overlap {
                                bars.extend(builder.finalize_through(now.saturating_sub(GRACE_MS), now));
                            }
                            remember(&recent, &series, &bars);
                            for bar in bars {
                                yield Ok(bar);
                            }
                        }
                    }
                };
                let now = clock.now_ms();
                failures = failures_after(failures, connected_at, delivered, now);
                if failures >= MAX_FAILURES || matches!(failure, MarketError::InvalidRequest(_)) {
                    yield Err(failure);
                    return;
                }
                let nominal = (500u64 << (failures.saturating_sub(1)).min(6)).min(30_000);
                // Jitter from the clock spreads reconnects of many series.
                let jitter = 500 + now % 500;
                tokio::time::sleep(Duration::from_millis(nominal * jitter / 1_000)).await;
            }
        })
    }
}

impl MarketDataPort for SecondsBars {
    /// Returns the venue's capabilities with the seconds timeframes added
    /// for instruments whose trades it streams.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        let capabilities = self.inner.capabilities(instrument)?;
        if self.trades.trade_support(instrument).is_none() {
            return Ok(capabilities);
        }
        Ok(Capabilities {
            timeframes: self.with_seconds(capabilities.timeframes),
            history_page: capabilities.history_page,
            live: match capabilities.live {
                LiveMode::Polling { .. } => LiveMode::NativeWebSocket,
                live => live,
            },
        })
    }

    /// Returns the venue's volume reporting for `instrument`.
    fn volume(&self, instrument: &Instrument) -> Result<crate::Volume, MarketError> {
        self.inner.volume(instrument)
    }

    /// Returns the venue's settle delay for `instrument`.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.inner.settle_ms(instrument)
    }

    /// Returns Python's provenance of seconds batches: `{venue}.trades`
    /// while a live session runs or without a REST trade history, else
    /// `{venue}.trades.rest`; other series keep the venue's.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        let Some(support) = self.support(series) else {
            return self.inner.history_provenance(series);
        };
        let transport = if self.live(series) || !support.history {
            Transport::Trades
        } else {
            Transport::TradesRest
        };
        (FeedState::Live, Source::new(support.venue, transport))
    }

    /// Serves seconds bars from trades and delegates every other window.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        let Some(support) = self.support(&window.series) else {
            return self.inner.history(window);
        };
        Box::pin(async move {
            if support.history {
                self.history_bars(&window, support).await
            } else {
                Ok(clip(
                    self.recent_bars(&window),
                    window.from_ms,
                    window.to_ms,
                    window.limit,
                ))
            }
        })
    }

    /// Streams seconds bars from trades and delegates every other series.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        match self.support(&series) {
            Some(support) => {
                let stream = self.stream(series, support);
                Box::pin(async move { Ok(stream) })
            }
            None => self.inner.connect(series),
        }
    }

    /// Delegates closed-market spans to the venue.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        self.inner.closed_spans(series, from_ms, to_ms)
    }

    /// Delegates the price basis of the venue's history.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        self.inner.price_adjustment(series)
    }

    /// Delegates the venue's corporate-action factors.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<crate::price_basis::Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trades::AggressorSide;
    use rust_decimal::Decimal;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::sync::mpsc;

    /// Manually advanced test clock.
    #[derive(Default)]
    struct TestClock(AtomicU64);

    impl Clock for TestClock {
        /// Returns the current test time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// An aligned minute start.
    const BASE: u64 = 1_795_277_520_000;

    /// Venue with a scripted trade history and trade connections.
    struct FakeVenue {
        /// Whether the venue has a REST trade history.
        history: bool,
        /// Trades of the history.
        archive: Vec<Trade>,
        /// Frames each connection delivers, taken in order.
        connections: Mutex<Vec<mpsc::UnboundedReceiver<Result<TradeFrame, MarketError>>>>,
        /// History calls as `(start, end)`.
        calls: Mutex<Vec<(u64, u64)>>,
    }

    impl MarketDataPort for FakeVenue {
        /// Serves one-minute bars.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 1_000,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports REST klines.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::BINANCE_REST)
        }

        /// Returns no klines.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        /// Has no kline stream.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async { Err(MarketError::Unavailable) })
        }
    }

    impl TradePort for FakeVenue {
        /// Streams trades of every instrument.
        fn trade_support(&self, _instrument: &Instrument) -> Option<TradeSupport> {
            Some(TradeSupport {
                venue: Venue::Binance,
                history: self.history,
                max_pages: 5,
                replays_recent: false,
                buy_volume_method: None,
            })
        }

        /// Returns the archive's trades in range as complete.
        fn trade_history(
            &self,
            _instrument: &Instrument,
            start_ms: u64,
            end_ms: u64,
            _max_pages: u32,
        ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
            self.calls.lock().unwrap().push((start_ms, end_ms));
            let trades = self
                .archive
                .iter()
                .filter(|t| start_ms <= t.ts_ms && t.ts_ms < end_ms)
                .cloned()
                .collect();
            Box::pin(async move {
                Ok(TradeCoverage {
                    trades,
                    from_ms: start_ms,
                    to_ms: end_ms,
                })
            })
        }

        /// Hands out the next scripted connection.
        fn connect_trades(
            &self,
            _instrument: &Instrument,
        ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
            let next = self.connections.lock().unwrap().pop();
            Box::pin(async move {
                let mut receiver = next.ok_or(MarketError::Unavailable)?;
                let frames: TradeFrames = Box::pin(async_stream::stream! {
                    while let Some(frame) = receiver.recv().await {
                        yield frame;
                    }
                });
                Ok(frames)
            })
        }
    }

    /// Builds a buy trade `id` at `ts_ms` of `quantity` at `price`.
    fn trade(id: &str, ts_ms: u64, price: i64, quantity: i64) -> Trade {
        Trade {
            trade_id: id.to_owned(),
            ts_ms,
            received_at_ms: ts_ms,
            price: Decimal::from(price),
            quantity: Decimal::from(quantity),
            quote_quantity: None,
            side: AggressorSide::Buy,
            aggregated: true,
        }
    }

    /// Returns the BTC perpetual series at `timeframe`.
    fn series(timeframe: Timeframe) -> Series {
        Series {
            instrument: "binance:perp:BTCUSDT".parse().unwrap(),
            timeframe,
        }
    }

    /// Adds the seconds timeframes and labels batches like Python.
    #[tokio::test]
    async fn adds_seconds_and_labels_provenance() {
        let clock = Arc::new(TestClock(AtomicU64::new(BASE)));
        let venue = Arc::new(FakeVenue {
            history: true,
            archive: Vec::new(),
            connections: Mutex::default(),
            calls: Mutex::default(),
        });
        let bars = SecondsBars::new(venue, clock);
        let caps = bars.validate(&series(Timeframe::FiveSeconds)).unwrap();
        assert_eq!(
            &caps.timeframes[..5],
            &[
                Timeframe::Second,
                Timeframe::FiveSeconds,
                Timeframe::FifteenSeconds,
                Timeframe::ThirtySeconds,
                Timeframe::Minute
            ]
        );
        assert_eq!(
            bars.history_provenance(&series(Timeframe::Second))
                .1
                .to_string(),
            "binance.trades.rest"
        );
        assert_eq!(
            bars.history_provenance(&series(Timeframe::Minute))
                .1
                .to_string(),
            "binance.rest"
        );
    }

    /// Folds the trade history into covered bars, newest `limit`, with the
    /// edge bar open and nothing after the publish lag.
    #[tokio::test]
    async fn builds_history_from_trades() {
        let now = BASE + 10_500;
        let clock = Arc::new(TestClock(AtomicU64::new(now)));
        let archive = vec![
            trade("1", BASE - 4_000, 10, 1),
            trade("2", BASE + 2_100, 11, 2),
            trade("3", BASE + 6_500, 12, 1),
            trade("4", BASE + 9_200, 13, 1),
        ];
        let venue = Arc::new(FakeVenue {
            history: true,
            archive,
            connections: Mutex::default(),
            calls: Mutex::default(),
        });
        let bars = SecondsBars::new(venue.clone(), clock);
        let rows = bars
            .history(HistoryWindow {
                series: series(Timeframe::Second),
                from_ms: BASE,
                to_ms: BASE + 11_000,
                limit: 8,
            })
            .await
            .unwrap();
        // The newest 8 slots end at the live bar (10 s), so 3..=9 s are
        // built; the bar at 9 s straddles the lag-bounded coverage end.
        let starts: Vec<u64> = rows.iter().map(|bar| bar.start_ms - BASE).collect();
        assert_eq!(starts, [3_000, 4_000, 5_000, 6_000, 7_000, 8_000, 9_000]);
        assert!(rows[..6].iter().all(|bar| bar.is_final));
        assert!(!rows[6].is_final);
        assert_eq!(rows[0].close, Decimal::from(11));
        assert_eq!(rows[0].base_volume, Decimal::ZERO);
        assert_eq!(rows[0].trade_count, Some(0));
        assert_eq!(rows[3].trade_count, None);
        assert_eq!(rows[0].source.to_string(), "binance.trades.rest");
        assert_eq!(
            venue.calls.lock().unwrap().as_slice(),
            &[(BASE + 3_000 - 10_000, now - TRADE_PUBLISH_LAG_MS)]
        );
    }

    /// Primes the stream from the previous bar, finalizes quiet bars on
    /// frames and backfills a reconnect from the last trade, keeping one
    /// coverage segment.
    #[tokio::test]
    async fn streams_and_recovers_like_python() {
        let clock = Arc::new(TestClock(AtomicU64::new(BASE + 2_300)));
        let archive = vec![
            trade("p1", BASE + 1_200, 100, 1),
            trade("g1", BASE + 8_500, 102, 1),
        ];
        let (first_tx, first_rx) = mpsc::unbounded_channel();
        let (second_tx, second_rx) = mpsc::unbounded_channel();
        let venue = Arc::new(FakeVenue {
            history: true,
            archive,
            connections: Mutex::new(vec![second_rx, first_rx]),
            calls: Mutex::default(),
        });
        let bars = SecondsBars::new(venue.clone(), clock.clone());
        let mut stream = bars.connect(series(Timeframe::Second)).await.unwrap();
        first_tx
            .send(Ok(TradeFrame::Trades(vec![trade(
                "s1",
                BASE + 2_100,
                101,
                1,
            )])))
            .unwrap();
        let mut got = Vec::new();
        while got.len() < 3 {
            got.push(stream.next().await.unwrap().unwrap());
        }
        // The primed bar at 1 s closes when the trade of 2 s arrives.
        assert_eq!(
            got.iter()
                .map(|b| (b.start_ms - BASE, b.is_final))
                .collect::<Vec<_>>(),
            [(1_000, false), (1_000, true), (2_000, false)]
        );
        assert_eq!(
            bars.history_provenance(&series(Timeframe::Second))
                .1
                .to_string(),
            "binance.trades"
        );
        drop(first_tx);
        // The reconnect backfills from the last trade seen (2.1 s): g1 closes
        // 2 s and fills the quiet seconds up to it with flat bars.
        clock.0.store(BASE + 9_000, Ordering::SeqCst);
        second_tx
            .send(Ok(TradeFrame::Trades(vec![trade(
                "s2",
                BASE + 9_100,
                103,
                1,
            )])))
            .unwrap();
        let mut after = Vec::new();
        while after.len() < 9 {
            after.push(stream.next().await.unwrap().unwrap());
        }
        assert_eq!(
            after
                .iter()
                .map(|b| (b.start_ms - BASE, b.is_final))
                .collect::<Vec<_>>(),
            [
                (2_000, true),
                (3_000, true),
                (4_000, true),
                (5_000, true),
                (6_000, true),
                (7_000, true),
                (8_000, false),
                (8_000, true),
                (9_000, false)
            ]
        );
        assert_eq!(after[1].close, Decimal::from(101));
        let calls = venue.calls.lock().unwrap().clone();
        assert_eq!(
            calls,
            [(BASE + 1_000, BASE + 7_300), (BASE + 2_100, BASE + 14_000)]
        );
    }

    /// Serves only the bars a live session built on a venue without a
    /// trade history; the rest of the window stays a gap.
    #[tokio::test]
    async fn serves_session_bars_without_history() {
        let clock = Arc::new(TestClock(AtomicU64::new(BASE + 5_000)));
        let (tx, rx) = mpsc::unbounded_channel();
        let venue = Arc::new(FakeVenue {
            history: false,
            archive: Vec::new(),
            connections: Mutex::new(vec![rx]),
            calls: Mutex::default(),
        });
        let bars = SecondsBars::new(venue.clone(), clock.clone());
        let window = HistoryWindow {
            series: series(Timeframe::Second),
            from_ms: BASE,
            to_ms: BASE + 6_000,
            limit: 500,
        };
        assert!(bars.history(window.clone()).await.unwrap().is_empty());
        let mut stream = bars.connect(series(Timeframe::Second)).await.unwrap();
        tx.send(Ok(TradeFrame::Trades(vec![
            trade("a", BASE + 1_100, 1, 1),
            trade("b", BASE + 2_100, 2, 1),
            trade("c", BASE + 4_100, 3, 1),
        ])))
        .unwrap();
        // The first bucket is partial; 2 s is real, 3 s flat, 4 s open.
        let mut got = Vec::new();
        while got.len() < 3 {
            got.push(stream.next().await.unwrap().unwrap());
        }
        let rows = bars.history(window).await.unwrap();
        assert_eq!(
            rows.iter().map(|b| b.start_ms - BASE).collect::<Vec<_>>(),
            [2_000, 3_000, 4_000]
        );
        assert_eq!(
            bars.history_provenance(&series(Timeframe::Second))
                .1
                .to_string(),
            "binance.trades"
        );
        assert!(venue.calls.lock().unwrap().is_empty());
    }
}
