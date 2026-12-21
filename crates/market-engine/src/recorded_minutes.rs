// SPDX-License-Identifier: MIT
//! Recorded TWSE/TPEx intraday minutes served from the sparse-bar archive.
//!
//! Python's `TaiwanExchangeAdapter` records intraday minutes from snapshots
//! of the exchanges' Market Information System (MIS) and keeps them with
//! their coverage in the sparse-bar archive (`app/bar_archive.py`,
//! `adapters/bar_archive_sql.py`, mirrored store-side by
//! `joseph_market_store::sparse`). The engine never read that archive; this
//! module is the read path, serving the recorded minutes exactly as the
//! Python service does, plus the archive-write rules of the MIS recorder.
//!
//! * [`RecordedMinutes::minutes`] and [`RecordedMinutes::coverage`] read
//!   the stored final 1m bars and their spans as `BarArchive.minutes` and
//!   `BarArchive.coverage` serve them: ascending final candles, `LIVE`
//!   state, disjoint coverage clipped to the range.
//! * [`RecordedMinutes::intraday`] mirrors the adapter's `_intraday`: the
//!   request start floors onto the XTAI grid, one-minute bars serve with
//!   the merged coverage, and longer intraday resolutions aggregate per
//!   grid bar (`candle_bars.aggregate_minutes`): a bar whose minutes mix
//!   source families is skipped and its slot cut out of the coverage.
//! * [`merge_minutes`] mirrors `_mis_minutes`: the live recording wins
//!   over the archive per minute and the coverages unite. Rust has no MIS
//!   recorder yet, so the live layer is empty today; the hook is here for
//!   the recorder.
//! * [`RecordedMinutes::persist_recorded`] and
//!   [`RecordedMinutes::prune_retention`] mirror `persist_recordings` and
//!   `_prune_archive`: coverage shrinks to the whole XTAI minutes it
//!   settles, only final 1m bars inside a written span are stored, and
//!   bars past the retention are pruned.
//!
//! [`RecordedMinutes`] also decorates a [`MarketDataPort`]: it adds the
//! intraday timeframes to the wrapped provider's capabilities (the report
//! feed beneath keeps serving day, week and month), serves intraday
//! history from the archive with the coverage it proves, and delegates
//! everything else. There is no live stream for the recorded minutes
//! until the MIS recorder exists, so `connect` delegates to the wrapped
//! provider, which does not serve intraday series.
//!
//! Provenance: Python stamps recorded MIS bars `twse.mis` and `tpex.mis`,
//! and the contract `Source` grammar has no MIS transport. Decoding maps
//! those two labels onto the venue's REST label — MIS snapshots are
//! polled over HTTP like any REST source — and every other stored label
//! must parse as a contract label. A `Mis` transport in the contracts
//! crate would retire the mapping.

use futures_util::future::BoxFuture;
use joseph_contracts::{
    Candle, FeedState, Instrument, Origin, PriceAdjustment, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError,
    Series, calendar::XTAI, price_basis::Factors, session_bars::aggregate,
};
use joseph_market_store::{
    Span, SparseBar, SparseBarArchive, StoreError, clip_spans, merge_spans, subtract_spans,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
};

/// One minute in milliseconds.
const MINUTE_MS: u64 = 60_000;
/// Provider label the Python MIS recorder stores TWSE minutes under.
pub const TWSE_PROVIDER: &str = "twse.mis";
/// Provider label the Python MIS recorder stores TPEx minutes under.
pub const TPEX_PROVIDER: &str = "tpex.mis";
/// Recorded minutes older than this are pruned, as Python's
/// `ARCHIVE_RETENTION_MS` does (400 UTC days).
pub const ARCHIVE_RETENTION_MS: u64 = 400 * 86_400_000;
/// Intraday resolutions the recorded minutes serve: every minute-and-above
/// timeframe shorter than a session, as Python's `_INTRADAY` lists them.
const INTRADAY: &[Timeframe] = &[
    Timeframe::Minute,
    Timeframe::ThreeMinutes,
    Timeframe::FiveMinutes,
    Timeframe::TenMinutes,
    Timeframe::FifteenMinutes,
    Timeframe::ThirtyMinutes,
    Timeframe::FortyFiveMinutes,
    Timeframe::Hour,
    Timeframe::TwoHours,
    Timeframe::FourHours,
    Timeframe::SixHours,
    Timeframe::EightHours,
    Timeframe::TwelveHours,
];

/// Returns the archive provider label of the venue's MIS recording, or
/// None for a venue that records no intraday minutes.
pub const fn mis_provider(venue: Venue) -> Option<&'static str> {
    match venue {
        Venue::Twse => Some(TWSE_PROVIDER),
        Venue::Tpex => Some(TPEX_PROVIDER),
        _ => None,
    }
}

