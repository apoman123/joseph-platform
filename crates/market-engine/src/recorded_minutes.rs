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
//!   over the archive per minute and the coverages unite. The [`MisRecorder`]
//!   in this module feeds that live layer: every intraday read watches the
//!   instrument and merges the recording's bars and coverage over the
//!   archive.
//! * [`RecordedMinutes::persist_recorded`] and
//!   [`RecordedMinutes::prune_retention`] mirror `persist_recordings` and
//!   `_prune_archive`: coverage shrinks to the whole XTAI minutes it
//!   settles, only final 1m bars inside a written span are stored, and
//!   bars past the retention are pruned.
//! * [`MisRecorder`] mirrors the adapter's recorder half: it watches the
//!   codes an intraday read asks for, polls the exchanges' MIS during the
//!   recording windows, builds the minute bars from the snapshots
//!   ([`joseph_market_feeds::mis_bars::MisBarBuilder`]) and persists the
//!   final ones with their coverage into the archive, throttled and
//!   isolated like Python's `persist_recordings`.
//!
//! [`RecordedMinutes`] also decorates a [`MarketDataPort`]: it adds the
//! intraday timeframes to the wrapped provider's capabilities (the report
//! feed beneath keeps serving day, week and month), serves intraday
//! history from the archive with the coverage it proves, and delegates
//! everything else. Python serves the recorded minutes by REST polling —
//! the feed router falls back to polling for the kline timeframes, never
//! by a native stream — so `connect` delegates to the wrapped provider,
//! which does not serve intraday series.
//!
//! Provenance: Python stamps recorded MIS bars `twse.mis` and `tpex.mis`,
//! and the contract grammar carries them as the `Mis` transport, so every
//! stored label parses as a contract label and serves unchanged.

use futures_util::future::BoxFuture;
use jiff::civil::Date;
use joseph_contracts::{
    Candle, FeedState, Instrument, Origin, PriceAdjustment, Source, Timeframe, Transport, Venue,
};
use joseph_market_core::{
    CandleCoverage, CandleStream, Capabilities, Clock, HistoryWindow, MarketDataPort, MarketError,
    Series, calendar::XTAI, price_basis::Factors, session_bars::aggregate,
};
use joseph_market_feeds::{
    mis::{
        MIS_BATCH, MIS_CACHE_MS, MIS_COALESCE, MIS_MARKET, MIS_MARKET_OTC, MIS_PACE, MIS_URL,
        MisClient, MisPacer, MisQuote,
    },
    mis_bars::MisBarBuilder,
};
use joseph_market_store::{
    Span, SparseBar, SparseBarArchive, StoreError, clip_spans, merge_spans, subtract_spans,
};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};
use tokio::task::JoinHandle;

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
/// the wire: every stored label parses as a contract label — the MIS
/// labels Python stamps (the [`TWSE_PROVIDER`] and [`TPEX_PROVIDER`]
/// tokens) included — and anything else is an error.
fn recorded_source(label: &str) -> Result<Source, MarketError> {
    label.parse().map_err(|_| {
        MarketError::DataError("stored bar carries a source label outside the contract grammar")
    })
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
    /// MIS recorder feeding the live layer, when one is attached.
    recorder: Option<Arc<MisRecorder>>,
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
            recorder: None,
        }
    }

    /// Attaches the MIS recorder whose live bars merge over the archive,
    /// as Python's `_mis_minutes` merges the adapter's builders.
    pub fn with_recorder(mut self, recorder: Arc<MisRecorder>) -> Self {
        self.recorder = Some(recorder);
        self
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
    /// An attached [`MisRecorder`] feeds the live layer: every intraday
    /// read watches the instrument — as Python's `fetch_candle_coverage`
    /// does — and [`merge_minutes`] unites the recording's bars and
    /// coverage over the archive.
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
        let now = self.clock.now_ms();
        let (live, live_spans) = match &self.recorder {
            Some(recorder) => {
                recorder.watch(instrument);
                recorder.live_minutes(instrument, first, to_ms, now)
            }
            None => (Vec::new(), Vec::new()),
        };
        let stored = self.minutes(instrument, provider, first, to_ms).await?;
        let covered = self.coverage(instrument, provider, first, to_ms).await?;
        let (bars, covered) = merge_minutes(&stored, &covered, &live, &live_spans);
        aggregate_minutes(&bars, timeframe, &covered, now)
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

/// A code is recorded until this long after the last request for it.
const WATCH_TTL_MS: u64 = 30 * 60_000;
/// Recording starts this long before a session opens.
const PRE_OPEN_MS: u64 = 5 * 60_000;
/// Recording continues this long after a session closes.
const POST_CLOSE_MS: u64 = 2 * 60_000;
/// Default pause between recorder passes.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_secs(5);
/// MIS recordings are written to the bar archive at most this often.
const PERSIST_EVERY_MS: u64 = 60_000;
/// Delay before polling resumes when no session is left in the lookahead.
const IDLE_WINDOW_MS: u64 = 3_600_000;
/// Sessions behind `now` the recording window scans.
const SESSION_LOOKBACK_MS: u64 = 86_400_000;
/// Sessions ahead of `now` the recording window scans (15 days).
const SESSION_LOOKAHEAD_MS: u64 = 15 * 86_400_000;

/// Returns the recorder slot of `venue` (TWSE 0, TPEx 1), or None for a
/// venue that records no intraday minutes.
const fn recorder_slot(venue: Venue) -> Option<usize> {
    match venue {
        Venue::Twse => Some(0),
        Venue::Tpex => Some(1),
        _ => None,
    }
}

/// Returns the log label of the recorder slot.
const fn venue_label(slot: usize) -> &'static str {
    match slot {
        0 => "twse",
        _ => "tpex",
    }
}

