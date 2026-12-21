// SPDX-License-Identifier: MIT
//! Recorder tests: mirrors the Python service's test_trade_recorder.py with
//! injected clock, scripted trade ports and fake day archives.
//!
//! The Rust recorder derives coverage segments itself (from the round's
//! REST priming call and the trade frames), so the Python scripts' explicit
//! `CoverageStart` events become a priming REST history that reaches the
//! backfill's end; every other vector is ported value for value.

use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    },
    time::Duration,
};

use async_stream::stream;
use futures_util::future::BoxFuture;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use joseph_contracts::{Candle, FeedState, Instrument, Timeframe, Venue};
use joseph_market_core::{
    Clock, MarketError, Span, recorded,
    seconds::{TradeFrame, TradeFrames, TradePort, TradeSupport},
    trades::{AggressorSide, Trade, TradeCoverage},
};
use joseph_market_engine::recorder::{
    RecorderError, RecorderSettings, TradeRecorder, TradeVenue, parse_flag, recording_settings_note,
};
use joseph_market_feeds::day_archive::{DayArchive, DayImport};
use joseph_market_store::{
    Span as StoreSpan, SqlStore, StoreFuture,
    trade_archive::{MinuteFlow, TradeArchive, TradeSecond},
};
use rust_decimal::Decimal;
use std::str::FromStr;

/// A minute boundary (2026-11-22), as the Python tests' `_T0`.
const T0: u64 = 1_795_349_040_000;
/// One day in milliseconds.
const DAY_MS: u64 = 86_400_000;

/// Parses a decimal string.
fn dec(value: &str) -> Decimal {
    Decimal::from_str(value).unwrap()
}

/// Parses an instrument id.
fn instrument_id(value: &str) -> Instrument {
    value.parse().unwrap()
}

/// Builds a trade at price 100 (Python's `_trade`); its id is unique per
/// time and quantity.
fn trade(ts_ms: u64, qty: &str, side: AggressorSide) -> Trade {
    Trade {
        trade_id: format!("{ts_ms}-{qty}"),
        ts_ms,
        received_at_ms: ts_ms,
        price: dec("100"),
        quantity: dec(qty),
        quote_quantity: None,
        side,
        aggregated: false,
    }
}

/// Manually advanced clock (Python's `ManualClock`).
struct ManualClock(AtomicU64);

impl ManualClock {
    /// Creates a clock reading `now_ms`.
    fn at(now_ms: u64) -> Arc<Self> {
        Arc::new(Self(AtomicU64::new(now_ms)))
    }

    /// Sets the clock to `now_ms` (scripts stamp receipt times).
    fn store(&self, now_ms: u64) {
        self.0.store(now_ms, Ordering::SeqCst);
    }

    /// Moves the clock forward by `ms`.
    fn advance(&self, ms: u64) {
        self.0.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    /// Returns the stored UTC epoch milliseconds.
    fn now_ms(&self) -> u64 {
        self.0.load(Ordering::SeqCst)
    }
}

/// One scripted frame with the clock time it is received at (`None` keeps
/// the current time).
type ScriptedFrame = (Option<u64>, TradeFrame);

/// One scripted REST trade-history call.
type HistoryFn = Arc<dyn Fn(u64, u64) -> Result<TradeCoverage, MarketError> + Send + Sync>;

/// Venue adapter double with a scripted trade stream and history (Python's
/// `FakePort`): each connection replays one script; the stream then fails
/// while more scripts remain and idles after the last.
struct FakePort {
    /// Venue the double serves.
    venue: Venue,
    /// Whether the venue advertises a REST trade history.
    history: bool,
    /// Time source the scripted frames stamp.
    clock: Arc<ManualClock>,
    /// Event scripts left, one per stream connection.
    streams: std::sync::Mutex<VecDeque<Vec<ScriptedFrame>>>,
    /// ``(start, end) -> coverage`` of one REST call.
    history_fn: Option<HistoryFn>,
    /// ``(start_ms, end_ms)`` of every REST call, in order.
    calls: std::sync::Mutex<Vec<(u64, u64)>>,
    /// Stream connections opened.
    connects: AtomicUsize,
}

impl FakePort {
    /// Creates a double serving `scripts`, one per connection.
    fn new(
        venue: Venue,
        history: bool,
        clock: Arc<ManualClock>,
        history_fn: Option<HistoryFn>,
        scripts: Vec<Vec<ScriptedFrame>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            venue,
            history,
            clock,
            streams: std::sync::Mutex::new(scripts.into()),
            history_fn,
            calls: std::sync::Mutex::new(Vec::new()),
            connects: AtomicUsize::new(0),
        })
    }
}

impl TradePort for FakePort {
    /// Advertises the scripted history support.
    fn trade_support(&self, _instrument: &Instrument) -> Option<TradeSupport> {
        Some(TradeSupport {
            venue: self.venue,
            history: self.history,
            max_pages: 5,
            replays_recent: false,
            buy_volume_method: None,
        })
    }

    /// Records one REST call and serves it from the script; calls without
    /// a script fail (Python's fake).
    fn trade_history(
        &self,
        _instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
        _max_pages: u32,
    ) -> BoxFuture<'_, Result<TradeCoverage, MarketError>> {
        Box::pin(async move {
            self.calls.lock().unwrap().push((start_ms, end_ms));
            match &self.history_fn {
                Some(history_fn) => history_fn(start_ms, end_ms),
                None => Err(MarketError::Unavailable),
            }
        })
    }

    /// Replays the next script, then fails or idles (Python's fake).
    fn connect_trades(
        &self,
        _instrument: &Instrument,
    ) -> BoxFuture<'_, Result<TradeFrames, MarketError>> {
        self.connects.fetch_add(1, Ordering::SeqCst);
        let script = self.streams.lock().unwrap().pop_front();
        let has_more = !self.streams.lock().unwrap().is_empty();
        let clock = self.clock.clone();
        Box::pin(async move {
            let frames: TradeFrames = Box::pin(stream! {
                if let Some(script) = script {
                    for (at_ms, frame) in script {
                        if let Some(at_ms) = at_ms {
                            clock.store(at_ms);
                        }
                        yield Ok(frame);
                    }
                }
                if has_more {
                    yield Err(MarketError::Unavailable);
                } else {
                    std::future::pending::<()>().await;
                }
            });
            Ok(frames)
        })
    }
}

/// One instrument's stored state in the memory archive.
#[derive(Default)]
struct Archived {
    /// 1s aggregates by start.
    seconds: BTreeMap<u64, TradeSecond>,
    /// Disjoint ascending coverage.
    coverage: Vec<StoreSpan>,
}