/// Returns whether `timeframe` is an intraday resolution shorter than a
/// session, which the recorded minutes serve.
pub const fn serves_intraday(timeframe: Timeframe) -> bool {
    !matches!(
        timeframe,
        Timeframe::Second
            | Timeframe::FiveSeconds
            | Timeframe::FifteenSeconds
            | Timeframe::ThirtySeconds
            | Timeframe::Day
            | Timeframe::Week
            | Timeframe::Month
    )
}

/// Decodes a stored bar's source label into the contract label served on
/// the wire: a contract label parses as itself; the two MIS labels Python
/// stamps (the [`TWSE_PROVIDER`] and [`TPEX_PROVIDER`] tokens) map onto
/// the venue's REST label; any other label is an error.
fn recorded_source(label: &str) -> Result<Source, MarketError> {
    if let Ok(source) = label.parse() {
        return Ok(source);
    }
    match label {
        "twse.mis" => Ok(Source::new(Venue::Twse, Transport::Rest)),
        "tpex.mis" => Ok(Source::new(Venue::Tpex, Transport::Rest)),
        _ => Err(MarketError::DataError(
            "stored bar carries a source label outside the contract grammar",
        )),
    }
}

/// Decodes a stored bar into the final, live one-minute candle Python's
/// `bar_archive_sql._candle` serves: the UTC minute grid, the recorded
/// provenance and the taker attribution the store dropped without a
/// volume. Mirrors `SparseBar::to_candle`, which parses the source label
/// strictly.
fn decode(bar: &SparseBar, instrument: &Instrument) -> Result<Candle, MarketError> {
    Ok(Candle {
        instrument_id: instrument.clone(),
        timeframe: Timeframe::Minute,
        start_ms: bar.start_ms,
        end_ms: bar.start_ms.saturating_add(MINUTE_MS),
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        base_volume: bar.base_volume,
        quote_turnover: bar.quote_turnover,
        trade_count: bar.trade_count,
        taker_buy_base_volume: bar.taker_buy_base_volume,
        taker_buy_method: bar.taker_buy_method,
        is_final: true,
        revision: 0,
        source: recorded_source(&bar.source)?,
        feed_state: FeedState::Live,
        received_at_ms: bar.received_at_ms,
        event_ts_ms: bar.event_ts_ms,
    })
}

/// Maps a store failure onto the market error the v1 routes serve: a
/// database failure is unavailable data, an invalid or corrupt row is a
/// data error.
fn store_error(err: StoreError) -> MarketError {
    match err {
        StoreError::Database(_) | StoreError::UnsupportedUrl => MarketError::Unavailable,
        StoreError::Schema(_) => {
            MarketError::DataError("market store schema could not be migrated")
        }
        StoreError::Invalid(_) | StoreError::Corrupt(_) => {
            MarketError::DataError("market store row could not be decoded")
        }
    }
}

/// Converts the archive's spans to the core tuple spans the coverage type
/// carries.
fn core_spans(spans: &[Span]) -> Vec<joseph_market_core::Span> {
    spans
        .iter()
        .map(|span| (span.from_ms, span.to_ms))
        .collect()
}

/// Returns the end of the coverage span holding `ts_ms`, as Python's
/// `candle_bars._span_end` does, or None outside every span.
fn span_end(spans: &[Span], ts_ms: u64) -> Option<u64> {
    spans
        .iter()
        .find(|span| span.from_ms <= ts_ms && ts_ms < span.to_ms)
        .map(|span| span.to_ms)
}

/// Shrinks `span` to the XTAI minutes it settles completely, as Python's
/// `sinopac.whole_minutes(span, grace=False)` does for snapshot bars: the
/// last minute settles at its end, not the closing grace, and a span whose
/// end overshoots a minute gives that minute back. None when no minute
/// lies wholly inside.
pub fn whole_minutes(span: Span) -> Option<Span> {
    let first = XTAI.ceil(Timeframe::Minute, span.from_ms)?;
    let mut last = XTAI.floor(Timeframe::Minute, span.to_ms)?;
    if XTAI.end_of(Timeframe::Minute, last)? > span.to_ms {
        last = XTAI.shift(Timeframe::Minute, last, -1)?;
    }
    let end = XTAI.end_of(Timeframe::Minute, last)?;
    if last < first || end <= first {
        return None;
    }
    Some(Span::new(first, end))
}

