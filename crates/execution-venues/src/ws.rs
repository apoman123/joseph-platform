// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Reconnecting private (account) WebSocket streams (port of `ws.py`).
//!
//! One loop serves every venue:
//!
//! * each connection obtains its URL (Binance needs a fresh `listenKey`),
//!   then `on_open` logs in and (re)subscribes, waiting for the venue's
//!   acknowledgement;
//! * right after subscribing, `resync` pulls a REST snapshot (fills, open
//!   orders, positions, balances) and replays it as `resync` updates, so
//!   anything missed while disconnected reaches the OMS (which applies
//!   order states and fills idempotently);
//! * an application-level ping keeps venues that require one alive, a
//!   `keepalive` hook extends listen keys, and silence beyond
//!   `idle_timeout_s` forces a reconnect;
//! * reconnects back off exponentially with full jitter and give up after
//!   `max_failures` consecutive failures; the count resets only when a
//!   connection delivers a frame;
//! * frames that fail to parse are counted and skipped, never fatal; a
//!   venue rejection (refused login, revoked key) ends the stream.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use futures_util::{SinkExt, StreamExt};
use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderState, VenuePosition,
};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;

use crate::errors;
use crate::log;
use crate::timer::{Jitter, Timer};

/// Largest accepted message (account snapshots can be large).
const MAX_MESSAGE_BYTES: usize = 1 << 22;
/// Longest WebSocket opening handshake.
const OPEN_TIMEOUT: Duration = Duration::from_secs(10);
/// Interval of protocol-level pings, and how long a pong may take.
const PROTOCOL_PING: Duration = Duration::from_secs(20);

/// One received WebSocket data frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A text frame.
    Text(String),
    /// A binary frame.
    Binary(Vec<u8>),
}

impl Frame {
    /// Returns the frame as text (binary frames decode as UTF-8, like
    /// Python's `bytes.decode()`).
    ///
    /// # Errors
    ///
    /// `INTERNAL` for binary frames that are not UTF-8.
    pub fn into_text(self) -> PortResult<String> {
        match self {
            Self::Text(text) => Ok(text),
            Self::Binary(bytes) => String::from_utf8(bytes)
                .map_err(|_| errors::bad_payload("stream", "binary frame is not UTF-8")),
        }
    }
}

/// Minimal WebSocket connection surface used by the stream.
pub trait WsConnection: Send {
    /// Sends the text frame `message`.
    fn send(&mut self, message: String) -> BoxFuture<'_, PortResult<()>>;
    /// Receives one data frame, `None` when nothing arrived within
    /// `timeout_s` seconds.
    fn recv(&mut self, timeout_s: f64) -> BoxFuture<'_, PortResult<Option<Frame>>>;
}

/// Opens connections; adapters take one so tests can inject fakes.
pub trait Connector: Send + Sync {
    /// Opens a connection to `url`.
    fn connect(&self, url: String) -> BoxFuture<'static, PortResult<Box<dyn WsConnection>>>;
}

/// One parsed private-stream item.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamUpdate {
    /// Order state, if any.
    pub order: Option<VenueOrderState>,
    /// Fill, if any.
    pub fill: Option<VenueFill>,
    /// Position, if any.
    pub position: Option<VenuePosition>,
    /// Balance snapshot, if any.
    pub balance: Option<VenueAccountSnapshot>,
    /// The venue asked the client to reconnect (e.g. an expired listen
    /// key); no data.
    pub reconnect: bool,
}

impl StreamUpdate {
    /// Returns an update carrying `order`.
    pub fn order(order: VenueOrderState) -> Self {
        Self {
            order: Some(order),
            ..Self::default()
        }
    }

    /// Returns an update carrying `fill`.
    pub fn fill(fill: VenueFill) -> Self {
        Self {
            fill: Some(fill),
            ..Self::default()
        }
    }

    /// Returns an update carrying `position`.
    pub fn position(position: VenuePosition) -> Self {
        Self {
            position: Some(position),
            ..Self::default()
        }
    }

    /// Returns an update carrying `balance`.
    pub fn balance(balance: VenueAccountSnapshot) -> Self {
        Self {
            balance: Some(balance),
            ..Self::default()
        }
    }

    /// Returns the reconnect request.
    pub fn reconnect() -> Self {
        Self {
            reconnect: true,
            ..Self::default()
        }
    }
}