/// In-memory trade archive mirroring the Python `MemoryTradeArchive` and
/// the store's trait semantics; `stall` makes writes wait like a locked
/// database and the in-flight counters prove single-writer serialization.
#[derive(Default)]
struct MemoryArchive {
    /// Stored state by instrument.
    series: std::sync::Mutex<HashMap<Instrument, Archived>>,
    /// Seconds each `put` blocks, like a locked database.
    stall: Duration,
    /// Writes in flight right now.
    in_flight: AtomicUsize,
    /// Most writes ever in flight at once.
    max_in_flight: AtomicUsize,
    /// Every `before_ms` passed to `prune`, in order.
    pruned: std::sync::Mutex<Vec<u64>>,
}

impl MemoryArchive {
    /// Creates an archive whose writes stall for `stall`.
    fn stalling(stall: Duration) -> Arc<Self> {
        Arc::new(Self {
            stall,
            ..Self::default()
        })
    }
}

/// Merges touching and overlapping spans (the store's `merge_spans`).
fn merge_store(spans: &[StoreSpan]) -> Vec<StoreSpan> {
    let mut sorted: Vec<StoreSpan> = spans.to_vec();
    sorted.sort_by_key(|span| (span.from_ms, span.to_ms));
    let mut merged: Vec<StoreSpan> = Vec::new();
    for span in sorted {
        if span.from_ms >= span.to_ms {
            continue;
        }
        match merged.last_mut() {
            Some(last) if last.to_ms >= span.from_ms => {
                last.to_ms = last.to_ms.max(span.to_ms);
            }
            _ => merged.push(span),
        }
    }
    merged
}

impl TradeArchive for MemoryArchive {
    /// Stores the aggregates, merging coverage; one in flight at a time is
    /// what the writer task guarantees.
    fn put<'a>(
        &'a self,
        instrument: &'a Instrument,
        seconds: &'a [TradeSecond],
        covered: &'a [StoreSpan],
    ) -> StoreFuture<'a, ()> {
        Box::pin(async move {
            let current = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.max_in_flight.fetch_max(current, Ordering::SeqCst);
            if !self.stall.is_zero() {
                tokio::time::sleep(self.stall).await;
            }
            let mut series = self.series.lock().unwrap();
            let archived = series.entry(instrument.clone()).or_default();
            for second in seconds {
                archived.seconds.insert(second.start_ms, second.clone());
            }
            let mut merged: Vec<StoreSpan> = covered.to_vec();
            merged.extend(archived.coverage.iter().copied());
            archived.coverage = merge_store(&merged);
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Ok(())
        })
    }

    /// Returns stored aggregates starting in `[start_ms, end_ms)`.
    fn seconds<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<TradeSecond>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            Ok(series
                .get(instrument)
                .map(|archived| {
                    archived
                        .seconds
                        .values()
                        .filter(|second| second.start_ms >= start_ms && second.start_ms < end_ms)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default())
        })
    }

    /// Returns the newest aggregate starting before `before_ms`.
    fn previous<'a>(
        &'a self,
        instrument: &'a Instrument,
        before_ms: u64,
    ) -> StoreFuture<'a, Option<TradeSecond>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            Ok(series
                .get(instrument)
                .and_then(|archived| {
                    archived
                        .seconds
                        .values()
                        .rfind(|second| second.start_ms < before_ms)
                })
                .cloned())
        })
    }

    /// Returns coverage overlapping `[start_ms, end_ms)`, unclipped.
    fn coverage<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<StoreSpan>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            Ok(series
                .get(instrument)
                .map(|archived| {
                    archived
                        .coverage
                        .iter()
                        .filter(|span| span.from_ms < end_ms && span.to_ms > start_ms)
                        .copied()
                        .collect()
                })
                .unwrap_or_default())
        })
    }

    /// Returns per-minute roll-ups of minutes starting in the range.
    fn minute_flows<'a>(
        &'a self,
        instrument: &'a Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> StoreFuture<'a, Vec<MinuteFlow>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            let mut volumes: BTreeMap<u64, (Decimal, Option<Decimal>)> = BTreeMap::new();
            if let Some(archived) = series.get(instrument) {
                for second in archived
                    .seconds
                    .values()
                    .filter(|second| second.start_ms >= start_ms && second.start_ms < end_ms)
                {
                    let minute = second.start_ms / 60_000 * 60_000;
                    if minute < start_ms {
                        continue;
                    }
                    let entry = volumes
                        .entry(minute)
                        .or_insert((Decimal::ZERO, Some(Decimal::ZERO)));
                    entry.0 += second.base_volume;
                    entry.1 = match (entry.1, second.taker_buy_base_volume) {
                        (Some(held), Some(taker)) => Some(held + taker),
                        _ => None,
                    };
                }
            }
            Ok(volumes
                .into_iter()
                .map(|(minute, (base_volume, taker))| MinuteFlow {
                    start_ms: minute,
                    base_volume,
                    taker_buy_base_volume: taker,
                })
                .collect())
        })
    }

    /// Returns the end of the newest coverage interval.
    fn covered_until<'a>(&'a self, instrument: &'a Instrument) -> StoreFuture<'a, Option<u64>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            Ok(series
                .get(instrument)
                .and_then(|archived| archived.coverage.iter().map(|span| span.to_ms).max()))
        })
    }

    /// Lists instruments with recorded coverage, sorted by canonical id.
    fn instruments(&self) -> StoreFuture<'_, Vec<Instrument>> {
        Box::pin(async move {
            let series = self.series.lock().unwrap();
            let mut instruments: Vec<Instrument> = series
                .iter()
                .filter(|(_, archived)| !archived.coverage.is_empty())
                .map(|(instrument, _)| instrument.clone())
                .collect();
            instruments.sort_by_key(ToString::to_string);
            Ok(instruments)
        })
    }

    /// Deletes aggregates and coverage before the cut-off.
    fn prune(&self, before_ms: u64) -> StoreFuture<'_, u64> {
        Box::pin(async move {
            self.pruned.lock().unwrap().push(before_ms);
            let mut series = self.series.lock().unwrap();
            let mut deleted = 0u64;
            for archived in series.values_mut() {
                let before = archived.seconds.len();
                archived
                    .seconds
                    .retain(|_, second| second.start_ms >= before_ms);
                deleted += (before - archived.seconds.len()) as u64;
                let core: Vec<Span> = archived
                    .coverage
                    .iter()
                    .map(|span| (span.from_ms, span.to_ms))
                    .collect();
                archived.coverage = recorded::clip(&core, before_ms)
                    .iter()
                    .map(|&(from_ms, to_ms)| StoreSpan::new(from_ms, to_ms))
                    .collect();
            }
            Ok(deleted)
        })
    }
}

