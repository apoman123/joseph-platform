// SPDX-License-Identifier: MIT
//! Capabilities and observed feed health of the live venues for
//! `GET /v1/venues` and `/health`, as the Python service lists them.
//!
//! [`VenueHealth`] ports Python's `FeedHealthTracker`: one REST tracker per
//! venue and one tracker per open stream session. Health is derived, never
//! asserted: `UNAVAILABLE` when the source cannot be reached, `STALE` once
//! no message arrived within the budget, `DEGRADED` on a fallback transport
//! (polling), within a minute of a reconnect or error, or before the first
//! message, otherwise `HEALTHY`. The venue reports its worst open session,
//! else its REST tracker. [`Tracked`] wraps a venue provider and records
//! every history call and stream update.
//!
//! [`LiveVenue`] lists a venue's contract `VenueCapabilities`: the Python
//! adapter's static description (`fixtures/v1/venue-capabilities.json`,
//! recorded by `tools/market_v1_goldens.py`) with the market types and
//! timeframes this service actually routes and serves.

use crate::{api::venues::VenueStatusPort, catalog::CatalogErrors};
use futures_util::{StreamExt, future::BoxFuture};
use joseph_contracts::{Candle, FeedState, Instrument, MarketType, Source, Timeframe, Venue};
use joseph_market_core::{
    CandleStream, Capabilities, Clock, HistoryWindow, LiveMode, MarketDataPort, MarketError,
    Series, Span, Volume, aggregate::derived_timeframes, price_basis::Factors,
};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
};

/// A reconnect, gap or error this recent keeps a feed DEGRADED, in ms.
const RECENT_TROUBLE_MS: u64 = 60_000;
/// Python's capability descriptions of the listed live venues: the
/// keyless crypto venues plus the exchange and rate venues.
const RECORDED: &str = include_str!("../fixtures/v1/venue-capabilities.json");

/// Mutable accumulator of one feed's observations (Python
/// `FeedHealthTracker`).
#[derive(Clone, Debug)]
struct Tracker {
    /// Requested feed mode.
    feed_mode: &'static str,
    /// Silence budget before the feed is stale, in milliseconds.
    stale_after_ms: u64,
    /// Transport now delivering data.
    transport: &'static str,
    /// Provenance of delivered data.
    feed_state: &'static str,
    /// Whether the feed runs on a degraded fallback transport.
    fallback: bool,
    /// Reconnects recorded.
    reconnects: u64,
    /// Missing bars recorded.
    gaps: u64,
    /// Last message receipt time.
    last_message_ms: Option<u64>,
    /// Last error summary.
    last_error: Option<String>,
    /// Time of the last reconnect, gap or error.
    last_trouble_ms: Option<u64>,
    /// Whether the source is unreachable.
    unavailable: bool,
}

impl Tracker {
    /// Creates a connecting tracker for `feed_mode` going stale after
    /// `stale_after_ms` of silence.
    fn new(feed_mode: &'static str, stale_after_ms: u64) -> Self {
        Self {
            feed_mode,
            stale_after_ms,
            transport: "NONE",
            feed_state: "CONNECTING",
            fallback: false,
            reconnects: 0,
            gaps: 0,
            last_message_ms: None,
            last_error: None,
            last_trouble_ms: None,
            unavailable: false,
        }
    }

    /// Records the active `transport` delivering `feed_state` data, on a
    /// `fallback` or not.
    fn set_transport(&mut self, transport: &'static str, feed_state: &'static str, fallback: bool) {
        self.transport = transport;
        self.feed_state = feed_state;
        self.fallback = fallback;
        self.unavailable = false;
    }

    /// Records a message received at `now_ms`.
    fn record_message(&mut self, now_ms: u64) {
        self.last_message_ms = Some(now_ms);
        self.unavailable = false;
    }

    /// Records a transient `error` at `now_ms`.
    fn record_error(&mut self, now_ms: u64, error: String) {
        self.last_error = Some(error);
        self.last_trouble_ms = Some(now_ms);
    }

    /// Records a reconnect at `now_ms` caused by `error`.
    fn record_reconnect(&mut self, now_ms: u64, error: String) {
        self.reconnects += 1;
        self.record_error(now_ms, error);
    }

    /// Marks the source unreachable at `now_ms` with `error`.
    fn set_unavailable(&mut self, now_ms: u64, error: String) {
        self.unavailable = true;
        self.transport = "NONE";
        self.feed_state = "UNAVAILABLE";
        self.record_error(now_ms, error);
    }

    /// Returns the derived state at `now_ms` and the feed state shown.
    fn state(&self, now_ms: u64) -> (&'static str, &'static str) {
        let lag = self.last_message_ms.map(|at| now_ms.saturating_sub(at));
        if self.unavailable {
            ("UNAVAILABLE", self.feed_state)
        } else if lag.is_some_and(|lag| lag > self.stale_after_ms) {
            let shown = if matches!(self.feed_state, "LIVE" | "POLL") {
                "STALE"
            } else {
                self.feed_state
            };
            ("STALE", shown)
        } else if self.fallback
            || self
                .last_trouble_ms
                .is_some_and(|at| now_ms.saturating_sub(at) < RECENT_TROUBLE_MS)
            || self.last_message_ms.is_none()
        {
            ("DEGRADED", self.feed_state)
        } else {
            ("HEALTHY", self.feed_state)
        }
    }

