// SPDX-License-Identifier: MIT
//! `GET /v1/stream/market`: the resumable market WebSocket with the Python
//! service's protocol (`stream.schema.json`).
//!
//! A [`StreamHub`] numbers every published envelope with one hub-wide,
//! monotonic `sequence` and keeps the newest envelopes in a retention ring.
//! A client may hold several channels on one socket. It resumes with
//! `last_sequence` and receives the retained envelopes of its channels, or
//! `snapshot_required` when the ring no longer covers the gap or the
//! sequence is newer than the hub's (the server restarted). Control
//! envelopes (`subscribed`, `heartbeat`, `error`, `snapshot_required`) carry
//! sequence 0. A `feed_health` subscriber additionally receives one
//! `feed.health` control envelope per reporting venue, in configuration
//! order, right after the `subscribed` ack. A client whose bounded queue
//! overflows gets one `snapshot_required` instead of a silent gap. One pump
//! per candle channel shares the market subscription and stops with its
//! last subscriber.
//! Tenant-scoped channels (`signals`) need an authenticated principal and
//! deliver only to the publishing tenant.

use super::{V1, auth::Principal, error::py_repr, venues::VenueStatusPort};
use crate::api::{error::market_status, ids::uuid7};
use crate::metrics::MetricsRegistry;
use crate::venue_status::HealthNotifier;
use axum::{
    extract::{
        Query, State, WebSocketUpgrade,
        ws::{CloseFrame, Message, WebSocket, close_code},
    },
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::Stream;
use futures_util::StreamExt;
use joseph_contracts::{Instrument, StreamEnvelope, Timeframe};
use joseph_market_core::{Clock, LiveMode, Market, MarketError, Series};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashMap, VecDeque},
    pin::Pin,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::mpsc, task::AbortHandle};

/// Seconds between heartbeats on an idle connection.
const HEARTBEAT: Duration = Duration::from_secs(15);
/// Channels whose envelopes reach only the publishing tenant.
const TENANT_SCOPED: [&str; 1] = ["signals"];
/// Reason sent when a candle channel's feed requires a new subscription.
pub const RESUBSCRIBE: &str = "candle stream must be resubscribed";

/// Retention and queue bounds of a [`StreamHub`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HubLimits {
    /// Envelopes retained for resume, across all channels.
    pub retention: usize,
    /// Envelopes queued per client before it must refetch snapshots.
    pub max_queue: usize,
}

impl Default for HubLimits {
    /// Returns the Python service's bounds: 2,000 retained, 1,000 queued.
    fn default() -> Self {
        Self {
            retention: 2_000,
            max_queue: 1_000,
        }
    }
}

/// One envelope with its delivery scope.
#[derive(Debug)]
pub struct Event {
    /// Contract `StreamEventType`.
    kind: &'static str,
    /// UUIDv7 identifier.
    event_id: String,
    /// Hub sequence, or 0 for a control envelope.
    sequence: u64,
    /// Emission time, UTC epoch milliseconds.
    event_ts_ms: u64,
    /// Channel key, or `None` for a connection-level control envelope.
    channel: Option<String>,
    /// Tenant allowed to receive the envelope, never sent to clients.
    tenant: Option<String>,
    /// Event-specific object.
    payload: Value,
}

impl Event {
    /// Returns the contract `StreamEnvelope` of this event.
    fn envelope(&self) -> StreamEnvelope {
        StreamEnvelope {
            kind: self.kind,
            payload: self.payload.clone(),
            channel: self.channel.clone(),
            sequence: self.sequence,
            event_ts_ms: self.event_ts_ms,
            schema_version: 1,
            event_id: self.event_id.clone(),
            correlation_id: None,
        }
    }

    /// Returns the hub sequence, 0 for a control envelope.
    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    /// Returns the event type.
    pub fn kind(&self) -> &'static str {
        self.kind
    }
}

/// Delivery state of one connected client.
struct Subscriber {
    /// Subscribed channel keys.
    channels: BTreeSet<String>,
    /// Authenticated tenant, or `None` for an anonymous client.
    tenant: Option<String>,
    /// Bounded queue drained by the client's socket task.
    queue: mpsc::Sender<Arc<Event>>,
    /// Set when the queue overflowed until the client is told to resnapshot.
    overflowed: Arc<AtomicBool>,
}

impl Subscriber {
    /// Returns whether `event` belongs to a subscribed channel and tenant.
    fn accepts(&self, event: &Event) -> bool {
        let Some(channel) = &event.channel else {
            return false;
        };
        self.channels.contains(channel)
            && event
                .tenant
                .as_ref()
                .is_none_or(|tenant| self.tenant.as_ref() == Some(tenant))
    }

    /// Queues `event` without waiting, marking the client overflowed when full.
    fn offer(&self, event: &Arc<Event>) {
        if self.overflowed.load(Ordering::Acquire) {
            return;
        }
        if let Err(mpsc::error::TrySendError::Full(_)) = self.queue.try_send(event.clone()) {
            self.overflowed.store(true, Ordering::Release);
        }
    }
}

/// Running market subscription of one candle channel.
struct Pump {
    /// Clients holding the channel.
    holders: usize,
    /// Cancels the pump and its market subscription.
    task: AbortHandle,
}

/// Mutable hub state, guarded by one lock that is never held across an await.
#[derive(Default)]
struct HubState {
    /// Most recently assigned sequence, 0 before any publish.
    sequence: u64,
    /// Newest sequenced envelopes, oldest first.
    ring: VecDeque<Arc<Event>>,
    /// Connected clients by ID.
    subscribers: HashMap<u64, Subscriber>,
    /// ID for the next client.
    next_id: u64,
    /// Candle and order-book pumps by channel key.
    pumps: HashMap<String, Pump>,
    /// Latest order-book event per channel. A book is state rather than a
    /// log, so a client joining a running book pump receives it at once
    /// instead of waiting for the venue's next update.
    latest_books: HashMap<String, Arc<Event>>,
}

/// The live market data a channel pumps.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Feed {
    /// Candle updates of one series.
    Candles(Series),
    /// Views of one instrument's live order book.
    Book(Instrument),
}

/// A channel a client asked for, after validation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChannelRequest {
    /// Hub channel key.
    pub key: String,
    /// Feed to pump, or `None` for a channel without one.
    pub feed: Option<Feed>,
}