/// Scripted outcome of one day import.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DayOutcome {
    /// The venue published the day.
    Published,
    /// The venue has not published the day.
    Unpublished,
    /// The download failed.
    Fails,
}

/// Day-archive double on UTC days with a scripted outcome per day (Python's
/// `FakeDays`); `slow` yields before importing, like `SlowDays`.
struct FakeDays {
    /// Outcomes by day; unlisted days are unpublished.
    outcomes: HashMap<Date, DayOutcome>,
    /// Every day asked for, in order.
    requests: std::sync::Mutex<Vec<Date>>,
    /// Every `before_ms` passed to `prune`, in order.
    pruned: std::sync::Mutex<Vec<u64>>,
    /// Whether `close` ran.
    closed: AtomicBool,
    /// Whether imports yield first.
    slow: bool,
}

impl FakeDays {
    /// Creates a double with `outcomes`.
    fn new(outcomes: HashMap<Date, DayOutcome>) -> Arc<Self> {
        Self::build(outcomes, false)
    }

    /// Creates a double whose imports yield to the runtime first.
    fn slow(outcomes: HashMap<Date, DayOutcome>) -> Arc<Self> {
        Self::build(outcomes, true)
    }

    /// Builds the double.
    fn build(outcomes: HashMap<Date, DayOutcome>, slow: bool) -> Arc<Self> {
        Arc::new(Self {
            outcomes,
            requests: std::sync::Mutex::new(Vec::new()),
            pruned: std::sync::Mutex::new(Vec::new()),
            closed: AtomicBool::new(false),
            slow,
        })
    }
}

impl DayArchive for FakeDays {
    /// The venue whose archive the double fakes.
    fn venue(&self) -> Venue {
        Venue::Binance
    }

    /// The history note the recorder shows for the venue.
    fn note(&self) -> &'static str {
        "fake day archive"
    }

    /// Returns the UTC date of a time.
    fn day_of(&self, ts_ms: u64) -> Date {
        utc_day_of(ts_ms)
    }

    /// Returns the UTC bounds of a date.
    fn day_bounds(&self, day: Date) -> Span {
        utc_day_bounds(day)
    }

    /// Records the request and imports the scripted day; a published day
    /// covers the whole day with no aggregates.
    fn import_day(
        &self,
        _instrument: &Instrument,
        day: Date,
        _received_ms: u64,
    ) -> BoxFuture<'_, Result<DayImport, MarketError>> {
        Box::pin(async move {
            self.requests.lock().unwrap().push(day);
            if self.slow {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
            }
            match self.outcomes.get(&day) {
                Some(DayOutcome::Fails) => Err(MarketError::DataError("checksum")),
                Some(DayOutcome::Published) => {
                    let (start, end) = self.day_bounds(day);
                    Ok(DayImport {
                        seconds: Vec::new(),
                        coverage: Some((start, end)),
                        imported: true,
                    })
                }
                _ => Ok(DayImport {
                    seconds: Vec::new(),
                    coverage: None,
                    imported: false,
                }),
            }
        })
    }

    /// Records a prune; the double holds nothing to delete.
    fn prune(&self, before_ms: u64) -> BoxFuture<'_, usize> {
        Box::pin(async move {
            self.pruned.lock().unwrap().push(before_ms);
            0
        })
    }

    /// Records the close.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async move {
            self.closed.store(true, Ordering::SeqCst);
        })
    }
}

/// Shifts a date by whole days.
fn shift_day(day: Date, days: i64) -> Date {
    day.checked_add(jiff::Span::new().days(days)).unwrap()
}

/// Returns the UTC date of a time (Python's `_utc_day_of`).
fn utc_day_of(ts_ms: u64) -> Date {
    Timestamp::from_millisecond(i64::try_from(ts_ms).unwrap())
        .unwrap()
        .to_zoned(TimeZone::UTC)
        .date()
}

/// Returns the UTC bounds of a date (Python's `_utc_day_bounds`).
fn utc_day_bounds(day: Date) -> (u64, u64) {
    let midnight = day
        .at(0, 0, 0, 0)
        .to_zoned(TimeZone::UTC)
        .unwrap()
        .timestamp()
        .as_millisecond();
    let start = u64::try_from(midnight).unwrap();
    (start, start + DAY_MS)
}

/// A recorder policy that flushes at once and supervises every millisecond
/// (Python's `_recorder` defaults).
fn test_settings() -> RecorderSettings {
    RecorderSettings {
        flush_interval_ms: 0,
        retry: Duration::from_millis(1),
        supervise: Duration::from_millis(1),
        ..RecorderSettings::default()
    }
}

/// Builds a recorder over fake ports flushing at once (Python's
/// `_recorder`).
fn recorder_for(
    ports: Vec<TradeVenue>,
    clock: Arc<ManualClock>,
    archive: Arc<MemoryArchive>,
) -> Arc<TradeRecorder> {
    TradeRecorder::new(ports, archive, clock, test_settings(), Vec::new())
}