    /// Returns the contract `FeedHealth` of `venue` at `now_ms`.
    fn snapshot(&self, venue: Venue, now_ms: u64) -> Value {
        let (state, feed_state) = self.state(now_ms);
        json!({
            "venue": venue.as_str(),
            "state": state,
            "feed_mode": self.feed_mode,
            "feed_state": feed_state,
            "transport": self.transport,
            "last_message_ms": self.last_message_ms,
            "lag_ms": self.last_message_ms.map(|at| now_ms.saturating_sub(at)),
            "reconnects": self.reconnects,
            "gaps_detected": self.gaps,
            "last_error": self.last_error,
            "as_of_ms": now_ms,
        })
    }
}

/// Notified with a fresh contract `FeedHealth` whenever a mutation changed
/// the state shown for a venue, as Python's `on_health` handler is. The
/// venues are built before the stream hub, so [`VenueHealth`] holds the
/// registration slot and the stream side fills it in once the hub exists
/// (with [`crate::api::stream::health_notifier`]).
pub type HealthNotifier = Arc<dyn Fn(Value) + Send + Sync>;

/// Rank of a health state, worst first.
fn rank(state: &str) -> u8 {
    match state {
        "UNAVAILABLE" => 0,
        "STALE" => 1,
        "DEGRADED" => 2,
        _ => 3,
    }
}

/// Observed health of one venue: its REST calls and open stream sessions.
pub struct VenueHealth {
    /// Venue tracked.
    venue: Venue,
    /// Clock of the observations.
    clock: Arc<dyn Clock>,
    /// Silence budget of a stream session, in milliseconds.
    stale_after_ms: u64,
    /// Tracker of REST calls.
    rest: Mutex<Tracker>,
    /// Tracker of each open stream session.
    sessions: Mutex<HashMap<u64, Tracker>>,
    /// Next session number.
    next_session: AtomicU64,
    /// Handler notified on shown-state transitions, once the stream side
    /// wires it.
    notifier: Mutex<Option<HealthNotifier>>,
}

impl VenueHealth {
    /// Creates the health of `venue` observed with `clock`; stream sessions
    /// go stale after `stale_after_ms` of silence and REST after twenty
    /// times that, as in Python.
    pub fn new(venue: Venue, clock: Arc<dyn Clock>, stale_after_ms: u64) -> Self {
        Self {
            venue,
            clock,
            stale_after_ms,
            rest: Mutex::new(Tracker::new("REST_POLL", stale_after_ms * 20)),
            sessions: Mutex::default(),
            next_session: AtomicU64::new(0),
            notifier: Mutex::new(None),
        }
    }

    /// Returns the venue tracked.
    pub fn venue(&self) -> Venue {
        self.venue
    }

    /// Fills in the registration slot with `notifier`, called with a fresh
    /// contract `FeedHealth` whenever a mutation changes the state shown
    /// for this venue, as the Python service's `on_health` handler is. The
    /// stream side calls this once the hub exists: the venues are built
    /// before it.
    pub fn set_notifier(&self, notifier: HealthNotifier) {
        *self
            .notifier
            .lock()
            .expect("venue health lock is never poisoned") = Some(notifier);
    }

