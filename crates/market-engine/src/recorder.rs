// SPDX-License-Identifier: MIT
//! Trade recorder: archives venues' public trades with explicit coverage.
//!
//! Mirrors the Python service's `joseph.market_data.app.trade_recorder`.
//! Seconds history and true delta on minute-and-above bars both need the
//! venue's public trades, which most venues keep only briefly (Binance 48 h
//! of REST history, Bitget 90 days, Lighter about 53 minutes, MEXC and
//! Hyperliquid none). The recorder keeps them in a [`TradeArchive`] as
//! complete 1s aggregates plus coverage intervals, so history accumulates
//! across restarts:
//!
//! * **Live recording** runs per instrument while the engine uses it: every
//!   candle a feed session produces `touch`es its instrument (a lease — the
//!   touch hook rides the per-series `SharedFeed` lease points), and
//!   `always` instruments record permanently. It consumes the venue's
//!   [`TradePort`] trade frames: a segment starts at a proven venue time (a
//!   REST backfill) or at the first trade received, and a second is complete
//!   once delivery is proven past it (any frame, minus a grace). Outages
//!   that cannot be backfilled end the segment, so the archive never
//!   bridges them.
//! * **Backfill** runs when recording starts and, on startup, for every
//!   archived instrument: the gap since the newest coverage is walked back
//!   from now over the venue's REST trade history with a request budget.
//!   Complete past days come from official day archives where one exists,
//!   injected as [`DayArchive`] trait objects. Imports of one instrument-day
//!   are serialized, so concurrent requests fetch a day once. What the
//!   budget or the venue's window cannot reach stays uncovered and is
//!   reported as gaps by candle batches.
//! * **Retention** prunes aggregates and coverage older than
//!   `retention_ms` (`JOSEPH_TRADE_BAR_RETENTION_DAYS`).
//!
//! Archive writes and prunes run on one dedicated writer task, in order,
//! through a channel: a write that waits for the database (a commit or WAL
//! checkpoint flushing to a slow disk, or another transaction holding the
//! SQLite write lock or a PostgreSQL row lock) would otherwise stall every
//! request and stream of the service, long enough for WebSocket clients to
//! drop with a keepalive ping timeout.
//!
//! The recorder is also the `RecordedTrades` read side of the service:
//! archived seconds bars (importing archive days on demand) and true delta
//! for fully covered bars.

use futures_util::StreamExt;
use jiff::civil::Date;
use joseph_contracts::{Candle, FeedState, Instrument, Source, Timeframe, Transport, Venue};
use joseph_market_core::{
    Clock, MarketError, Span,
    recorded::{self, ceil_to, floor_to},
    seconds::{TradeFrame, TradePort},
    trade_bars::{BarLabels, DEFAULT_DEDUPE_CAPACITY, TradeBarBuilder},
    trades::TradeCoverage,
};
use joseph_market_feeds::day_archive::{DayArchive, DayImport};
use joseph_market_store::{
    Span as StoreSpan, StoreError,
    trade_archive::{TradeArchive, TradeSecond},
};
use std::{
    collections::{BTreeMap, HashMap},
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinHandle,
};

/// One day in milliseconds.
const DAY_MS: u64 = 86_400_000;
/// One second in milliseconds.
const SECOND_MS: u64 = 1_000;
/// The REST backfill walks back from this far before now: venues publish
/// the newest trades to their REST history with a short delay.
const PUBLISH_LAG_MS: u64 = 1_000;
/// An archive day whose import failed is not retried for 30 minutes.
const RETRY_FAILED_MS: u64 = 1_800_000;
/// Poll step of `wait_recorded`, mirroring Python's `_WAIT_STEP_S`.
const WAIT_STEP: Duration = Duration::from_millis(50);
/// A reconnect, gap or error this recent keeps a recording DEGRADED, in ms.
const RECENT_TROUBLE_MS: u64 = 60_000;
/// Silence budget before a recording reads STALE, in ms.
const STALE_AFTER_MS: u64 = 30_000;
/// Bars a recording segment keeps: complete bars move to `pending` as soon
/// as they are built, so a short window (ten minutes of 1s bars) suffices.
const RETENTION_BARS: u64 = 600;
/// The first connection primes up to this far ahead of now over REST, so a
/// subscribe lag stays inside the proven span.
const BACKFILL_SKEW_MS: u64 = 5_000;
/// A lease that never runs out (`always` instruments), as Python's 2**62.
const ALWAYS_LEASE_MS: u64 = 1 << 62;

/// Recording policy, mirroring Python's `RecorderSettings`.
#[derive(Clone, Debug)]
pub struct RecorderSettings {
    /// Archived history kept, in milliseconds (older data is pruned).
    pub retention_ms: u64,
    /// Instruments recorded live at the same time.
    pub max_instruments: usize,
    /// REST trade-history calls per backfill (each up to the adapter's page
    /// budget).
    pub backfill_max_calls: u32,
    /// How long a touch keeps an instrument recording, in milliseconds.
    pub lease_ms: u64,
    /// Archive write interval while recording, in milliseconds.
    pub flush_interval_ms: u64,
    /// Delivery grace before a second counts as complete, in milliseconds.
    pub grace_ms: u64,
    /// Delay before restarting a failed trade stream.
    pub retry: Duration,
    /// Interval of lease expiry and retention checks.
    pub supervise: Duration,
    /// Interval between retention prunes, in milliseconds.
    pub prune_interval_ms: u64,
    /// Past days imported from an official day archive when recording
    /// starts.
    pub archive_backfill_days: u32,
    /// Past days imported on demand per request.
    pub archive_request_days: u32,
    /// Instruments recorded permanently.
    pub always: Vec<Instrument>,
}

impl Default for RecorderSettings {
    /// The Python service's defaults.
    fn default() -> Self {
        Self {
            retention_ms: 30 * DAY_MS,
            max_instruments: 16,
            backfill_max_calls: 20,
            lease_ms: 300_000,
            flush_interval_ms: 2_000,
            grace_ms: 1_500,
            retry: Duration::from_secs(30),
            supervise: Duration::from_secs(30),
            prune_interval_ms: 3_600_000,
            archive_backfill_days: 1,
            archive_request_days: 2,
            always: Vec::new(),
        }
    }
}

impl RecorderSettings {
    /// Builds the policy from the process environment.
    ///
    /// Returns the settings parsed from the `JOSEPH_TRADE_*` variables with
    /// Python's defaults and clamping; unparseable numbers fall back to
    /// their default and unparseable `JOSEPH_TRADE_RECORD_INSTRUMENTS`
    /// entries are logged and skipped.
    pub fn from_env() -> Self {
        let source: HashMap<String, String> = std::env::vars().collect();
        Self::from_source(&source)
    }