/// Lets the recorder's background tasks run (Python's `_settle`).
async fn settle(rounds: usize) {
    for _ in 0..rounds {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The live script: three trades in seconds 0 and 2 after `T0`, then a
/// delivery proof up to `T0 + 5_600` (Python's `_live_script`).
fn live_script() -> Vec<ScriptedFrame> {
    vec![
        (
            Some(T0 + 2_200),
            TradeFrame::Trades(vec![
                trade(T0 + 200, "1", AggressorSide::Buy),
                trade(T0 + 800, "2", AggressorSide::Sell),
                trade(T0 + 2_100, "3", AggressorSide::Buy),
            ]),
        ),
        (Some(T0 + 5_600), TradeFrame::Trades(Vec::new())),
    ]
}

/// The REST history that reaches back for the priming call only: calls
/// ending beyond `limit` serve a complete suffix from the requested start
/// (the round's prime is recovered), others serve a stuck empty coverage.
fn priming_history(limit: u64) -> HistoryFn {
    Arc::new(move |start, end| {
        if end > limit {
            Ok(TradeCoverage {
                trades: Vec::new(),
                from_ms: start,
                to_ms: end,
            })
        } else {
            Ok(TradeCoverage {
                trades: Vec::new(),
                from_ms: end,
                to_ms: end,
            })
        }
    })
}

/// Builds a REST history that covers `window_ms` per call (Python's
/// `_history`): the newest window ending at the requested end, with a
/// trade 300 ms into each second.
fn windowed_history(window_ms: u64) -> HistoryFn {
    Arc::new(move |start, end| {
        let begin = start.max(end.saturating_sub(window_ms)) + 1;
        let mut trades = Vec::new();
        let mut ts = begin + 300 - begin % 1_000;
        while ts < begin {
            ts += 1_000;
        }
        while ts < end {
            trades.push(trade(ts, "1", AggressorSide::Buy));
            ts += 1_000;
        }
        Ok(TradeCoverage {
            trades,
            from_ms: begin,
            to_ms: end,
        })
    })
}

/// Serves a REST call that makes no progress (Python's `_stuck_history`).
fn stuck_history(_start: u64, end: u64) -> Result<TradeCoverage, MarketError> {
    Ok(TradeCoverage {
        trades: Vec::new(),
        from_ms: end,
        to_ms: end,
    })
}

/// Live trades land in the archive as proven seconds with coverage
/// (Python's `test_live_recording_archives_complete_seconds`). The primed
/// start comes from the round's REST priming call instead of a scripted
/// coverage start, since the Rust recorder derives segments itself; the
/// archive already proved coverage up to the prime point, which the
/// written segment extends.
#[tokio::test]
async fn live_recording_archives_complete_seconds() {
    let clock = ManualClock::at(T0 + 6_000);
    let port = FakePort::new(
        Venue::Hyperliquid,
        true,
        clock.clone(),
        Some(priming_history(T0 + 6_000)),
        vec![live_script()],
    );
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    archive
        .put(&hl, &[], &[StoreSpan::new(T0 - 2_000, T0)])
        .await
        .unwrap();
    let recorder = recorder_for(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        clock.clone(),
        archive.clone(),
    );
    assert!(!recorder.touch(&hl));
    recorder.start();
    recorder.start();
    assert!(recorder.touch(&hl));
    assert!(recorder.recording(&hl));
    settle(30).await;
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 10_000).await.unwrap(),
        [StoreSpan::new(T0 - 2_000, T0 + 4_000)]
    );
    let rows = archive.seconds(&hl, 0, T0 + 10_000).await.unwrap();
    assert_eq!(
        rows.iter()
            .map(|row| (row.start_ms - T0, row.base_volume))
            .collect::<Vec<_>>(),
        [(0, dec("3")), (2_000, dec("3"))]
    );
    assert_eq!(rows[0].taker_buy_base_volume, Some(dec("1")));
    assert_eq!(recorder.proven_until(&hl), Some(T0 + 4_000));
    // The walk and the priming call both started at the prime point.
    assert_eq!(
        port.calls.lock().unwrap().clone(),
        vec![(T0, T0 + 5_000), (T0, T0 + 11_000)]
    );
    let health = recorder.health();
    assert_eq!(health.len(), 1);
    assert_eq!(health[0].venue, Venue::Hyperliquid);
    let bars = recorder
        .seconds_bars(&hl, Timeframe::Second, T0, T0 + 4_000)
        .await
        .unwrap();
    assert_eq!(
        bars.iter().map(|bar| bar.base_volume).collect::<Vec<_>>(),
        [dec("3"), Decimal::ZERO, dec("3"), Decimal::ZERO]
    );
    recorder.stop().await;
    assert!(!recorder.recording(&hl));
}

/// Without a proven start the first trade's second is not covered (Python's
/// `test_unprimed_stream_starts_coverage_after_the_first_trade`).
#[tokio::test]
async fn unprimed_stream_starts_coverage_after_the_first_trade() {
    let clock = ManualClock::at(T0 + 6_000);
    let port = FakePort::new(
        Venue::Hyperliquid,
        false,
        clock.clone(),
        None,
        vec![live_script()],
    );
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    let recorder = recorder_for(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: false,
            taker_volume: false,
        }],
        clock.clone(),
        archive.clone(),
    );
    recorder.start();
    recorder.touch(&hl);
    settle(30).await;
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 9_000).await.unwrap(),
        [StoreSpan::new(T0 + 1_000, T0 + 4_000)]
    );
    assert_eq!(
        archive
            .seconds(&hl, 0, T0 + 9_000)
            .await
            .unwrap()
            .iter()
            .map(|row| row.start_ms)
            .collect::<Vec<_>>(),
        [T0 + 2_000]
    );
    // A venue without a trade history makes no REST call.
    assert!(port.calls.lock().unwrap().is_empty());
    recorder.stop().await;
}

/// A write waiting for the database leaves streams and requests alone
/// (Python's `test_archive_writes_never_block_the_event_loop`): the writer
/// task serializes the puts, and the recorder's state keeps moving while
/// one stalls.
#[tokio::test]
async fn archive_writes_never_block_the_recorder() {
    let clock = ManualClock::at(T0 + 6_000);
    let port = FakePort::new(
        Venue::Hyperliquid,
        false,
        clock.clone(),
        None,
        vec![live_script()],
    );
    let archive = MemoryArchive::stalling(Duration::from_millis(300));
    let hl = instrument_id("hyperliquid:perp:BTC");
    let recorder = recorder_for(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: false,
            taker_volume: false,
        }],
        clock.clone(),
        archive.clone(),
    );
    recorder.start();
    recorder.touch(&hl);
    settle(20).await;
    // The frames were applied while the write stalls: the proven time moved
    // on even though the archive has nothing yet.
    assert_eq!(recorder.proven_until(&hl), Some(T0 + 4_000));
    assert!(recorder.recording(&hl));
    assert_eq!(recorder.health().len(), 1);
    settle(400).await;
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 10_000).await.unwrap(),
        [StoreSpan::new(T0 + 1_000, T0 + 4_000)]
    );
    // One writer task: no two puts ever overlapped.
    assert_eq!(archive.max_in_flight.load(Ordering::SeqCst), 1);
    recorder.stop().await;
}

