// SPDX-License-Identifier: MIT
//! Read-only market application and its provider and clock ports.

pub mod aggregate;
pub mod book;
pub mod books;
pub mod calendar;
pub mod coverage;
pub mod overview;
pub mod price_basis;
pub mod recorded;
mod router;
pub mod screener;
pub mod search;
pub mod seconds;
pub mod session_bars;
pub mod snapshot;
pub mod trade_bars;
pub mod trades;

pub use aggregate::Aggregated;
pub use books::{BookPort, BookRouter, BookSettings, OrderBooks};
pub use coverage::{CandleCoverage, Span};
pub use router::MarketRouter;

use calendar::ExchangeCalendar;
use futures_util::{Stream, StreamExt, future::BoxFuture};
use joseph_contracts::{
    Candle, CandleBatch, FeedState, Gap, Instrument, PriceAdjustment, Source, Timeframe,
};
use price_basis::{BasisRead, BasisTracker, Factors, REFRESH_MS};
use std::{
    collections::{BTreeMap, HashMap},
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::{sync::broadcast, task::AbortHandle};

const MAX_BARS: u64 = 5_000;
const DEFAULT_BARS: u64 = 500;
const FIRST_RETRY: Duration = Duration::from_millis(250);
const MAX_RETRY: Duration = Duration::from_secs(8);
const SUBSCRIBER_BUFFER: usize = 256;
/// History calls one session-calendar batch may make while each makes progress.
const MAX_REFRESH_ROUNDS: usize = 64;
/// How long after its end a REST bar of a venue whose live bars are polled
/// stays open, so that a lagging venue's last values are in it: Coinbase's
/// candles lag the minute, and a bar finalized at the boundary was revised
/// six seconds later in the cutover rehearsal. The Python service applies
/// the same delay (`POLL_SETTLE_MS`). Providers report it through
/// [`MarketDataPort::settle_ms`]; stream recovery repairs only settled bars
/// and history batches do not report a settling bar as a gap.
pub const POLL_SETTLE_MS: u64 = 15_000;

/// A stream of validated candles or recoverable feed errors.
pub type CandleStream = Pin<Box<dyn Stream<Item = Result<Candle, MarketError>> + Send>>;
type CandleEvent = Result<Candle, MarketError>;

/// A failure crossing the market application boundary.
#[derive(Clone, Debug, thiserror::Error)]
pub enum MarketError {
    /// Request bounds or parameters are invalid.
    #[error("{0}")]
    InvalidRequest(&'static str),
    /// The venue does not list the instrument (Python's `NOT_FOUND`).
    #[error("{0}")]
    NotFound(&'static str),
    /// The venue listed the instrument but published no data for it
    /// (Python's `MISSING_DATA`).
    #[error("{0}")]
    MissingData(&'static str),
    /// The upstream response failed or contained invalid market data.
    #[error("venue data unavailable")]
    Unavailable,
    /// The upstream venue asked clients to slow down.
    #[error("venue rate limit reached")]
    RateLimited,
    /// The upstream closed its stream.
    #[error("venue stream disconnected; reconnecting")]
    Disconnected,
    /// A lagging subscriber or a deep outage requires a new history snapshot.
    #[error("candle history snapshot required")]
    SnapshotRequired,
    /// The source's data or its price-adjustment evidence is missing,
    /// mismatched or unconfirmed; raw and adjusted prices are never mixed.
    #[error("{0}")]
    DataError(&'static str),
    /// The source needs credentials or settings that are not configured.
    #[error("{0}")]
    NotConfigured(&'static str),
}

/// Candle series identity within the migration slice.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct Series {
    /// Canonical venue, market type and native market ID.
    pub instrument: Instrument,
    /// UTC timeframe asked of the provider.
    pub timeframe: Timeframe,
}

/// Optional history parameters matching the v1 endpoint.
#[derive(Default)]
pub struct HistoryQuery {
    /// Inclusive epoch milliseconds. Defaults to one requested window back.
    pub from_ms: Option<u64>,
    /// Exclusive epoch milliseconds. Defaults to the current bar's end.
    pub to_ms: Option<u64>,
    /// Maximum number of newest bars from 1 to 5000. Defaults to 500.
    pub limit: Option<u64>,
}

/// Normalized, bounded request to the provider.
#[derive(Clone)]
pub struct HistoryWindow {
    /// UTC candle series selection.
    pub series: Series,
    /// Inclusive, aligned start in epoch milliseconds.
    pub from_ms: u64,
    /// Exclusive end in epoch milliseconds, possibly unaligned.
    pub to_ms: u64,
    /// Maximum number of bars to return.
    pub limit: u64,
}

/// Provides UTC milliseconds to the market application and feed.
pub trait Clock: Send + Sync {
    /// Returns the current UTC epoch time in milliseconds.
    fn now_ms(&self) -> u64;
}

/// How a provider delivers live updates for a series.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LiveMode {
    /// The venue pushes candle updates over a native WebSocket channel.
    NativeWebSocket,
    /// The venue publishes no candle stream; the adapter polls REST history.
    Polling {
        /// Delay between successive REST requests.
        interval: Duration,
    },
}

/// Whether a provider's candles carry venue-reported traded volume.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Volume {
    /// The venue reports traded base volume for each bar.
    Reported,
    /// The venue publishes reference quotes without exchange volume, so
    /// candles carry a zero `base_volume` that is not a measurement.
    Missing,
}

/// What a provider offers for one instrument.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    /// Venue-native timeframes on the shared UTC grid.
    pub timeframes: &'static [Timeframe],
    /// Largest number of bars one history request returns.
    pub history_page: u64,
    /// Live update transport.
    pub live: LiveMode,
}

/// Read-only port for dense candle history and live updates.
pub trait MarketDataPort: Send + Sync {
    /// Returns the capabilities for `instrument`, or InvalidRequest when the
    /// provider does not serve its venue, market type or native ID syntax.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError>;

    /// Checks that the provider serves `series` and returns its capabilities.
    /// Returns InvalidRequest for an unsupported instrument or timeframe.
    fn validate(&self, series: &Series) -> Result<Capabilities, MarketError> {
        let capabilities = self.capabilities(&series.instrument)?;
        if !capabilities.timeframes.contains(&series.timeframe) {
            return Err(MarketError::InvalidRequest(
                "timeframe is not offered by the venue",
            ));
        }
        Ok(capabilities)
    }

    /// Returns whether candles of `instrument` carry venue-reported volume,
    /// or InvalidRequest as `capabilities` does. Defaults to Reported.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        self.capabilities(instrument).map(|_| Volume::Reported)
    }

    /// Returns history provenance for `series`, including for an empty
    /// provider response.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source);

    /// Fetches ascending candles for `window`, reporting transport or data failures.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>>;

    /// Opens a live connection for `series` and returns updates until disconnection.
    /// Dropping the stream releases the underlying connection.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>>;

    /// Fetches ascending candles for `window` with the spans the fetch proved
    /// complete. Dense providers keep this default, which proves nothing.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        let fetch = self.history(window);
        Box::pin(async move { Ok(CandleCoverage::dense(fetch.await?)) })
    }

    /// Returns the spans of `[from_ms, to_ms)` in which `series` publishes
    /// no bars because its market is closed, such as an FX weekend, or None
    /// for a provider that declares no closures. Stream recovery on the UTC
    /// grid accepts a missing closed bar only when its whole slot lies in
    /// these spans; any other missing bar stays a gap that is retried.
    fn closed_spans(
        &self,
        _series: &Series,
        _from_ms: u64,
        _to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        None
    }

    /// Returns the corporate-action basis of the historical OHLC of `series`.
    fn price_adjustment(&self, _series: &Series) -> PriceAdjustment {
        PriceAdjustment::Raw
    }

    /// Returns how long after its end a REST bar of `instrument` stays open
    /// while the venue's data settles ([`POLL_SETTLE_MS`] for the polled
    /// venues whose candles lag), or zero for bars final at their end. A
    /// settling bar is live, not a gap.
    fn settle_ms(&self, _instrument: &Instrument) -> u64 {
        0
    }

    /// Reads the current daily factors of `instrument` for the sessions in
    /// `[start_ms, end_ms)`, or returns None when the provider reports no
    /// factors; adjusted history then rebases once per epoch.
    fn price_basis(
        &self,
        _instrument: &Instrument,
        _start_ms: u64,
        _end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        None
    }
}