/// Typed v1 events of one feed, or recoverable feed errors.
type EventStream = Pin<Box<dyn Stream<Item = Result<(&'static str, Value), MarketError>> + Send>>;

/// Opens `feed` on `market` as a stream of typed v1 events.
fn open_feed(market: &Market, feed: Feed) -> Result<EventStream, MarketError> {
    Ok(match feed {
        Feed::Candles(series) => Box::pin(
            market
                .subscribe(series)?
                .map(|update| update.map(|candle| ("candle.updated", json!(candle)))),
        ),
        Feed::Book(instrument) => Box::pin(
            crate::orderbook::books_of(market)?
                .subscribe(instrument)?
                .map(|update| update.map(|book| ("orderbook.updated", json!(*book)))),
        ),
    })
}

/// Sequence-numbered fan-out with a retention ring and shared candle pumps.
pub struct StreamHub {
    /// Market that supplies candle channels.
    market: Market,
    /// Clock for envelope times.
    clock: Arc<dyn Clock>,
    /// Retention and queue bounds.
    limits: HubLimits,
    /// Shared state.
    state: Mutex<HubState>,
}

/// A client's registration; closing it releases every channel.
pub struct Subscription {
    /// Hub that owns the registration.
    hub: Arc<StreamHub>,
    /// Client ID in the hub.
    id: u64,
    /// Envelopes queued for the client.
    queue: mpsc::Receiver<Arc<Event>>,
    /// Overflow flag shared with the hub.
    overflowed: Arc<AtomicBool>,
}

impl Drop for Subscription {
    /// Releases the client's channels and pumps.
    fn drop(&mut self) {
        self.hub.close(self.id);
    }
}

impl Subscription {
    /// Returns the next queued envelope, or `None` once the hub is gone.
    pub async fn recv(&mut self) -> Option<Arc<Event>> {
        self.queue.recv().await
    }

    /// Clears the overflow flag and drops the queued envelopes, returning
    /// whether the client fell behind.
    pub fn take_overflow(&mut self) -> bool {
        if !self.overflowed.swap(false, Ordering::AcqRel) {
            return false;
        }
        while self.queue.try_recv().is_ok() {}
        true
    }

    /// Returns the client's channel keys in ascending order.
    pub fn channels(&self) -> Vec<String> {
        self.hub.channels(self.id)
    }
}

impl StreamHub {
    /// Creates a hub over `market`, timestamped by `clock` and bounded by `limits`.
    pub fn new(market: Market, clock: Arc<dyn Clock>, limits: HubLimits) -> Arc<Self> {
        Arc::new(Self {
            market,
            clock,
            limits,
            state: Mutex::default(),
        })
    }

    /// Locks the hub state.
    fn state(&self) -> std::sync::MutexGuard<'_, HubState> {
        self.state
            .lock()
            .expect("stream hub lock is never poisoned")
    }

    /// Returns the most recently assigned sequence.
    pub fn last_sequence(&self) -> u64 {
        self.state().sequence
    }

    /// Registers a client of `tenant` with no channels.
    pub fn open(self: &Arc<Self>, tenant: Option<String>) -> Subscription {
        let (sender, queue) = mpsc::channel(self.limits.max_queue.max(1));
        let overflowed = Arc::new(AtomicBool::new(false));
        let mut state = self.state();
        state.next_id += 1;
        let id = state.next_id;
        state.subscribers.insert(
            id,
            Subscriber {
                channels: BTreeSet::new(),
                tenant,
                queue: sender,
                overflowed: overflowed.clone(),
            },
        );
        Subscription {
            hub: self.clone(),
            id,
            queue,
            overflowed,
        }
    }

    /// Returns the channel keys of client `id` in ascending order.
    fn channels(&self, id: u64) -> Vec<String> {
        self.state()
            .subscribers
            .get(&id)
            .map(|subscriber| subscriber.channels.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Adds `requests` to client `id`, starting a pump for each candle or
    /// order-book channel without one. Returns the error payloads of channels whose
    /// market subscription failed.
    pub fn add_channels(self: &Arc<Self>, id: u64, requests: Vec<ChannelRequest>) -> Vec<Value> {
        let mut errors = Vec::new();
        for request in requests {
            let mut state = self.state();
            let Some(subscriber) = state.subscribers.get_mut(&id) else {
                return errors;
            };
            if subscriber.channels.contains(&request.key) {
                continue;
            }
            if let Some(feed) = request.feed {
                if let Some(pump) = state.pumps.get_mut(&request.key) {
                    pump.holders += 1;
                } else {
                    match open_feed(&self.market, feed) {
                        Ok(stream) => {
                            let task = tokio::spawn(pump(
                                Arc::downgrade(self),
                                request.key.clone(),
                                stream,
                            ));
                            state.pumps.insert(
                                request.key.clone(),
                                Pump {
                                    holders: 1,
                                    task: task.abort_handle(),
                                },
                            );
                        }
                        Err(err) => {
                            errors.push(stream_error(&err));
                            continue;
                        }
                    }
                }
            }
            let latest = state.latest_books.get(&request.key).cloned();
            if let Some(subscriber) = state.subscribers.get_mut(&id) {
                subscriber.channels.insert(request.key);
                if let Some(book) = latest {
                    subscriber.offer(&book);
                }
            }
        }
        errors
    }

    /// Removes channel `keys` from client `id` and stops pumps without holders.
    pub fn remove_channels(&self, id: u64, keys: &[String]) {
        let mut state = self.state();
        for key in keys {
            let removed = state
                .subscribers
                .get_mut(&id)
                .is_some_and(|subscriber| subscriber.channels.remove(key));
            if removed {
                release(&mut state, key);
            }
        }
    }

    /// Unregisters client `id` and releases its channels.
    fn close(&self, id: u64) {
        let mut state = self.state();
        if let Some(subscriber) = state.subscribers.remove(&id) {
            for key in subscriber.channels {
                release(&mut state, &key);
            }
        }
    }

    /// Publishes a sequenced `kind` envelope with `payload` on `channel`,
    /// visible only to `tenant` when given, and returns its sequence.
    /// Returns `None` for a tenant-scoped channel without a tenant.
    pub fn publish(
        &self,
        channel: &str,
        kind: &'static str,
        payload: Value,
        tenant: Option<String>,
    ) -> Option<u64> {
        if TENANT_SCOPED.contains(&channel) && tenant.is_none() {
            return None;
        }
        let now = self.clock.now_ms();
        let mut state = self.state();
        state.sequence += 1;
        let event = Arc::new(Event {
            kind,
            event_id: uuid7(now),
            sequence: state.sequence,
            event_ts_ms: now,
            channel: Some(channel.to_owned()),
            tenant,
            payload,
        });
        if kind == "orderbook.updated" {
            state.latest_books.insert(channel.to_owned(), event.clone());
        }
        state.ring.push_back(event.clone());
        while state.ring.len() > self.limits.retention {
            state.ring.pop_front();
        }
        for subscriber in state.subscribers.values() {
            if subscriber.accepts(&event) {
                subscriber.offer(&event);
            }
        }
        Some(event.sequence)
    }

    /// Delivers an unsequenced `kind` envelope with `payload` to the
    /// subscribers of `channel`, without retaining it.
    fn notify(&self, channel: &str, kind: &'static str, payload: Value) {
        let event = Arc::new(self.control_on(kind, payload, Some(channel.to_owned())));
        let state = self.state();
        for subscriber in state.subscribers.values() {
            if subscriber.accepts(&event) {
                subscriber.offer(&event);
            }
        }
    }

    /// Removes `channel` from every client, stops its pump and tells the
    /// holders to refetch snapshots with `reason`, or silently when `reason`
    /// is `None`.
    fn drop_channel(&self, channel: &str, reason: Option<&str>) {
        if let Some(reason) = reason {
            self.notify(
                channel,
                "snapshot_required",
                json!({"reason": reason, "channels": [channel]}),
            );
        }
        let mut state = self.state();
        for subscriber in state.subscribers.values_mut() {
            subscriber.channels.remove(channel);
        }
        if let Some(pump) = state.pumps.remove(channel) {
            pump.task.abort();
        }
        state.latest_books.remove(channel);
    }

    /// Returns the retained envelopes after `last_sequence` that client `id`
    /// may see, empty when up to date, or `None` when the client must refetch
    /// snapshots: the ring no longer covers the gap or the sequence is newer
    /// than the hub's (the server restarted).
    pub fn replay(&self, id: u64, last_sequence: i64) -> Option<Vec<Arc<Event>>> {
        let state = self.state();
        let newest = i64::try_from(state.sequence).unwrap_or(i64::MAX);
        if last_sequence > newest {
            return None;
        }
        if last_sequence == newest {
            return Some(Vec::new());
        }
        let oldest = state
            .ring
            .front()
            .map_or(newest.saturating_add(1), |event| {
                i64::try_from(event.sequence).unwrap_or(i64::MAX)
            });
        if last_sequence.saturating_add(1) < oldest {
            return None;
        }
        let subscriber = state.subscribers.get(&id)?;
        Some(
            state
                .ring
                .iter()
                .filter(|event| {
                    i64::try_from(event.sequence).unwrap_or(i64::MAX) > last_sequence
                        && subscriber.accepts(event)
                })
                .cloned()
                .collect(),
        )
    }

    /// Builds an unsequenced control envelope of `kind` with `payload`.
    pub fn control(&self, kind: &'static str, payload: Value) -> Event {
        self.control_on(kind, payload, None)
    }

    /// Builds an unsequenced envelope of `kind` with `payload` on `channel`.
    fn control_on(&self, kind: &'static str, payload: Value, channel: Option<String>) -> Event {
        let now = self.clock.now_ms();
        Event {
            kind,
            event_id: uuid7(now),
            sequence: 0,
            event_ts_ms: now,
            channel,
            tenant: None,
            payload,
        }
    }
}

/// Decrements the holders of `key`'s pump in `state`, stopping it at zero.
fn release(state: &mut HubState, key: &str) {
    let idle = state.pumps.get_mut(key).is_some_and(|pump| {
        pump.holders -= 1;
        pump.holders == 0
    });
    if idle && let Some(pump) = state.pumps.remove(key) {
        pump.task.abort();
        state.latest_books.remove(key);
    }
}

/// Publishes the events of `stream` on `channel` while `hub` lives,
/// forwarding recoverable feed errors and dropping the channel when the
/// feed requires a new subscription or ends.
async fn pump(hub: Weak<StreamHub>, channel: String, mut stream: EventStream) {
    while let Some(update) = stream.next().await {
        let Some(hub) = hub.upgrade() else {
            return;
        };
        match update {
            Ok((kind, payload)) => {
                hub.publish(&channel, kind, payload, None);
            }
            Err(MarketError::SnapshotRequired) => {
                hub.drop_channel(&channel, Some(RESUBSCRIBE));
                return;
            }
            Err(err) => hub.notify(&channel, "error", stream_error(&err)),
        }
    }
    if let Some(hub) = hub.upgrade() {
        hub.drop_channel(&channel, None);
    }
}

/// Formats `err` as the payload of a v1 `error` envelope.
fn stream_error(err: &MarketError) -> Value {
    json!({"code": market_status(err).1, "message": err.to_string()})
}

/// Builds an `error` payload with contract `code` and `message`.
fn error_payload(code: &str, message: impl Into<String>) -> Value {
    json!({"code": code, "message": message.into()})
}

/// Builds the candle channel key, keeping feed modes apart: `AUTO` uses the
/// plain contract key and other modes append the mode.
pub fn candle_channel(instrument: &str, timeframe: &str, mode: &str) -> String {
    let key = format!("candles:{instrument}:{timeframe}");
    if mode == "AUTO" {
        key
    } else {
        format!("{key}:{mode}")
    }
}

/// Validates the channel `spec` of a client with optional `principal`
/// against the enabled venues and market of `v1`, returning the channel or
/// an `error` payload.
fn resolve(
    spec: &Map<String, Value>,
    principal: Option<&Principal>,
    v1: &V1,
) -> Result<ChannelRequest, Value> {
    let text = |field: &str| match spec.get(field) {
        Some(Value::String(value)) => value.clone(),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    };
    let channel = text("channel");
    match channel.as_str() {
        "candles" => {}
        "orderbook" => return resolve_book(&text, v1),
        "signals" if principal.is_none() => {
            return Err(error_payload(
                "UNAUTHENTICATED",
                "Connect with ?token=<session token> to receive signals.",
            ));
        }
        // Python's channel_key serves `feed_health` and authenticated
        // `signals` as bare keys with no feed to pump.
        "signals" | "feed_health" => {
            return Ok(ChannelRequest {
                key: channel,
                feed: None,
            });
        }
        other => {
            return Err(error_payload(
                "VALIDATION_FAILED",
                format!("unsupported market channel: {}", py_repr(other)),
            ));
        }
    }
    let raw_instrument = text("instrument_id");
    let instrument: Instrument = raw_instrument.parse().map_err(|_| {
        error_payload(
            "VALIDATION_FAILED",
            format!("invalid instrument id: {}", py_repr(&raw_instrument)),
        )
    })?;
    let raw_timeframe = text("timeframe");
    let timeframe: Timeframe = serde_json::from_value(Value::String(raw_timeframe.clone()))
        .map_err(|_| {
            error_payload(
                "VALIDATION_FAILED",
                format!("unsupported timeframe: {}", py_repr(&raw_timeframe)),
            )
        })?;
    let mode = match text("feed_mode").as_str() {
        "" => "AUTO".to_owned(),
        mode @ ("AUTO" | "NATIVE_WS" | "REST_POLL" | "EXTERNAL_VENDOR" | "REPLAY") => {
            mode.to_owned()
        }
        _ => return Err(error_payload("VALIDATION_FAILED", "unknown feed_mode")),
    };
    if !matches!(mode.as_str(), "AUTO" | "NATIVE_WS" | "REST_POLL") {
        return Err(error_payload(
            "VALIDATION_FAILED",
            "the Rust slice serves candle channels in AUTO, NATIVE_WS or REST_POLL mode",
        ));
    }
    if !v1.venue_enabled(instrument.venue()) {
        return Err(error_payload(
            "NOT_FOUND",
            format!("venue {} is not enabled", instrument.venue()),
        ));
    }
    let series = Series {
        instrument,
        timeframe,
    };
    let live = v1
        .market
        .capabilities(&series)
        .map_err(|err| stream_error(&err))?
        .live;
    match (mode.as_str(), live) {
        // The Python feed router rejects NATIVE_WS only — unsupported
        // venues raise at acquire — while REST_POLL is bounded REST
        // polling and stays available on every venue, native ones
        // included.
        ("NATIVE_WS", LiveMode::Polling { .. }) => Err(error_payload(
            "VALIDATION_FAILED",
            "the venue has no native candle stream; use AUTO or REST_POLL",
        )),
        _ => Ok(ChannelRequest {
            key: candle_channel(
                &series.instrument.to_string(),
                &series.timeframe.to_string(),
                &mode,
            ),
            feed: Some(Feed::Candles(series)),
        }),
    }
}

/// Builds the order-book channel key of `instrument`.
pub fn book_channel(instrument: &str) -> String {
    format!("orderbook:{instrument}")
}

/// Validates an order-book channel spec whose fields `text` reads against
/// the enabled venues and books of `v1`. Order books take no timeframe and
/// stream natively, so the feed mode must be omitted, `AUTO` or `NATIVE_WS`.
fn resolve_book(text: &dyn Fn(&str) -> String, v1: &V1) -> Result<ChannelRequest, Value> {
    let raw_instrument = text("instrument_id");
    let instrument: Instrument = raw_instrument.parse().map_err(|_| {
        error_payload(
            "VALIDATION_FAILED",
            format!("invalid instrument id: {}", py_repr(&raw_instrument)),
        )
    })?;
    if !text("timeframe").is_empty()
        || !matches!(text("feed_mode").as_str(), "" | "AUTO" | "NATIVE_WS")
    {
        return Err(error_payload(
            "VALIDATION_FAILED",
            "orderbook channels take no timeframe and stream in AUTO or NATIVE_WS mode",
        ));
    }
    if !v1.venue_enabled(instrument.venue()) {
        return Err(error_payload(
            "NOT_FOUND",
            format!("venue {} is not enabled", instrument.venue()),
        ));
    }
    crate::orderbook::books_of(&v1.market)
        .and_then(|books| books.capabilities(&instrument))
        .map_err(|err| stream_error(&err))?;
    Ok(ChannelRequest {
        key: book_channel(&instrument.to_string()),
        feed: Some(Feed::Book(instrument)),
    })
}

/// Builds the `feed.health` control envelopes of the venues reporting
/// through `ports`, one per venue in configuration order, each carrying the
/// contract `FeedHealth` at `now_ms`, as Python sends them after the
/// `subscribed` ack when `feed_health` was subscribed.
fn health_envelopes(
    hub: &StreamHub,
    ports: &[Arc<dyn VenueStatusPort>],
    now_ms: u64,
) -> Vec<Event> {
    ports
        .iter()
        .map(|port| hub.control("feed.health", port.health(now_ms)))
        .collect()
}

/// Builds the handler Python's bootstrap wires as `on_health`
/// (`bootstrap.py`): it updates the two feed gauges and publishes the
/// contract `FeedHealth` as a sequenced, retained `feed.health` event on
/// the hub's `feed_health` channel, so existing subscribers receive it and
/// a resume replays it like any other channel event. The stream side
/// registers it on every [`crate::venue_status::VenueHealth`] once the hub
/// exists, through its registration slot.
pub fn health_notifier(hub: Arc<StreamHub>, metrics: Arc<MetricsRegistry>) -> HealthNotifier {
    Arc::new(move |health: Value| {
        let venue = health["venue"].as_str().unwrap_or_default();
        metrics.set(
            "joseph_feed_reconnects",
            health["reconnects"].as_f64().unwrap_or_default(),
            &[("venue", venue)],
        );
        if let Some(lag) = health["lag_ms"].as_f64() {
            metrics.set("joseph_feed_lag_ms", lag, &[("venue", venue)]);
        }
        hub.publish("feed_health", "feed.health", health, None);
    })
}

/// Builds the channel key of an unsubscribe `spec`, or `None` when malformed.
fn unsubscribe_key(spec: &Value) -> Option<String> {
    let spec = spec.as_object()?;
    let field = |name: &str| spec.get(name).and_then(Value::as_str);
    match field("channel")? {
        "candles" => Some(candle_channel(
            field("instrument_id")?,
            field("timeframe")?,
            field("feed_mode")
                .filter(|mode| !mode.is_empty())
                .unwrap_or("AUTO"),
        )),
        "orderbook" => Some(book_channel(field("instrument_id")?)),
        channel @ ("feed_health" | "signals") => Some(channel.to_owned()),
        _ => None,
    }
}

/// Returns the items of the `channels` member of `message`; a missing or
/// null member is empty and any other non-array value is one invalid spec.
fn channel_specs(message: &Map<String, Value>) -> Vec<Value> {
    match message.get("channels") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(items)) => items.clone(),
        Some(other) => vec![other.clone()],
    }
}