    /// Builds the policy from `source`, mirroring the Python config parse.
    ///
    /// Args:
    /// `source`: Environment values by name (`JOSEPH_TRADE_RECORDING`,
    /// `JOSEPH_TRADE_BAR_RETENTION_DAYS`, `JOSEPH_TRADE_RECORD_INSTRUMENTS`,
    /// `JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS`,
    /// `JOSEPH_TRADE_BACKFILL_MAX_CALLS`).
    ///
    /// Returns the settings: retention clamps to at least one day, the
    /// instrument caps clamp to at least zero.
    pub fn from_source(source: &HashMap<String, String>) -> Self {
        let days: f64 = source
            .get("JOSEPH_TRADE_BAR_RETENTION_DAYS")
            .and_then(|value| value.parse().ok())
            .unwrap_or(30.0);
        let retention_ms = (days.max(1.0) * DAY_MS as f64) as u64;
        let max_instruments = source
            .get("JOSEPH_TRADE_RECORD_MAX_INSTRUMENTS")
            .and_then(|value| value.parse::<i64>().ok())
            .map_or(16, |value| value.max(0) as usize);
        let backfill_max_calls = source
            .get("JOSEPH_TRADE_BACKFILL_MAX_CALLS")
            .and_then(|value| value.parse::<i64>().ok())
            .map_or(20, |value| value.max(0) as u32);
        let always = source
            .get("JOSEPH_TRADE_RECORD_INSTRUMENTS")
            .map(|value| {
                value
                    .split(',')
                    .filter_map(|entry| match entry.trim().parse() {
                        Ok(instrument) => Some(instrument),
                        Err(err) => {
                            eprintln!(
                                "ignoring invalid JOSEPH_TRADE_RECORD_INSTRUMENTS entry: {err}"
                            );
                            None
                        }
                    })
                    .collect()
            })
            .unwrap_or_default();
        Self {
            retention_ms,
            max_instruments,
            backfill_max_calls,
            always,
            ..Self::default()
        }
    }
}

/// Parses a boolean environment value, as the Python config's `_bool`.
///
/// Args:
/// `value`: Raw value or `None`.
/// `default`: Value used when unset or empty.
///
/// Returns true for `1`, `true`, `yes` or `on` (any case, surrounding
/// spaces ignored); false for any other non-empty value.
pub fn parse_flag(value: Option<&str>, default: bool) -> bool {
    match value.map(str::trim) {
        None | Some("") => default,
        Some(text) => matches!(
            text.to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        ),
    }
}

/// Returns whether public trades are recorded (`JOSEPH_TRADE_RECORDING`).
///
/// Returns the flag with Python's default of true; the composition root
/// builds no recorder when it is false.
pub fn trade_recording_enabled() -> bool {
    parse_flag(
        std::env::var("JOSEPH_TRADE_RECORDING").ok().as_deref(),
        true,
    )
}

/// Returns the trade archive URL (`JOSEPH_TRADE_ARCHIVE_URL`), if set.
///
/// Returns the URL, or `None` when unset or empty, which stores the archive
/// in the main database instead.
pub fn trade_archive_url() -> Option<String> {
    std::env::var("JOSEPH_TRADE_ARCHIVE_URL")
        .ok()
        .filter(|url| !url.is_empty())
}

/// Describes the recording policy for capability notes.
///
/// Args:
/// `settings`: Recording policy.
///
/// Returns one sentence naming the retention in whole days.
pub fn recording_settings_note(settings: &RecorderSettings) -> String {
    let days = settings.retention_ms / DAY_MS;
    format!(
        "Public trades are recorded while the engine uses an instrument and \
kept {days} days, so seconds history and true delta accumulate across \
restarts; uncovered spans are reported as gaps."
    )
}

/// One venue the recorder records: its trade port plus the capability facts
/// Python reads from the adapter's `market_data` capabilities and the Rust
/// [`TradePort`] does not expose.
#[derive(Clone)]
pub struct TradeVenue {
    /// Venue whose trades are recorded.
    pub venue: Venue,
    /// The venue's public trades: REST history and live stream.
    pub port: Arc<dyn TradePort>,
    /// Whether the venue publishes a REST trade history.
    pub trades_history: bool,
    /// Whether the venue's klines carry taker-buy volume; a recorded venue
    /// without it gets its true delta from the recorded trades.
    pub taker_volume: bool,
}

/// Health of one live recording (the contract's `FeedHealth` shape).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecordingHealth {
    /// Venue whose recording the snapshot describes.
    pub venue: Venue,
    /// Derived state: `HEALTHY`, `DEGRADED`, `STALE` or `UNAVAILABLE`.
    pub state: &'static str,
    /// Reconnects recorded; the recorder restarts whole rounds, so this
    /// stays zero (Python counts reconnects in its ws layer).
    pub reconnects: u64,
    /// Unrecoverable outages recorded.
    pub gaps_detected: u64,
    /// Evaluation time, epoch milliseconds.
    pub as_of_ms: u64,
    /// Last frame receipt time.
    pub last_message_ms: Option<u64>,
    /// Silence since the last frame, in milliseconds.
    pub lag_ms: Option<u64>,
    /// Last error summary.
    pub last_error: Option<String>,
}

/// Failure of a recorder operation.
#[derive(Debug, thiserror::Error)]
pub enum RecorderError {
    /// The trade archive store failed.
    #[error("{0}")]
    Store(#[from] StoreError),
    /// The venue's trade stream or history failed.
    #[error("{0}")]
    Venue(#[from] MarketError),
}

/// One queued archive operation, owned by the single writer task.
enum WriteJob {
    /// Stores 1s aggregates and coverage of one instrument.
    Put {
        /// Instrument the aggregates belong to.
        instrument: Instrument,
        /// Complete 1s aggregates.
        seconds: Vec<TradeSecond>,
        /// Coverage intervals proven by them.
        covered: Vec<StoreSpan>,
        /// Replies to the write once it finished (whether it failed or not);
        /// `None` for fire-and-forget flushes.
        done: Option<oneshot::Sender<()>>,
    },
    /// Prunes the archive before a retention cut-off.
    Prune {
        /// Retention cut-off, epoch milliseconds.
        before_ms: u64,
        /// Replies with the number of 1s aggregates deleted.
        done: oneshot::Sender<u64>,
    },
    /// Replies once every earlier job finished (Python's `drain`).
    Barrier {
        /// Replies when the barrier was reached.
        done: oneshot::Sender<()>,
    },
}

/// Runs the archive writes and prunes of one recorder, in order, on one
/// task: a stalled write never holds up the streams or requests that queued
/// it (Python's writer thread).
async fn writer_task(archive: Arc<dyn TradeArchive>, mut jobs: mpsc::UnboundedReceiver<WriteJob>) {
    while let Some(job) = jobs.recv().await {
        match job {
            WriteJob::Put {
                instrument,
                seconds,
                covered,
                done,
            } => {
                if let Err(err) = archive.put(&instrument, &seconds, &covered).await {
                    eprintln!("trade archive write of {instrument} failed: {err}");
                }
                if let Some(done) = done {
                    let _ = done.send(());
                }
            }
            WriteJob::Prune { before_ms, done } => {
                let deleted = match archive.prune(before_ms).await {
                    Ok(deleted) => deleted,
                    Err(err) => {
                        eprintln!("trade archive prune failed: {err}");
                        0
                    }
                };
                let _ = done.send(deleted);
            }
            WriteJob::Barrier { done } => {
                let _ = done.send(());
            }
        }
    }
}

/// Serializable import of one instrument-day, mirroring Python's per-day
/// `asyncio.Lock`. `held` marks a lock currently in use, so an idle one can
/// be dropped at a prune (Python checks `locked()`).
struct DayLock {
    /// Serializes imports of the instrument-day.
    mutex: tokio::sync::Mutex<()>,
    /// Whether the lock is currently held.
    held: AtomicBool,
}

impl Default for DayLock {
    /// Creates an unheld lock.
    fn default() -> Self {
        Self {
            mutex: tokio::sync::Mutex::new(()),
            held: AtomicBool::new(false),
        }
    }
}

/// Holds a day lock until dropped, marking it unheld afterwards.
struct Held<'a> {
    /// The lock held.
    lock: &'a DayLock,
    /// The mutex guard of the lock.
    guard: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> Held<'a> {
    /// Waits for the lock and takes it.
    async fn acquire(lock: &'a DayLock) -> Self {
        let guard = lock.mutex.lock().await;
        lock.held.store(true, Ordering::SeqCst);
        Self { lock, guard }
    }
}

impl Drop for Held<'_> {
    /// Marks the lock unheld on the way out.
    fn drop(&mut self) {
        self.lock.held.store(false, Ordering::SeqCst);
        // Reading the guard keeps the mutex held until this returns, so the
        // lock is never marked unheld while still held.
        let _ = &self.guard;
    }
}