/// Timing of a venue's private stream.
#[derive(Debug, Clone, PartialEq)]
pub struct StreamSettings {
    /// Label for logs and errors (no secrets).
    pub name: String,
    /// Application-level ping frame, if the venue needs one.
    pub ping_message: Option<String>,
    /// Interval between pings, in seconds.
    pub ping_interval_s: f64,
    /// Reconnect when nothing arrives for this many seconds.
    pub idle_timeout_s: f64,
    /// Whether the driver has a periodic keepalive hook.
    pub keepalive: bool,
    /// Interval between keepalives, in seconds.
    pub keepalive_interval_s: f64,
    /// Reconnect proactively after this many seconds.
    pub max_session_s: Option<f64>,
}

impl StreamSettings {
    /// Returns Python's defaults for a stream named `name`: no ping (20 s
    /// interval), 90 s idle timeout, no keepalive (1800 s), no age limit.
    pub fn new(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            ping_message: None,
            ping_interval_s: 20.0,
            idle_timeout_s: 90.0,
            keepalive: false,
            keepalive_interval_s: 1_800.0,
            max_session_s: None,
        }
    }
}

/// Venue-specific private stream behavior (Python `PrivateStreamSpec`).
pub trait StreamDriver: Send + Sync {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings;
    /// Returns the URL of the next connection.
    fn url(&self) -> BoxFuture<'_, PortResult<String>>;
    /// Logs in and subscribes on the fresh `connection`.
    fn on_open<'a>(&'a self, connection: &'a mut dyn WsConnection)
    -> BoxFuture<'a, PortResult<()>>;
    /// Converts `frame` to updates (empty for acks and pongs).
    fn parse(&self, frame: Frame) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>>;
    /// Fetches the REST snapshot replayed after each subscribe.
    fn resync(&self) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>>;
    /// Runs the periodic keepalive (only when `settings().keepalive`).
    fn keepalive(&self) -> BoxFuture<'_, PortResult<()>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Counters of one stream (health and tests).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StreamStats {
    /// Successful subscriptions.
    pub connects: u64,
    /// Connection failures.
    pub failures: u64,
    /// Frames received.
    pub frames: u64,
    /// Frames that failed to parse.
    pub parse_errors: u64,
    /// Snapshot replays.
    pub resyncs: u64,
    /// Application pings sent.
    pub pings: u64,
    /// Keepalive hooks run.
    pub keepalives: u64,
}

/// Reconnect policy of [`run_private_stream`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RetryPolicy {
    /// Consecutive failures before giving up.
    pub max_failures: u32,
    /// First backoff delay in seconds; it doubles per failure.
    pub base_delay_s: f64,
    /// Backoff cap in seconds.
    pub max_delay_s: f64,
}

impl Default for RetryPolicy {
    /// Returns Python's defaults: 8 failures, 0.5 s doubling to 30 s.
    fn default() -> Self {
        Self {
            max_failures: 8,
            base_delay_s: 0.5,
            max_delay_s: 30.0,
        }
    }
}

/// What [`run_private_stream`] needs besides the driver.
#[derive(Clone)]
pub struct StreamDeps {
    /// WebSocket connector.
    pub connector: Arc<dyn Connector>,
    /// Monotonic clock and sleep.
    pub timer: Arc<dyn Timer>,
    /// Full-jitter source.
    pub jitter: Jitter,
    /// Counters updated in place.
    pub stats: Arc<Mutex<StreamStats>>,
    /// Reconnect policy.
    pub policy: RetryPolicy,
}

/// Applies `change` to the counters of `stats`.
fn count(stats: &Mutex<StreamStats>, change: impl FnOnce(&mut StreamStats)) {
    change(&mut stats.lock().unwrap_or_else(PoisonError::into_inner));
}