/// Returns the MIS market prefix of the recorder slot.
const fn mis_market(slot: usize) -> &'static str {
    match slot {
        0 => MIS_MARKET,
        _ => MIS_MARKET_OTC,
    }
}

/// Locks the recorder state, recovering the data of a panicked holder.
fn recorder_lock(state: &Mutex<MisRecorderState>) -> MutexGuard<'_, MisRecorderState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One code's pending archive write, planned under the lock so the
/// archive I/O happens outside it.
struct PersistPlan {
    /// Security code.
    code: String,
    /// Instrument the bars belong to.
    instrument: Instrument,
    /// Provider label the bars are stored under.
    provider: &'static str,
    /// Final bars inside the written spans.
    bars: Vec<SparseBar>,
    /// Written coverage spans.
    spans: Vec<Span>,
    /// Last written minute end; the next write resumes after it.
    high: u64,
}

/// Converts a recorded candle into the archive bar Python's
/// `bar_archive_sql._row` stores: the source label travels as written and
/// the store cuts it to its width.
fn recorded_bar(bar: &Candle) -> SparseBar {
    SparseBar {
        start_ms: bar.start_ms,
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        base_volume: bar.base_volume,
        quote_turnover: bar.quote_turnover,
        taker_buy_base_volume: bar.taker_buy_base_volume,
        taker_buy_method: bar.taker_buy_method,
        trade_count: bar.trade_count,
        event_ts_ms: bar.event_ts_ms,
        source: bar.source.to_string(),
        received_at_ms: bar.received_at_ms,
    }
}

/// State of the recorder behind its lock; no await happens under it.
struct MisRecorderState {
    /// Codes watched per venue slot, with the last request time.
    watch: [BTreeMap<String, u64>; 2],
    /// Bar builders per venue slot, by code.
    builders: [BTreeMap<String, MisBarBuilder>; 2],
    /// Last written minute end per code, per slot.
    persisted: [HashMap<String, u64>; 2],
    /// Last write time per code, per slot.
    persisted_at: [HashMap<String, u64>; 2],
    /// Taipei day the archive was last pruned, per slot.
    pruned_day: [Option<Date>; 2],
    /// Poller task per slot.
    pollers: [Option<JoinHandle<()>>; 2],
}

/// Everything the recorder's poll tasks need, shared with the recorder.
struct MisRecorderInner {
    /// UTC clock stamping watch times and windows.
    clock: Arc<dyn Clock>,
    /// Archive the final minutes are stored in.
    archive: Arc<dyn SparseBarArchive>,
    /// Shared pace of the MIS host.
    pacer: Arc<MisPacer>,
    /// Origin of the MIS host.
    origin: String,
    /// Symbols per request.
    batch: usize,
    /// Reuse window per symbol, in milliseconds.
    cache_ms: u64,
    /// Window in which concurrent callers join one round.
    coalesce: Duration,
    /// Pause between recorder passes.
    poll_interval: Duration,
    /// One MIS client per recording venue.
    clients: [MisClient; 2],
    /// Recorder state.
    state: Mutex<MisRecorderState>,
}