/// Mutable accumulator of one recording's health (Python's
/// `FeedHealthTracker`).
struct Tracker {
    /// Reconnects recorded.
    reconnects: u64,
    /// Missing trades recorded.
    gaps: u64,
    /// Last frame receipt time.
    last_message_ms: Option<u64>,
    /// Last error summary.
    last_error: Option<String>,
    /// Time of the last gap or error.
    last_trouble_ms: Option<u64>,
    /// Whether the stream is down.
    unavailable: bool,
}

impl Tracker {
    /// Creates a tracker without observations.
    fn new() -> Self {
        Self {
            reconnects: 0,
            gaps: 0,
            last_message_ms: None,
            last_error: None,
            last_trouble_ms: None,
            unavailable: false,
        }
    }

    /// Records a frame received at `now_ms`.
    fn record_message(&mut self, now_ms: u64) {
        self.last_message_ms = Some(now_ms);
        self.unavailable = false;
    }

    /// Records a gap detected at `now_ms`.
    fn record_gap(&mut self, now_ms: u64) {
        self.gaps += 1;
        self.last_trouble_ms = Some(now_ms);
    }

    /// Records a transient `error` at `now_ms`.
    fn record_error(&mut self, now_ms: u64, error: String) {
        self.last_error = Some(error);
        self.last_trouble_ms = Some(now_ms);
    }

    /// Marks the stream down at `now_ms` with `error`.
    fn set_unavailable(&mut self, now_ms: u64, error: String) {
        self.unavailable = true;
        self.record_error(now_ms, error);
    }

    /// Returns the derived state at `now_ms`, as Python's `snapshot`.
    fn state(&self, now_ms: u64) -> &'static str {
        let lag = self.last_message_ms.map(|at| now_ms.saturating_sub(at));
        if self.unavailable {
            "UNAVAILABLE"
        } else if lag.is_some_and(|lag| lag > STALE_AFTER_MS) {
            "STALE"
        } else if self
            .last_trouble_ms
            .is_some_and(|at| now_ms.saturating_sub(at) < RECENT_TROUBLE_MS)
            || self.last_message_ms.is_none()
        {
            "DEGRADED"
        } else {
            "HEALTHY"
        }
    }
}

/// Live recording state of one instrument (Python's `_Recording`).
struct Recording {
    /// Instrument recorded.
    instrument: Instrument,
    /// Health of the recording stream (gaps, reconnects).
    tracker: Tracker,
    /// Recording stops after this clock time unless touched again.
    lease_until_ms: u64,
    /// Recording task (`None` until started).
    task: Option<JoinHandle<()>>,
    /// 1s builder of the current coverage segment.
    builder: Option<TradeBarBuilder>,
    /// Whole-second venue time where the current segment starts, or `None`
    /// before it is known.
    segment_from: Option<u64>,
    /// Whole-second venue time up to which delivery is proven.
    proven: Option<u64>,
    /// Complete 1s aggregates not yet written, by start.
    pending: BTreeMap<u64, Candle>,
    /// Clock time of the last archive write.
    flushed_ms: u64,
}

/// Recorder state shared by every task, guarded by one mutex that is never
/// held across an await.
struct State {
    /// Whether supervision runs.
    started: bool,
    /// Live recordings by instrument.
    recordings: HashMap<Instrument, Recording>,
    /// The supervisor task.
    supervisor: Option<JoinHandle<()>>,
    /// Clock time of the last retention prune.
    last_prune_ms: Option<u64>,
    /// Failures of instrument-day imports, by instrument and day.
    failed_days: HashMap<(Instrument, Date), u64>,
    /// Import locks by instrument and day.
    day_locks: HashMap<(Instrument, Date), Arc<DayLock>>,
}

/// Records public trades into a [`TradeArchive`] (see the module docs).
pub struct TradeRecorder {
    /// Self reference so recording tasks can be spawned from `&self`.
    self_ref: OnceLock<Arc<Self>>,
    /// Recorded venues by venue; the parent injects exactly the venues with
    /// a native trade stream (Python filters its adapters on capabilities).
    venues: HashMap<Venue, TradeVenue>,
    /// Official day archives by venue.
    day_archives: HashMap<Venue, Arc<dyn DayArchive>>,
    /// Archive written and read.
    archive: Arc<dyn TradeArchive>,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Recording policy.
    settings: RecorderSettings,
    /// Shared recorder state.
    state: Mutex<State>,
    /// Channel of the single writer task.
    writer_tx: mpsc::UnboundedSender<WriteJob>,
}

impl TradeRecorder {
    /// Builds a stopped recorder over `venues`, `archive` and `clock`.
    ///
    /// Args:
    /// `venues`: One entry per recorded venue (the `Mock` venue is ignored,
    /// as in Python); `port` is the venue's trade stream and history,
    /// `trades_history` and `taker_volume` the capability facts the Rust
    /// `TradePort` does not expose.
    /// `archive`: Archive to write and read.
    /// `clock`: Time source.
    /// `settings`: Recording policy.
    /// `day_archives`: Official day archives (one per venue).
    ///
    /// Returns the recorder; must be called inside a tokio runtime, which
    /// hosts its writer task.
    pub fn new(
        venues: Vec<TradeVenue>,
        archive: Arc<dyn TradeArchive>,
        clock: Arc<dyn Clock>,
        settings: RecorderSettings,
        day_archives: Vec<Arc<dyn DayArchive>>,
    ) -> Arc<Self> {
        let venues: HashMap<Venue, TradeVenue> = venues
            .into_iter()
            .filter(|entry| entry.venue != Venue::Mock)
            .map(|entry| (entry.venue, entry))
            .collect();
        let day_archives: HashMap<Venue, Arc<dyn DayArchive>> = day_archives
            .into_iter()
            .map(|day_archive| (day_archive.venue(), day_archive))
            .collect();
        let (writer_tx, jobs) = mpsc::unbounded_channel();
        tokio::spawn(writer_task(Arc::clone(&archive), jobs));
        let recorder = Arc::new(Self {
            self_ref: OnceLock::new(),
            venues,
            day_archives,
            archive,
            clock,
            settings,
            state: Mutex::new(State {
                started: false,
                recordings: HashMap::new(),
                supervisor: None,
                last_prune_ms: None,
                failed_days: HashMap::new(),
                day_locks: HashMap::new(),
            }),
            writer_tx,
        });
        assert!(
            recorder.self_ref.set(Arc::clone(&recorder)).is_ok(),
            "self reference is set once"
        );
        recorder
    }