/// A failed stream ends the segment; the next one starts a new one (Python's
/// `test_outage_breaks_coverage_and_the_stream_restarts`). Python's fake
/// bypasses the health tracker, so its snapshot reads UNAVAILABLE; the Rust
/// recorder records the recovered stream's frames, which heals the state to
/// DEGRADED while the recent outage keeps the last error.
#[tokio::test]
async fn outage_breaks_coverage_and_the_stream_restarts() {
    let clock = ManualClock::at(T0 + 30_000);
    let later: Vec<ScriptedFrame> = vec![
        (
            Some(T0 + 21_500),
            TradeFrame::Trades(vec![
                trade(T0 + 20_500, "1", AggressorSide::Buy),
                trade(T0 + 21_400, "2", AggressorSide::Buy),
            ]),
        ),
        (Some(T0 + 25_000), TradeFrame::Trades(Vec::new())),
    ];
    let port = FakePort::new(
        Venue::Hyperliquid,
        false,
        clock.clone(),
        None,
        vec![live_script(), later],
    );
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    let recorder = recorder_for(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: false,
            taker_volume: false,
        }],
        clock.clone(),
        archive.clone(),
    );
    recorder.start();
    recorder.touch(&hl);
    settle(80).await;
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 60_000).await.unwrap(),
        [
            StoreSpan::new(T0 + 1_000, T0 + 4_000),
            StoreSpan::new(T0 + 21_000, T0 + 23_000),
        ]
    );
    assert_eq!(port.connects.load(Ordering::SeqCst), 2);
    let health = recorder.health();
    assert_eq!(health[0].state, "DEGRADED");
    assert!(health[0].last_error.is_some());
    recorder.stop().await;
}

/// A stream that fails and never delivers again reads UNAVAILABLE: the
/// restarted round connected but the recording stayed down.
#[tokio::test]
async fn failed_stream_marks_the_recording_unavailable() {
    let clock = ManualClock::at(T0 + 30_000);
    // The second script is empty: the restarted connection delivers
    // nothing, so the failure keeps showing.
    let port = FakePort::new(
        Venue::Hyperliquid,
        false,
        clock.clone(),
        None,
        vec![live_script(), Vec::new()],
    );
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    let recorder = recorder_for(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: false,
            taker_volume: false,
        }],
        clock.clone(),
        archive.clone(),
    );
    recorder.start();
    recorder.touch(&hl);
    settle(30).await;
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 60_000).await.unwrap(),
        [StoreSpan::new(T0 + 1_000, T0 + 4_000)]
    );
    assert_eq!(port.connects.load(Ordering::SeqCst), 2);
    assert_eq!(recorder.health()[0].state, "UNAVAILABLE");
    recorder.stop().await;
}

/// Touches lease recording; capacity and venue support are enforced
/// (Python's `test_leases_capacity_and_recordable_venues`). The Rust
/// recorder receives exactly the venues the composition root injects, so
/// the non-native venue simply is not there (Python filters on
/// capabilities); the Mock venue is ignored by the recorder itself.
#[tokio::test]
async fn leases_capacity_and_recordable_venues() {
    let clock = ManualClock::at(T0);
    let hl_port = FakePort::new(Venue::Hyperliquid, false, clock.clone(), None, Vec::new());
    let bg_port = FakePort::new(Venue::Bitget, false, clock.clone(), None, Vec::new());
    let mock_port = FakePort::new(Venue::Mock, false, clock.clone(), None, Vec::new());
    let archive = Arc::new(MemoryArchive::default());
    let mut settings = test_settings();
    settings.max_instruments = 1;
    settings.lease_ms = 1_000;
    // No supervised expiry interferes with the manual one.
    settings.supervise = Duration::from_secs(60);
    let recorder = TradeRecorder::new(
        vec![
            TradeVenue {
                venue: Venue::Hyperliquid,
                port: hl_port,
                trades_history: false,
                taker_volume: false,
            },
            TradeVenue {
                venue: Venue::Bitget,
                port: bg_port,
                trades_history: false,
                taker_volume: false,
            },
            TradeVenue {
                venue: Venue::Mock,
                port: mock_port,
                trades_history: false,
                taker_volume: false,
            },
        ],
        archive,
        clock.clone(),
        settings,
        Vec::new(),
    );
    let hl = instrument_id("hyperliquid:perp:BTC");
    let bg = instrument_id("bitget:perp:BTCUSDT");
    let lighter = instrument_id("lighter:perp:BTC");
    assert_eq!(recorder.delta_venues(), [Venue::Bitget, Venue::Hyperliquid]);
    assert!(!recorder.records_venue(&Venue::Lighter));
    assert!(!recorder.records_venue(&Venue::Mock));
    assert!(recorder.recordable(&hl));
    recorder.start();
    assert!(recorder.touch(&hl));
    assert!(!recorder.touch(&bg));
    assert!(!recorder.touch(&lighter));
    clock.advance(500);
    assert_eq!(recorder.expire(), Vec::new());
    clock.advance(1_000);
    assert_eq!(recorder.expire(), [hl]);
    assert!(recorder.touch(&bg));
    recorder.stop().await;
}

/// Waiting flushes and succeeds once delivery is proven past the bar
/// (Python's `test_wait_recorded_flushes_once_the_bar_is_proven`).
#[tokio::test]
async fn wait_recorded_flushes_once_the_bar_is_proven() {
    let clock = ManualClock::at(T0 + 6_000);
    let port = FakePort::new(
        Venue::Hyperliquid,
        true,
        clock.clone(),
        Some(priming_history(T0 + 6_000)),
        vec![live_script()],
    );
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    archive
        .put(&hl, &[], &[StoreSpan::new(T0 - 2_000, T0)])
        .await
        .unwrap();
    let mut settings = test_settings();
    settings.flush_interval_ms = 1_000_000_000;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        archive.clone(),
        clock.clone(),
        settings,
        Vec::new(),
    );
    assert!(
        !recorder
            .wait_recorded(&hl, T0, Duration::from_millis(10))
            .await
    );
    recorder.start();
    recorder.touch(&hl);
    settle(30).await;
    // Nothing was written: the flush interval never elapsed, so only the
    // pre-proven coverage is stored.
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 9_000).await.unwrap(),
        [StoreSpan::new(T0 - 2_000, T0)]
    );
    assert!(
        recorder
            .wait_recorded(&hl, T0 + 3_000, Duration::from_millis(10))
            .await
    );
    // The wait flushed the segment (merged with the pre-proven coverage).
    assert_eq!(
        archive.coverage(&hl, 0, T0 + 9_000).await.unwrap(),
        [StoreSpan::new(T0 - 2_000, T0 + 4_000)]
    );
    // The proven time never reaches 9 s, and the segment starts after
    // `T0 - 1`, so it can never cover it.
    assert!(
        !recorder
            .wait_recorded(&hl, T0 + 9_000, Duration::from_millis(10))
            .await
    );
    assert!(
        !recorder
            .wait_recorded(&hl, T0 - 1, Duration::from_millis(10))
            .await
    );
    recorder.stop().await;
}