    /// Returns the state shown for the venue at `now_ms`: the worst open
    /// session's, else the REST tracker's — the state
    /// [`VenueHealth::snapshot`] reports.
    fn shown(&self, now_ms: u64) -> &'static str {
        let sessions = self
            .sessions
            .lock()
            .expect("venue health lock is never poisoned");
        let worst = sessions
            .values()
            .map(|tracker| tracker.state(now_ms).0)
            .min_by_key(|state| rank(state));
        match worst {
            Some(state) => state,
            None => {
                self.rest
                    .lock()
                    .expect("venue health lock is never poisoned")
                    .state(now_ms)
                    .0
            }
        }
    }

    /// Runs `mutate`, then notifies the registered handler with a fresh
    /// contract `FeedHealth` when the mutation changed the state shown for
    /// the venue, as Python's `_set_state` fires `on_health` when
    /// `previous is not state`. Data events only: nothing re-evaluates the
    /// shown state on a timer, as Python's router has no health sweep, so
    /// staleness drifting on its own publishes nothing until a mutation
    /// evaluates it.
    fn on_mutation<T>(&self, mutate: impl FnOnce() -> T) -> T {
        let notifier = self
            .notifier
            .lock()
            .expect("venue health lock is never poisoned")
            .clone();
        let Some(notifier) = notifier else {
            return mutate();
        };
        let now = self.clock.now_ms();
        let before = self.shown(now);
        let out = mutate();
        if self.shown(now) != before {
            (*notifier)(self.snapshot());
        }
        out
    }

    /// Returns the contract `FeedHealth`: the worst open session, else the
    /// REST tracker.
    pub fn snapshot(&self) -> Value {
        let now = self.clock.now_ms();
        let sessions = self
            .sessions
            .lock()
            .expect("venue health lock is never poisoned");
        let worst = sessions
            .values()
            .min_by_key(|tracker| rank(tracker.state(now).0));
        match worst {
            Some(tracker) => tracker.snapshot(self.venue, now),
            None => self
                .rest
                .lock()
                .expect("venue health lock is never poisoned")
                .snapshot(self.venue, now),
        }
    }

    /// Records the outcome of a REST history call, where `result` failed or
    /// delivered data of `feed_state`. Only an unreachable venue is trouble;
    /// a rejected request is the caller's.
    fn record_rest(&self, result: Result<&'static str, &MarketError>) {
        self.on_mutation(|| self.record_rest_inner(result));
    }

    /// Opens a session tracker for a stream delivered by `live` and returns
    /// its number.
    fn open_session(&self, live: LiveMode) -> u64 {
        self.on_mutation(|| self.open_session_inner(live))
    }

    /// Applies `update` to the tracker of session `id`.
    fn with_session(&self, id: u64, update: impl FnOnce(&mut Tracker, u64)) {
        self.on_mutation(|| self.with_session_inner(id, update));
    }

    /// Forgets session `id` once its stream is dropped.
    fn close_session(&self, id: u64) {
        self.on_mutation(|| self.close_session_inner(id));
    }

    /// Records a failed stream connect: the session tracker is opened,
    /// marked unavailable and dropped again, and the failure lands on the
    /// REST tracker. The steps run inside one [`VenueHealth::on_mutation`],
    /// so the transient session states publish nothing and the single
    /// Python `on_health` per failure becomes one event for the net change.
    fn record_connect_failure(&self, live: LiveMode, err: &MarketError) {
        self.on_mutation(|| {
            let id = self.open_session_inner(live);
            self.with_session_inner(id, |tracker, now| {
                tracker.set_unavailable(now, err.to_string())
            });
            self.close_session_inner(id);
            self.record_rest_inner(Err(err));
        });
    }

    /// Applies a REST outcome to the tracker without notifying.
    fn record_rest_inner(&self, result: Result<&'static str, &MarketError>) {
        let now = self.clock.now_ms();
        let mut rest = self
            .rest
            .lock()
            .expect("venue health lock is never poisoned");
        match result {
            Ok(feed_state) => {
                rest.set_transport("REST_POLL", feed_state, false);
                rest.record_message(now);
            }
            Err(
                err @ (MarketError::Unavailable
                | MarketError::RateLimited
                | MarketError::Disconnected),
            ) => rest.record_error(now, err.to_string()),
            Err(_) => {}
        }
    }

    /// Inserts a session tracker without notifying.
    fn open_session_inner(&self, live: LiveMode) -> u64 {
        let id = self.next_session.fetch_add(1, Ordering::Relaxed);
        let mut tracker = Tracker::new("AUTO", self.stale_after_ms);
        match live {
            LiveMode::NativeWebSocket => tracker.set_transport("NATIVE_WS", "LIVE", false),
            LiveMode::Polling { .. } => tracker.set_transport("REST_POLL", "POLL", true),
        }
        self.sessions
            .lock()
            .expect("venue health lock is never poisoned")
            .insert(id, tracker);
        id
    }

    /// Applies `update` to session `id`'s tracker without notifying.
    fn with_session_inner(&self, id: u64, update: impl FnOnce(&mut Tracker, u64)) {
        let now = self.clock.now_ms();
        if let Some(tracker) = self
            .sessions
            .lock()
            .expect("venue health lock is never poisoned")
            .get_mut(&id)
        {
            update(tracker, now);
        }
    }

    /// Forgets session `id` without notifying.
    fn close_session_inner(&self, id: u64) {
        self.sessions
            .lock()
            .expect("venue health lock is never poisoned")
            .remove(&id);
    }
}

/// Closes a stream session's tracker when the stream is dropped.
struct SessionLease {
    /// Venue health holding the session.
    health: Arc<VenueHealth>,
    /// Session number.
    id: u64,
}

impl Drop for SessionLease {
    /// Forgets the session.
    fn drop(&mut self) {
        self.health.close_session(self.id);
    }
}

/// Market data port of one venue that records its feed health.
pub struct Tracked {
    /// Venue provider.
    inner: Arc<dyn MarketDataPort>,
    /// Health of the venue.
    health: Arc<VenueHealth>,
}

impl Tracked {
    /// Wraps the venue provider `inner`, recording into `health`.
    pub fn new(inner: Arc<dyn MarketDataPort>, health: Arc<VenueHealth>) -> Self {
        Self { inner, health }
    }

    /// Returns the feed state REST data of `series` is delivered with.
    fn rest_state(&self, series: &Series) -> &'static str {
        match self.inner.history_provenance(series).0 {
            FeedState::Poll => "POLL",
            FeedState::Delayed => "DELAYED",
            _ => "LIVE",
        }
    }
}

impl MarketDataPort for Tracked {
    /// Returns the venue's capabilities for `instrument`.
    fn capabilities(&self, instrument: &Instrument) -> Result<Capabilities, MarketError> {
        self.inner.capabilities(instrument)
    }

    /// Returns the venue's validation of `series`.
    fn validate(&self, series: &Series) -> Result<Capabilities, MarketError> {
        self.inner.validate(series)
    }

    /// Returns the venue's volume reporting for `instrument`.
    fn volume(&self, instrument: &Instrument) -> Result<Volume, MarketError> {
        self.inner.volume(instrument)
    }

    /// Returns the venue's settle delay for `instrument`.
    fn settle_ms(&self, instrument: &Instrument) -> u64 {
        self.inner.settle_ms(instrument)
    }

    /// Returns the venue's provenance of `series`.
    fn history_provenance(&self, series: &Series) -> (FeedState, Source) {
        self.inner.history_provenance(series)
    }