/// Records TWSE/TPEx intraday minutes from MIS snapshots.
///
/// Mirrors the recorder half of Python's `TaiwanExchangeAdapter`: it
/// watches the codes an intraday read asks for, polls MIS for them during
/// the recording windows (five minutes before the open to two minutes
/// after the close), builds minute bars from the snapshots
/// ([`MisBarBuilder`]) and persists the final ones with their coverage
/// into the archive, at most once a minute per code. Archive failures
/// never stop the recording.
pub struct MisRecorder {
    /// Shared state with the poll tasks.
    inner: MisRecorderInner,
}

impl MisRecorder {
    /// Records into `archive`, timestamping with `clock`, at the Python
    /// defaults: the shared MIS pace, the 4 s cache, the 40-symbol batch
    /// and the 5 s poll interval.
    pub fn new(
        archive: Arc<dyn SparseBarArchive>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        let pacer = Arc::new(MisPacer::new(MIS_PACE));
        let clients = [
            MisClient::new(
                MIS_URL,
                clock.clone(),
                MIS_MARKET,
                pacer.clone(),
                MIS_BATCH,
                MIS_CACHE_MS,
                MIS_COALESCE,
            )?,
            MisClient::new(
                MIS_URL,
                clock.clone(),
                MIS_MARKET_OTC,
                pacer.clone(),
                MIS_BATCH,
                MIS_CACHE_MS,
                MIS_COALESCE,
            )?,
        ];
        Ok(Self {
            inner: MisRecorderInner {
                clock,
                archive,
                pacer,
                origin: MIS_URL.to_owned(),
                batch: MIS_BATCH,
                cache_ms: MIS_CACHE_MS,
                coalesce: MIS_COALESCE,
                poll_interval: DEFAULT_POLL_INTERVAL,
                clients,
                state: Mutex::new(MisRecorderState {
                    watch: [BTreeMap::new(), BTreeMap::new()],
                    builders: [BTreeMap::new(), BTreeMap::new()],
                    persisted: [HashMap::new(), HashMap::new()],
                    persisted_at: [HashMap::new(), HashMap::new()],
                    pruned_day: [None, None],
                    pollers: [None, None],
                }),
            },
        })
    }

    /// Points both venue clients at `origin`, as a test points them at a
    /// mock MIS. Construction-time only.
    pub fn with_mis_origin(mut self, origin: &str) -> Self {
        self.inner.origin = origin.to_owned();
        self.rebuild_clients();
        self
    }

    /// Paces both venue clients with `pacer`; tests inject a zero gap.
    pub fn with_pacer(mut self, pacer: Arc<MisPacer>) -> Self {
        self.inner.pacer = pacer;
        self.rebuild_clients();
        self
    }

    /// Requests at most `batch` symbols each.
    pub fn with_batch(mut self, batch: usize) -> Self {
        self.inner.batch = batch;
        self.rebuild_clients();
        self
    }

    /// Serves a symbol from memory for `cache_ms`.
    pub fn with_cache_ms(mut self, cache_ms: u64) -> Self {
        self.inner.cache_ms = cache_ms;
        self.rebuild_clients();
        self
    }

    /// Lets callers arriving within `coalesce` join one round.
    pub fn with_coalesce(mut self, coalesce: Duration) -> Self {
        self.inner.coalesce = coalesce;
        self.rebuild_clients();
        self
    }

    /// Pauses `interval` between recorder passes; tests poll faster.
    pub fn with_poll_interval(mut self, interval: Duration) -> Self {
        self.inner.poll_interval = interval;
        self
    }

    /// Rebuilds the venue clients from the current shaping settings.
    fn rebuild_clients(&mut self) {
        let inner = &self.inner;
        let clients = [
            MisClient::new(
                &inner.origin,
                inner.clock.clone(),
                mis_market(0),
                inner.pacer.clone(),
                inner.batch,
                inner.cache_ms,
                inner.coalesce,
            )
            .expect("the HTTP client built once already"),
            MisClient::new(
                &inner.origin,
                inner.clock.clone(),
                mis_market(1),
                inner.pacer.clone(),
                inner.batch,
                inner.cache_ms,
                inner.coalesce,
            )
            .expect("the HTTP client built once already"),
        ];
        self.inner.clients = clients;
    }

    /// Records interest in `instrument` so the recorder polls it, as
    /// Python's `watch` does: the code is kept until the watch TTL elapses
    /// and the poll task starts when it is not running. Instruments of
    /// other venues are ignored — the recorder serves the two exchanges.
    pub fn watch(self: &Arc<Self>, instrument: &Instrument) {
        let Some(slot) = recorder_slot(instrument.venue()) else {
            return;
        };
        let code = instrument.venue_market_id().to_owned();
        let now = self.inner.clock.now_ms();
        let mut state = recorder_lock(&self.inner.state);
        state.watch[slot].insert(code.clone(), now);
        state.builders[slot].entry(code).or_insert_with(|| {
            let source = Source::new(instrument.venue(), Transport::Mis);
            MisBarBuilder::new(instrument.clone(), source)
        });
        let spawn = state.pollers[slot]
            .as_ref()
            .is_none_or(|handle| handle.is_finished());
        if spawn {
            let recorder = self.clone();
            state.pollers[slot] = Some(tokio::spawn(poll_loop(recorder, slot)));
        }
    }