/// Price basis reported with a history batch.
struct Basis {
    /// Corporate-action basis of the historical OHLC.
    adjustment: PriceAdjustment,
    /// Epoch in which adjusted history's basis was established.
    epoch_ms: Option<u64>,
}

impl Basis {
    /// Returns the deadline after which adjusted history requested at
    /// `as_of_ms` should be refreshed, or None for raw history.
    fn refresh_after(&self, as_of_ms: u64) -> Option<u64> {
        self.epoch_ms
            .map(|_| (as_of_ms / REFRESH_MS + 1) * REFRESH_MS)
    }
}

/// Owns candle query validation and stream recovery over injected ports.
#[derive(Clone)]
pub struct Market {
    /// Upstream history and stream transport for this market instance.
    provider: Arc<dyn MarketDataPort>,
    /// Time source for history requests and reconnects.
    clock: Arc<dyn Clock>,
    /// One recovery task per series, leased by its active subscribers.
    feeds: Arc<Mutex<HashMap<Series, Weak<SharedFeed>>>>,
    /// Optional order-book use cases sharing this market's clock.
    books: Option<OrderBooks>,
    /// Corporate-action basis of each instrument's adjusted history.
    bases: Arc<BasisTracker>,
    /// Hook called for every candle a series feed session produces, as the
    /// Python service's `on_candle` marks the instrument in use for the
    /// trade recorder's lease.
    touch: Option<TouchHook>,
}

/// Hook marking an instrument in use for every candle a series feed session
/// produces, as the Python service's `on_candle` touches the trade
/// recorder's lease.
pub type TouchHook = Arc<dyn Fn(&Instrument) + Send + Sync>;

/// A lease on a running series publisher. Only the publisher owns the sender.
struct SharedFeed {
    /// Weak channel handle for adding receivers while the publisher is alive.
    events: broadcast::WeakSender<CandleEvent>,
    /// Cancels provider requests once the last subscriber drops its lease.
    task: AbortHandle,
}