    /// The venues whose 1m-and-above bars get recorded true delta.
    ///
    /// Returns the recorded venues whose klines lack taker volume, sorted
    /// by venue name (Python returns a set).
    pub fn delta_venues(&self) -> Vec<Venue> {
        let mut venues: Vec<Venue> = self
            .venues
            .values()
            .filter(|entry| !entry.taker_volume)
            .map(|entry| entry.venue)
            .collect();
        venues.sort_by_key(|venue| venue.as_str());
        venues
    }

    /// Checks whether an instrument's venue streams recordable trades.
    ///
    /// Args:
    /// `instrument`: Instrument.
    ///
    /// Returns true when its venue is recorded.
    pub fn recordable(&self, instrument: &Instrument) -> bool {
        self.records_venue(&instrument.venue())
    }

    /// Checks whether a venue's trades can be recorded.
    ///
    /// Args:
    /// `venue`: Venue.
    ///
    /// Returns true when the venue was injected for recording.
    pub fn records_venue(&self, venue: &Venue) -> bool {
        self.venues.contains_key(venue)
    }

    /// Describes where a venue's recorded history comes from.
    ///
    /// Args:
    /// `venue`: Venue.
    ///
    /// Returns capability notes (empty when the venue is not recorded):
    /// the REST backfill note or the no-history note, plus the day-archive
    /// note when one exists.
    pub fn history_notes(&self, venue: Venue) -> Vec<String> {
        let Some(entry) = self.venues.get(&venue) else {
            return Vec::new();
        };
        let mut notes = Vec::new();
        if entry.trades_history {
            notes.push(format!(
                "Recording backfills the gap since the last recorded trade \
over the REST trade history, within a request budget ({} calls).",
                self.settings.backfill_max_calls
            ));
        } else {
            notes.push(
                "The venue publishes no trade history, so seconds bars and \
true delta exist only where trades were recorded live."
                    .to_owned(),
            );
        }
        if let Some(day_archive) = self.day_archives.get(&venue) {
            notes.push(day_archive.note().to_owned());
        }
        notes
    }

    /// Starts supervision: startup backfill, retention, always-on.
    ///
    /// Must run inside a tokio runtime: it spawns the supervisor task.
    /// Calling it again while started does nothing.
    pub fn start(&self) {
        let mut state = self.lock_state();
        if state.started {
            return;
        }
        state.started = true;
        let me = self.self_ref.get().expect("recorder is constructed");
        state.supervisor = Some(tokio::spawn(supervise(Arc::clone(me))));
    }

    /// Stops every recording (flushing it) and supervision.
    ///
    /// Aborts the recording and supervisor tasks and waits for them, then
    /// writes each open segment, drains the writer and closes the day
    /// archives.
    pub async fn stop(&self) {
        let mut handles = Vec::new();
        {
            let mut state = self.lock_state();
            state.started = false;
            for (_, mut recording) in state.recordings.drain() {
                self.close_segment(&mut recording);
                if let Some(task) = recording.task.take() {
                    task.abort();
                    handles.push(task);
                }
            }
            if let Some(supervisor) = state.supervisor.take() {
                supervisor.abort();
                handles.push(supervisor);
            }
        }
        // A task that already died of an unexpected error must not stop the
        // shutdown of the others (Python suppresses per task).
        for handle in handles {
            let _ = handle.await;
        }
        self.drain().await;
        for day_archive in self.day_archives.values() {
            day_archive.close().await;
        }
    }

    /// Starts or extends recording of an instrument in use.
    ///
    /// A new recording runs as a background task; the lease ends `lease_ms`
    /// after the latest touch. The engine's feed lease points call this for
    /// every candle a session produces.
    ///
    /// Args:
    /// `instrument`: Instrument in use.
    ///
    /// Returns true when the instrument is being recorded; false when the
    /// recorder is stopped, the venue is not recorded or `max_instruments`
    /// recordings already run.
    pub fn touch(&self, instrument: &Instrument) -> bool {
        let me = self.self_ref.get().expect("recorder is constructed");
        let now = self.clock.now_ms();
        let mut state = self.lock_state();
        if !state.started || !self.records_venue(&instrument.venue()) {
            return false;
        }
        if !state.recordings.contains_key(instrument) {
            if state.recordings.len() >= self.settings.max_instruments {
                return false;
            }
            state.recordings.insert(
                instrument.clone(),
                Recording {
                    instrument: instrument.clone(),
                    tracker: Tracker::new(),
                    lease_until_ms: 0,
                    task: None,
                    builder: None,
                    segment_from: None,
                    proven: None,
                    pending: BTreeMap::new(),
                    flushed_ms: 0,
                },
            );
            state
                .recordings
                .get_mut(instrument)
                .expect("just inserted")
                .task = Some(tokio::spawn(Self::run_recording(
                Arc::clone(me),
                instrument.clone(),
            )));
        }
        let recording = state.recordings.get_mut(instrument).expect("recorded");
        recording.lease_until_ms = recording
            .lease_until_ms
            .max(now.saturating_add(self.settings.lease_ms));
        true
    }

    /// Checks whether an instrument is being recorded live.
    ///
    /// Args:
    /// `instrument`: Instrument to check.
    ///
    /// Returns true while its recording runs.
    pub fn recording(&self, instrument: &Instrument) -> bool {
        let state = self.lock_state();
        state.recordings.contains_key(instrument)
    }

    /// Returns the health of every live recording.
    ///
    /// Returns health snapshots sorted by instrument (gaps count
    /// unrecoverable outages).
    pub fn health(&self) -> Vec<RecordingHealth> {
        let now = self.clock.now_ms();
        let state = self.lock_state();
        let mut snapshots: Vec<(String, RecordingHealth)> = state
            .recordings
            .values()
            .map(|recording| {
                (
                    recording.instrument.to_string(),
                    RecordingHealth {
                        venue: recording.instrument.venue(),
                        state: recording.tracker.state(now),
                        reconnects: recording.tracker.reconnects,
                        gaps_detected: recording.tracker.gaps,
                        as_of_ms: now,
                        last_message_ms: recording.tracker.last_message_ms,
                        lag_ms: recording
                            .tracker
                            .last_message_ms
                            .map(|at| now.saturating_sub(at)),
                        last_error: recording.tracker.last_error.clone(),
                    },
                )
            })
            .collect();
        snapshots.sort_by(|(left, _), (right, _)| left.cmp(right));
        snapshots
            .into_iter()
            .map(|(_, snapshot)| snapshot)
            .collect()
    }

    /// Stops recordings whose lease ran out.
    ///
    /// Their open segments are written now; the aborted tasks finish in the
    /// background.
    ///
    /// Returns the instruments that stopped recording, sorted by id.
    pub fn expire(&self) -> Vec<Instrument> {
        let now = self.clock.now_ms();
        let mut stopped = Vec::new();
        {
            let mut state = self.lock_state();
            let expired: Vec<Instrument> = state
                .recordings
                .iter()
                .filter(|(_, recording)| recording.lease_until_ms < now)
                .map(|(instrument, _)| instrument.clone())
                .collect();
            for instrument in expired {
                if let Some(mut recording) = state.recordings.remove(&instrument) {
                    self.close_segment(&mut recording);
                    if let Some(task) = recording.task.take() {
                        task.abort();
                    }
                    stopped.push(instrument);
                }
            }
        }
        stopped.sort_by_key(|instrument| instrument.to_string());
        stopped
    }