    /// Applies MIS quotes to the recorded bars, as Python's `ingest` does.
    /// Quotes of codes nobody watches are skipped. Returns the snapshots
    /// applied.
    pub fn ingest(&self, venue: Venue, quotes: impl IntoIterator<Item = MisQuote>) -> usize {
        let Some(slot) = recorder_slot(venue) else {
            return 0;
        };
        self.ingest_slot(slot, quotes)
    }

    /// Applies MIS quotes to one venue's builders.
    fn ingest_slot(&self, slot: usize, quotes: impl IntoIterator<Item = MisQuote>) -> usize {
        let mut state = recorder_lock(&self.inner.state);
        let mut applied = 0u64;
        for quote in quotes {
            let Some(builder) = state.builders[slot].get_mut(&quote.code) else {
                continue;
            };
            let before = builder.applied();
            builder.apply(&quote.snapshot);
            applied += builder.applied() - before;
        }
        applied as usize
    }

    /// Polls every watched code of `venue` once, as Python's `poll_once`
    /// does: codes nobody requested for the watch TTL are dropped first,
    /// and the recordings are then written to the archive when due.
    /// Returns the snapshots applied.
    pub async fn poll_once(&self, venue: Venue) -> Result<usize, MarketError> {
        let Some(slot) = recorder_slot(venue) else {
            return Ok(0);
        };
        self.poll_slot(slot).await
    }

    /// Polls one venue's watched codes once.
    async fn poll_slot(&self, slot: usize) -> Result<usize, MarketError> {
        let now = self.inner.clock.now_ms();
        let codes: Vec<String> = {
            let mut state = recorder_lock(&self.inner.state);
            let watch = &mut state.watch[slot];
            watch.retain(|_, at| now.saturating_sub(*at) <= WATCH_TTL_MS);
            if watch.is_empty() {
                return Ok(0);
            }
            watch.keys().cloned().collect()
        };
        let quotes = self.inner.clients[slot].quotes(&codes).await?;
        let applied = self.ingest_slot(slot, quotes.into_values());
        self.persist_slot(slot, now, false).await;
        Ok(applied)
    }

    /// Writes recorded final minutes and their coverage to the archive,
    /// as Python's `persist_recordings` does: only whole minutes inside
    /// the recording's coverage are written, together with every final bar
    /// there, at most [`PERSIST_EVERY_MS`] per code unless `force`. A
    /// failing archive write never stops the recording. Returns the bars
    /// written.
    pub async fn persist_recordings(&self, venue: Venue, now_ms: u64, force: bool) -> u64 {
        let Some(slot) = recorder_slot(venue) else {
            return 0;
        };
        self.persist_slot(slot, now_ms, force).await
    }

    /// Persists one venue's builders.
    async fn persist_slot(&self, slot: usize, now_ms: u64, force: bool) -> u64 {
        let provider = match slot {
            0 => TWSE_PROVIDER,
            _ => TPEX_PROVIDER,
        };
        let plans: Vec<PersistPlan> = {
            let mut state = recorder_lock(&self.inner.state);
            let MisRecorderState {
                watch: _,
                builders,
                persisted,
                persisted_at,
                pruned_day: _,
                pollers: _,
            } = &mut *state;
            let mut plans = Vec::new();
            for (code, builder) in builders[slot].iter_mut() {
                let last_at = persisted_at[slot].get(code).copied().unwrap_or(0);
                if !force && now_ms.saturating_sub(last_at) < PERSIST_EVERY_MS {
                    continue;
                }
                persisted_at[slot].insert(code.clone(), now_ms);
                let since = persisted[slot].get(code).copied().unwrap_or(0);
                let aligned: Vec<Span> = builder
                    .coverage()
                    .into_iter()
                    .map(|(from_ms, to_ms)| Span::new(from_ms, to_ms))
                    .filter_map(whole_minutes)
                    .filter(|span| span.to_ms > since)
                    .collect();
                let spans = clip_spans(&aligned, since, u64::MAX);
                let Some(last) = spans.last() else {
                    continue;
                };
                let (low, high) = (spans[0].from_ms, last.to_ms);
                let bars: Vec<SparseBar> = builder
                    .bars(low, high, now_ms)
                    .into_iter()
                    .filter(|bar| {
                        bar.is_final
                            && span_end(&spans, bar.start_ms).is_some()
                            && bar.end_ms <= high
                    })
                    .map(|bar| recorded_bar(&bar))
                    .collect();
                plans.push(PersistPlan {
                    code: code.clone(),
                    instrument: builder.instrument().clone(),
                    provider,
                    bars,
                    spans,
                    high,
                });
            }
            plans
        };
        let mut written = 0;
        for plan in plans {
            // Isolation point: a failing archive write must not stop
            // recording, as Python's catches and logs.
            match self
                .inner
                .archive
                .put(&plan.instrument, plan.provider, &plan.bars, &plan.spans)
                .await
            {
                Ok(()) => {
                    recorder_lock(&self.inner.state).persisted[slot].insert(plan.code, plan.high);
                    written += plan.bars.len() as u64;
                }
                Err(err) => {
                    eprintln!(
                        "{}: archiving recorded bars failed: {err}",
                        venue_label(slot)
                    );
                }
            }
        }
        self.prune_slot(slot, now_ms).await;
        written
    }