impl Drop for SharedFeed {
    /// Cancels the series publisher and releases its connection.
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl Market {
    /// Creates the application with a candle `provider` and a UTC `clock`.
    pub fn new(provider: Arc<dyn MarketDataPort>, clock: Arc<dyn Clock>) -> Self {
        Self {
            provider,
            clock,
            feeds: Arc::default(),
            books: None,
            bases: Arc::default(),
            touch: None,
        }
    }

    /// Returns the market whose per-series feed sessions call `touch` for
    /// every candle they produce, as the Python service's `on_candle`
    /// marks the instrument in use for the trade recorder's lease.
    pub fn with_touch(mut self, touch: TouchHook) -> Self {
        self.touch = Some(touch);
        self
    }

    /// Returns the market tracking the price basis of adjusted history in
    /// `bases`, so a candle cache keyed by the same tracker's epochs never
    /// serves bars of an older basis.
    pub fn with_bases(mut self, bases: Arc<BasisTracker>) -> Self {
        self.bases = bases;
        self
    }

    /// Returns the market with order books served by `port` under `settings`.
    pub fn with_books(mut self, port: Arc<dyn BookPort>, settings: BookSettings) -> Self {
        self.books = Some(OrderBooks::new(port, self.clock.clone(), settings));
        self
    }

    /// Returns the order-book use cases, or None when no book port is configured.
    pub fn books(&self) -> Option<&OrderBooks> {
        self.books.as_ref()
    }

    /// Returns the v1 batch for `series` and the optional bounds in `query`.
    /// Invalid bounds return InvalidRequest and provider errors are propagated.
    pub async fn history(
        &self,
        series: Series,
        query: HistoryQuery,
    ) -> Result<CandleBatch, MarketError> {
        self.provider.validate(&series)?;
        if let Some(calendar) = calendar::for_instrument(&series.instrument) {
            return self.session_history(calendar, series, query).await;
        }
        let basis = self.price_basis(&series, None).await;
        let as_of_ms = self.clock.now_ms();
        let timeframe = series.timeframe;
        let current = timeframe.floor(as_of_ms).ok_or(MarketError::Unavailable)?;
        let limit = query.limit.unwrap_or(DEFAULT_BARS);
        if !(1..=MAX_BARS).contains(&limit) {
            return Err(MarketError::InvalidRequest(
                "limit must be between 1 and 5000",
            ));
        }
        // The provider accepts millisecond timestamps representable as signed 64-bit integers.
        let range_error = || MarketError::InvalidRequest("invalid candle time range");
        let end = query
            .to_ms
            .or_else(|| timeframe.end_of(current))
            .ok_or_else(range_error)?;
        let newest_start = timeframe
            .newest_window(end, limit)
            .ok_or_else(range_error)?;
        let start = query
            .from_ms
            .unwrap_or_else(|| newest_start.min(end.saturating_sub(1)));
        if start >= end || end > i64::MAX as u64 {
            return Err(MarketError::InvalidRequest("invalid candle time range"));
        }
        let first = timeframe.ceil(start).ok_or_else(range_error)?;
        let provider_start = first.max(newest_start);
        let candles = if provider_start < end {
            self.provider
                .history(HistoryWindow {
                    series: series.clone(),
                    from_ms: provider_start,
                    to_ms: end,
                    limit,
                })
                .await?
        } else {
            Vec::new()
        };
        let coverage_start = if query.from_ms.is_none() {
            candles.first().map_or(first, |candle| candle.start_ms)
        } else {
            first
        };
        // A bar whose venue data is still settling is live, not a gap.
        let settled = timeframe
            .floor(as_of_ms.saturating_sub(self.provider.settle_ms(&series.instrument)))
            .unwrap_or(current);
        let gaps = closed_gaps(&candles, coverage_start, end.min(settled));
        let (feed_state, source) = self.provider.history_provenance(&series);
        Ok(CandleBatch {
            schema_version: 1,
            instrument_id: series.instrument,
            timeframe,
            candles,
            feed_state,
            source,
            as_of_ms,
            complete: gaps.is_empty(),
            gaps,
            price_adjustment: basis.adjustment,
            price_adjustment_epoch_ms: basis.epoch_ms,
            price_adjustment_refresh_after_ms: basis.refresh_after(as_of_ms),
        })
    }

    /// Returns the price basis of `series` on the optional `calendar` and,
    /// for adjusted history, the epoch in which the source's current factors
    /// were established, checked once per fifteen-minute epoch.
    async fn price_basis(&self, series: &Series, calendar: Option<&ExchangeCalendar>) -> Basis {
        let adjustment = self.provider.price_adjustment(series);
        if adjustment == PriceAdjustment::Raw {
            return Basis {
                adjustment,
                epoch_ms: None,
            };
        }
        let provider = self.provider.clone();
        let instrument = series.instrument.clone();
        let read: BasisRead = Arc::new(move |start, end| {
            let provider = provider.clone();
            let instrument = instrument.clone();
            Box::pin(async move { provider.price_basis(&instrument, start, end)?.await.ok() })
        });
        let check = self
            .bases
            .check(&series.instrument, calendar, self.clock.now_ms(), read)
            .await;
        Basis {
            adjustment,
            epoch_ms: Some(check.since_ms),
        }
    }

    /// Returns the v1 batch of a `series` traded in the sessions of
    /// `calendar`, bounded by `query`. Bars follow the session grid, the
    /// time between sessions is never a gap, and a missing bar inside a span
    /// the source proved complete had no trades. Uncovered missing bars stay
    /// reported gaps; nothing is synthesized. Repair continues in bounded
    /// rounds while each round makes progress.
    async fn session_history(
        &self,
        calendar: &ExchangeCalendar,
        series: Series,
        query: HistoryQuery,
    ) -> Result<CandleBatch, MarketError> {
        let limit = query.limit.unwrap_or(DEFAULT_BARS);
        if !(1..=MAX_BARS).contains(&limit) {
            return Err(MarketError::InvalidRequest(
                "limit must be between 1 and 5000",
            ));
        }
        let timeframe = series.timeframe;
        let as_of_ms = self.clock.now_ms();
        let outside = || MarketError::InvalidRequest("time is outside the instrument's calendar");
        let end = match query.to_ms {
            Some(end) => end,
            None => calendar
                .floor(timeframe, as_of_ms)
                .and_then(|current| calendar.end_of(timeframe, current))
                .ok_or_else(outside)?,
        };
        let start = match query.from_ms {
            Some(start) => start,
            None => calendar
                .lookback_start(timeframe, end, limit)
                .ok_or_else(outside)?,
        };
        if start >= end || end > i64::MAX as u64 {
            return Err(MarketError::InvalidRequest("invalid candle time range"));
        }
        let basis = self.price_basis(&series, Some(calendar)).await;
        let closed_end = end.min(calendar.closed_through(timeframe, as_of_ms).0);
        let mut candles: Vec<Candle> = Vec::new();
        let mut covered = Vec::new();
        let mut cursor = start;
        for _ in 0..MAX_REFRESH_ROUNDS {
            let fetched = self
                .provider
                .history_coverage(HistoryWindow {
                    series: series.clone(),
                    from_ms: cursor,
                    to_ms: end,
                    limit,
                })
                .await?;
            let reached = fetched
                .candles
                .iter()
                .map(|candle| candle.end_ms)
                .max()
                .unwrap_or(cursor);
            candles.extend(fetched.candles);
            covered.extend(fetched.covered);
            let finals = candles
                .iter()
                .filter(|candle| candle.is_final)
                .map(|candle| candle.start_ms);
            let remaining =
                coverage::find_gaps(finals, timeframe, cursor, closed_end, calendar, &covered);
            if fetched.complete
                || remaining.is_empty()
                || reached <= cursor
                || candles.len() as u64 >= limit
            {
                break;
            }
            cursor = reached;
        }
        let rows = coverage::clip_range(coverage::sort_unique(candles), start, end, Some(limit));
        let window_start = match (query.from_ms, rows.first()) {
            (None, Some(first)) => first.start_ms,
            _ => start,
        };
        let spans = coverage::clip_spans(&coverage::merge_spans(covered), window_start, closed_end);
        let finals = rows
            .iter()
            .filter(|candle| candle.is_final)
            .map(|candle| candle.start_ms);
        let gaps: Vec<Gap> = coverage::find_gaps(
            finals,
            timeframe,
            window_start,
            closed_end,
            calendar,
            &spans,
        )
        .into_iter()
        .map(|(from_ms, to_ms)| Gap { from_ms, to_ms })
        .collect();
        let (feed_state, source) = self.provider.history_provenance(&series);
        Ok(CandleBatch {
            schema_version: 1,
            instrument_id: series.instrument,
            timeframe,
            candles: rows,
            feed_state,
            source,
            as_of_ms,
            complete: gaps.is_empty(),
            gaps,
            price_adjustment: basis.adjustment,
            price_adjustment_epoch_ms: basis.epoch_ms,
            price_adjustment_refresh_after_ms: basis.refresh_after(as_of_ms),
        })
    }

    /// Returns the provider capabilities for `series`, or InvalidRequest when
    /// no provider serves its instrument or timeframe.
    pub fn capabilities(&self, series: &Series) -> Result<Capabilities, MarketError> {
        self.provider.validate(series)
    }

    /// Returns whether candles of `series` carry venue-reported volume, or
    /// InvalidRequest when no provider serves its instrument or timeframe.
    pub fn volume(&self, series: &Series) -> Result<Volume, MarketError> {
        self.provider.validate(series)?;
        self.provider.volume(&series.instrument)
    }

    /// Subscribes to the shared feed for `series` from within the Tokio runtime.
    /// Dropping the last returned stream cancels its provider connection. A
    /// subscriber that overruns its bounded queue must refresh its snapshot.
    /// Returns InvalidRequest for a series that no provider serves.
    pub fn subscribe(&self, series: Series) -> Result<CandleStream, MarketError> {
        self.provider.validate(&series)?;
        let (feed, mut events) = {
            let mut feeds = self.feeds.lock().expect("market feed registry lock");
            let active = feeds.get(&series).and_then(Weak::upgrade).and_then(|feed| {
                let events = feed.events.upgrade()?.subscribe();
                Some((feed, events))
            });
            active.unwrap_or_else(|| {
                let (sender, receiver) = broadcast::channel(SUBSCRIBER_BUFFER);
                let events = sender.downgrade();
                let mut updates = self.run_series(series.clone());
                let task = tokio::spawn(async move {
                    while let Some(update) = updates.next().await {
                        if sender.send(update).is_err() {
                            break;
                        }
                    }
                });
                let feed = Arc::new(SharedFeed {
                    events,
                    task: task.abort_handle(),
                });
                feeds.retain(|_, feed| feed.strong_count() > 0);
                feeds.insert(series, Arc::downgrade(&feed));
                (feed, receiver)
            })
        };
        Ok(Box::pin(async_stream::stream! {
            loop {
                match events.recv().await {
                    Ok(event) => yield event,
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        yield Err(MarketError::SnapshotRequired);
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
            drop(feed);
        }))
    }

    /// Fetches the closed bars of `series` in `[start, end)`, at most
    /// `limit`, for stream recovery. Returns them when `grid` accepts the
    /// repair, asking the provider for closed-market spans only when bars
    /// are missing; returns Unavailable while a missing bar stays unproven.
    /// Seconds bars are not repaired here: their provider's trade stream
    /// primes and backfills itself, and quiet seconds after the last trade
    /// have no bar until a later trade proves them.
    async fn repair(
        &self,
        series: &Series,
        grid: Grid,
        start: u64,
        end: u64,
        limit: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        if start >= end || series.timeframe.is_seconds() {
            return Ok(Vec::new());
        }
        let mut repair = self
            .provider
            .history_coverage(HistoryWindow {
                series: series.clone(),
                from_ms: start,
                to_ms: end,
                limit,
            })
            .await?;
        if !grid.repaired(&repair, start, end)
            && let Some(closed) = self.provider.closed_spans(series, start, end)
        {
            repair.covered.extend(closed.await?);
        }
        if grid.repaired(&repair, start, end) {
            Ok(repair.candles)
        } else {
            Err(MarketError::Unavailable)
        }
    }

    /// Streams live updates for `series` and repairs closed bars before
    /// forwarding new events after reconnect. Emits errors before each retry
    /// and stops after a request the provider rejects as invalid.
    fn run_series(&self, series: Series) -> CandleStream {
        let app = self.clone();
        Box::pin(async_stream::stream! {
            let mut bars = BTreeMap::new();
            let mut retry = FIRST_RETRY;
            let grid = Grid::of(&series);
            let Some(current) = grid.floor(app.clock.now_ms()) else {
                yield Err(MarketError::Unavailable);
                return;
            };
            let mut repair_start = grid.shift(current, -1).unwrap_or(current);
            // Bars before the subscription window belong to REST history, not
            // the live stream. Some venues replay a snapshot of older bars on
            // subscribe; forwarding them would move clients backwards in time.
            let stream_floor = repair_start;
            let settle_ms = app.provider.settle_ms(&series.instrument);
            loop {
                let failure = match app.provider.connect(series.clone()).await {
                    Ok(mut upstream) => {
                        let settled = app.clock.now_ms().saturating_sub(settle_ms);
                        let Some(end) = grid.closed_end(settled) else {
                            yield Err(MarketError::Unavailable);
                            break;
                        };
                        let Some(elapsed_bars) = grid.count(repair_start, end) else {
                            yield Err(MarketError::SnapshotRequired);
                            break;
                        };
                        // Keep the recovery interval bounded on stale clients.
                        if elapsed_bars > MAX_BARS {
                            yield Err(MarketError::SnapshotRequired);
                            break;
                        }
                        match app.repair(&series, grid, repair_start, end, elapsed_bars).await {
                            Ok(recovered) => {
                                // Every closed bar before `end` is now present
                                // or proven absent, so a quiet tail such as a
                                // weekend is not repaired again.
                                if let Some(resume) = grid.resume_from(end) {
                                    repair_start = repair_start.max(resume);
                                }
                                for candle in recovered {
                                    if let Some(candle) = record(&mut bars, candle) {
                                        repair_start = repair_start.max(candle.start_ms);
                                        if let Some(touch) = &app.touch {
                                            touch(&candle.instrument_id);
                                        }
                                        yield Ok(candle);
                                    }
                                }
                                loop {
                                    match upstream.next().await {
                                        Some(Ok(candle)) if candle.start_ms < stream_floor => {
                                            retry = FIRST_RETRY;
                                        }
                                        Some(Ok(candle)) => {
                                            retry = FIRST_RETRY;
                                            if let Some(candle) = record(&mut bars, candle) {
                                                repair_start = repair_start.max(candle.start_ms);
                                                if let Some(touch) = &app.touch {
                                                    touch(&candle.instrument_id);
                                                }
                                                yield Ok(candle);
                                            }
                                        }
                                        Some(Err(err)) => break err,
                                        None => break MarketError::Disconnected,
                                    }
                                }
                            }
                            Err(err) => err,
                        }
                    }
                    Err(err) => err,
                };
                if matches!(&failure, MarketError::InvalidRequest(_) | MarketError::NotConfigured(_)) {
                    yield Err(failure);
                    break;
                }
                let delay = if matches!(&failure, MarketError::RateLimited) {
                    Duration::from_secs(60)
                } else {
                    retry
                };
                yield Err(failure);
                tokio::time::sleep(delay).await;
                retry = (2 * retry).min(MAX_RETRY);
            }
        })
    }
}

/// Finds half-open gaps in ascending `candles`.
/// `start` is aligned and `end` bounds the last closed bar's start exclusively.
fn closed_gaps(candles: &[Candle], start: u64, end: u64) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let mut cursor = start;
    for candle in candles
        .iter()
        .filter(|bar| bar.is_final && bar.start_ms < end)
    {
        if candle.start_ms > cursor {
            gaps.push(Gap {
                from_ms: cursor,
                to_ms: candle.start_ms,
            });
        }
        cursor = cursor.max(candle.end_ms);
    }
    if cursor < end {
        gaps.push(Gap {
            from_ms: cursor,
            to_ms: end,
        });
    }
    gaps
}

/// Bar arithmetic of one series: the UTC grid of a continuous market or the
/// session grid of an exchange calendar.
#[derive(Clone, Copy)]
enum Grid {
    /// Continuous market on the UTC grid of the timeframe.
    Utc(Timeframe),
    /// Exchange-listed instrument on its session calendar.
    Sessions(&'static ExchangeCalendar, Timeframe),
}

impl Grid {
    /// Returns the grid of `series`.
    fn of(series: &Series) -> Self {
        match calendar::for_instrument(&series.instrument) {
            Some(calendar) => Self::Sessions(calendar, series.timeframe),
            None => Self::Utc(series.timeframe),
        }
    }

    /// Returns the start of the bar at or before `ts_ms`.
    fn floor(self, ts_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.floor(ts_ms),
            Self::Sessions(calendar, timeframe) => calendar.floor(timeframe, ts_ms),
        }
    }

    /// Moves the bar start `start_ms` by `bars` bars.
    fn shift(self, start_ms: u64, bars: i64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.shift(start_ms, bars),
            Self::Sessions(calendar, timeframe) => calendar.shift(timeframe, start_ms, bars),
        }
    }

    /// Returns the exclusive end of the newest bar closed at `now_ms`.
    fn closed_end(self, now_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.floor(now_ms),
            Self::Sessions(calendar, timeframe) => {
                Some(calendar.closed_through(timeframe, now_ms).0)
            }
        }
    }