    /// Fetches `window` from the venue and records the outcome.
    fn history(&self, window: HistoryWindow) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
        Box::pin(async move {
            let state = self.rest_state(&window.series);
            let result = self.inner.history(window).await;
            self.health.record_rest(result.as_ref().map(|_| state));
            result
        })
    }

    /// Opens the venue stream of `series` in a tracked session: updates are
    /// messages, errors reconnects, and the session ends with the stream.
    fn connect(&self, series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
        Box::pin(async move {
            let live = self.inner.validate(&series)?.live;
            let upstream = match self.inner.connect(series).await {
                Ok(upstream) => upstream,
                Err(err) => {
                    self.health.record_connect_failure(live, &err);
                    return Err(err);
                }
            };
            let lease = SessionLease {
                id: self.health.open_session(live),
                health: self.health.clone(),
            };
            let stream: CandleStream = Box::pin(upstream.inspect(move |update| {
                let health = &lease.health;
                match update {
                    Ok(_) => {
                        health.with_session(lease.id, |tracker, now| tracker.record_message(now))
                    }
                    Err(err) => health.with_session(lease.id, |tracker, now| {
                        tracker.record_reconnect(now, err.to_string());
                    }),
                }
            }));
            Ok(stream)
        })
    }

    /// Fetches `window` with coverage from the venue and records the outcome.
    fn history_coverage(
        &self,
        window: HistoryWindow,
    ) -> BoxFuture<'_, Result<joseph_market_core::CandleCoverage, MarketError>> {
        Box::pin(async move {
            let state = self.rest_state(&window.series);
            let result = self.inner.history_coverage(window).await;
            self.health.record_rest(result.as_ref().map(|_| state));
            result
        })
    }

    /// Returns the venue's closed-market spans of `series`.
    fn closed_spans(
        &self,
        series: &Series,
        from_ms: u64,
        to_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Vec<Span>, MarketError>>> {
        self.inner.closed_spans(series, from_ms, to_ms)
    }

    /// Returns the venue's price basis of `series`.
    fn price_adjustment(&self, series: &Series) -> joseph_contracts::PriceAdjustment {
        self.inner.price_adjustment(series)
    }

    /// Returns the venue's factors of `instrument`.
    fn price_basis(
        &self,
        instrument: &Instrument,
        start_ms: u64,
        end_ms: u64,
    ) -> Option<BoxFuture<'_, Result<Factors, MarketError>>> {
        self.inner.price_basis(instrument, start_ms, end_ms)
    }
}

/// Returns an instrument of `venue` and `market_type` whose capabilities
/// stand for the venue's, or None for a pair without one.
pub fn representative(venue: Venue, market_type: MarketType) -> Option<Instrument> {
    let id = match (venue, market_type) {
        (Venue::Binance | Venue::Bybit, MarketType::Spot | MarketType::Perp) => "BTCUSDT",
        (Venue::Okx, MarketType::Spot) => "BTC-USDT",
        (Venue::Okx, MarketType::Perp) => "BTC-USDT-SWAP",
        (Venue::Coinbase, MarketType::Spot) => "BTC-USD",
        (Venue::Kraken, MarketType::Spot) => "XBTUSD",
        (Venue::Hyperliquid | Venue::Lighter, MarketType::Perp) => "BTC",
        (Venue::Bitget, MarketType::Spot) => "ETHBTC",
        (Venue::Bitget, MarketType::Perp) => "BTCUSDT",
        (Venue::Deriv, MarketType::Spot) => "frxEURGBP",
        (Venue::Mexc, MarketType::Perp) => "BTC_USDT",
        (Venue::Twse, MarketType::Stock) => "2330",
        (Venue::Twse, MarketType::Etf) => "0050",
        (Venue::Tpex, MarketType::Stock) => "6488",
        (Venue::Tpex, MarketType::Etf) => "00679B",
        (Venue::Treasury, MarketType::Rate) => "UST10Y",
        (Venue::Nasdaq, MarketType::Stock) => "AAPL",
        (Venue::Nasdaq, MarketType::Etf) => "QQQ",
        (Venue::Nyse, MarketType::Stock) => "IBM",
        (Venue::Nyse, MarketType::Etf) => "SPY",
        (Venue::Cboe, MarketType::Stock | MarketType::Etf) => "GOVT",
        _ => return None,
    };
    format!("{venue}:{market_type}:{id}").parse().ok()
}

/// One live venue listed by `/v1/venues`.
pub struct LiveVenue {
    /// Observed health.
    health: Arc<VenueHealth>,
    /// Market types routed for the venue.
    market_types: Vec<MarketType>,
    /// The venue's own provider, before the engine folds timeframes.
    provider: Arc<dyn MarketDataPort>,
    /// Python's static description of the venue.
    recorded: Value,
    /// Whether the service serves the venue's live order book.
    book: bool,
    /// The trade recorder's contribution, when it records the venue.
    recording: Option<RecordingNotes>,
    /// The catalog's discovery errors, merged into the health the Python
    /// way; None when no catalog refresher runs.
    catalog_errors: Option<Arc<CatalogErrors>>,
}

impl LiveVenue {
    /// Lists the venue of `health` routed for `market_types` and served by
    /// its own `provider`; the timeframes the engine folds are derived from
    /// the provider's native ones, as [`joseph_market_core::Aggregated`] does.
    /// Returns None for a venue without a recorded Python description, such
    /// as the NSE venue.
    pub fn new(
        health: Arc<VenueHealth>,
        market_types: Vec<MarketType>,
        provider: Arc<dyn MarketDataPort>,
    ) -> Option<Self> {
        let venue = health.venue();
        let recorded = serde_json::from_str::<Vec<Value>>(RECORDED)
            .expect("the recorded venue capabilities are valid JSON")
            .into_iter()
            .find(|record| record["venue"] == venue.as_str())?;
        Some(Self {
            health,
            market_types,
            provider,
            recorded,
            book: false,
            recording: None,
            catalog_errors: None,
        })
    }

    /// Returns the venue listed with a live order book (`native_ws_book`
    /// and `book_snapshot`) when `book` is set, as the order-book router
    /// serves it.
    #[must_use]
    pub fn with_book(mut self, book: bool) -> Self {
        self.book = book;
        self
    }