/// The gap is filled newest first; the stream continues from there
/// (Python's `test_backfill_walks_back_within_the_budget_and_primes`).
#[tokio::test]
async fn backfill_walks_back_within_budget_and_primes() {
    let clock = ManualClock::at(T0 + 60_000);
    let port = FakePort::new(
        Venue::Bitget,
        true,
        clock.clone(),
        Some(windowed_history(10_000)),
        vec![Vec::new()],
    );
    let archive = Arc::new(MemoryArchive::default());
    let bg = instrument_id("bitget:perp:BTCUSDT");
    archive
        .put(&bg, &[], &[StoreSpan::new(T0, T0 + 1_000)])
        .await
        .unwrap();
    let mut settings = test_settings();
    settings.backfill_max_calls = 3;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Bitget,
            port: port.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        archive.clone(),
        clock.clone(),
        settings,
        Vec::new(),
    );
    let prime = recorder.backfill(&bg).await.unwrap();
    let end = T0 + 59_000;
    assert_eq!(prime, Some(end));
    assert_eq!(port.calls.lock().unwrap().len(), 3);
    assert_eq!(port.calls.lock().unwrap()[0], (T0 + 1_000, end));
    let coverage = archive.coverage(&bg, 0, end).await.unwrap();
    assert_eq!(coverage.last().map(|span| span.to_ms), Some(end));
    assert_eq!(coverage.last().map(|span| span.from_ms), Some(end - 27_000));
    let core_coverage: Vec<Span> = coverage
        .iter()
        .map(|span| (span.from_ms, span.to_ms))
        .collect();
    assert_eq!(
        recorded::uncovered(&core_coverage, T0, end),
        [(T0 + 1_000, end - 27_000)]
    );
    let rows = archive.seconds(&bg, end - 27_000, end).await.unwrap();
    assert_eq!(rows.len(), 27);
    assert!(rows.iter().all(|row| row.source == "bitget.trades.rest"));
    recorder.start();
    recorder.touch(&bg);
    settle(30).await;
    // The restarted round primed the stream from the backfill's end.
    assert_eq!(
        port.calls.lock().unwrap().last().copied(),
        Some((end, end + 6_000))
    );
    recorder.stop().await;
}

/// A call that covers nothing ends the walk; errors are tolerated (Python's
/// `test_backfill_stops_on_no_progress_and_failures`). Python asserts the
/// private `_safe_backfill` tolerates the failure; the public call surfaces
/// the error and the recording rounds swallow it.
#[tokio::test]
async fn backfill_stops_on_no_progress_and_failures() {
    let clock = ManualClock::at(T0 + 10_000);
    let bg = instrument_id("bitget:perp:BTCUSDT");
    let stuck = FakePort::new(
        Venue::Bitget,
        true,
        clock.clone(),
        Some(Arc::new(stuck_history)),
        Vec::new(),
    );
    let first = recorder_for(
        vec![TradeVenue {
            venue: Venue::Bitget,
            port: stuck.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        clock.clone(),
        Arc::new(MemoryArchive::default()),
    );
    assert_eq!(first.backfill(&bg).await.unwrap(), None);
    assert_eq!(stuck.calls.lock().unwrap().len(), 1);
    let failing = FakePort::new(Venue::Lighter, true, clock.clone(), None, Vec::new());
    let lighter = instrument_id("lighter:perp:BTC");
    let second = recorder_for(
        vec![TradeVenue {
            venue: Venue::Lighter,
            port: failing.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        clock.clone(),
        Arc::new(MemoryArchive::default()),
    );
    assert!(matches!(
        second.backfill(&lighter).await,
        Err(RecorderError::Venue(MarketError::Unavailable))
    ));
    let no_history = FakePort::new(Venue::Mexc, false, clock.clone(), None, Vec::new());
    let third = recorder_for(
        vec![TradeVenue {
            venue: Venue::Mexc,
            port: no_history.clone(),
            trades_history: false,
            taker_volume: false,
        }],
        clock.clone(),
        Arc::new(MemoryArchive::default()),
    );
    assert_eq!(
        third
            .backfill(&instrument_id("mexc:perp:BTC_USDT"))
            .await
            .unwrap(),
        None
    );
    assert!(no_history.calls.lock().unwrap().is_empty());
}

/// Newest published days first; unpublished yesterday is skipped (Python's
/// `test_day_archive_backfill_and_on_demand_imports`).
#[tokio::test]
async fn day_archive_backfill_and_on_demand_imports() {
    let now = T0;
    let today = utc_day_of(now);
    let days = FakeDays::new(HashMap::from([
        (shift_day(today, -1), DayOutcome::Unpublished),
        (shift_day(today, -2), DayOutcome::Published),
        (shift_day(today, -3), DayOutcome::Fails),
        (shift_day(today, -4), DayOutcome::Published),
    ]));
    let clock = ManualClock::at(now);
    let port = FakePort::new(Venue::Binance, false, clock.clone(), None, Vec::new());
    let archive = Arc::new(MemoryArchive::default());
    let mut settings = test_settings();
    settings.archive_backfill_days = 1;
    settings.archive_request_days = 2;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Binance,
            port: port.clone(),
            trades_history: false,
            taker_volume: true,
        }],
        archive.clone(),
        clock.clone(),
        settings,
        vec![days.clone()],
    );
    let bn = instrument_id("binance:spot:BTCUSDT");
    assert!(recorder.delta_venues().is_empty());
    assert!(
        recorder
            .seconds_bars(&bn, Timeframe::Second, now, now)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(days.requests.lock().unwrap().is_empty());
    assert_eq!(recorder.backfill(&bn).await.unwrap(), None);
    assert_eq!(
        days.requests.lock().unwrap().clone(),
        vec![shift_day(today, -1), shift_day(today, -2)]
    );
    let start = utc_day_bounds(shift_day(today, -4)).0;
    let bars = recorder
        .seconds_bars(
            &bn,
            Timeframe::Second,
            start,
            utc_day_bounds(shift_day(today, -1)).0,
        )
        .await
        .unwrap();
    assert!(bars.is_empty());
    let requests = days.requests.lock().unwrap().clone();
    assert_eq!(
        &requests[2..],
        &[shift_day(today, -3), shift_day(today, -4)]
    );
    let covered = archive.coverage(&bn, 0, now).await.unwrap();
    assert_eq!(
        covered,
        [
            StoreSpan::new(start, start + DAY_MS),
            StoreSpan::new(start + 2 * DAY_MS, start + 3 * DAY_MS),
        ]
    );
    // The failed day is not retried right away; unpublished older days
    // stop the walk.
    recorder
        .seconds_bars(&bn, Timeframe::Second, start - 5 * DAY_MS, start)
        .await
        .unwrap();
    let requests = days.requests.lock().unwrap().clone();
    assert!(!requests[4..].contains(&shift_day(today, -3)));
    assert_eq!(requests.last().copied(), Some(shift_day(today, -5)));
    let notes = recorder.history_notes(Venue::Binance);
    assert!(notes.contains(&"fake day archive".to_owned()));
    assert!(recorder.history_notes(Venue::Mexc).is_empty());
    recorder.prune_now().await;
    assert!(!days.pruned.lock().unwrap().is_empty());
    recorder.stop().await;
    assert!(days.closed.load(Ordering::SeqCst));
}

/// A day being imported is awaited, then found covered, not refetched
/// (Python's `test_concurrent_requests_import_a_day_once`). Python also
/// asserts the idle day locks are dropped at a prune; the locks are
/// private, so the observable half is that a later prune and import still
/// work.
#[tokio::test]
async fn concurrent_requests_import_a_day_once() {
    let now = T0;
    let yesterday = shift_day(utc_day_of(now), -1);
    let days = FakeDays::slow(HashMap::from([(yesterday, DayOutcome::Published)]));
    let clock = ManualClock::at(now);
    let port = FakePort::new(Venue::Binance, false, clock.clone(), None, Vec::new());
    let archive = Arc::new(MemoryArchive::default());
    let mut settings = test_settings();
    settings.archive_request_days = 1;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Binance,
            port,
            trades_history: false,
            taker_volume: true,
        }],
        archive.clone(),
        clock,
        settings,
        vec![days.clone()],
    );
    let bn = instrument_id("binance:spot:BTCUSDT");
    let (start, end) = utc_day_bounds(yesterday);
    let (first, second, third) = tokio::join!(
        recorder.seconds_bars(&bn, Timeframe::Second, start, end),
        recorder.seconds_bars(&bn, Timeframe::Second, start, end),
        recorder.seconds_bars(&bn, Timeframe::Second, start, end),
    );
    assert!(first.unwrap().is_empty());
    assert!(second.unwrap().is_empty());
    assert!(third.unwrap().is_empty());
    assert_eq!(days.requests.lock().unwrap().clone(), [yesterday]);
    assert_eq!(
        archive.coverage(&bn, start, end).await.unwrap(),
        [StoreSpan::new(start, end)]
    );
    recorder.prune_now().await;
    assert!(!days.pruned.lock().unwrap().is_empty());
    recorder
        .seconds_bars(&bn, Timeframe::Second, start, end)
        .await
        .unwrap();
    assert_eq!(days.requests.lock().unwrap().clone(), [yesterday]);
}