    /// Counts the bars opening in `[start_ms, end_ms)`.
    fn count(self, start_ms: u64, end_ms: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.count(start_ms, end_ms),
            Self::Sessions(calendar, timeframe) => {
                Some(calendar.bars_between(timeframe, start_ms, end_ms))
            }
        }
    }

    /// Returns whether a successful `repair` of `[start, end)` may precede
    /// the live updates. A UTC series needs every closed bar, except bars
    /// whose slots lie wholly in the repair's covered spans, such as the
    /// closed-market spans a provider declares. A session series may lack
    /// bars: missing ones the source did not prove quiet stay gaps that
    /// history batches report, so the stream resumes instead of retrying a
    /// source that cannot serve them.
    fn repaired(self, repair: &CandleCoverage, start: u64, end: u64) -> bool {
        match self {
            Self::Utc(_) => repair_complete(&repair.candles, &repair.covered, start, end),
            Self::Sessions(..) => true,
        }
    }

    /// Returns the start of the next repair after one that `repaired`
    /// accepted through `end`: the last closed bar on the UTC grid, or None
    /// on a session grid, whose unproven gaps are fetched again.
    fn resume_from(self, end: u64) -> Option<u64> {
        match self {
            Self::Utc(timeframe) => timeframe.shift(end, -1),
            Self::Sessions(..) => None,
        }
    }
}