    /// Returns the venue listed with `errors` merged into its health, as
    /// the Python service merges `registry.errors` into `venue_status`.
    #[must_use]
    pub fn with_catalog_errors(mut self, errors: Arc<CatalogErrors>) -> Self {
        self.catalog_errors = Some(errors);
        self
    }

    /// Returns the native timeframes (seconds bars included) and the live
    /// mode the venue provider serves across the routed market types.
    fn served(&self) -> (Vec<Timeframe>, Option<LiveMode>) {
        let mut timeframes = Vec::new();
        let mut live = None;
        for market_type in &self.market_types {
            let Some(instrument) = representative(self.health.venue(), *market_type) else {
                continue;
            };
            if let Ok(capabilities) = self.provider.capabilities(&instrument) {
                timeframes.extend_from_slice(capabilities.timeframes);
                live.get_or_insert(capabilities.live);
            }
        }
        let timeframes = Timeframe::ALL
            .into_iter()
            .filter(|tf| timeframes.contains(tf))
            .collect();
        (timeframes, live)
    }
}

/// Returns Python's note listing the folded timeframes and their children.
fn aggregated_note(derived: &[(Timeframe, Timeframe)]) -> String {
    let pairs: Vec<String> = derived
        .iter()
        .map(|(target, child)| format!("{target} from {child}"))
        .collect();
    format!(
        "Aggregated by the engine, equal to native bars: {}. A period missing a child bar is reported as a gap.",
        pairs.join(", ")
    )
}

/// Whether the engine folds `venue`'s timeframes: Python's
/// `DerivedBarsAdapter` wraps the crypto venues only — the exchange and
/// rate venues aggregate on their own session calendars — so the crypto
/// listings carry the engine's aggregated timeframes and note, while the
/// exchange and rate listings keep their adapters' aggregated
/// declaration (`derived_bars.wrap`).
fn engine_folds(venue: Venue) -> bool {
    matches!(
        venue,
        Venue::Binance
            | Venue::Bybit
            | Venue::Okx
            | Venue::Coinbase
            | Venue::Kraken
            | Venue::Deriv
            | Venue::Hyperliquid
            | Venue::Lighter
            | Venue::Bitget
            | Venue::Mexc
    )
}

/// Python's note on the recorded true delta, added to the capabilities of
/// a recorded venue whose klines carry no taker volume.
const TRADE_DELTA_NOTE: &str = "1m-and-above bars whose whole span is covered by recorded trades carry a true delta summed from the trades' aggressor side (trade_delta); other bars keep no taker volume, so indicators use their labelled estimate.";

/// What the trade recorder adds to a venue's `/v1/venues` listing, as the
/// Python service's `DerivedBarsAdapter` adds it to the venue capabilities.
struct RecordingNotes {
    /// The venue's klines carry no taker volume, so its covered final bars
    /// carry the recorded true delta (`trade_delta`).
    delta: bool,
    /// The recording notes: the settings sentence plus the venue's history
    /// origin (REST backfill budget or no history, and the day archive).
    notes: Vec<String>,
}

impl LiveVenue {
    /// Returns the venue listed with the trade recorder's contribution —
    /// the `trade_delta` flag and the recording notes — when it records the
    /// venue, as the Python service's `DerivedBarsAdapter` adds them.
    /// `settings_note` is [`crate::recorder::recording_settings_note`] of
    /// the recorder's policy.
    #[must_use]
    pub fn with_recording(
        mut self,
        recorder: &crate::recorder::TradeRecorder,
        settings_note: &str,
    ) -> Self {
        let venue = self.health.venue();
        if recorder.records_venue(&venue) {
            let mut notes = vec![settings_note.to_owned()];
            notes.extend(recorder.history_notes(venue));
            self.recording = Some(RecordingNotes {
                delta: recorder.delta_venues().contains(&venue),
                notes,
            });
        }
        self
    }
}

impl VenueStatusPort for LiveVenue {
    /// Returns the venue.
    fn venue(&self) -> Venue {
        self.health.venue()
    }

    /// Returns the contract `VenueCapabilities`: Python's description with
    /// the market types and timeframes this service routes and serves. Notes
    /// that would contradict them (polling on a streamed venue, seconds bars
    /// it does not build) are left out. The aggregated timeframes and their
    /// note are rebuilt for the crypto venues the engine folds
    /// (`engine_folds`); the exchange and rate venues keep their
    /// adapters' aggregated declaration, as Python reports it, because
    /// their adapters aggregate on their own session calendars. The trade
    /// recorder adds its `trade_delta` flag and recording notes.
    fn capabilities(&self) -> Value {
        let (served, live) = self.served();
        let seconds: Vec<Timeframe> = served
            .iter()
            .copied()
            .filter(|tf| tf.is_seconds())
            .collect();
        let derived = derived_timeframes(&served);
        let folded = engine_folds(self.health.venue()) && !derived.is_empty();
        let timeframes: Vec<Timeframe> = Timeframe::ALL
            .into_iter()
            .filter(|tf| served.contains(tf) || derived.iter().any(|(target, _)| target == tf))
            .collect();
        let streamed = matches!(live, Some(LiveMode::NativeWebSocket));
        let mut record = self.recorded.clone();
        let mut notes: Vec<Value> = record["notes"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|note| {
                let text = note.as_str().unwrap_or_default();
                let rebuilt = text.starts_with("Aggregated by the engine");
                let contradicted = (streamed && text.contains("REST polling"))
                    || (seconds.is_empty() && text.contains("Seconds bars"));
                !rebuilt && !contradicted
            })
            .collect();
        if folded {
            notes.push(Value::String(aggregated_note(&derived)));
        }
        if let Some(recording) = &self.recording {
            if recording.delta {
                notes.push(Value::String(TRADE_DELTA_NOTE.to_owned()));
            }
            notes.extend(recording.notes.iter().cloned().map(Value::String));
        }
        record["notes"] = Value::Array(notes);
        record["market_types"] = json!(self.market_types);
        record["timeframes"] = json!(timeframes);
        record["trade_built_timeframes"] = json!(seconds);
        if folded {
            record["aggregated_timeframes"] = json!(
                derived
                    .iter()
                    .map(|(target, _)| *target)
                    .collect::<Vec<_>>()
            );
        }
        record["market_data"]["native_ws_candles"] = json!(streamed);
        // The live book replaces the adapter's book description when the
        // order-book router serves the venue, as Python's `venue_status`
        // does; without it the adapter's description stands (an exchange
        // venue reports its REST book snapshots).
        if self.book {
            record["market_data"]["native_ws_book"] = json!(true);
            record["market_data"]["book_snapshot"] = json!(true);
        }
        record["market_data"]["trade_delta"] = json!(
            self.recording
                .as_ref()
                .is_some_and(|recording| recording.delta)
        );
        if seconds.is_empty() {
            record["market_data"]["native_ws_trades"] = json!(false);
            record["market_data"]["trades_history"] = json!(false);
        }
        record
    }