/// A restart sees earlier recordings, backfills them and keeps them
/// (Python's `test_startup_backfills_archived_instruments_and_always_on`),
/// over the store's SQLite trade archive.
#[tokio::test]
async fn startup_backfills_archived_instruments_and_always_on() {
    let path = std::env::temp_dir().join(format!(
        "joseph-recorder-{}-restart.sqlite",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let store = Arc::new(
        SqlStore::connect(&format!("sqlite:///{}", path.display()))
            .await
            .unwrap(),
    );
    store.migrate().await.unwrap();
    let archive: Arc<dyn TradeArchive> = store.clone();
    let hl = instrument_id("hyperliquid:perp:BTC");
    // Recorder one: a primed live recording.
    let clock = ManualClock::at(T0 + 6_000);
    let port = FakePort::new(
        Venue::Hyperliquid,
        true,
        clock.clone(),
        Some(priming_history(T0 + 6_000)),
        vec![live_script()],
    );
    archive
        .put(&hl, &[], &[StoreSpan::new(T0 - 1_000, T0)])
        .await
        .unwrap();
    let first = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port: port.clone(),
            trades_history: true,
            taker_volume: false,
        }],
        archive.clone(),
        clock.clone(),
        test_settings(),
        Vec::new(),
    );
    first.start();
    first.touch(&hl);
    settle(30).await;
    first.stop().await;
    // Recorder two: the seconds history survived the restart.
    let clock = ManualClock::at(T0 + 66_000);
    let bg_port = FakePort::new(
        Venue::Bitget,
        true,
        clock.clone(),
        Some(windowed_history(5_000)),
        vec![Vec::new()],
    );
    let bg = instrument_id("bitget:perp:BTCUSDT");
    archive
        .put(&bg, &[], &[StoreSpan::new(T0, T0 + 1_000)])
        .await
        .unwrap();
    let mut settings = test_settings();
    settings.always = vec![hl.clone()];
    settings.backfill_max_calls = 1;
    let second = TradeRecorder::new(
        vec![
            TradeVenue {
                venue: Venue::Hyperliquid,
                port,
                trades_history: true,
                taker_volume: false,
            },
            TradeVenue {
                venue: Venue::Bitget,
                port: bg_port.clone(),
                trades_history: true,
                taker_volume: false,
            },
        ],
        archive.clone(),
        clock.clone(),
        settings,
        Vec::new(),
    );
    let bars = second
        .seconds_bars(&hl, Timeframe::Second, T0, T0 + 4_000)
        .await
        .unwrap();
    assert_eq!(
        bars.iter().map(|bar| bar.base_volume).collect::<Vec<_>>(),
        [dec("3"), Decimal::ZERO, dec("3"), Decimal::ZERO]
    );
    second.start();
    settle(60).await;
    // The always-on instrument records, and the archived Bitget was
    // backfilled from its newest coverage.
    assert!(second.recording(&hl));
    assert_eq!(
        bg_port.calls.lock().unwrap().first().copied(),
        Some((T0 + 1_000, T0 + 65_000))
    );
    // The always lease never runs out.
    assert_eq!(second.expire(), Vec::new());
    second.stop().await;
    let _ = std::fs::remove_file(&path);
}