/// Checks whether ascending `candles` and the `covered` spans together
/// account for every bar of the closed repair window starting at `start`
/// and ending at `end`, in UTC milliseconds. Each candle must be final, and
/// the time between candles, or before the first or after the last, must
/// lie in one covered span.
fn repair_complete(candles: &[Candle], covered: &[Span], start: u64, end: u64) -> bool {
    let covered = coverage::merge_spans(covered.iter().copied());
    let accounted = |from: u64, to: u64| {
        from >= to || covered.iter().any(|&(low, high)| low <= from && to <= high)
    };
    let mut cursor = start;
    for candle in candles {
        if !candle.is_final || candle.start_ms < cursor || !accounted(cursor, candle.start_ms) {
            return false;
        }
        cursor = candle.end_ms;
    }
    accounted(cursor, end)
}

/// Records `incoming` by its start in a bounded, single-series `bars` map.
/// Returns the new observation when it changes the series.
fn record(bars: &mut BTreeMap<u64, Candle>, incoming: Candle) -> Option<Candle> {
    let start = incoming.start_ms;
    let merged = merge(bars.get(&start), incoming)?;
    bars.insert(start, merged.clone());
    if bars.len() > MAX_BARS as usize {
        bars.pop_first();
    }
    Some(merged)
}

/// Merges `incoming` with the optional `previous` observation of the same bar.
/// Returns a changed candle or None for an identical or superseded update.
pub fn merge(previous: Option<&Candle>, mut incoming: Candle) -> Option<Candle> {
    let Some(old) = previous else {
        return Some(incoming);
    };
    if old.is_final && !incoming.is_final {
        return None;
    }
    if !incoming.is_final
        && (incoming.event_ts_ms.unwrap_or(incoming.received_at_ms)
            < old.event_ts_ms.unwrap_or(old.received_at_ms)
            || incoming.base_volume < old.base_volume)
    {
        return None;
    }
    let same_values = (old.open, old.high, old.low, old.close, old.base_volume)
        == (
            incoming.open,
            incoming.high,
            incoming.low,
            incoming.close,
            incoming.base_volume,
        );
    if same_values && old.is_final == incoming.is_final {
        return None;
    }
    let revision = if old.is_final {
        old.revision.saturating_add(1)
    } else {
        old.revision
    };
    incoming.revision = incoming.revision.max(revision);
    Some(incoming)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::pending,
        sync::atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::Notify;

    /// Fixed clock between the first two one-minute candles.
    struct FixedClock;

    impl Clock for FixedClock {
        /// Returns the UTC milliseconds of the fixed fixture.
        fn now_ms(&self) -> u64 {
            60_001
        }
    }

    /// Provider that records connections and signals when they close.
    #[derive(Default)]
    struct TrackingProvider {
        /// Total upstream connections started.
        opened: AtomicUsize,
        /// Closure notification for the active upstream connection.
        closed: Arc<Notify>,
    }

    /// Signals when the upstream connection is dropped.
    struct ConnectionLease(Arc<Notify>);

    impl Drop for ConnectionLease {
        /// Notifies the test that the provider connection ended.
        fn drop(&mut self) {
            self.0.notify_one();
        }
    }

    impl MarketDataPort for TrackingProvider {
        /// Accepts every instrument at one minute with native updates.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 1,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports fixture history as live Binance REST data for the test.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::BINANCE_REST)
        }

        /// Returns the one confirmed bar in the test recovery window.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async { Ok(vec![bar(true, 100, 60_000)]) })
        }

        /// Opens the test series and emits one provisional bar.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            self.opened.fetch_add(1, Ordering::Relaxed);
            let lease = ConnectionLease(self.closed.clone());
            Box::pin(async move {
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    let _lease = lease;
                    let mut candle = bar(false, 100, 60_001);
                    candle.start_ms = 60_000;
                    candle.end_ms = 120_000;
                    yield Ok(candle);
                    pending::<()>().await;
                });
                Ok(stream)
            })
        }
    }

    /// Builds a candle for merge tests with the requested finality and close.
    fn bar(is_final: bool, close: i32, event_ts_ms: u64) -> Candle {
        Candle {
            instrument_id: "binance:spot:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
            start_ms: 0,
            end_ms: 60_000,
            open: 100.into(),
            high: 110.into(),
            low: 90.into(),
            close: close.into(),
            base_volume: 1.into(),
            quote_turnover: None,
            trade_count: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            is_final,
            revision: 0,
            source: Source::BINANCE_WS,
            feed_state: FeedState::Live,
            received_at_ms: event_ts_ms + 50,
            event_ts_ms: Some(event_ts_ms),
        }
    }

    /// Checks duplicate, stale, final and revised observations of one bar.
    #[test]
    fn merges_closed_bars_without_reopening_them() {
        let live = bar(false, 100, 50_000);
        assert!(merge(Some(&live), bar(false, 101, 49_000)).is_none());
        let closed = merge(Some(&live), bar(true, 100, 60_000)).unwrap();
        assert!(closed.is_final);
        assert_eq!(closed.revision, 0);
        assert!(merge(Some(&closed), bar(false, 101, 61_000)).is_none());
        assert!(merge(Some(&closed), closed.clone()).is_none());
        let revised = merge(Some(&closed), bar(true, 101, 62_000)).unwrap();
        assert_eq!(revised.revision, 1);
    }

    /// Clock ten minutes after the epoch plus one millisecond.
    struct LaterClock;

    impl Clock for LaterClock {
        /// Returns the UTC milliseconds just after the tenth one-minute bar starts.
        fn now_ms(&self) -> u64 {
            600_001
        }
    }

    /// Provider whose stream replays an old closed bar before live updates,
    /// as venues that send a snapshot on subscribe do.
    struct SnapshotProvider;

    impl MarketDataPort for SnapshotProvider {
        /// Accepts every instrument at one minute with native updates.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 1,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports fixture history as live Binance REST data for the test.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::BINANCE_REST)
        }

        /// Returns the closed bar before the current one.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            let mut repaired = bar(true, 100, 599_000);
            repaired.start_ms = 540_000;
            repaired.end_ms = 600_000;
            Box::pin(async move { Ok(vec![repaired]) })
        }

        /// Streams a stale bar from the start of the epoch, then the current bar.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async {
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    yield Ok(bar(true, 90, 59_000));
                    let mut live = bar(false, 101, 600_001);
                    live.start_ms = 600_000;
                    live.end_ms = 660_000;
                    yield Ok(live);
                    pending::<()>().await;
                });
                Ok(stream)
            })
        }
    }

    /// Drops stream bars that start before the subscription window.
    #[tokio::test]
    async fn ignores_snapshot_bars_older_than_the_subscription() {
        let market = Market::new(Arc::new(SnapshotProvider), Arc::new(LaterClock));
        let mut stream = market
            .subscribe(Series {
                instrument: "binance:spot:BTCUSDT".parse().unwrap(),
                timeframe: Timeframe::Minute,
            })
            .unwrap();
        let starts = tokio::time::timeout(Duration::from_secs(2), async {
            let mut starts = Vec::new();
            for _ in 0..2 {
                starts.push(stream.next().await.unwrap().unwrap().start_ms);
            }
            starts
        })
        .await
        .unwrap();
        assert_eq!(starts, [540_000, 600_000]);
    }

    /// Touches the recorder hook for every candle a feed session produces
    /// — the recovered repair bar and the live update — as the Python
    /// service's `on_candle` marks the instrument in use.
    #[tokio::test]
    async fn touches_the_recorder_for_every_produced_candle() {
        let touched = Arc::new(Mutex::new(Vec::new()));
        let sink = touched.clone();
        let market = Market::new(Arc::new(TrackingProvider::default()), Arc::new(FixedClock))
            .with_touch(Arc::new(move |instrument: &Instrument| {
                sink.lock().unwrap().push(instrument.to_string());
            }));
        let mut stream = market
            .subscribe(Series {
                instrument: "binance:spot:BTCUSDT".parse().unwrap(),
                timeframe: Timeframe::Minute,
            })
            .unwrap();
        let starts = tokio::time::timeout(Duration::from_secs(2), async {
            let mut starts = Vec::new();
            for _ in 0..2 {
                starts.push(stream.next().await.unwrap().unwrap().start_ms);
            }
            starts
        })
        .await
        .unwrap();
        assert_eq!(starts, [0, 60_000]);
        assert_eq!(
            *touched.lock().unwrap(),
            ["binance:spot:BTCUSDT", "binance:spot:BTCUSDT"]
        );
    }

    /// Builds a final one-minute bar starting at `start_ms`.
    fn minute(start_ms: u64) -> Candle {
        let mut candle = bar(true, 100, start_ms + 59_000);
        candle.start_ms = start_ms;
        candle.end_ms = start_ms + 60_000;
        candle
    }

    /// Accepts missing bars only where a covered span holds their whole slot.
    #[test]
    fn repair_accepts_only_covered_missing_bars() {
        let bars = [minute(0), minute(240_000)];
        assert!(!repair_complete(&bars, &[], 0, 300_000));
        assert!(repair_complete(&bars, &[(60_000, 240_000)], 0, 300_000));
        assert!(repair_complete(
            &bars,
            &[(60_000, 120_000), (120_000, 240_000)],
            0,
            300_000
        ));
        assert!(!repair_complete(&bars, &[(60_000, 200_000)], 0, 300_000));
        assert!(!repair_complete(&bars, &[(60_000, 240_000)], 0, 360_000));
        assert!(repair_complete(&[], &[(0, 360_000)], 0, 360_000));
        let mut open = minute(0);
        open.is_final = false;
        assert!(!repair_complete(&[open], &[(0, 360_000)], 0, 60_000));
    }

    /// Provider without history bars whose venue declares `closed` spans,
    /// streaming the current bar once.
    struct ClosingProvider {
        /// Spans the venue declares closed.
        closed: Vec<Span>,
        /// History requests answered.
        requests: AtomicUsize,
    }

    impl MarketDataPort for ClosingProvider {
        /// Accepts every instrument at one minute with native updates.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 5_000,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports fixture history as live Binance REST data for the test.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::BINANCE_REST)
        }

        /// Returns no bars, as a venue does while its market is closed.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            self.requests.fetch_add(1, Ordering::SeqCst);
            Box::pin(async { Ok(Vec::new()) })
        }

        /// Streams the bar opening at 540,000 ms, then stays silent.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async {
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    let mut live = minute(540_000);
                    live.is_final = false;
                    yield Ok(live);
                    pending::<()>().await;
                });
                Ok(stream)
            })
        }

        /// Returns the declared closed spans clipped to `[from_ms, to_ms)`.
        fn closed_spans(
            &self,
            _series: &Series,
            from_ms: u64,
            to_ms: u64,
        ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
            let spans = coverage::clip_spans(&self.closed, from_ms, to_ms);
            Some(Box::pin(async move { Ok(spans) }))
        }
    }

    /// Clock just after the ninth one-minute bar starts.
    struct NinthMinute;

    impl Clock for NinthMinute {
        /// Returns the UTC milliseconds just after 540,000.
        fn now_ms(&self) -> u64 {
            540_001
        }
    }

    /// Forwards live bars after a repair whose missing bars the venue
    /// declares closed, and retries one whose missing bars it does not.
    #[tokio::test]
    async fn repairs_across_declared_closures_only() {
        let series = Series {
            instrument: "binance:spot:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let closed = Arc::new(ClosingProvider {
            closed: vec![(0, 600_000)],
            requests: AtomicUsize::new(0),
        });
        let market = Market::new(closed.clone(), Arc::new(NinthMinute));
        let mut stream = market.subscribe(series.clone()).unwrap();
        let live = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(live.start_ms, 540_000);
        assert_eq!(closed.requests.load(Ordering::SeqCst), 1);

        let open = Arc::new(ClosingProvider {
            closed: vec![(0, 300_000)],
            requests: AtomicUsize::new(0),
        });
        let market = Market::new(open, Arc::new(NinthMinute));
        let mut stream = market.subscribe(series).unwrap();
        let failure = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(failure, Err(MarketError::Unavailable)));
    }

    /// Shares one upstream connection and cancels it after the last reader drops.
    #[tokio::test]
    async fn shares_a_series_until_its_last_subscriber_disconnects() {
        let provider = Arc::new(TrackingProvider::default());
        let market = Market::new(provider.clone(), Arc::new(FixedClock));
        let series = Series {
            instrument: "binance:spot:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let mut first = market.subscribe(series.clone()).unwrap();
        let mut second = market.subscribe(series).unwrap();
        tokio::time::timeout(Duration::from_secs(2), async {
            for expected_start in [0, 60_000] {
                let first_candle = first.next().await.unwrap().unwrap();
                assert_eq!(first_candle.start_ms, expected_start);
                assert_eq!(second.next().await.unwrap().unwrap(), first_candle);
            }
            assert_eq!(provider.opened.load(Ordering::Relaxed), 1);
            drop(first);
            assert!(
                tokio::time::timeout(Duration::from_millis(10), provider.closed.notified())
                    .await
                    .is_err()
            );
            drop(second);
            provider.closed.notified().await;
        })
        .await
        .unwrap();
    }

    /// Polled venue whose bar that closed five seconds ago has not settled.
    struct Unsettled;

    impl MarketDataPort for Unsettled {
        /// Serves one-minute bars polled over REST.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 300,
                live: LiveMode::Polling {
                    interval: Duration::from_secs(5),
                },
            })
        }

        /// Reports polled REST data.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Poll, Source::BINANCE_REST)
        }

        /// Returns the polled venues' settle delay.
        fn settle_ms(&self, _instrument: &Instrument) -> u64 {
            POLL_SETTLE_MS
        }

        /// Returns the settled first bar and the unsettled second one.
        fn history(
            &self,
            window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            let mut unsettled = bar(false, 101, 61_000);
            unsettled.start_ms = 60_000;
            unsettled.end_ms = 120_000;
            let rows = [bar(true, 100, 59_000), unsettled]
                .into_iter()
                .filter(|candle| {
                    candle.start_ms >= window.from_ms && candle.start_ms < window.to_ms
                })
                .collect();
            Box::pin(async move { Ok(rows) })
        }

        /// Polls the forming third bar.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async move {
                let mut forming = bar(false, 102, 124_000);
                forming.start_ms = 120_000;
                forming.end_ms = 180_000;
                let stream: CandleStream = Box::pin(async_stream::stream! {
                    yield Ok(forming);
                    pending::<()>().await;
                });
                Ok(stream)
            })
        }
    }

    /// Clock five seconds after the second one-minute bar closed.
    struct JustClosed;

    impl Clock for JustClosed {
        /// Returns 125,000 UTC milliseconds.
        fn now_ms(&self) -> u64 {
            125_000
        }
    }

    /// Serves a bar that has not settled yet as live, not as a gap, and
    /// resumes the polled stream without waiting for it instead of failing
    /// its repair.
    #[tokio::test]
    async fn polled_streams_repair_only_settled_bars() {
        let market = Market::new(Arc::new(Unsettled), Arc::new(JustClosed));
        let series = Series {
            instrument: "binance:spot:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let batch = market
            .history(series.clone(), HistoryQuery::default())
            .await
            .unwrap();
        assert_eq!(batch.candles.len(), 2);
        assert!(!batch.candles[1].is_final);
        assert!(batch.gaps.is_empty() && batch.complete);
        let mut stream = market.subscribe(series).unwrap();
        let first = tokio::time::timeout(Duration::from_secs(2), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(first.start_ms, 120_000);
    }
}