    /// Returns the venue's observed feed health, with the catalog's
    /// discovery error merged the Python way: a failed listing shows as
    /// UNAVAILABLE with its message only while the venue reports no
    /// transport, so it never overrides a functioning price connection
    /// (`service.venue_status`).
    fn health(&self, _now_ms: u64) -> Value {
        let mut snapshot = self.health.snapshot();
        if snapshot["transport"] == json!("NONE")
            && let Some(error) = self
                .catalog_errors
                .as_ref()
                .and_then(|errors| errors.get(self.health.venue()))
        {
            snapshot["state"] = json!("UNAVAILABLE");
            snapshot["feed_state"] = json!("UNAVAILABLE");
            snapshot["last_error"] = json!(error);
        }
        snapshot
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed clock at one hundred seconds.
    struct Fixed;

    impl Clock for Fixed {
        /// Returns 100,000 milliseconds.
        fn now_ms(&self) -> u64 {
            100_000
        }
    }

    /// Derives health like Python's tracker: degraded before the first
    /// message and on a fallback, healthy, degraded within a minute of an
    /// error, stale after the budget, unavailable when unreachable.
    #[test]
    fn derives_health_like_python() {
        let mut tracker = Tracker::new("AUTO", 30_000);
        assert_eq!(tracker.state(0), ("DEGRADED", "CONNECTING"));
        tracker.set_transport("NATIVE_WS", "LIVE", false);
        tracker.record_message(1_000);
        assert_eq!(tracker.state(2_000), ("HEALTHY", "LIVE"));
        tracker.record_reconnect(3_000, "disconnected".into());
        assert_eq!(tracker.state(4_000).0, "DEGRADED");
        tracker.record_message(70_000);
        assert_eq!(tracker.state(70_000), ("HEALTHY", "LIVE"));
        assert_eq!(tracker.state(100_001), ("STALE", "STALE"));
        tracker.set_transport("REST_POLL", "POLL", true);
        tracker.record_message(100_001);
        assert_eq!(tracker.state(100_002), ("DEGRADED", "POLL"));
        tracker.set_unavailable(100_003, "venue data unavailable".into());
        let health = tracker.snapshot(Venue::Coinbase, 100_004);
        assert_eq!(health["state"], "UNAVAILABLE");
        assert_eq!(health["transport"], "NONE");
        assert_eq!(health["lag_ms"], 3);
        assert_eq!(health["reconnects"], 1);
    }

    /// Reports the worst open session, else the REST tracker.
    #[test]
    fn reports_the_worst_session() {
        let health = VenueHealth::new(Venue::Binance, Arc::new(Fixed), 30_000);
        health.record_rest(Ok("LIVE"));
        assert_eq!(health.snapshot()["feed_mode"], "REST_POLL");
        let live = health.open_session(LiveMode::NativeWebSocket);
        let polled = health.open_session(LiveMode::Polling {
            interval: std::time::Duration::from_secs(5),
        });
        health.with_session(live, |tracker, now| tracker.record_message(now));
        health.with_session(polled, |tracker, now| tracker.record_message(now));
        assert_eq!(health.snapshot()["transport"], "REST_POLL");
        assert_eq!(health.snapshot()["state"], "DEGRADED");
        health.close_session(polled);
        assert_eq!(health.snapshot()["state"], "HEALTHY");
        health.close_session(live);
        assert_eq!(health.snapshot()["feed_mode"], "REST_POLL");
        assert!(representative(Venue::Coinbase, MarketType::Perp).is_none());
    }

    /// A notifier recording every contract snapshot it receives.
    fn collector() -> (HealthNotifier, Arc<Mutex<Vec<Value>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        let notifier: HealthNotifier =
            Arc::new(move |value: Value| sink.lock().unwrap().push(value));
        (notifier, seen)
    }

    /// Notifies only when a mutation changed the state shown for the
    /// venue, as Python's `_set_state` fires `on_health` when
    /// `previous is not state`: unchanged mutations stay silent.
    #[test]
    fn notifies_on_shown_state_transitions() {
        let health = VenueHealth::new(Venue::Binance, Arc::new(Fixed), 30_000);
        let (notifier, seen) = collector();
        health.set_notifier(notifier);
        // The untouched venue shows DEGRADED; a successful REST call
        // reaches HEALTHY with the contract snapshot.
        health.record_rest(Ok("LIVE"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert_eq!(seen.lock().unwrap()[0]["state"], "HEALTHY");
        assert_eq!(seen.lock().unwrap()[0]["venue"], "binance");
        assert_eq!(seen.lock().unwrap()[0]["feed_mode"], "REST_POLL");
        assert_eq!(seen.lock().unwrap()[0]["as_of_ms"], 100_000);
        // Another success changes nothing shown: silent.
        health.record_rest(Ok("LIVE"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        // A rate-limited call degrades it within the trouble window.
        health.record_rest(Err(&MarketError::RateLimited));
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(seen.lock().unwrap()[1]["state"], "DEGRADED");
        assert_eq!(
            seen.lock().unwrap()[1]["last_error"],
            "venue rate limit reached"
        );
    }

    /// Session lifecycle mutations notify through the venue's shown state:
    /// a connecting session degrades it, its first message heals it, and
    /// closing it falls back to the healthy REST tracker silently.
    #[test]
    fn session_mutations_notify_through_the_venue() {
        let health = VenueHealth::new(Venue::Binance, Arc::new(Fixed), 30_000);
        let (notifier, seen) = collector();
        health.set_notifier(notifier);
        health.record_rest(Ok("LIVE"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        let session = health.open_session(LiveMode::NativeWebSocket);
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(seen.lock().unwrap()[1]["state"], "DEGRADED");
        assert_eq!(seen.lock().unwrap()[1]["feed_mode"], "AUTO");
        assert_eq!(seen.lock().unwrap()[1]["transport"], "NATIVE_WS");
        health.with_session(session, |tracker, now| tracker.record_message(now));
        assert_eq!(seen.lock().unwrap().len(), 3);
        assert_eq!(seen.lock().unwrap()[2]["state"], "HEALTHY");
        health.close_session(session);
        assert_eq!(seen.lock().unwrap().len(), 3);
    }

    /// A failed connect notifies once for its net change — the transient
    /// session states publish nothing, as Python fires `on_health` once
    /// per failure rather than once per bookkeeping step.
    #[test]
    fn connect_failure_notifies_once() {
        let health = VenueHealth::new(Venue::Binance, Arc::new(Fixed), 30_000);
        let (notifier, seen) = collector();
        health.set_notifier(notifier);
        health.record_rest(Ok("LIVE"));
        assert_eq!(seen.lock().unwrap().len(), 1);
        health.record_connect_failure(LiveMode::NativeWebSocket, &MarketError::Unavailable);
        assert_eq!(seen.lock().unwrap().len(), 2);
        assert_eq!(seen.lock().unwrap()[1]["state"], "DEGRADED");
        assert_eq!(
            seen.lock().unwrap()[1]["last_error"],
            "venue data unavailable"
        );
    }

    /// Merges the catalog's discovery error the Python way: UNAVAILABLE
    /// with the message only while the venue reports no transport, never
    /// overriding a functioning price connection or another venue's state.
    #[test]
    fn merges_catalog_discovery_errors() {
        let clock = Arc::new(Fixed);
        let errors = Arc::new(CatalogErrors::default());
        let health = Arc::new(VenueHealth::new(Venue::Binance, clock.clone(), 30_000));
        let listed = LiveVenue::new(health.clone(), vec![MarketType::Spot], Arc::new(Silent))
            .expect("the fixture describes the crypto venues")
            .with_catalog_errors(errors.clone());
        // Without a discovery error the listing keeps its derived health.
        assert_eq!(listed.health(0)["state"], "DEGRADED");
        errors.record(
            Venue::Binance,
            "instrument discovery timed out; retrying".into(),
        );
        let merged = listed.health(0);
        assert_eq!(merged["state"], "UNAVAILABLE");
        assert_eq!(merged["feed_state"], "UNAVAILABLE");
        assert_eq!(
            merged["last_error"],
            "instrument discovery timed out; retrying"
        );
        // A functioning transport keeps its health: the discovery failure
        // never overrides a working price connection.
        health.record_rest(Ok("LIVE"));
        assert_eq!(listed.health(0)["state"], "HEALTHY");
        // Another venue's error does not leak into this listing.
        let idle = Arc::new(VenueHealth::new(Venue::Okx, clock, 30_000));
        let other = LiveVenue::new(idle, vec![MarketType::Spot], Arc::new(Silent))
            .expect("the fixture describes the crypto venues")
            .with_catalog_errors(errors.clone());
        errors.record(Venue::Coinbase, "venue data unavailable".into());
        assert_eq!(other.health(0)["state"], "DEGRADED");
    }

    /// Trade port double: supports the history flag it is built with and
    /// idles its stream connections (the listing never records).
    struct IdlePort(Venue);

    impl joseph_market_core::seconds::TradePort for IdlePort {
        /// Advertises a REST trade history.
        fn trade_support(
            &self,
            _instrument: &Instrument,
        ) -> Option<joseph_market_core::seconds::TradeSupport> {
            Some(joseph_market_core::seconds::TradeSupport {
                venue: self.0,
                history: true,
                max_pages: 1,
                replays_recent: false,
                buy_volume_method: None,
            })
        }

        /// Never called by the listing.
        fn connect_trades(
            &self,
            _instrument: &Instrument,
        ) -> BoxFuture<'_, Result<joseph_market_core::seconds::TradeFrames, MarketError>> {
            Box::pin(async { unimplemented!("the listing never connects") })
        }
    }

    /// Archive double: the listing never reads or writes the archive.
    struct NoArchive;

    impl joseph_market_store::trade_archive::TradeArchive for NoArchive {
        /// Never called by the listing.
        fn put<'a>(
            &'a self,
            _: &'a Instrument,
            _: &'a [joseph_market_store::trade_archive::TradeSecond],
            _: &'a [joseph_market_store::Span],
        ) -> joseph_market_store::StoreFuture<'a, ()> {
            Box::pin(async { unimplemented!("the listing never writes") })
        }

        /// Never called by the listing.
        fn seconds<'a>(
            &'a self,
            _: &'a Instrument,
            _: u64,
            _: u64,
        ) -> joseph_market_store::StoreFuture<
            'a,
            Vec<joseph_market_store::trade_archive::TradeSecond>,
        > {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn previous<'a>(
            &'a self,
            _: &'a Instrument,
            _: u64,
        ) -> joseph_market_store::StoreFuture<
            'a,
            Option<joseph_market_store::trade_archive::TradeSecond>,
        > {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn coverage<'a>(
            &'a self,
            _: &'a Instrument,
            _: u64,
            _: u64,
        ) -> joseph_market_store::StoreFuture<'a, Vec<joseph_market_store::Span>> {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn minute_flows<'a>(
            &'a self,
            _: &'a Instrument,
            _: u64,
            _: u64,
        ) -> joseph_market_store::StoreFuture<'a, Vec<joseph_market_store::trade_archive::MinuteFlow>>
        {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn covered_until<'a>(
            &'a self,
            _: &'a Instrument,
        ) -> joseph_market_store::StoreFuture<'a, Option<u64>> {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn instruments(&self) -> joseph_market_store::StoreFuture<'_, Vec<Instrument>> {
            Box::pin(async { unimplemented!("the listing never reads") })
        }

        /// Never called by the listing.
        fn prune(&self, _: u64) -> joseph_market_store::StoreFuture<'_, u64> {
            Box::pin(async { unimplemented!("the listing never prunes") })
        }
    }

    /// Provider double that serves nothing: the listing derives no served
    /// timeframes from it.
    struct Silent;

    impl MarketDataPort for Silent {
        /// Serves no instrument.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Err(MarketError::InvalidRequest("not routed"))
        }

        /// Reports live fixture provenance.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::MOCK_REST)
        }

        /// Never called by the listing.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async { Err(MarketError::Unavailable) })
        }