    /// Prunes archived bars past the retention once a Taipei day, as
    /// Python's `_prune_archive` does. A failing prune never stops the
    /// recording.
    async fn prune_slot(&self, slot: usize, now_ms: u64) {
        let today = XTAI.local_day(now_ms);
        {
            let mut state = recorder_lock(&self.inner.state);
            if state.pruned_day[slot] == today {
                return;
            }
            state.pruned_day[slot] = today;
        }
        // Isolation point: a failing prune must not stop recording.
        if let Err(err) = self
            .inner
            .archive
            .prune(now_ms.saturating_sub(ARCHIVE_RETENTION_MS))
            .await
        {
            eprintln!("bar archive prune failed: {err}");
        }
    }

    /// Returns milliseconds until the next recording window (0 if in), as
    /// Python's `_recording_window` does: an hour when no session is left
    /// in the next 15 days.
    pub fn recording_window(&self, now_ms: u64) -> u64 {
        for session in XTAI.sessions(
            now_ms.saturating_sub(SESSION_LOOKBACK_MS),
            now_ms.saturating_add(SESSION_LOOKAHEAD_MS),
        ) {
            let start = session.open_ms.saturating_sub(PRE_OPEN_MS);
            let stop = session.close_ms.saturating_add(POST_CLOSE_MS);
            if now_ms < stop {
                return start.saturating_sub(now_ms);
            }
        }
        IDLE_WINDOW_MS
    }

    /// Returns the live recorded minutes of `instrument` starting in
    /// `[start_ms, end_ms)` at `now_ms` with the coverage they prove, as
    /// Python's `_mis_minutes` reads the builder. Empty before the
    /// instrument is watched.
    pub fn live_minutes(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        now_ms: u64,
    ) -> (Vec<Candle>, Vec<Span>) {
        let Some(slot) = recorder_slot(instrument.venue()) else {
            return (Vec::new(), Vec::new());
        };
        let code = instrument.venue_market_id();
        let state = recorder_lock(&self.inner.state);
        let Some(builder) = state.builders[slot].get(code) else {
            return (Vec::new(), Vec::new());
        };
        let bars = builder.bars(start_ms, end_ms, now_ms);
        let covered = builder
            .coverage()
            .into_iter()
            .map(|(from_ms, to_ms)| Span::new(from_ms, to_ms))
            .collect();
        (bars, covered)
    }

    /// Stops the recorder, as Python's `close` does: the watches clear,
    /// the poll tasks cancel and the recordings are force-written to the
    /// archive.
    pub async fn stop(&self) {
        let pollers: Vec<JoinHandle<()>> = {
            let mut state = recorder_lock(&self.inner.state);
            for watch in &mut state.watch {
                watch.clear();
            }
            state
                .pollers
                .iter_mut()
                .filter_map(|handle| handle.take())
                .collect()
        };
        for handle in &pollers {
            handle.abort();
        }
        for handle in pollers {
            // The cancelled poller leaves nothing behind; the join error is
            // the cancellation itself.
            let _ = handle.await;
        }
        let now = self.inner.clock.now_ms();
        for slot in [0, 1] {
            self.persist_slot(slot, now, true).await;
        }
    }
}