/// Query parameters of the stream upgrade.
#[derive(serde::Deserialize)]
pub struct StreamQuery {
    /// Optional session token for tenant-scoped channels.
    token: Option<String>,
}

/// Upgrades a native client, a same-origin browser page or a page of an
/// allowed origin (`V1::stream_origins`, the Terminal's) with bounded
/// messages, authenticating its optional `?token=` before the session starts.
/// Other browser origins are refused, so a foreign page cannot ride a
/// viewer's session.
pub async fn upgrade(
    State(v1): State<Arc<V1>>,
    headers: HeaderMap,
    Query(query): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> Response {
    if let Some(origin) = headers.get(header::ORIGIN) {
        let host = headers
            .get(header::HOST)
            .and_then(|host| host.to_str().ok());
        let authority = origin.to_str().ok().and_then(|value| {
            value
                .strip_prefix("http://")
                .or_else(|| value.strip_prefix("https://"))
        });
        let listed = origin.to_str().ok().is_some_and(|value| {
            v1.stream_origins
                .iter()
                .any(|allowed| allowed == "*" || allowed == value)
        });
        if !listed && (host.is_none() || host != authority) {
            return StatusCode::FORBIDDEN.into_response();
        }
    }
    let token = query.token.filter(|token| !token.is_empty()).or_else(|| {
        headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split_once(' '))
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, token)| token.trim().to_owned())
    });
    let auth = match (&token, v1.auth.required) {
        (Some(token), _) => v1
            .auth
            .authenticator
            .authenticate(Some(token.as_str()))
            .map(Some),
        (None, true) => v1.auth.authenticator.authenticate(None).map(Some),
        (None, false) => Ok(None),
    };
    ws.max_message_size(8 * 1024)
        .max_frame_size(8 * 1024)
        .on_upgrade(move |socket| async move {
            match auth {
                Ok(principal) => session(socket, v1, principal).await,
                Err(err) => reject(socket, &v1, &err.to_string()).await,
            }
        })
        .into_response()
}