        /// Never called by the listing.
        fn connect(&self, _series: Series) -> BoxFuture<'_, Result<CandleStream, MarketError>> {
            Box::pin(async { Err(MarketError::Unavailable) })
        }
    }

    /// Lists the recording contribution of a recorded venue: the settings
    /// and history notes, and the `trade_delta` flag only where the klines
    /// carry no taker volume. A non-recorded venue keeps its listing.
    #[tokio::test]
    async fn lists_the_recording_notes_of_recorded_venues() {
        use crate::recorder::{
            RecorderSettings, TradeRecorder, TradeVenue, recording_settings_note,
        };
        let clock = Arc::new(Fixed);
        let recorder = TradeRecorder::new(
            vec![
                TradeVenue {
                    venue: Venue::Bitget,
                    port: Arc::new(IdlePort(Venue::Bitget)),
                    trades_history: true,
                    taker_volume: false,
                },
                TradeVenue {
                    venue: Venue::Binance,
                    port: Arc::new(IdlePort(Venue::Binance)),
                    trades_history: true,
                    taker_volume: true,
                },
            ],
            Arc::new(NoArchive),
            clock.clone(),
            RecorderSettings::default(),
            Vec::new(),
        );
        let note = recording_settings_note(&RecorderSettings::default());
        let listed = |venue: Venue, market_types| {
            LiveVenue::new(
                Arc::new(VenueHealth::new(venue, clock.clone(), 30_000)),
                market_types,
                Arc::new(Silent),
            )
            .expect("the fixture describes the crypto venues")
            .with_recording(&recorder, &note)
        };
        let texts = |caps: &Value| -> Vec<String> {
            caps["notes"]
                .as_array()
                .expect("notes is an array")
                .iter()
                .map(|note| note.as_str().expect("notes are strings").to_owned())
                .collect()
        };
        // Bitget: recorded, klines without taker volume.
        let bitget = texts(&listed(Venue::Bitget, vec![MarketType::Perp]).capabilities());
        assert!(bitget.contains(&note));
        assert!(
            bitget
                .iter()
                .any(|text| text.contains("REST trade history"))
        );
        assert!(
            bitget
                .iter()
                .any(|text| text.starts_with("1m-and-above bars"))
        );
        assert_eq!(
            listed(Venue::Bitget, vec![MarketType::Perp]).capabilities()["market_data"]["trade_delta"],
            true
        );
        // Binance: recorded, but its klines carry taker volume.
        let binance =
            texts(&listed(Venue::Binance, vec![MarketType::Spot, MarketType::Perp]).capabilities());
        assert!(binance.contains(&note));
        assert!(
            binance
                .iter()
                .any(|text| text.contains("REST trade history"))
        );
        assert!(
            !binance
                .iter()
                .any(|text| text.starts_with("1m-and-above bars"))
        );
        assert_eq!(
            listed(Venue::Binance, vec![MarketType::Spot]).capabilities()["market_data"]["trade_delta"],
            false
        );
        // Okx: not recorded, so the listing is unchanged.
        let okx = listed(Venue::Okx, vec![MarketType::Spot]).capabilities();
        assert_eq!(okx["market_data"]["trade_delta"], false);
        assert!(!texts(&okx).contains(&note));
    }
}