/// Polls the watched codes of one venue during the recording windows
/// until nothing is watched, as Python's `_poll_loop` does.
async fn poll_loop(recorder: Arc<MisRecorder>, slot: usize) {
    loop {
        let watching = {
            let state = recorder_lock(&recorder.inner.state);
            !state.watch[slot].is_empty()
        };
        if !watching {
            break;
        }
        let delay_ms = recorder.recording_window(recorder.inner.clock.now_ms());
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms.min(60_000))).await;
            continue;
        }
        if let Err(err) = recorder.poll_slot(slot).await {
            eprintln!("{} MIS poll failed: {err}", venue_label(slot));
        }
        tokio::time::sleep(recorder.inner.poll_interval).await;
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

    /// Delegates the live connection: Python serves the recorded minutes
    /// by REST polling, never by a native stream, so the wrapped provider
    /// serves every series it serves and an intraday series stays a
    /// reported gap here.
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
    use axum::{Json, Router, extract::Query, response::IntoResponse};
    use joseph_contracts::MarketType;
    use joseph_market_core::LiveMode;
    use joseph_market_feeds::mis::{MisPacer, MisQuote};
    use joseph_market_feeds::mis_bars::MisSnapshot;
    use joseph_market_store::{SqlStore, StoreFuture};
    use rust_decimal::Decimal;
    use serde_json::{Value, json};
    use std::sync::atomic::{AtomicU64, Ordering};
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

    /// Manually advanced test clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// 2026-11-23 09:00 Taipei, the day the MIS fixtures stamp.
    fn fixture_open() -> u64 {
        XTAI.session(jiff::civil::Date::new(2026, 11, 23).unwrap())
            .unwrap()
            .open_ms
    }

    /// Parses a decimal string.
    fn dec(text: &str) -> Decimal {
        text.parse().unwrap()
    }

    /// Builds a quote of `code` stamped `offset_s` seconds after the open,
    /// with the fixture day's default extremes and quotes.
    fn quote_at(code: &str, offset_s: i64, lots: i64, z: Option<&str>, open: u64) -> MisQuote {
        let data_ms = if offset_s < 0 {
            open.saturating_sub((-offset_s) as u64 * 1000)
        } else {
            open + offset_s as u64 * 1000
        };
        MisQuote {
            code: code.to_owned(),
            snapshot: MisSnapshot {
                day: jiff::civil::Date::new(2026, 11, 23).unwrap(),
                data_ms,
                cumulative_volume: Decimal::from(lots * 1000),
                last_price: z.map(dec),
                trade_price: None,
                trade_ms: None,
                day_open: None,
                day_high: Some(dec("100")),
                day_low: Some(dec("100")),
                best_bid: Some(dec("99.5")),
                best_ask: Some(dec("100.5")),
            },
            previous_close: None,
            bids: Vec::new(),
            asks: Vec::new(),
            received_ms: 0,
        }
    }

    /// Starts a mock MIS stamping one record per requested code with the
    /// current clock and a volume growing by one lot per request, as the
    /// Python recorder test's answer does. The clock is *not* advanced
    /// here: the test advances it between polls, mirroring Python's
    /// injected sleep, so the 4 s cache expires like the Python one.
    async fn mis_feed(clock: Arc<ManualClock>) -> String {
        let handler_clock = clock.clone();
        let lots = Arc::new(AtomicU64::new(0));
        let handler_lots = lots.clone();
        let app = Router::new().fallback(move |Query(query): Query<HashMap<String, String>>| {
            let clock = handler_clock.clone();
            let lots = handler_lots.clone();
            async move {
                let now = clock.now_ms();
                let next = lots.fetch_add(1, Ordering::SeqCst) + 1;
                let channels = query.get("ex_ch").cloned().unwrap_or_default();
                let records: Vec<Value> = channels
                    .split('|')
                    .map(|channel| {
                        json!({
                            "c": &channel[4..channel.len() - 3],
                            "tlong": now.to_string(),
                            "d": "20261123",
                            "z": "100.0000",
                            "v": next.to_string(),
                            "a": "100.5000_",
                            "f": "1_",
                            "b": "100.0000_",
                            "g": "2_",
                        })
                    })
                    .collect();
                Json(json!({"rtcode": "0000", "msgArray": records})).into_response()
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        origin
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
        // The MIS label serves as itself; decimals stay exact.
        assert_eq!(served[0].source.to_string(), "twse.mis");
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
        assert_eq!(five[0].source.to_string(), "twse.mis");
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

    /// The recorder waits outside the sessions, polls inside and drops
    /// stale watches, as Python's recorder test does.
    #[tokio::test]
    async fn recorder_window_and_watch_expiry() {
        let archive = archive().await;
        let open = fixture_open();
        let clock = Arc::new(ManualClock(AtomicU64::new(open - 3_600_000)));
        let origin = mis_feed(clock.clone()).await;
        let recorder = Arc::new(
            MisRecorder::new(archive, clock.clone())
                .unwrap()
                .with_mis_origin(&origin)
                .with_pacer(Arc::new(MisPacer::new(Duration::ZERO)))
                .with_poll_interval(Duration::from_millis(10)),
        );
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        // An hour before the open, the window waits until it opens.
        assert!(recorder.recording_window(clock.now_ms()) > 0);
        // Inside the session the window is open.
        clock.0.store(open + 200_000, Ordering::SeqCst);
        assert_eq!(recorder.recording_window(clock.now_ms()), 0);
        recorder.watch(&instrument);
        {
            let mut state = recorder.inner.state.lock().unwrap();
            state.watch[0].insert("2330".to_owned(), clock.now_ms() - 31 * 60_000);
        }
        // The stale watch expires before any poll.
        assert_eq!(recorder.poll_once(Venue::Twse).await.unwrap(), 0);
        assert!(recorder.inner.state.lock().unwrap().watch[0].is_empty());
        // A code nobody watches is ignored.
        let unknown = quote_at("9999", 0, 1, Some("100"), open);
        assert_eq!(recorder.ingest(Venue::Twse, vec![unknown]), 0);
        recorder.stop().await;
    }

    /// The pollers record growing snapshots for both venues until the
    /// recorder stops.
    #[tokio::test]
    async fn recorder_polls_the_mock_feed() {
        let archive = archive().await;
        let open = fixture_open();
        let clock = Arc::new(ManualClock(AtomicU64::new(open + 200_000)));
        let origin = mis_feed(clock.clone()).await;
        let recorder = Arc::new(
            MisRecorder::new(archive, clock.clone())
                .unwrap()
                .with_mis_origin(&origin)
                .with_pacer(Arc::new(MisPacer::new(Duration::ZERO)))
                .with_poll_interval(Duration::from_millis(10)),
        );
        let twse: Instrument = "twse:stock:2330".parse().unwrap();
        let tpex: Instrument = "tpex:stock:6488".parse().unwrap();
        recorder.watch(&twse);
        recorder.watch(&tpex);
        // Both pollers record until each passed its baseline. The clock
        // advances past the 4 s cache each round, as Python's injected
        // sleep does, so every poll fetches fresh snapshots.
        for _ in 0..200 {
            clock.0.fetch_add(4_100, Ordering::SeqCst);
            let ready: bool = {
                let state = recorder.inner.state.lock().unwrap();
                state.builders[0]
                    .get("2330")
                    .is_some_and(|b| b.applied() > 1)
                    && state.builders[1]
                        .get("6488")
                        .is_some_and(|b| b.applied() > 1)
            };
            if ready {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        {
            let state = recorder.inner.state.lock().unwrap();
            assert!(state.builders[0].get("2330").unwrap().applied() > 1);
            assert!(state.builders[1].get("6488").unwrap().applied() > 1);
        }
        recorder.stop().await;
    }

    /// MIS recordings are archived with their coverage and read back by a
    /// new process, as Python's restart test does. The recorder clocks
    /// sit before the session so their pollers park — Python parks them
    /// with an injected sleep — and every recorded time is explicit.
    #[tokio::test]
    async fn recorded_minutes_and_coverage_survive_a_restart() {
        let archive = archive().await;
        let open = fixture_open();
        let parked = Arc::new(ManualClock(AtomicU64::new(open - 3_600_000)));
        let serving = Arc::new(ManualClock(AtomicU64::new(open + 200_000)));
        let first = Arc::new(MisRecorder::new(archive.clone(), parked.clone()).unwrap());
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        first.watch(&instrument);
        let sequence = [
            (-30, 0, None),
            (5, 1, Some("100")),
            (70, 3, Some("101")),
            (190, 3, None),
        ];
        for (offset_s, lots, z) in sequence {
            first.ingest(Venue::Twse, vec![quote_at("2330", offset_s, lots, z, open)]);
        }
        let minutes = RecordedMinutes::new(Arc::new(Reports), archive.clone(), serving.clone())
            .with_recorder(first.clone());
        let live = minutes
            .intraday(&instrument, Timeframe::Minute, open, open + 600_000)
            .await
            .unwrap();
        assert_eq!(
            live.0.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            vec![open, open + MINUTE_MS, open + 2 * MINUTE_MS]
        );
        assert_eq!(
            first
                .persist_recordings(Venue::Twse, open + 200_000, false)
                .await,
            3
        );
        assert_eq!(
            first
                .persist_recordings(Venue::Twse, open + 200_000, false)
                .await,
            0
        ); // Written recently.
        first.stop().await;
        let stored = archive
            .minutes(&instrument, TWSE_PROVIDER, open, open + 600_000)
            .await
            .unwrap();
        assert_eq!(
            stored.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            vec![open, open + MINUTE_MS, open + 2 * MINUTE_MS]
        );
        assert_eq!(
            archive
                .coverage(&instrument, TWSE_PROVIDER, 0, 1u64 << 62)
                .await
                .unwrap(),
            vec![Span::new(open, open + 180_000)]
        );
        // A new process: nothing recorded, the archive serves it back.
        let restarted = Arc::new(MisRecorder::new(archive.clone(), parked).unwrap());
        let after = RecordedMinutes::new(Arc::new(Reports), archive.clone(), serving)
            .with_recorder(restarted.clone());
        let again = after
            .intraday(&instrument, Timeframe::Minute, open, open + 600_000)
            .await
            .unwrap();
        assert_eq!(
            again.0.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            live.0
                .iter()
                .filter(|bar| bar.is_final)
                .map(|bar| bar.start_ms)
                .collect::<Vec<_>>()
        );
        assert_eq!(again.1, vec![Span::new(open, open + 180_000)]);
        let five = after
            .intraday(&instrument, Timeframe::FiveMinutes, open, open + 600_000)
            .await
            .unwrap();
        assert_eq!(five.0.len(), 1);
        assert_eq!(five.0[0].start_ms, open);
        assert_eq!(five.0[0].base_volume.to_string(), "3000");
        assert!(!five.0[0].is_final);
        restarted.stop().await;
    }

    /// A bar archive whose every call fails, as the Python test's does.
    struct BrokenArchive;

    impl SparseBarArchive for BrokenArchive {
        /// Fails like a full disk.
        fn put<'a>(
            &'a self,
            _instrument: &'a Instrument,
            _provider: &'a str,
            _bars: &'a [SparseBar],
            _covered: &'a [Span],
        ) -> StoreFuture<'a, ()> {
            Box::pin(async { Err(StoreError::Database("disk full".into())) })
        }

        /// Fails like a full disk.
        fn minutes<'a>(
            &'a self,
            _instrument: &'a Instrument,
            _provider: &'a str,
            _from_ms: u64,
            _to_ms: u64,
        ) -> StoreFuture<'a, Vec<SparseBar>> {
            Box::pin(async { Err(StoreError::Database("disk full".into())) })
        }

        /// Fails like a full disk.
        fn coverage<'a>(
            &'a self,
            _instrument: &'a Instrument,
            _provider: &'a str,
            _from_ms: u64,
            _to_ms: u64,
        ) -> StoreFuture<'a, Vec<Span>> {
            Box::pin(async { Err(StoreError::Database("disk full".into())) })
        }

        /// Fails like a full disk.
        fn prune(&self, _before_ms: u64) -> StoreFuture<'_, u64> {
            Box::pin(async { Err(StoreError::Database("disk full".into())) })
        }
    }

    /// A broken archive is logged and the in-memory recording still
    /// serves, as Python's isolation test does.
    #[tokio::test]
    async fn archive_failures_never_stop_the_recorder() {
        let open = fixture_open();
        // The parked clock keeps the poller from polling; the snapshots
        // are applied directly, as the Python test does.
        let clock = Arc::new(ManualClock(AtomicU64::new(open - 3_600_000)));
        let recorder = Arc::new(MisRecorder::new(Arc::new(BrokenArchive), clock.clone()).unwrap());
        let instrument: Instrument = "twse:stock:2330".parse().unwrap();
        recorder.watch(&instrument);
        let sequence = [(-30, 0, None), (5, 1, Some("100")), (70, 3, Some("101"))];
        for (offset_s, lots, z) in sequence {
            recorder.ingest(Venue::Twse, vec![quote_at("2330", offset_s, lots, z, open)]);
        }
        assert_eq!(
            recorder
                .persist_recordings(Venue::Twse, open + 200_000, true)
                .await,
            0
        );
        let (bars, covered) =
            recorder.live_minutes(&instrument, open, open + 600_000, open + 200_000);
        assert_eq!(
            bars.iter().map(|bar| bar.start_ms).collect::<Vec<_>>(),
            vec![open, open + MINUTE_MS]
        );
        assert!(!covered.is_empty());
        recorder.stop().await;
    }
}