    /// Returns how far the live recording has proven delivery.
    ///
    /// Args:
    /// `instrument`: Instrument to check.
    ///
    /// Returns whole-second venue time in epoch milliseconds, or `None`
    /// when not recording (or before a segment starts).
    pub fn proven_until(&self, instrument: &Instrument) -> Option<u64> {
        let state = self.lock_state();
        state
            .recordings
            .get(instrument)
            .and_then(|recording| recording.proven)
    }

    /// Applies the retention to the archive and the day-archive cache.
    ///
    /// Returns the number of archived 1s aggregates deleted. The prune runs
    /// on the writer task, in order with the queued writes (Python runs it
    /// on the writer thread for the scheduled prune and inline for this
    /// call).
    pub async fn prune_now(&self) -> u64 {
        self.prune_scheduled().await
    }

    /// Waits until every queued archive write has finished.
    pub async fn drain(&self) {
        let (done, reply) = oneshot::channel();
        if self.writer_tx.send(WriteJob::Barrier { done }).is_err() {
            return;
        }
        let _ = reply.await;
    }

    /// Fills the gap since the newest coverage, newest trades first.
    ///
    /// Past days come from the venue's day archive first, if it has one;
    /// the rest is walked back from now over the REST trade history, at
    /// most `backfill_max_calls` calls, and never further back than the
    /// retention.
    ///
    /// Args:
    /// `instrument`: Instrument of a recorded venue.
    ///
    /// Returns the newest coverage end (a prime point for the live stream)
    /// when the venue has a REST trade history, else `None`.
    ///
    /// # Errors
    ///
    /// Propagates a failed REST trade-history call or archive read.
    pub async fn backfill(&self, instrument: &Instrument) -> Result<Option<u64>, RecorderError> {
        let Some(entry) = self.venues.get(&instrument.venue()) else {
            return Err(RecorderError::Venue(MarketError::InvalidRequest(
                "venue is not recorded",
            )));
        };
        let now = self.clock.now_ms();
        let floor_ms = now.saturating_sub(self.settings.retention_ms);
        let last = self.archive.covered_until(instrument).await?;
        let mut target = last.map_or(floor_ms, |last| last.max(floor_ms));
        if let Some(day_archive) = self.day_archives.get(&instrument.venue()) {
            self.import_days(
                instrument,
                day_archive,
                target,
                now,
                self.settings.archive_backfill_days,
                None,
            )
            .await;
            if let Some(newest) = self.archive.covered_until(instrument).await? {
                target = target.max(newest);
            }
        }
        if !entry.trades_history {
            return Ok(None);
        }
        let Some(support) = entry.port.trade_support(instrument) else {
            return Err(RecorderError::Venue(MarketError::InvalidRequest(
                "venue publishes no trade stream for the instrument",
            )));
        };
        let mut cursor = floor_to(now.saturating_sub(PUBLISH_LAG_MS), SECOND_MS);
        let mut calls = 0u32;
        while cursor > target && calls < self.settings.backfill_max_calls {
            let coverage = entry
                .port
                .trade_history(instrument, target, cursor, support.max_pages)
                .await?;
            calls += 1;
            let (rows, window) = recorded::archivable_seconds(
                &coverage,
                instrument,
                Source::new(entry.venue, Transport::TradesRest),
                self.clock.now_ms(),
            );
            if let Some(window) = window {
                let seconds: Vec<TradeSecond> = rows.iter().map(to_trade_second).collect();
                self.write_awaited(instrument, seconds, vec![window]).await;
            }
            let following = ceil_to(coverage.from_ms, SECOND_MS);
            if following >= cursor {
                break;
            }
            cursor = following;
        }
        if cursor > target {
            eprintln!(
                "backfill of {instrument} stopped {} s short (venue window or budget)",
                (cursor - target) / SECOND_MS
            );
        }
        Ok(self.archive.covered_until(instrument).await?)
    }

    /// Waits until the live recording has archived trades up to a time.
    ///
    /// Polls every 50 ms and writes the archive once the time is proven.
    ///
    /// Args:
    /// `instrument`: Instrument to wait for.
    /// `end_ms`: Venue time in epoch milliseconds that must be proven
    /// complete.
    /// `timeout`: Longest wait.
    ///
    /// Returns true when archived through `end_ms`; false when not
    /// recording, when the segment starts at or after `end_ms` (it can
    /// never cover it) or when the wait timed out.
    pub async fn wait_recorded(
        &self,
        instrument: &Instrument,
        end_ms: u64,
        timeout: Duration,
    ) -> bool {
        let steps = (timeout.as_secs_f64() / WAIT_STEP.as_secs_f64()).max(1.0) as usize;
        for _ in 0..=steps {
            let write = {
                let mut state = self.lock_state();
                let Some(recording) = state.recordings.get_mut(instrument) else {
                    return false;
                };
                let Some(segment_from) = recording.segment_from else {
                    return false;
                };
                if segment_from >= end_ms {
                    return false;
                }
                if recording.proven.is_some_and(|proven| proven >= end_ms) {
                    Some(self.flush(recording))
                } else {
                    None
                }
            };
            if let Some(write) = write {
                if let Some(write) = write {
                    let _ = write.await;
                }
                return true;
            }
            tokio::time::sleep(WAIT_STEP).await;
        }
        false
    }

    /// Returns archived seconds bars, importing archive days on demand.
    ///
    /// At most `archive_request_days` days are imported per call.
    ///
    /// Args:
    /// `instrument`: Instrument to read.
    /// `timeframe`: Seconds timeframe.
    /// `start_ms`: Inclusive start, epoch milliseconds.
    /// `end_ms`: Exclusive end, epoch milliseconds.
    ///
    /// Returns ascending final candles of complete buckets; empty for an
    /// empty range.
    ///
    /// # Errors
    ///
    /// Propagates a failed archive read.
    pub async fn seconds_bars(
        &self,
        instrument: &Instrument,
        timeframe: Timeframe,
        start_ms: u64,
        end_ms: u64,
    ) -> Result<Vec<Candle>, RecorderError> {
        if end_ms <= start_ms {
            return Ok(Vec::new());
        }
        let now = self.clock.now_ms();
        if let Some(day_archive) = self.day_archives.get(&instrument.venue()) {
            self.import_days(
                instrument,
                day_archive,
                start_ms,
                now,
                self.settings.archive_request_days,
                Some(end_ms - 1),
            )
            .await;
        }
        let coverage: Vec<Span> = self
            .archive
            .coverage(instrument, start_ms, end_ms)
            .await?
            .iter()
            .map(|span| (span.from_ms, span.to_ms))
            .collect();
        if coverage.is_empty() {
            return Ok(Vec::new());
        }
        let seconds: Vec<Candle> = self
            .archive
            .seconds(instrument, start_ms, end_ms)
            .await?
            .iter()
            .map(|row| row.to_candle(instrument))
            .collect::<Result<Vec<_>, _>>()?;
        let previous = self
            .archive
            .previous(instrument, start_ms)
            .await?
            .as_ref()
            .map(|row| row.to_candle(instrument))
            .transpose()?;
        Ok(recorded::rebuild_seconds(
            &seconds,
            &coverage,
            timeframe,
            start_ms,
            end_ms,
            previous.as_ref(),
            now,
        ))
    }