/// Sends an `UNAUTHENTICATED` error with `message` on `socket` and closes
/// it with the policy-violation code, like the Python service.
async fn reject(mut socket: WebSocket, v1: &V1, message: &str) {
    let event = v1
        .hub
        .control("error", error_payload("UNAUTHENTICATED", message));
    if send(&mut socket, &event).await {
        let _ = socket
            .send(Message::Close(Some(CloseFrame {
                code: close_code::POLICY,
                reason: "".into(),
            })))
            .await;
    }
}

/// Sends `event` on `socket`, returning false on failure or a 5-second timeout.
async fn send(socket: &mut WebSocket, event: &Event) -> bool {
    let Ok(raw) = serde_json::to_string(&event.envelope()) else {
        return false;
    };
    matches!(
        tokio::time::timeout(
            Duration::from_secs(5),
            socket.send(Message::Text(raw.into()))
        )
        .await,
        Ok(Ok(()))
    )
}

/// Per-socket protocol state.
struct Session {
    /// Hub registration of the client.
    subscription: Subscription,
    /// Highest sequence sent, so a replayed envelope is never sent twice.
    delivered: u64,
    /// Authenticated principal, or `None` for an anonymous client.
    principal: Option<Principal>,
}

impl Session {
    /// Sends `event` unless it is a sequenced envelope already delivered,
    /// returning false when the socket failed.
    async fn deliver(&mut self, socket: &mut WebSocket, event: &Event) -> bool {
        if event.sequence != 0 {
            if event.sequence <= self.delivered {
                return true;
            }
            self.delivered = event.sequence;
        }
        send(socket, event).await
    }