/// Unites the stored archive minutes with a live recording layer exactly
/// as Python's `_mis_minutes` does: the live bar wins per minute and the
/// coverages unite, so a reader never sees a quiet minute the recording
/// does not prove.
pub fn merge_minutes(
    stored: &[Candle],
    stored_spans: &[Span],
    live: &[Candle],
    live_spans: &[Span],
) -> (Vec<Candle>, Vec<Span>) {
    let mut by_start: BTreeMap<u64, &Candle> = BTreeMap::new();
    for bar in stored {
        by_start.insert(bar.start_ms, bar);
    }
    for bar in live {
        by_start.insert(bar.start_ms, bar);
    }
    let spans = merge_spans(stored_spans.iter().chain(live_spans.iter()).copied());
    (by_start.into_values().cloned().collect(), spans)
}

/// Aggregates the recorded `minutes` onto the `timeframe` grid of the
/// XTAI calendar exactly as Python's `candle_bars.aggregate_minutes`
/// does: one-minute bars serve as given, a longer resolution folds per
/// grid bar, a bar whose minutes mix source families is skipped and its
/// slot cut out of the coverage, and an aggregate is final once its span
/// has ended within the coverage and every minute is final.
pub fn aggregate_minutes(
    minutes: &[Candle],
    timeframe: Timeframe,
    covered: &[Span],
    now_ms: u64,
) -> Result<(Vec<Candle>, Vec<Span>), MarketError> {
    let spans = merge_spans(covered.iter().copied());
    if timeframe == Timeframe::Minute {
        return Ok((minutes.to_vec(), spans));
    }
    let mut groups: BTreeMap<u64, Vec<Candle>> = BTreeMap::new();
    for bar in minutes {
        if let Some(start) = XTAI.floor(timeframe, bar.start_ms) {
            groups.entry(start).or_default().push(bar.clone());
        }
    }
    let mut out: Vec<Candle> = Vec::new();
    let mut holes: Vec<Span> = Vec::new();
    for (start, group) in groups {
        let families: HashSet<Origin> = group.iter().map(|bar| bar.source.origin()).collect();
        if families.len() > 1 {
            let end = XTAI
                .end_of(timeframe, start)
                .ok_or(MarketError::Unavailable)?;
            holes.push(Span::new(start, end));
            continue;
        }
        let through = span_end(&spans, start).unwrap_or(start);
        out.extend(aggregate(&group, &XTAI, timeframe, now_ms, through, None)?);
    }
    Ok((out, subtract_spans(spans, holes)))
}

/// Keeps the candles of `bars` starting in `[from_ms, to_ms)`, the newest
/// `limit` bars, as Python's `base.clip_range` does: ascending, one per
/// start (the last duplicate wins).
fn clip_window(bars: Vec<Candle>, from_ms: u64, to_ms: u64, limit: u64) -> Vec<Candle> {
    let mut by_start: BTreeMap<u64, Candle> = BTreeMap::new();
    for bar in bars {
        if (from_ms..to_ms).contains(&bar.start_ms) {
            by_start.insert(bar.start_ms, bar);
        }
    }
    let mut ordered: Vec<Candle> = by_start.into_values().collect();
    if limit == 0 {
        return Vec::new();
    }
    ordered.split_off(ordered.len().saturating_sub(limit as usize))
}

/// Serves recorded TWSE/TPEx intraday minutes from the sparse-bar
/// archive, as Python's bar archive serves them.
pub struct RecordedMinutes {
    /// Provider serving the wrapped venue's other timeframes.
    inner: Arc<dyn MarketDataPort>,
    /// Archive of recorded minutes and their coverage.
    archive: Arc<dyn SparseBarArchive>,
    /// UTC clock serving finality and receipt times.
    clock: Arc<dyn Clock>,
    /// Interned timeframe lists with the intraday added, by inner list.
    timeframes: Mutex<HashMap<usize, &'static [Timeframe]>>,
}