    /// Attaches recorded true delta to fully covered final bars.
    ///
    /// Args:
    /// `rows`: Candles of one or more series.
    ///
    /// Returns candles in the same order; final 1m-and-above bars of
    /// `delta_venues` without taker volume carry the true delta when
    /// recorded trades cover their whole span and the recorded volume
    /// agrees with the bar's.
    ///
    /// # Errors
    ///
    /// Propagates a failed archive read.
    pub async fn enrich(&self, rows: &[Candle]) -> Result<Vec<Candle>, RecorderError> {
        let mut out: Vec<Candle> = rows.to_vec();
        let delta_venues: Vec<Venue> = self
            .venues
            .values()
            .filter(|entry| !entry.taker_volume)
            .map(|entry| entry.venue)
            .collect();
        let wanted: Vec<usize> = out
            .iter()
            .enumerate()
            .filter(|(_, candle)| {
                candle.is_final
                    && !candle.timeframe.is_seconds()
                    && candle.taker_buy_base_volume.is_none()
                    && delta_venues.contains(&candle.instrument_id.venue())
            })
            .map(|(index, _)| index)
            .collect();
        let mut by_instrument: HashMap<Instrument, Vec<usize>> = HashMap::new();
        for index in wanted {
            by_instrument
                .entry(out[index].instrument_id.clone())
                .or_default()
                .push(index);
        }
        for (instrument, indexes) in by_instrument {
            let low = indexes
                .iter()
                .map(|&index| out[index].start_ms)
                .min()
                .expect("a group is non-empty");
            let high = indexes
                .iter()
                .map(|&index| out[index].end_ms)
                .max()
                .expect("a group is non-empty");
            let coverage: Vec<Span> = self
                .archive
                .coverage(&instrument, low, high)
                .await?
                .iter()
                .map(|span| (span.from_ms, span.to_ms))
                .collect();
            let covered: Vec<usize> = indexes
                .iter()
                .copied()
                .filter(|&index| {
                    recorded::covering(&coverage, out[index].start_ms, out[index].end_ms)
                })
                .collect();
            if covered.is_empty() {
                continue;
            }
            let flow_low = covered
                .iter()
                .map(|&index| out[index].start_ms)
                .min()
                .expect("covered is non-empty");
            let flow_high = covered
                .iter()
                .map(|&index| out[index].end_ms)
                .max()
                .expect("covered is non-empty");
            let flows: Vec<recorded::MinuteFlow> = self
                .archive
                .minute_flows(&instrument, flow_low, flow_high)
                .await?
                .iter()
                .map(|flow| recorded::MinuteFlow {
                    start_ms: flow.start_ms,
                    base_volume: flow.base_volume,
                    taker_buy_base_volume: flow.taker_buy_base_volume,
                })
                .collect();
            for index in covered {
                let flow =
                    recorded::span_flow(&flows, &coverage, out[index].start_ms, out[index].end_ms);
                out[index] = recorded::with_true_delta(out[index].clone(), flow);
            }
        }
        Ok(out)
    }

    // Internals -----------------------------------------------------------