    /// Sends a `subscribed` envelope listing the client's channels.
    async fn acknowledge(&mut self, socket: &mut WebSocket, hub: &StreamHub) -> bool {
        let channels = self.subscription.channels();
        send(
            socket,
            &hub.control("subscribed", json!({"channels": channels})),
        )
        .await
    }

    /// Handles a subscribe `message`: an `error` per unusable spec, then
    /// `subscribed` with every channel, then the current venue health when
    /// `feed_health` was subscribed, then the replay or
    /// `snapshot_required` when `last_sequence` is an integer.
    async fn subscribe(
        &mut self,
        socket: &mut WebSocket,
        v1: &V1,
        message: &Map<String, Value>,
    ) -> bool {
        let mut accepted = Vec::new();
        for spec in channel_specs(message) {
            let outcome = match spec.as_object() {
                Some(spec) => resolve(spec, self.principal.as_ref(), v1),
                None => Err(error_payload(
                    "VALIDATION_FAILED",
                    "channel specs must be objects",
                )),
            };
            match outcome {
                Ok(request) => accepted.push(request),
                Err(payload) => {
                    if !send(socket, &v1.hub.control("error", payload)).await {
                        return false;
                    }
                }
            }
        }
        let health = accepted.iter().any(|request| request.key == "feed_health");
        for payload in v1.hub.add_channels(self.subscription.id, accepted) {
            if !send(socket, &v1.hub.control("error", payload)).await {
                return false;
            }
        }
        if !self.acknowledge(socket, &v1.hub).await {
            return false;
        }
        if health {
            let now = v1.clock.now_ms();
            for event in health_envelopes(&v1.hub, &v1.venue_status, now) {
                if !send(socket, &event).await {
                    return false;
                }
            }
        }
        let Some(last) = message.get("last_sequence").and_then(Value::as_i64) else {
            return true;
        };
        let newest = v1.hub.last_sequence();
        match v1.hub.replay(self.subscription.id, last) {
            Some(events) => {
                for event in events {
                    if !self.deliver(socket, &event).await {
                        return false;
                    }
                }
                true
            }
            None => {
                let reason = if u64::try_from(last).is_ok_and(|last| last > newest) {
                    "resume point is newer than the server's latest sequence (the server restarted)"
                } else {
                    "resume point is older than retention"
                };
                let channels = self.subscription.channels();
                let event = v1.hub.control(
                    "snapshot_required",
                    json!({"reason": reason, "channels": channels}),
                );
                send(socket, &event).await
            }
        }
    }

    /// Handles an unsubscribe `message`, skipping malformed specs, and
    /// acknowledges the remaining channels.
    async fn unsubscribe(
        &mut self,
        socket: &mut WebSocket,
        v1: &V1,
        message: &Map<String, Value>,
    ) -> bool {
        let keys: Vec<String> = channel_specs(message)
            .iter()
            .filter_map(unsubscribe_key)
            .collect();
        v1.hub.remove_channels(self.subscription.id, &keys);
        self.acknowledge(socket, &v1.hub).await
    }

    /// Handles one text frame `raw`, returning false when the socket failed.
    async fn handle(&mut self, socket: &mut WebSocket, v1: &V1, raw: &str) -> bool {
        let Ok(message) = serde_json::from_str::<Value>(raw) else {
            let event = v1.hub.control(
                "error",
                error_payload("VALIDATION_FAILED", "frames must be JSON"),
            );
            return send(socket, &event).await;
        };
        let Some(message) = message.as_object() else {
            return self.invalid_action(socket, v1).await;
        };
        match message.get("action").and_then(Value::as_str) {
            Some("subscribe") => self.subscribe(socket, v1, message).await,
            Some("unsubscribe") => self.unsubscribe(socket, v1, message).await,
            Some("ping") => {
                let event = v1.hub.control(
                    "heartbeat",
                    json!({"last_sequence": v1.hub.last_sequence()}),
                );
                send(socket, &event).await
            }
            _ => self.invalid_action(socket, v1).await,
        }
    }