/// `prune_now` drops recorded data older than the retention (Python's
/// `test_retention_prunes_the_archive`).
#[tokio::test]
async fn retention_prunes_the_archive() {
    let clock = ManualClock::at(T0 + 10 * DAY_MS);
    let port = FakePort::new(Venue::Hyperliquid, false, clock.clone(), None, Vec::new());
    let archive = Arc::new(MemoryArchive::default());
    let hl = instrument_id("hyperliquid:perp:BTC");
    let row = TradeSecond {
        start_ms: T0,
        open: dec("1"),
        high: dec("1"),
        low: dec("1"),
        close: dec("1"),
        base_volume: dec("1"),
        quote_turnover: None,
        taker_buy_base_volume: None,
        trade_count: None,
        event_ts_ms: None,
        source: "x".to_owned(),
        received_at_ms: 0,
    };
    archive
        .put(&hl, &[row], &[StoreSpan::new(T0, T0 + 1_000)])
        .await
        .unwrap();
    let mut settings = test_settings();
    settings.retention_ms = 5 * DAY_MS;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port,
            trades_history: false,
            taker_volume: false,
        }],
        archive.clone(),
        clock.clone(),
        settings.clone(),
        Vec::new(),
    );
    assert_eq!(recorder.prune_now().await, 1);
    assert!(archive.instruments().await.unwrap().is_empty());
    assert!(recording_settings_note(&settings).starts_with("Public trades are recorded"));
    assert_eq!(
        recording_settings_note(&settings),
        "Public trades are recorded while the engine uses an instrument and \
kept 5 days, so seconds history and true delta accumulate across restarts; \
uncovered spans are reported as gaps."
    );
    // A seconds row is never delta-enriched, so it comes back unchanged.
    let candle = Candle {
        instrument_id: hl.clone(),
        timeframe: Timeframe::Second,
        start_ms: T0,
        end_ms: T0 + 1_000,
        open: dec("1"),
        high: dec("1"),
        low: dec("1"),
        close: dec("1"),
        base_volume: dec("1"),
        quote_turnover: Some(dec("1")),
        trade_count: Some(1),
        taker_buy_base_volume: None,
        taker_buy_method: None,
        is_final: true,
        revision: 0,
        source: "hyperliquid.trades".parse().unwrap(),
        feed_state: FeedState::Live,
        received_at_ms: 0,
        event_ts_ms: None,
    };
    assert_eq!(
        recorder
            .enrich(std::slice::from_ref(&candle))
            .await
            .unwrap(),
        [candle]
    );
}

/// Notes say whether recording backfills over REST or is live only
/// (Python's `test_history_notes_describe_the_source`).
#[tokio::test]
async fn history_notes_describe_the_source() {
    let clock = ManualClock::at(T0);
    for history in [true, false] {
        let port = FakePort::new(Venue::Lighter, history, clock.clone(), None, Vec::new());
        let recorder = recorder_for(
            vec![TradeVenue {
                venue: Venue::Lighter,
                port,
                trades_history: history,
                taker_volume: false,
            }],
            clock.clone(),
            Arc::new(MemoryArchive::default()),
        );
        let notes = recorder.history_notes(Venue::Lighter);
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].contains("REST"), history);
        assert!(recorder.history_notes(Venue::Mexc).is_empty());
    }
}

/// The settings parse with Python's defaults and clamps (the
/// `JOSEPH_TRADE_*` envs of the Python config).
#[test]
fn settings_parse_like_python() {
    let defaults = RecorderSettings::from_source(&HashMap::new());
    assert_eq!(defaults.retention_ms, 30 * DAY_MS);
    assert_eq!(defaults.max_instruments, 16);
    assert_eq!(defaults.backfill_max_calls, 20);
    assert_eq!(defaults.lease_ms, 300_000);
    assert_eq!(defaults.flush_interval_ms, 2_000);
    assert_eq!(defaults.grace_ms, 1_500);
    assert_eq!(defaults.retry, Duration::from_secs(30));
    assert_eq!(defaults.supervise, Duration::from_secs(30));
    assert_eq!(defaults.prune_interval_ms, 3_600_000);
    assert_eq!(defaults.archive_backfill_days, 1);
    assert_eq!(defaults.archive_request_days, 2);
    assert!(defaults.always.is_empty());

    let clamped = RecorderSettings::from_source(&HashMap::from([(
        "JOSEPH_TRADE_BAR_RETENTION_DAYS".to_owned(),
        "0.5".to_owned(),
    )]));
    assert_eq!(clamped.retention_ms, DAY_MS);
    let kept = RecorderSettings::from_source(&HashMap::from([(
        "JOSEPH_TRADE_BAR_RETENTION_DAYS".to_owned(),
        "45".to_owned(),
    )]));
    assert_eq!(kept.retention_ms, 45 * DAY_MS);

    let caps = RecorderSettings::from_source(&HashMap::from([
        (
            "JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS".to_owned(),
            "-3".to_owned(),
        ),
        (
            "JOSEPH_TRADE_BACKFILL_MAX_CALLS".to_owned(),
            "-1".to_owned(),
        ),
    ]));
    assert_eq!(caps.max_instruments, 0);
    assert_eq!(caps.backfill_max_calls, 0);

    let always = RecorderSettings::from_source(&HashMap::from([(
        "JOSEPH_TRADE_RECORD_INSTRUMENTS".to_owned(),
        "hyperliquid:perp:BTC, bitget:perp:BTCUSDT ,,".to_owned(),
    )]));
    assert_eq!(
        always.always,
        vec![
            instrument_id("hyperliquid:perp:BTC"),
            instrument_id("bitget:perp:BTCUSDT"),
        ]
    );

    // Python's `_bool`.
    assert!(parse_flag(None, true) && parse_flag(Some(""), true));
    assert!(
        parse_flag(Some("1"), false)
            && parse_flag(Some("TRUE"), false)
            && parse_flag(Some(" yes "), false)
            && parse_flag(Some("on"), false)
    );
    assert!(
        !parse_flag(Some("0"), true)
            && !parse_flag(Some("no"), true)
            && !parse_flag(Some("maybe"), true)
    );
}

/// The recording gates the composition root relies on (the unit-level half
/// of the Python `test_trade_recording_wiring.py` scenarios): capacity
/// zero leaves no lease to grant, and a taker-volume venue is not a delta
/// venue.
#[tokio::test]
async fn recording_gates_match_the_bootstrap() {
    let clock = ManualClock::at(T0);
    let port = FakePort::new(Venue::Hyperliquid, false, clock.clone(), None, Vec::new());
    let archive = Arc::new(MemoryArchive::default());
    let mut settings = test_settings();
    settings.max_instruments = 0;
    let recorder = TradeRecorder::new(
        vec![TradeVenue {
            venue: Venue::Hyperliquid,
            port,
            trades_history: false,
            taker_volume: true,
        }],
        archive,
        clock.clone(),
        settings,
        Vec::new(),
    );
    recorder.start();
    // trade_record_max_instruments=0 leaves no lease to grant.
    assert!(!recorder.touch(&instrument_id("hyperliquid:perp:BTC")));
    assert!(!recorder.recording(&instrument_id("hyperliquid:perp:BTC")));
    // The klines carry taker volume: no recorded true delta.
    assert!(recorder.delta_venues().is_empty());
    recorder.stop().await;
}