    /// Locks the shared state, expecting no poison (no task panics while
    /// holding it: every await happens outside the lock).
    fn lock_state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .expect("recorder state lock is never poisoned")
    }

    /// Runs a backfill, recording but tolerating failures.
    ///
    /// A venue error is logged and treated as no backfill.
    ///
    /// Args:
    /// `instrument`: Instrument to backfill.
    ///
    /// Returns venue time to prime the live stream from, or `None`.
    async fn safe_backfill(&self, instrument: &Instrument) -> Option<u64> {
        match self.backfill(instrument).await {
            Ok(prime) => prime,
            Err(err) => {
                eprintln!("backfill of {instrument} failed: {err}");
                None
            }
        }
    }

    /// Imports uncovered complete past days from the day archive.
    ///
    /// Newest days first; a day that is not published yet (today's file
    /// appears the next day) is skipped, an older missing day stops the
    /// walk.
    ///
    /// Args:
    /// `instrument`: Instrument to import.
    /// `day_archive`: Archive of the instrument's venue.
    /// `from_ms`: Oldest time of interest, epoch milliseconds (never before
    /// the retention).
    /// `now_ms`: Current time, epoch milliseconds.
    /// `max_days`: Most days to import.
    /// `until_ms`: Newest time of interest, epoch milliseconds (defaults to
    /// `now_ms`).
    ///
    /// Returns the number of days imported.
    async fn import_days(
        &self,
        instrument: &Instrument,
        day_archive: &Arc<dyn DayArchive>,
        from_ms: u64,
        now_ms: u64,
        max_days: u32,
        until_ms: Option<u64>,
    ) -> u32 {
        if max_days == 0 {
            return 0;
        }
        let oldest = from_ms.max(now_ms.saturating_sub(self.settings.retention_ms));
        let today = day_archive.day_of(now_ms);
        let newest_day = day_archive.day_of(until_ms.unwrap_or(now_ms).min(now_ms));
        let Ok(yesterday) = today.checked_sub(jiff::Span::new().days(1)) else {
            return 0;
        };
        let mut day = yesterday.min(newest_day);
        let mut imported = 0u32;
        while day_archive.day_bounds(day).1 > oldest && imported < max_days {
            let found = self.import_day(instrument, day_archive, day, now_ms).await;
            if found == Some(true) {
                imported += 1;
            }
            if found == Some(false) && day < yesterday {
                break;
            }
            day = match day.checked_sub(jiff::Span::new().days(1)) {
                Ok(day) => day,
                Err(_) => break,
            };
        }
        imported
    }

    /// Imports one day unless it is covered or failed recently.
    ///
    /// Imports of one instrument-day are serialized and coverage is checked
    /// under the lock, so concurrent requests download a day once. The
    /// returned day is persisted through the writer before the lock is
    /// released (Python's sink writes inline), so the next serialized
    /// request sees the coverage.
    ///
    /// Args:
    /// `instrument`: Instrument to import.
    /// `day_archive`: Archive of the instrument's venue.
    /// `day`: Archive day.
    /// `now_ms`: Current time, epoch milliseconds.
    ///
    /// Returns true when imported, false when the day is not published, and
    /// `None` when it was skipped (covered or failed recently) or failed
    /// now.
    async fn import_day(
        &self,
        instrument: &Instrument,
        day_archive: &Arc<dyn DayArchive>,
        day: Date,
        now_ms: u64,
    ) -> Option<bool> {
        let (start_ms, end_ms) = day_archive.day_bounds(day);
        let lock = {
            let mut state = self.lock_state();
            state
                .day_locks
                .entry((instrument.clone(), day))
                .or_default()
                .clone()
        };
        let _held = Held::acquire(&lock).await;
        let coverage: Vec<Span> = match self.archive.coverage(instrument, start_ms, end_ms).await {
            Ok(spans) => spans
                .iter()
                .map(|span| (span.from_ms, span.to_ms))
                .collect(),
            Err(err) => {
                eprintln!("trade archive coverage read of {instrument} failed: {err}");
                return None;
            }
        };
        let failed = {
            let state = self.lock_state();
            state.failed_days.get(&(instrument.clone(), day)).copied()
        };
        if recorded::covering(&coverage, start_ms, end_ms)
            || failed.is_some_and(|at| now_ms.saturating_sub(at) < RETRY_FAILED_MS)
        {
            return None;
        }
        match day_archive.import_day(instrument, day, now_ms).await {
            Ok(import) => {
                if import.imported {
                    let DayImport {
                        seconds,
                        coverage,
                        imported,
                    } = import;
                    let seconds: Vec<TradeSecond> = seconds.iter().map(to_trade_second).collect();
                    let covered: Vec<Span> = coverage.into_iter().collect();
                    self.write_awaited(instrument, seconds, covered).await;
                    return Some(imported);
                }
                Some(false)
            }
            Err(err) => {
                {
                    let mut state = self.lock_state();
                    state.failed_days.insert((instrument.clone(), day), now_ms);
                }
                eprintln!("archive day {day} of {instrument} failed: {err}");
                None
            }
        }
    }

    /// Records one instrument until its recording is stopped, restarting
    /// failed streams (Python's `_run`).
    ///
    /// Each round backfills, then consumes one trade connection primed from
    /// the backfill's coverage end. When the connection fails or ends, the
    /// segment is written and closed, and a new round starts after `retry`.
    /// Python's ws layer reconnects inside a round; the recorder restarts
    /// whole rounds, which is the granularity its tests pin.
    async fn run_recording(me: Arc<Self>, instrument: Instrument) {
        loop {
            if !me.is_active(&instrument) {
                break;
            }
            let prime = me.safe_backfill(&instrument).await;
            if !me.is_active(&instrument) {
                break;
            }
            let failure = me.record_round(&instrument, prime).await;
            if !me.is_active(&instrument) {
                break;
            }
            if let Some(err) = failure {
                {
                    let mut state = me.lock_state();
                    if let Some(recording) = state.recordings.get_mut(&instrument) {
                        recording
                            .tracker
                            .set_unavailable(me.clock.now_ms(), err.to_string());
                        me.close_segment(recording);
                    }
                }
                eprintln!("trade recording of {instrument} stopped: {err}");
            }
            tokio::time::sleep(me.settings.retry).await;
        }
    }

    /// Checks whether the instrument still records (not expired, not
    /// stopped).
    fn is_active(&self, instrument: &Instrument) -> bool {
        let state = self.lock_state();
        state.recordings.contains_key(instrument)
    }

    /// Records one trade connection of an instrument (Python's ws-layer
    /// round: prime the first connection, then apply every frame).
    ///
    /// Args:
    /// `instrument`: Instrument recorded.
    /// `prime`: Coverage end from the round's backfill, if any.
    ///
    /// Returns the error that ended the connection, or `None` when the
    /// recording stopped mid-round. A connection that ends without an error
    /// reports `Disconnected`, as Python's ws layer reconnects on a closed
    /// socket.
    async fn record_round(
        &self,
        instrument: &Instrument,
        prime: Option<u64>,
    ) -> Option<MarketError> {
        let entry = self.venues.get(&instrument.venue())?;
        let Some(support) = entry.port.trade_support(instrument) else {
            return Some(MarketError::InvalidRequest(
                "venue publishes no trade stream for the instrument",
            ));
        };
        let mut frames = match entry.port.connect_trades(instrument).await {
            Ok(frames) => frames,
            Err(err) => return Some(err),
        };
        // The first connection primes over REST from the backfill's end: a
        // result reaching it proves the segment start (Python's ws layer
        // backfills its first connection and reports a CoverageStart).
        let mut recovery: Option<(u64, TradeCoverage)> = None;
        if let Some(prime_ms) = prime.filter(|_| entry.trades_history) {
            let now = self.clock.now_ms();
            let end = now.max(prime_ms).saturating_add(BACKFILL_SKEW_MS);
            if let Ok(coverage) = entry
                .port
                .trade_history(instrument, prime_ms, end, support.max_pages)
                .await
                && coverage.from_ms <= prime_ms
            {
                recovery = Some((prime_ms, coverage));
            }
        }
        {
            let mut state = self.lock_state();
            let recording = state.recordings.get_mut(instrument)?;
            self.close_segment(recording);
            recording.builder = Some(self.builder(instrument));
            let started_at = self.clock.now_ms();
            match recovery {
                Some((prime_ms, coverage)) => {
                    recording
                        .builder
                        .as_mut()
                        .expect("builder was just created")
                        .start_segment(Some(prime_ms));
                    let start = ceil_to(prime_ms, SECOND_MS);
                    recording.segment_from = Some(start);
                    recording.proven = Some(start);
                    let bars = recording
                        .builder
                        .as_mut()
                        .expect("builder was just created")
                        .add(&coverage.trades, started_at);
                    self.keep(recording, bars);
                }
                None => {
                    recording
                        .builder
                        .as_mut()
                        .expect("builder was just created")
                        .start_segment(None);
                    recording.segment_from = None;
                    recording.proven = None;
                }
            }
        }
        while let Some(item) = frames.next().await {
            if !self.is_active(instrument) {
                return None;
            }
            let now = self.clock.now_ms();
            match item {
                Ok(TradeFrame::Trades(trades)) => {
                    let mut state = self.lock_state();
                    let recording = state.recordings.get_mut(instrument)?;
                    recording.tracker.record_message(now);
                    if recording.segment_from.is_none() && !trades.is_empty() {
                        // Trades of the first trade's own second may have
                        // been sent before the stream connected, so coverage
                        // starts at the next whole second (Python's
                        // on_event).
                        let start = ceil_to(trades[0].ts_ms + 1, SECOND_MS);
                        recording.segment_from = Some(start);
                        recording.proven = Some(start);
                    }
                    if !trades.is_empty()
                        && let Some(builder) = recording.builder.as_mut()
                    {
                        let bars = builder.add(&trades, now);
                        self.keep(recording, bars);
                    }
                    // Every frame proves delivery up to its receipt time
                    // minus the grace and finalizes the seconds before
                    // it (Python's FrameReceived, which follows every
                    // frame).
                    let through = now.saturating_sub(self.settings.grace_ms);
                    if let Some(builder) = recording.builder.as_mut() {
                        let bars = builder.finalize_through(through, now);
                        self.keep(recording, bars);
                    }
                    if let Some(segment_from) = recording.segment_from {
                        let floor = floor_to(through, SECOND_MS);
                        recording.proven =
                            Some(recording.proven.unwrap_or(segment_from).max(floor));
                    }
                    if now.saturating_sub(recording.flushed_ms) >= self.settings.flush_interval_ms {
                        self.flush(recording);
                    }
                }
                Ok(TradeFrame::Malformed) => {
                    // Unparseable frame: its trades are lost, so the outage
                    // ends the segment (Python's ws layer records a gap and
                    // starts an unproven segment).
                    let mut state = self.lock_state();
                    let recording = state.recordings.get_mut(instrument)?;
                    recording
                        .tracker
                        .record_error(now, "unparseable trade frame".to_owned());
                    recording.tracker.record_gap(now);
                    self.close_segment(recording);
                    recording.builder = Some(self.builder(instrument));
                    recording
                        .builder
                        .as_mut()
                        .expect("builder was just created")
                        .start_segment(None);
                }
                Err(err) => return Some(err),
            }
        }
        Some(MarketError::Disconnected)
    }

    /// Creates the 1s builder of a new coverage segment.
    ///
    /// Args:
    /// `instrument`: Instrument recorded.
    ///
    /// Returns a builder of 1s bars labelled `<venue>.trades`.
    fn builder(&self, instrument: &Instrument) -> TradeBarBuilder {
        TradeBarBuilder::new(
            instrument.clone(),
            Timeframe::Second,
            BarLabels {
                source: Source::new(instrument.venue(), Transport::Trades),
                feed_state: FeedState::Live,
                buy_volume_method: None,
            },
            RETENTION_BARS,
            DEFAULT_DEDUPE_CAPACITY,
        )
    }

    /// Collects complete 1s aggregates for the next write (Python's
    /// `_keep`); flat seconds are not stored: coverage already proves them.
    fn keep(&self, recording: &mut Recording, bars: Vec<Candle>) {
        for bar in bars {
            if recorded::archivable(&bar) {
                recording.pending.insert(bar.start_ms, bar);
            }
        }
    }

    /// Queues proven-complete aggregates and coverage for the archive.
    ///
    /// Writes the segment's coverage up to `proven` and the pending
    /// aggregates before it; later aggregates stay pending.
    ///
    /// Args:
    /// `recording`: Recording state.
    ///
    /// Returns the queued write's reply, or `None` when nothing is proven
    /// yet.
    fn flush(&self, recording: &mut Recording) -> Option<oneshot::Receiver<()>> {
        recording.flushed_ms = self.clock.now_ms();
        let (Some(start), Some(end)) = (recording.segment_from, recording.proven) else {
            return None;
        };
        if end <= start {
            return None;
        }
        let ready: Vec<u64> = recording
            .pending
            .range(..end)
            .map(|(&start, _)| start)
            .collect();
        let seconds: Vec<TradeSecond> = ready
            .into_iter()
            .filter_map(|start| recording.pending.remove(&start))
            .map(|bar| to_trade_second(&bar))
            .collect();
        self.write(recording.instrument.clone(), seconds, vec![(start, end)])
    }

    /// Flushes and forgets the current coverage segment (Python's
    /// `_close_segment`).
    fn close_segment(&self, recording: &mut Recording) {
        self.flush(recording);
        recording.builder = None;
        recording.segment_from = None;
        recording.proven = None;
        recording.pending.clear();
    }

    /// Queues an archive write on the writer task (Python's `_write`).
    ///
    /// Writes run in submission order. A failed write is logged; the
    /// aggregates it carried are lost like those of an outage, and the
    /// coverage it would have added stays a gap.
    ///
    /// Args:
    /// `instrument`: Instrument the aggregates belong to.
    /// `seconds`: Complete 1s aggregates.
    /// `covered`: Coverage intervals proven by them.
    ///
    /// Returns the write's reply, or `None` when the writer is gone.
    fn write(
        &self,
        instrument: Instrument,
        seconds: Vec<TradeSecond>,
        covered: Vec<Span>,
    ) -> Option<oneshot::Receiver<()>> {
        let covered: Vec<StoreSpan> = covered
            .into_iter()
            .map(|(from_ms, to_ms)| StoreSpan::new(from_ms, to_ms))
            .collect();
        let (done, reply) = oneshot::channel();
        let job = WriteJob::Put {
            instrument,
            seconds,
            covered,
            done: Some(done),
        };
        if self.writer_tx.send(job).is_err() {
            return None;
        }
        Some(reply)
    }

    /// Queues an archive write and waits for it; awaiting never fails (a
    /// failed write is logged by the writer).
    async fn write_awaited(
        &self,
        instrument: &Instrument,
        seconds: Vec<TradeSecond>,
        covered: Vec<Span>,
    ) {
        if let Some(reply) = self.write(instrument.clone(), seconds, covered) {
            let _ = reply.await;
        }
    }

    /// Applies the retention on the writer task and prunes the day-archive
    /// cache (Python's `_prune`).
    async fn prune_scheduled(&self) -> u64 {
        let cutoff = self
            .clock
            .now_ms()
            .saturating_sub(self.settings.retention_ms);
        let deleted = self.prune_archived(cutoff).await;
        self.pruned(cutoff, deleted).await
    }

    /// Runs the archive prune on the writer task, in order with the queued
    /// writes.
    async fn prune_archived(&self, cutoff: u64) -> u64 {
        let (done, reply) = oneshot::channel();
        if self
            .writer_tx
            .send(WriteJob::Prune {
                before_ms: cutoff,
                done,
            })
            .is_err()
        {
            return 0;
        }
        reply.await.unwrap_or(0)
    }

    /// Prunes the day-archive cache after the archive was pruned and
    /// records the prune time (Python's `_pruned`).
    async fn pruned(&self, cutoff: u64, deleted: u64) -> u64 {
        for day_archive in self.day_archives.values() {
            let _ = day_archive.prune(cutoff).await;
        }
        {
            let mut state = self.lock_state();
            state
                .day_locks
                .retain(|_, lock| lock.held.load(Ordering::SeqCst));
            state.last_prune_ms = Some(self.clock.now_ms());
        }
        if deleted > 0 {
            eprintln!("pruned {deleted} archived 1s aggregates");
        }
        deleted
    }
}