    /// Answers an unknown action with a `VALIDATION_FAILED` error.
    async fn invalid_action(&mut self, socket: &mut WebSocket, v1: &V1) -> bool {
        let event = v1.hub.control(
            "error",
            error_payload(
                "VALIDATION_FAILED",
                "action must be subscribe, unsubscribe or ping",
            ),
        );
        send(socket, &event).await
    }
}

/// Serves one client: control messages, queued envelopes and heartbeats,
/// releasing every channel when the socket closes.
async fn session(mut socket: WebSocket, v1: Arc<V1>, principal: Option<Principal>) {
    let tenant = principal
        .as_ref()
        .map(|principal| principal.tenant_id.clone());
    let mut session = Session {
        subscription: v1.hub.open(tenant),
        delivered: 0,
        principal,
    };
    let mut ticker = tokio::time::interval(HEARTBEAT);
    ticker.tick().await;
    loop {
        let alive = tokio::select! {
            _ = ticker.tick() => {
                let event = v1
                    .hub
                    .control("heartbeat", json!({"last_sequence": v1.hub.last_sequence()}));
                send(&mut socket, &event).await
            }
            input = socket.recv() => match input {
                Some(Ok(Message::Text(raw))) => session.handle(&mut socket, &v1, &raw).await,
                Some(Ok(Message::Close(_)) | Err(_)) | None => false,
                Some(Ok(_)) => true,
            },
            queued = session.subscription.recv() => match queued {
                Some(event) => {
                    if session.subscription.take_overflow() {
                        let channels = session.subscription.channels();
                        let event = v1.hub.control(
                            "snapshot_required",
                            json!({"reason": "client fell behind; refetch snapshots", "channels": channels}),
                        );
                        send(&mut socket, &event).await
                    } else {
                        session.deliver(&mut socket, &event).await
                    }
                }
                None => false,
            },
        };
        if !alive {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::future::BoxFuture;
    use joseph_contracts::{Candle, FeedState, Source, Venue};
    use joseph_market_core::{Capabilities, HistoryWindow, MarketDataPort};

    /// Fixed clock for envelope times.
    struct FixedClock;

    impl Clock for FixedClock {
        /// Returns a fixed UTC time.
        fn now_ms(&self) -> u64 {
            60_001
        }
    }

    /// Provider that serves one-minute series with streams that never yield.
    struct IdleProvider;

    impl MarketDataPort for IdleProvider {
        /// Accepts every instrument at one minute.
        fn capabilities(&self, _instrument: &Instrument) -> Result<Capabilities, MarketError> {
            Ok(Capabilities {
                timeframes: &[Timeframe::Minute],
                history_page: 1,
                live: LiveMode::NativeWebSocket,
            })
        }

        /// Reports Binance REST provenance.
        fn history_provenance(&self, _series: &Series) -> (FeedState, Source) {
            (FeedState::Live, Source::BINANCE_REST)
        }

        /// Returns no history.
        fn history(
            &self,
            _window: HistoryWindow,
        ) -> BoxFuture<'_, Result<Vec<Candle>, MarketError>> {
            Box::pin(async { Ok(Vec::new()) })
        }

        /// Returns a stream that stays open without updates.
        fn connect(
            &self,
            _series: Series,
        ) -> BoxFuture<'_, Result<joseph_market_core::CandleStream, MarketError>> {
            Box::pin(async {
                let stream: joseph_market_core::CandleStream =
                    Box::pin(futures_util::stream::pending());
                Ok(stream)
            })
        }
    }

    /// Builds a hub with `limits` over the idle provider.
    fn hub(limits: HubLimits) -> Arc<StreamHub> {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        StreamHub::new(
            Market::new(Arc::new(IdleProvider), clock.clone()),
            clock,
            limits,
        )
    }

    /// Builds a channel request without a feed for `key`.
    fn plain(key: &str) -> ChannelRequest {
        ChannelRequest {
            key: key.to_owned(),
            feed: None,
        }
    }

    /// Numbers envelopes hub-wide and replays only the client's channels.
    #[tokio::test]
    async fn sequences_and_replays_per_channel() {
        let hub = hub(HubLimits {
            retention: 3,
            max_queue: 8,
        });
        let mut first = hub.open(None);
        let second = hub.open(None);
        hub.add_channels(first.id, vec![plain("a"), plain("b")]);
        hub.add_channels(second.id, vec![plain("b")]);
        assert_eq!(hub.publish("a", "candle.updated", json!({}), None), Some(1));
        assert_eq!(hub.publish("b", "candle.updated", json!({}), None), Some(2));
        assert_eq!(first.recv().await.unwrap().sequence(), 1);
        assert_eq!(first.recv().await.unwrap().sequence(), 2);
        let replay = hub.replay(second.id, 0).unwrap();
        assert_eq!(replay.iter().map(|e| e.sequence()).collect::<Vec<_>>(), [2]);
        assert!(hub.replay(second.id, 2).unwrap().is_empty());
        assert!(hub.replay(second.id, 3).is_none());
        for _ in 0..3 {
            hub.publish("a", "candle.updated", json!({}), None);
        }
        assert!(hub.replay(first.id, 1).is_none());
        assert_eq!(hub.replay(first.id, 2).unwrap().len(), 3);
        assert_eq!(first.channels(), ["a", "b"]);
    }

    /// Marks a slow client overflowed and drains its queue once.
    #[tokio::test]
    async fn flags_clients_that_fall_behind() {
        let hub = hub(HubLimits {
            retention: 10,
            max_queue: 2,
        });
        let mut client = hub.open(None);
        hub.add_channels(client.id, vec![plain("a")]);
        for _ in 0..3 {
            hub.publish("a", "candle.updated", json!({}), None);
        }
        assert!(client.take_overflow());
        assert!(!client.take_overflow());
        hub.publish("a", "candle.updated", json!({}), None);
        assert_eq!(client.recv().await.unwrap().sequence(), 4);
    }

    /// Delivers tenant-scoped envelopes only to the publishing tenant.
    #[tokio::test]
    async fn scopes_signals_to_their_tenant() {
        let hub = hub(HubLimits::default());
        let mut alpha = hub.open(Some("alpha".into()));
        let mut beta = hub.open(Some("beta".into()));
        hub.add_channels(alpha.id, vec![plain("signals")]);
        hub.add_channels(beta.id, vec![plain("signals")]);
        assert_eq!(
            hub.publish("signals", "signal.created", json!({}), None),
            None
        );
        hub.publish("signals", "signal.created", json!({}), Some("beta".into()));
        assert_eq!(beta.recv().await.unwrap().kind(), "signal.created");
        assert!(alpha.queue.try_recv().is_err());
    }

    /// Shares one pump per candle channel and stops it with the last holder.
    #[tokio::test]
    async fn shares_and_releases_candle_pumps() {
        let hub = hub(HubLimits::default());
        let series = Series {
            instrument: "binance:spot:BTCUSDT".parse().unwrap(),
            timeframe: Timeframe::Minute,
        };
        let request = ChannelRequest {
            key: "candles:binance:spot:BTCUSDT:1m".into(),
            feed: Some(Feed::Candles(series)),
        };
        let first = hub.open(None);
        let second = hub.open(None);
        assert!(hub.add_channels(first.id, vec![request.clone()]).is_empty());
        assert!(
            hub.add_channels(second.id, vec![request.clone()])
                .is_empty()
        );
        assert_eq!(hub.state().pumps[&request.key].holders, 2);
        drop(first);
        assert_eq!(hub.state().pumps[&request.key].holders, 1);
        hub.remove_channels(second.id, std::slice::from_ref(&request.key));
        assert!(hub.state().pumps.is_empty());
    }

    /// Builds channel keys and parses unsubscribe specs like Python.
    #[test]
    fn builds_python_channel_keys() {
        assert_eq!(
            candle_channel("binance:perp:BTCUSDT", "5m", "AUTO"),
            "candles:binance:perp:BTCUSDT:5m"
        );
        assert_eq!(
            unsubscribe_key(
                &json!({"channel": "candles", "instrument_id": "x", "timeframe": "1m", "feed_mode": "NATIVE_WS"})
            ),
            Some("candles:x:1m:NATIVE_WS".to_owned())
        );
        assert_eq!(unsubscribe_key(&json!({"channel": "orders"})), None);
        assert_eq!(unsubscribe_key(&json!("candles")), None);
        assert_eq!(
            unsubscribe_key(&json!({"channel": "feed_health"})),
            Some("feed_health".to_owned())
        );
        assert_eq!(
            book_channel("binance:spot:BTCUSDT"),
            "orderbook:binance:spot:BTCUSDT"
        );
        assert_eq!(
            unsubscribe_key(
                &json!({"channel": "orderbook", "instrument_id": "binance:spot:BTCUSDT"})
            ),
            Some("orderbook:binance:spot:BTCUSDT".to_owned())
        );
        assert_eq!(
            unsubscribe_key(&json!({"channel": "orderbook", "timeframe": "1m"})),
            None
        );
    }

    /// A venue status port reporting one fixed contract health.
    struct FixedVenue {
        venue: Venue,
    }

    impl VenueStatusPort for FixedVenue {
        fn venue(&self) -> Venue {
            self.venue
        }

        fn capabilities(&self) -> Value {
            json!({})
        }

        fn health(&self, now_ms: u64) -> Value {
            json!({
                "venue": self.venue.as_str(),
                "state": "HEALTHY",
                "feed_mode": "AUTO",
                "feed_state": "LIVE",
                "transport": "NATIVE_WS",
                "last_message_ms": now_ms,
                "lag_ms": 0,
                "reconnects": 0,
                "gaps_detected": 0,
                "last_error": null,
                "as_of_ms": now_ms,
            })
        }
    }

    /// Accepts `feed_health` as a bare channel key without a feed, as
    /// Python's channel_key does, ignoring its other fields.
    #[test]
    fn accepts_feed_health_without_a_feed() {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let v1 = V1::new(
            Market::new(Arc::new(IdleProvider), clock.clone()),
            clock,
            crate::api::V1Options::default(),
        );
        let spec = json!({"channel": "feed_health", "instrument_id": "ignored"});
        let request = resolve(spec.as_object().unwrap(), None, &v1).unwrap();
        assert_eq!(request.key, "feed_health");
        assert!(request.feed.is_none());
    }

    /// Book port serving the capabilities of one Binance perpetual only.
    struct BookProbe;

    impl joseph_market_core::books::BookPort for BookProbe {
        /// Serves the one instrument the probe knows, refusing every other.
        fn book_capabilities(
            &self,
            instrument: &Instrument,
        ) -> Result<joseph_market_core::books::BookCapabilities, MarketError> {
            if instrument.to_string() == "binance:perp:BTCUSDT" {
                Ok(joseph_market_core::books::BookCapabilities {
                    rule: joseph_market_core::book::SequenceRule::Chained,
                    live_depth: 20,
                    snapshot_depth: 50,
                    live_source: "binance.ws".parse().unwrap(),
                })
            } else {
                Err(MarketError::InvalidRequest("no Rust order book"))
            }
        }

        /// Refuses every REST snapshot; the resolve tests never fetch one.
        fn book_snapshot(
            &self,
            _instrument: Instrument,
            _depth: usize,
        ) -> BoxFuture<'_, Result<joseph_contracts::OrderBook, MarketError>> {
            Box::pin(futures_util::future::ready(Err(
                MarketError::InvalidRequest("unused"),
            )))
        }

        /// Refuses every live book; the resolve tests never open one.
        fn connect_book(
            &self,
            _instrument: Instrument,
        ) -> BoxFuture<'_, Result<joseph_market_core::books::BookStream, MarketError>> {
            Box::pin(futures_util::future::ready(Err(
                MarketError::InvalidRequest("unused"),
            )))
        }
    }

    /// Builds a v1 whose market serves the probe's book.
    fn book_v1(venues: Vec<Venue>) -> Arc<V1> {
        let clock: Arc<dyn Clock> = Arc::new(FixedClock);
        let market = Market::new(Arc::new(IdleProvider), clock.clone()).with_books(
            Arc::new(BookProbe),
            joseph_market_core::books::BookSettings::default(),
        );
        V1::new(
            market,
            clock,
            crate::api::V1Options {
                venues,
                ..Default::default()
            },
        )
    }

    /// Resolves order-book channel specs: a bare `orderbook:<instrument>`
    /// key with a book feed, no timeframe, and AUTO, NATIVE_WS or no feed
    /// mode; every other shape is refused.
    #[test]
    fn resolves_orderbook_channels() {
        let v1 = book_v1(Vec::new());
        let resolve_spec = |spec: Value| resolve(spec.as_object().unwrap(), None, &v1);
        let request =
            resolve_spec(json!({"channel": "orderbook", "instrument_id": "binance:perp:BTCUSDT"}))
                .unwrap();
        assert_eq!(request.key, "orderbook:binance:perp:BTCUSDT");
        assert_eq!(
            request.feed,
            Some(Feed::Book("binance:perp:BTCUSDT".parse().unwrap()))
        );
        assert!(
            resolve_spec(json!({
                "channel": "orderbook",
                "instrument_id": "binance:perp:BTCUSDT",
                "feed_mode": "AUTO"
            }))
            .is_ok()
        );
        assert!(
            resolve_spec(json!({
                "channel": "orderbook",
                "instrument_id": "binance:perp:BTCUSDT",
                "feed_mode": "NATIVE_WS"
            }))
            .is_ok()
        );
        // Books carry no timeframe and never poll.
        for spec in [
            json!({"channel": "orderbook", "instrument_id": "binance:perp:BTCUSDT", "timeframe": "1m"}),
            json!({"channel": "orderbook", "instrument_id": "binance:perp:BTCUSDT", "feed_mode": "REST_POLL"}),
            json!({"channel": "orderbook", "instrument_id": "not-an-instrument"}),
            json!({"channel": "orderbook"}),
        ] {
            let err = resolve_spec(spec.clone()).unwrap_err();
            assert_eq!(err["code"], "VALIDATION_FAILED", "{spec}");
        }
        // A venue whose book no provider serves is refused, not pumped.
        let err =
            resolve_spec(json!({"channel": "orderbook", "instrument_id": "bybit:perp:BTCUSDT"}))
                .unwrap_err();
        assert_eq!(err["code"], "VALIDATION_FAILED");
    }

    /// Refuses an order-book channel of a venue the server did not enable.
    #[test]
    fn refuses_orderbook_channels_of_disabled_venues() {
        let v1 = book_v1(vec![Venue::Binance]);
        let err = resolve(
            json!({"channel": "orderbook", "instrument_id": "bybit:perp:BTCUSDT"})
                .as_object()
                .unwrap(),
            None,
            &v1,
        )
        .unwrap_err();
        assert_eq!(err["code"], "NOT_FOUND");
    }

    /// Delivers the newest book event to a client joining the channel while
    /// its pump runs, instead of waiting for the venue's next update.
    #[tokio::test]
    async fn joins_a_running_book_with_its_latest_view() {
        let hub = hub(HubLimits::default());
        let channel = book_channel("binance:perp:BTCUSDT");
        let first = hub.open(None);
        hub.add_channels(first.id, vec![plain(&channel)]);
        assert_eq!(
            hub.publish(&channel, "orderbook.updated", json!({"depth": 1}), None),
            Some(1)
        );
        let mut second = hub.open(None);
        hub.add_channels(second.id, vec![plain(&channel)]);
        let joined = second.recv().await.unwrap();
        assert_eq!(joined.kind(), "orderbook.updated");
        assert_eq!(joined.sequence(), 1);
        assert_eq!(joined.payload["depth"], 1);
    }

    /// Builds one unsequenced `feed.health` control envelope per reporting
    /// venue, in configuration order, at one snapshot time.
    #[test]
    fn builds_feed_health_envelopes_in_configuration_order() {
        let hub = hub(HubLimits::default());
        let ports: Vec<Arc<dyn VenueStatusPort>> = vec![
            Arc::new(FixedVenue {
                venue: Venue::Binance,
            }),
            Arc::new(FixedVenue { venue: Venue::Mock }),
        ];
        let envelopes = health_envelopes(&hub, &ports, 42);
        assert_eq!(envelopes.len(), 2);
        for (index, venue) in ["binance", "mock"].into_iter().enumerate() {
            let event = &envelopes[index];
            assert_eq!(event.kind(), "feed.health");
            assert_eq!(event.sequence(), 0);
            assert_eq!(event.payload["venue"], venue);
            assert_eq!(event.payload["state"], "HEALTHY");
            assert_eq!(event.payload["as_of_ms"], 42);
        }
    }

    /// The handler Python's bootstrap wires as `on_health`
    /// (`bootstrap.py`): it updates the two feed gauges and publishes the
    /// contract `FeedHealth` as a sequenced, retained `feed.health` event on
    /// the hub's `feed_health` channel, so subscribers receive it and a resume
    /// replays it like any other channel event.
    #[tokio::test]
    async fn health_notifier_publishes_sequenced_feed_health() {
        let hub = hub(HubLimits::default());
        let metrics = Arc::new(MetricsRegistry::standard());
        let notifier = health_notifier(hub.clone(), metrics.clone());
        let mut client = hub.open(None);
        hub.add_channels(client.id, vec![plain("feed_health")]);
        let health = json!({
            "venue": "binance",
            "state": "HEALTHY",
            "feed_mode": "AUTO",
            "feed_state": "LIVE",
            "transport": "NATIVE_WS",
            "last_message_ms": 60_000,
            "lag_ms": 1_000,
            "reconnects": 2,
            "gaps_detected": 0,
            "last_error": null,
            "as_of_ms": 60_001,
        });
        notifier(health.clone());
        let event = client.recv().await.unwrap();
        assert_eq!(event.kind(), "feed.health");
        assert_eq!(event.sequence(), 1);
        assert_eq!(event.payload["venue"], "binance");
        assert_eq!(
            metrics.value("joseph_feed_reconnects", &[("venue", "binance")]),
            2.0
        );
        assert_eq!(
            metrics.value("joseph_feed_lag_ms", &[("venue", "binance")]),
            1_000.0
        );
        // A health without a lag leaves the lag gauge alone, as Python's
        // `if feed.lag_ms is not None` does.
        let mut no_lag = health;
        no_lag["lag_ms"] = json!(null);
        no_lag["reconnects"] = json!(3);
        notifier(no_lag);
        let event = client.recv().await.unwrap();
        assert_eq!(event.sequence(), 2);
        assert_eq!(
            metrics.value("joseph_feed_reconnects", &[("venue", "binance")]),
            3.0
        );
        assert_eq!(
            metrics.value("joseph_feed_lag_ms", &[("venue", "binance")]),
            1_000.0
        );
        // Retained for resume, like every other channel event.
        let replay = hub.replay(client.id, 0).unwrap();
        assert_eq!(
            replay
                .iter()
                .map(|event| event.sequence())
                .collect::<Vec<_>>(),
            [1, 2]
        );
    }
}