impl RecordedMinutes {
    /// Serves `inner`'s venue with the recorded minutes of `archive`,
    /// timestamping data with `clock`.
    pub fn new(
        inner: Arc<dyn MarketDataPort>,
        archive: Arc<dyn SparseBarArchive>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner,
            archive,
            clock,
            timeframes: Mutex::default(),
        }
    }

    /// Returns `native` with the intraday resolutions first, interned so
    /// that one leaked list exists per distinct native list, as
    /// `SecondsBars::with_seconds` interns the seconds.
    fn with_intraday(&self, native: &'static [Timeframe]) -> &'static [Timeframe] {
        let mut lists = self
            .timeframes
            .lock()
            .expect("timeframe lock is never poisoned");
        lists.entry(native.as_ptr() as usize).or_insert_with(|| {
            let mut all: Vec<Timeframe> = INTRADAY.to_vec();
            all.extend(native.iter().filter(|tf| !INTRADAY.contains(tf)));
            Box::leak(all.into_boxed_slice())
        })
    }

    /// Returns whether `series` is an intraday series of a recording
    /// venue the archive serves.
    fn serves(&self, series: &Series) -> bool {
        mis_provider(series.instrument.venue()).is_some() && serves_intraday(series.timeframe)
    }

    /// Returns the recorded final 1m bars of `instrument` stored under
    /// `provider` starting in `[from_ms, to_ms)`, ascending, exactly as
    /// Python's `BarArchive.minutes` serves them.
    pub async fn minutes(
        &self,
        instrument: &Instrument,
        provider: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<Candle>, MarketError> {
        let bars = self
            .archive
            .minutes(instrument, provider, from_ms, to_ms)
            .await
            .map_err(store_error)?;
        bars.iter().map(|bar| decode(bar, instrument)).collect()
    }

    /// Returns the recorded coverage of `instrument` stored under
    /// `provider` overlapping `[from_ms, to_ms)`, clipped to the range,
    /// exactly as Python's `BarArchive.coverage` serves it.
    pub async fn coverage(
        &self,
        instrument: &Instrument,
        provider: &str,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<Vec<Span>, MarketError> {
        self.archive
            .coverage(instrument, provider, from_ms, to_ms)
            .await
            .map_err(store_error)
    }

    /// Returns the recorded intraday bars of `instrument` at `timeframe`
    /// within `[from_ms, to_ms)` with their coverage, mirroring Python's
    /// `_intraday`: the start floors onto the XTAI grid, the archive is
    /// read, and a longer resolution aggregates the minutes per grid bar.
    /// The live recording layer is empty until the MIS recorder exists;
    /// [`merge_minutes`] unites it when it does.
    pub async fn intraday(
        &self,
        instrument: &Instrument,
        timeframe: Timeframe,
        from_ms: u64,
        to_ms: u64,
    ) -> Result<(Vec<Candle>, Vec<Span>), MarketError> {
        let provider = mis_provider(instrument.venue()).ok_or(MarketError::InvalidRequest(
            "venue records no intraday minutes",
        ))?;
        let first = XTAI.floor(timeframe, from_ms).unwrap_or(from_ms);
        let stored = self.minutes(instrument, provider, first, to_ms).await?;
        let covered = self.coverage(instrument, provider, first, to_ms).await?;
        let (bars, covered) = merge_minutes(&stored, &covered, &[], &[]);
        aggregate_minutes(&bars, timeframe, &covered, self.clock.now_ms())
    }

    /// Writes recorded final 1m bars and their coverage to the archive,
    /// mirroring Python's `persist_recordings` write rules: coverage
    /// shrinks to the whole XTAI minutes it settles, only minutes newer
    /// than `since_ms` are written, and a bar is kept only inside a
    /// written span and up to the last written minute. Returns the bars
    /// written. The caller tracks `since_ms` and throttles, as the
    /// recorder does.
    pub async fn persist_recorded(
        &self,
        instrument: &Instrument,
        provider: &str,
        bars: &[SparseBar],
        covered: &[Span],
        since_ms: u64,
    ) -> Result<u64, MarketError> {
        let spans = clip_spans(
            &merge_spans(
                covered
                    .iter()
                    .copied()
                    .filter_map(whole_minutes)
                    .filter(|span| span.to_ms > since_ms),
            ),
            since_ms,
            u64::MAX,
        );
        let Some(last) = spans.last() else {
            return Ok(0);
        };
        let high = last.to_ms;
        let kept: Vec<SparseBar> = bars
            .iter()
            .filter(|bar| {
                span_end(&spans, bar.start_ms).is_some()
                    && bar.start_ms.saturating_add(MINUTE_MS) <= high
            })
            .cloned()
            .collect();
        self.archive
            .put(instrument, provider, &kept, &spans)
            .await
            .map_err(store_error)?;
        Ok(kept.len() as u64)
    }

    /// Deletes recorded bars older than the retention and cuts coverage
    /// there, as Python's daily `_prune_archive` does. Returns the bars
    /// deleted. The caller decides when to run it (Python: once a day).
    pub async fn prune_retention(&self, now_ms: u64) -> Result<u64, MarketError> {
        self.archive
            .prune(now_ms.saturating_sub(ARCHIVE_RETENTION_MS))
            .await
            .map_err(store_error)
    }
}

impl MarketDataPort for RecordedMinutes {
    /// Returns the wrapped provider's capabilities with the intraday
    /// resolutions added: the recorded minutes serve them while the
    /// wrapped provider keeps its own timeframes.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        let capabilities = self.inner.capabilities(instrument)?;
        Ok(Capabilities {
            timeframes: self.with_intraday(capabilities.timeframes),
            history_page: capabilities.history_page,
            live: capabilities.live,
        })
    }

    /// Returns the provenance of recorded intraday batches — live state
    /// over the venue's REST label, as the Python service reports them —
    /// and delegates every other series.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        if self.serves(series) {
            return (
                FeedState::Live,
                Source::new(series.instrument.venue(), Transport::Rest),
            );
        }
        self.inner.history_provenance(series)
    }

    /// Returns the recorded intraday bars of `window`, newest `limit`
    /// kept, or delegates every other series.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            if !self.serves(&window.series) {
                return self.inner.history(window).await;
            }
            let (bars, _) = self
                .intraday(
                    &window.series.instrument,
                    window.series.timeframe,
                    window.from_ms,
                    window.to_ms,
                )
                .await?;
            Ok(clip_window(
                bars,
                window.from_ms,
                window.to_ms,
                window.limit,
            ))
        })
    }

    /// Returns the recorded intraday bars of `window` with the coverage
    /// they prove, complete as Python's MIS fetch reports itself, or
    /// delegates every other series. Bars the limit dropped leave nothing
    /// older than the oldest kept bar covered, as `candle_coverage` does.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<CandleCoverage, MarketError>> {
        Box::pin(async move {
            if !self.serves(&window.series) {
                return self.inner.history_coverage(window).await;
            }
            let (bars, covered) = self
                .intraday(
                    &window.series.instrument,
                    window.series.timeframe,
                    window.from_ms,
                    window.to_ms,
                )
                .await?;
            let total = bars.len();
            let kept = clip_window(bars, window.from_ms, window.to_ms, window.limit);
            let low = if total > window.limit as usize {
                kept.first().map_or(window.to_ms, |bar| bar.start_ms)
            } else {
                window.from_ms
            };
            Ok(CandleCoverage {
                candles: kept,
                covered: core_spans(&clip_spans(&covered, low, window.to_ms)),
                complete: true,
            })
        })
    }

    /// Delegates the live connection: Rust has no MIS recorder, so the
    /// wrapped provider serves every series it serves and an intraday
    /// series stays a reported gap until the recorder exists.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(self.inner.connect(series))
    }

    /// Delegates the closed-market spans to the wrapped provider.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<joseph_market_core::Span>, MarketError>>> {
        self.inner.closed_spans(series, from_ms, to_ms)
    }

    /// Delegates the corporate-action basis to the wrapped provider.
    fn price_adjustment(&self, series: &Series) -> PriceAdjustment {
        self.inner.price_adjustment(series)
    }

    /// Delegates the settle delay to the wrapped provider.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.inner.settle_ms(instrument)
    }

    /// Delegates the daily factors to the wrapped provider.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_contracts::MarketType;
    use joseph_market_core::LiveMode;
    use joseph_market_store::SqlStore;
    use rust_decimal::Decimal;
    use std::time::Duration;

    /// 2026-11-25 09:00 Taipei, a Wednesday session, as the XTAI
    /// calendar tests stamp it.
    const TPE_OPEN: u64 = 1_795_568_400_000;
    /// One UTC day in milliseconds.
    const DAY_MS: u64 = 86_400_000;

    /// Clock fixed at one time.
    struct Fixed(u64);

    impl Clock for Fixed {
        /// Returns the fixed time.
        fn now_ms(&self) -> u64 {
            self.0
        }
    }

    /// Builds a recorded bar starting at `start_ms` closing at `close`,
    /// stamped by the Python MIS recorder.
    fn recorded(start_ms: u64, close: &str) -> SparseBar {
        SparseBar {
            start_ms,
            open: "1.50".parse().unwrap(),
            high: "2".parse().unwrap(),
            low: "1".parse().unwrap(),
            close: close.parse().unwrap(),
            base_volume: "1234.5".parse().unwrap(),
            quote_turnover: None,
            taker_buy_base_volume: None,
            taker_buy_method: None,
            trade_count: Some(3),
            event_ts_ms: None,
            source: "twse.mis".into(),
            received_at_ms: start_ms + 61_000,
        }
    }

    /// Connects an in-memory migrated store.
    async fn archive() -> Arc<SqlStore> {
        let store = SqlStore::connect("sqlite://").await.unwrap();
        store.migrate().await.unwrap();
        Arc::new(store)
    }

    /// Inner provider serving only the daily report timeframes, like
    /// `TaiwanExchange`.
    struct Reports;

    impl MarketDataPort for Reports {
        /// Serves the report timeframes of the two recording venues.
        fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
            match (instrument.venue(), instrument.market_type()) {
                (Venue::Twse | Venue::Tpex, MarketType::Stock | MarketType::Etf) => {
                    Ok(Capabilities {
                        timeframes: &[Timeframe::Day, Timeframe::Week, Timeframe::Month],
                        history_page: 100,
                        live: LiveMode::Polling {
                            interval: Duration::from_secs(60),
                        },
                    })
                }
                _ => Err(MarketError::InvalidRequest("invalid instrument")),
            }
        }

        /// Reports polled REST history.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::new(Venue::Twse, Transport::Rest))
        }

        /// Returns one sentinel daily bar proving delegation.
        fn history(
            &self,
            window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async move {
                Ok(vec![Candle {
                    instrument_id: window.series.instrument.clone(),
                    timeframe: Timeframe::Day,
                    start_ms: window.from_ms,
                    end_ms: window.to_ms,
                    open: Decimal::ONE,
                    high: Decimal::ONE,
                    low: Decimal::ONE,
                    close: Decimal::ONE,
                    base_volume: Decimal::ONE,
                    quote_turnover: None,
                    trade_count: None,
                    taker_buy_base_volume: None,
                    taker_buy_method: None,
                    is_final: true,
                    revision: 0,
                    source: Source::new(Venue::Twse, Transport::Rest),
                    feed_state: FeedState::Live,
                    received_at_ms: window.from_ms,
                    event_ts_ms: None,
                }])
            })
        }

        /// Rejects every live connection, as the report feed does for
        /// intraday series.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async {
                Err(MarketError::InvalidRequest(
                    "timeframe is not offered by the venue",
                ))
            })
        }
    }

    /// Builds the provider serving `inner` with `now`.
    fn provider(archive: Arc<SqlStore>, now: u64) -> RecordedMinutes {
        RecordedMinutes::new(Arc::new(Reports), archive, Arc::new(Fixed(now)))
    }

    /// Serves the recorded minutes the Python bar archive stores, with
    /// the finality, labels and coverage it serves them with.
    #[tokio::test]
    async fn serves_recorded_minutes_like_the_python_archive() {
        let archive = archive().await;
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let bars = vec![
            recorded(TPE_OPEN, "1.50"),
            recorded(TPE_OPEN + MINUTE_MS, "2"),
        ];
        let spans = [Span::new(TPE_OPEN, TPE_OPEN + 2 * MINUTE_MS)];
        archive
            .put(&instrument, TWSE_PROVIDER, &bars, &spans)
            .await
            .unwrap();
        let minutes = provider(archive, TPE_OPEN + DAY_MS);
        let served = minutes
            .minutes(
                &instrument,
                TWSE_PROVIDER,
                TPE_OPEN - MINUTE_MS,
                TPE_OPEN + 3 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(served.len(), 2);
        assert!(served.iter().all(|bar| bar.is_final
            && bar.feed_state == FeedState::Live
            && bar.timeframe == Timeframe::Minute));
        // The MIS label maps onto the venue's REST label; decimals stay exact.
        assert_eq!(served[0].source.to_string(), "twse.rest");
        assert_eq!(served[0].open.to_string(), "1.5");
        assert_eq!(served[1].close, Decimal::from(2));
        assert_eq!(served[0].end_ms, TPE_OPEN + MINUTE_MS);
        let covered = minutes
            .coverage(
                &instrument,
                TWSE_PROVIDER,
                TPE_OPEN - MINUTE_MS,
                TPE_OPEN + MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(covered, vec![Span::new(TPE_OPEN, TPE_OPEN + MINUTE_MS)]);
        // Another provider's window reads nothing.
        assert!(
            minutes
                .minutes(
                    &instrument,
                    TPEX_PROVIDER,
                    TPE_OPEN,
                    TPE_OPEN + 2 * MINUTE_MS
                )
                .await
                .unwrap()
                .is_empty()
        );
    }

    /// Folds the recorded minutes onto the XTAI grid: a covered group
    /// final, a partially covered one open, as Python's aggregation
    /// reports them.
    #[tokio::test]
    async fn aggregates_recorded_minutes_on_the_xtai_grid() {
        let archive = archive().await;
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let bars: Vec<SparseBar> = (0..5)
            .map(|index| recorded(TPE_OPEN + index * MINUTE_MS, "1"))
            .collect();
        archive
            .put(
                &instrument,
                TWSE_PROVIDER,
                &bars,
                &[Span::new(TPE_OPEN, TPE_OPEN + 5 * MINUTE_MS)],
            )
            .await
            .unwrap();
        let minutes = provider(archive, TPE_OPEN + DAY_MS);
        let (five, covered) = minutes
            .intraday(
                &instrument,
                Timeframe::FiveMinutes,
                TPE_OPEN,
                TPE_OPEN + 60 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(five.len(), 1);
        assert_eq!(
            (five[0].start_ms, five[0].end_ms),
            (TPE_OPEN, TPE_OPEN + 5 * MINUTE_MS)
        );
        assert_eq!(five[0].base_volume.to_string(), "6172.5");
        assert!(five[0].is_final);
        assert_eq!(five[0].source.to_string(), "twse.rest");
        assert_eq!(covered, vec![Span::new(TPE_OPEN, TPE_OPEN + 5 * MINUTE_MS)]);
        // The hour holds the five minutes but coverage proves only them.
        let (hour, _) = minutes
            .intraday(
                &instrument,
                Timeframe::Hour,
                TPE_OPEN,
                TPE_OPEN + 60 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(hour.len(), 1);
        assert!(!hour[0].is_final);
        // A venue that records no minutes is rejected.
        let other: Instrument = "binance:spot:BTC-USD".parse().unwrap();
        assert!(matches!(
            minutes
                .intraday(&other, Timeframe::Minute, TPE_OPEN, TPE_OPEN + MINUTE_MS)
                .await,
            Err(MarketError::InvalidRequest(_))
        ));
    }

    /// Skips a grid bar whose minutes mix source families and cuts its
    /// slot out of the coverage, as `aggregate_minutes` does.
    #[test]
    fn skips_a_group_mixing_source_families() {
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let mut foreign = recorded(TPE_OPEN + 3 * MINUTE_MS, "1");
        foreign.source = "lighter.ws".into();
        let minutes = vec![
            decode(&recorded(TPE_OPEN, "1"), &instrument).unwrap(),
            decode(&recorded(TPE_OPEN + MINUTE_MS, "1"), &instrument).unwrap(),
            decode(&foreign, &instrument).unwrap(),
        ];
        let covered = [Span::new(TPE_OPEN, TPE_OPEN + 10 * MINUTE_MS)];
        let (out, spans) = aggregate_minutes(
            &minutes,
            Timeframe::FiveMinutes,
            &covered,
            TPE_OPEN + DAY_MS,
        )
        .unwrap();
        assert!(out.is_empty());
        assert_eq!(
            spans,
            vec![Span::new(
                TPE_OPEN + 5 * MINUTE_MS,
                TPE_OPEN + 10 * MINUTE_MS
            )]
        );
        // One minute never wholly inside a span settles nothing.
        assert_eq!(
            whole_minutes(Span::new(TPE_OPEN + 30_000, TPE_OPEN + MINUTE_MS)),
            None
        );
        assert_eq!(
            whole_minutes(Span::new(TPE_OPEN + 30_000, TPE_OPEN + 2 * MINUTE_MS)),
            Some(Span::new(TPE_OPEN + MINUTE_MS, TPE_OPEN + 2 * MINUTE_MS))
        );
    }

    /// Unites the live recording with the archive per minute, as
    /// `_mis_minutes` does.
    #[test]
    fn live_minutes_win_over_the_archive() {
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let stored = vec![decode(&recorded(TPE_OPEN, "1"), &instrument).unwrap()];
        let mut live = recorded(TPE_OPEN, "2");
        live.source = "twse.rest".into();
        let live = vec![
            decode(&live, &instrument).unwrap(),
            decode(&recorded(TPE_OPEN + MINUTE_MS, "3"), &instrument).unwrap(),
        ];
        let (bars, spans) = merge_minutes(
            &stored,
            &[Span::new(TPE_OPEN, TPE_OPEN + MINUTE_MS)],
            &live,
            &[Span::new(TPE_OPEN + MINUTE_MS, TPE_OPEN + 2 * MINUTE_MS)],
        );
        assert_eq!(bars.len(), 2);
        assert_eq!(bars[0].close, Decimal::from(2));
        assert_eq!(bars[1].close, Decimal::from(3));
        assert_eq!(spans, vec![Span::new(TPE_OPEN, TPE_OPEN + 2 * MINUTE_MS)]);
    }

    /// Writes only whole-minute coverage and the bars inside it, honours
    /// `since_ms` and prunes past the retention, as the Python recorder
    /// does.
    #[tokio::test]
    async fn persists_recordings_like_the_python_recorder() {
        let archive = archive().await;
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let minutes = provider(archive.clone(), TPE_OPEN + DAY_MS);
        // Coverage starts inside a minute: only the 09:01 minute settles.
        let covered = [Span::new(TPE_OPEN + 30_000, TPE_OPEN + 2 * MINUTE_MS)];
        let written = minutes
            .persist_recorded(
                &instrument,
                TWSE_PROVIDER,
                &[recorded(TPE_OPEN, "1"), recorded(TPE_OPEN + MINUTE_MS, "2")],
                &covered,
                0,
            )
            .await
            .unwrap();
        assert_eq!(written, 1);
        let stored = minutes
            .minutes(
                &instrument,
                TWSE_PROVIDER,
                TPE_OPEN,
                TPE_OPEN + 3 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].start_ms, TPE_OPEN + MINUTE_MS);
        // A minute at `since_ms` itself is already written; older bars stay.
        let written = minutes
            .persist_recorded(
                &instrument,
                TWSE_PROVIDER,
                &[recorded(TPE_OPEN + MINUTE_MS, "9")],
                &[Span::new(TPE_OPEN + MINUTE_MS, TPE_OPEN + 2 * MINUTE_MS)],
                TPE_OPEN + 2 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(written, 0);
        // The next minute writes again.
        let written = minutes
            .persist_recorded(
                &instrument,
                TWSE_PROVIDER,
                &[recorded(TPE_OPEN + 2 * MINUTE_MS, "3")],
                &[Span::new(
                    TPE_OPEN + 2 * MINUTE_MS,
                    TPE_OPEN + 3 * MINUTE_MS,
                )],
                TPE_OPEN + 2 * MINUTE_MS,
            )
            .await
            .unwrap();
        assert_eq!(written, 1);
        // Pruning drops the bars past the 400-day retention.
        assert_eq!(
            minutes
                .prune_retention(TPE_OPEN + 401 * DAY_MS)
                .await
                .unwrap(),
            2
        );
    }

    /// Adds the intraday resolutions to the report feed's capabilities,
    /// serves intraday history from the archive and delegates the rest.
    #[tokio::test]
    async fn decorates_the_report_feed_with_recorded_minutes() {
        let archive = archive().await;
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        let bars = vec![recorded(TPE_OPEN, "1"), recorded(TPE_OPEN + MINUTE_MS, "2")];
        archive
            .put(
                &instrument,
                TWSE_PROVIDER,
                &bars,
                &[Span::new(TPE_OPEN, TPE_OPEN + 2 * MINUTE_MS)],
            )
            .await
            .unwrap();
        let port = provider(archive, TPE_OPEN + DAY_MS);
        let caps = port.capabilities(&instrument).unwrap();
        assert!(caps.timeframes.contains(&Timeframe::TenMinutes));
        assert!(caps.timeframes.contains(&Timeframe::Day));
        assert!(caps.timeframes.contains(&Timeframe::Month));
        let minute = Series {
            instrument: instrument.clone(),
            timeframe: Timeframe::Minute,
        };
        assert!(port.validate(&minute).is_ok());
        assert!(
            port.validate(&Series {
                timeframe: Timeframe::Second,
                ..minute.clone()
            })
            .is_err()
        );
        let window = |timeframe, limit| HistoryWindow {
            series: Series {
                instrument: instrument.clone(),
                timeframe,
            },
            from_ms: TPE_OPEN,
            to_ms: TPE_OPEN + 60 * MINUTE_MS,
            limit,
        };
        let rows = port.history(window(Timeframe::Minute, 500)).await.unwrap();
        assert_eq!(rows.len(), 2);
        // The limit keeps the newest bars and the coverage only theirs.
        let coverage = port
            .history_coverage(window(Timeframe::Minute, 1))
            .await
            .unwrap();
        assert_eq!(coverage.candles.len(), 1);
        assert_eq!(coverage.candles[0].start_ms, TPE_OPEN + MINUTE_MS);
        assert!(coverage.complete);
        assert_eq!(
            coverage.covered,
            vec![(TPE_OPEN + MINUTE_MS, TPE_OPEN + 2 * MINUTE_MS)]
        );
        // Daily bars delegate to the report feed.
        let daily = port.history(window(Timeframe::Day, 500)).await.unwrap();
        assert_eq!(daily.len(), 1);
        assert_eq!(daily[0].timeframe, Timeframe::Day);
        // Provenance: recorded intraday batches are live over REST.
        assert_eq!(
            port.history_provenance(&minute),
            (FeedState::Live, Source::new(Venue::Twse, Transport::Rest))
        );
        // A venue the archive does not record stays the inner's.
        let other: Instrument = "binance:spot:BTC-USD".parse().unwrap();
        assert!(port.capabilities(&other).is_err());
    }
}