/// Yields `(update, from_resync)` pairs of `driver`'s private stream,
/// reconnecting, resubscribing and resyncing.
///
/// The stream ends after yielding an error: a venue rejection (login
/// refused, never retried), or `AdapterUnavailableError` after
/// `max_failures` consecutive failures.
pub fn run_private_stream(
    driver: Arc<dyn StreamDriver>,
    deps: StreamDeps,
) -> BoxStream<'static, PortResult<(StreamUpdate, bool)>> {
    Box::pin(async_stream::stream! {
        let settings = driver.settings().clone();
        let stats = Arc::clone(&deps.stats);
        let timer = Arc::clone(&deps.timer);
        let mut failures: u32 = 0;
        loop {
            let outcome: PortResult<()> = 'session: {
                let url = match driver.url().await {
                    Ok(url) => url,
                    Err(err) => break 'session Err(err),
                };
                let mut connection = match deps.connector.connect(url).await {
                    Ok(connection) => connection,
                    Err(err) => break 'session Err(err),
                };
                if let Err(err) = driver.on_open(connection.as_mut()).await {
                    break 'session Err(err);
                }
                count(&stats, |s| {
                    s.connects += 1;
                    s.resyncs += 1;
                });
                let replay = match driver.resync().await {
                    Ok(updates) => updates,
                    Err(err) => break 'session Err(err),
                };
                for update in replay {
                    yield Ok((update, true));
                }
                let opened = timer.now_s();
                let (mut last_rx, mut last_ping, mut last_keep) = (opened, opened, opened);
                loop {
                    let now = timer.now_s();
                    if settings.max_session_s.is_some_and(|max| now - opened >= max) {
                        break 'session Ok(());
                    }
                    let mut deadline = last_rx + settings.idle_timeout_s;
                    if settings.ping_message.is_some() {
                        deadline = deadline.min(last_ping + settings.ping_interval_s);
                    }
                    if settings.keepalive {
                        deadline = deadline.min(last_keep + settings.keepalive_interval_s);
                    }
                    let wait = (deadline - now).max(0.01);
                    let frame = match connection.recv(wait).await {
                        Ok(frame) => frame,
                        Err(err) => break 'session Err(err),
                    };
                    let now = timer.now_s();
                    if let Some(frame) = frame {
                        last_rx = now;
                        failures = 0;
                        count(&stats, |s| s.frames += 1);
                        let updates = match driver.parse(frame).await {
                            Ok(updates) => updates,
                            Err(err) if errors::is_rejected(&err) => {
                                yield Err(err);
                                return;
                            }
                            Err(_) => {
                                count(&stats, |s| s.parse_errors += 1);
                                log::warn(&format!("{}: unparsable frame", settings.name));
                                Vec::new()
                            }
                        };
                        let mut restart = false;
                        for update in updates {
                            if update.reconnect {
                                restart = true;
                                continue;
                            }
                            yield Ok((update, false));
                        }
                        if restart {
                            break 'session Ok(());
                        }
                    } else if now - last_rx >= settings.idle_timeout_s {
                        break 'session Err(errors::unavailable(format!(
                            "{} was idle for {:.0}s",
                            settings.name, settings.idle_timeout_s
                        )));
                    }
                    if let Some(ping) = &settings.ping_message
                        && now - last_ping >= settings.ping_interval_s
                    {
                        if let Err(err) = connection.send(ping.clone()).await {
                            break 'session Err(err);
                        }
                        count(&stats, |s| s.pings += 1);
                        last_ping = now;
                    }
                    if settings.keepalive && now - last_keep >= settings.keepalive_interval_s {
                        if let Err(err) = driver.keepalive().await {
                            break 'session Err(err);
                        }
                        count(&stats, |s| s.keepalives += 1);
                        last_keep = now;
                    }
                }
            };
            let Err(err) = outcome else {
                continue;
            };
            if errors::is_rejected(&err) {
                yield Err(err);
                return;
            }
            failures += 1;
            count(&stats, |s| s.failures += 1);
            log::warn(&format!(
                "{} disconnected ({}); attempt {failures}/{}",
                settings.name,
                err.code,
                deps.policy.max_failures
            ));
            if failures >= deps.policy.max_failures {
                yield Err(errors::unavailable(format!(
                    "{} failed {failures} times in a row",
                    settings.name
                )));
                return;
            }
            let exponent = i32::try_from(failures - 1).unwrap_or(i32::MAX);
            let delay = deps
                .policy
                .max_delay_s
                .min(deps.policy.base_delay_s * 2f64.powi(exponent));
            // Full jitter: a uniform wait in [0, delay) spreads reconnects
            // of many streams after a venue-wide outage.
            timer.sleep(delay * (deps.jitter)()).await;
        }
    })
}