/// Runs the supervisor of one recorder until it is aborted (Python's
/// `_supervise`): startup prune, always-on leases, startup backfill of
/// archived instruments, then periodic expiry and retention.
async fn supervise(me: Arc<TradeRecorder>) {
    me.prune_scheduled().await;
    for instrument in me.settings.always.clone() {
        if me.touch(&instrument) {
            // A lease that never runs out: `always` instruments record for
            // the life of the recorder (Python: 2**62).
            let mut state = me.lock_state();
            if let Some(recording) = state.recordings.get_mut(&instrument) {
                recording.lease_until_ms = ALWAYS_LEASE_MS;
            }
        }
    }
    match me.archive.instruments().await {
        Ok(instruments) => {
            for instrument in instruments {
                {
                    let state = me.lock_state();
                    if state.recordings.contains_key(&instrument)
                        || !me.records_venue(&instrument.venue())
                    {
                        continue;
                    }
                }
                me.safe_backfill(&instrument).await;
            }
        }
        Err(err) => {
            eprintln!("trade recorder could not list archived instruments: {err}");
        }
    }
    loop {
        tokio::time::sleep(me.settings.supervise).await;
        me.expire();
        let due = {
            let state = me.lock_state();
            state.last_prune_ms.is_none_or(|last| {
                me.clock.now_ms().saturating_sub(last) >= me.settings.prune_interval_ms
            })
        };
        if due {
            me.prune_scheduled().await;
        }
    }
}

/// Converts a built 1s aggregate into the archive's stored row.
fn to_trade_second(bar: &Candle) -> TradeSecond {
    TradeSecond {
        start_ms: bar.start_ms,
        open: bar.open,
        high: bar.high,
        low: bar.low,
        close: bar.close,
        base_volume: bar.base_volume,
        quote_turnover: bar.quote_turnover,
        taker_buy_base_volume: bar.taker_buy_base_volume,
        trade_count: bar.trade_count,
        event_ts_ms: bar.event_ts_ms,
        source: bar.source.to_string(),
        received_at_ms: bar.received_at_ms,
    }
}