/// The default connector: `tokio-tungstenite` with a 10 s opening
/// timeout, 4 MiB frames and protocol pings every 20 s (20 s pong
/// timeout), like Python's `websockets.connect` settings.
#[derive(Debug, Default, Clone, Copy)]
pub struct TungsteniteConnector;

/// The socket type of [`TungsteniteConnector`].
type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// A connection opened by [`TungsteniteConnector`].
struct TungsteniteConnection {
    /// The socket.
    socket: Socket,
    /// When the last protocol ping went out.
    last_ping: Instant,
    /// When the unanswered protocol ping went out, if any.
    awaiting_pong: Option<Instant>,
}

impl Connector for TungsteniteConnector {
    /// Opens `url` within the opening timeout.
    fn connect(&self, url: String) -> BoxFuture<'static, PortResult<Box<dyn WsConnection>>> {
        Box::pin(async move {
            let config = WebSocketConfig::default()
                .max_message_size(Some(MAX_MESSAGE_BYTES))
                .max_frame_size(Some(MAX_MESSAGE_BYTES));
            let (socket, _) = tokio::time::timeout(
                OPEN_TIMEOUT,
                tokio_tungstenite::connect_async_with_config(url.as_str(), Some(config), false),
            )
            .await
            .map_err(|_| errors::unavailable("websocket opening timed out"))?
            .map_err(|_| errors::unavailable("websocket could not be opened"))?;
            Ok(Box::new(TungsteniteConnection {
                socket,
                last_ping: Instant::now(),
                awaiting_pong: None,
            }) as Box<dyn WsConnection>)
        })
    }
}

impl WsConnection for TungsteniteConnection {
    /// Sends `message` as a text frame.
    fn send(&mut self, message: String) -> BoxFuture<'_, PortResult<()>> {
        Box::pin(async move {
            tokio::time::timeout(OPEN_TIMEOUT, self.socket.send(Message::text(message)))
                .await
                .map_err(|_| errors::unavailable("websocket send timed out"))?
                .map_err(|_| errors::unavailable("websocket send failed"))
        })
    }

    /// Waits up to `timeout_s` for a data frame, answering and sending
    /// protocol pings meanwhile.
    fn recv(&mut self, timeout_s: f64) -> BoxFuture<'_, PortResult<Option<Frame>>> {
        Box::pin(async move {
            let wait = Duration::from_secs_f64(timeout_s.clamp(0.0, 86_400.0));
            let deadline = Instant::now() + wait;
            loop {
                let now = Instant::now();
                if let Some(sent) = self.awaiting_pong {
                    if now.duration_since(sent) >= PROTOCOL_PING {
                        return Err(errors::unavailable("websocket ping timed out"));
                    }
                } else if now.duration_since(self.last_ping) >= PROTOCOL_PING {
                    self.socket
                        .send(Message::Ping(Vec::new().into()))
                        .await
                        .map_err(|_| errors::unavailable("websocket ping failed"))?;
                    self.last_ping = now;
                    self.awaiting_pong = Some(now);
                }
                let wake = match self.awaiting_pong {
                    Some(sent) => deadline.min(sent + PROTOCOL_PING),
                    None => deadline.min(self.last_ping + PROTOCOL_PING),
                };
                let next = match tokio::time::timeout_at(wake, self.socket.next()).await {
                    Err(_) if Instant::now() >= deadline => return Ok(None),
                    Err(_) => continue,
                    Ok(next) => next,
                };
                match next {
                    None => return Err(errors::unavailable("websocket closed")),
                    Some(Err(_)) => return Err(errors::unavailable("websocket read failed")),
                    Some(Ok(Message::Text(text))) => {
                        return Ok(Some(Frame::Text(text.as_str().to_owned())));
                    }
                    Some(Ok(Message::Binary(bytes))) => {
                        return Ok(Some(Frame::Binary(bytes.to_vec())));
                    }
                    Some(Ok(Message::Ping(_))) => {
                        // Tungstenite queued the pong; flush it now.
                        self.socket
                            .flush()
                            .await
                            .map_err(|_| errors::unavailable("websocket write failed"))?;
                    }
                    Some(Ok(Message::Pong(_))) => self.awaiting_pong = None,
                    Some(Ok(Message::Close(_))) => {
                        return Err(errors::unavailable("websocket closed by the venue"));
                    }
                    Some(Ok(Message::Frame(_))) => {}
                }
            }
        })
    }
}
