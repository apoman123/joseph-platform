// SPDX-License-Identifier: MIT
//! One authenticated, multiplexed Alpaca stream connection, ported from the
//! Python service's `alpaca/stream.py`.
//!
//! The free plan allows one connection per endpoint and 30 symbols, so a
//! single [`AlpacaStream`] serves every subscription: subscribers receive
//! [`StreamEvent`]s for the messages of their symbol and channels, plus
//! frame, reset and error proofs.
//!
//! The connection authenticates, waits for the `authenticated` confirmation
//! (up to three frames, ten seconds each) and subscribes everything wanted;
//! subscribers joining later send one subscribe message, and a drop removes
//! the symbol from the channels nobody else needs. A failed connection is
//! retried after a full-jitter backoff of up to `0.5 s * 2**failures`
//! (capped at 30 s); only a connection that delivered market data or stayed
//! up [`Timing::healthy_ms`] resets the failure count, and the stream gives
//! up after [`Timing::max_failures`] consecutive failures. There is no idle
//! reseed: a quiet market keeps its connection (Alpaca's server pings keep
//! the link alive, and a silent connection is dropped at `Timing::idle`).
//!
//! Deviations from Python: the give-up error is the generic
//! [`MarketError::Disconnected`] (the Rust error contract carries no dynamic
//! message), and a handshake frame that does not parse is skipped instead
//! of crashing the task.

use crate::{
    alpaca::{MISSING_KEYS, REJECTED_KEYS, lock},
    credentials::Secret,
};
use futures_util::{SinkExt, Stream, StreamExt};
use joseph_market_core::{Clock, MarketError};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};
use tokio::{net::TcpStream, sync::mpsc, task::JoinHandle, time::timeout};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Error as WsError, Message, protocol::WebSocketConfig},
};

/// Stream URL template of the configured feed, as Python's `STREAM_URL`.
pub(crate) const STREAM_URL: &str = "wss://stream.data.alpaca.markets/v2/{feed}";
/// Largest stream message accepted, as the shared `ws` bound.
const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Seconds each handshake frame may take, as Python's 10 s wait.
const AUTH_TIMEOUT: Duration = Duration::from_secs(10);
/// Status codes (`sc`) that stop trading, as Python's `_HALT_CODES`.
const HALT_CODES: [&str; 4] = ["H", "P", "Q", "2"];
/// Status codes (`sc`) that resume trading, as Python's `_RESUME_CODES`.
const RESUME_CODES: [&str; 2] = ["T", "3"];

/// Returns the subscription channel of the stream message type `kind`, as
/// Python's `_TYPE_CHANNEL`; trade corrections (`c`) and cancels (`x`) come
/// with a trades subscription.
fn type_channel(kind: &str) -> Option<&'static str> {
    match kind {
        "t" => Some("trades"),
        "q" => Some("quotes"),
        "b" => Some("bars"),
        "u" => Some("updatedBars"),
        "d" => Some("dailyBars"),
        "s" => Some("statuses"),
        "c" | "x" => Some("trades"),
        _ => None,
    }
}

/// Returns whether `kind` is a market-data message type (trade corrections
/// and cancels included), as Python's `_DATA_TYPES`; the others (`success`,
/// `subscription`, `error`) are control messages.
fn is_data_type(kind: &str) -> bool {
    type_channel(kind).is_some() || matches!(kind, "c" | "x")
}

/// Connection timing of the stream, Python's `max_failures` and backoff.
#[derive(Clone, Copy)]
pub(crate) struct Timing {
    /// Consecutive failed connections before the stream gives up.
    pub max_failures: u32,
    /// Uptime after which a connection counts as healthy without data.
    pub healthy_ms: u64,
    /// Longest silence tolerated on the connection.
    pub idle: Duration,
    /// Nominal backoff base in milliseconds, doubling per failure.
    pub backoff_base_ms: u64,
}

impl Default for Timing {
    /// Returns the production timing: 5 failures, 30 s of health, 90 s of
    /// tolerated silence and a 500 ms backoff base.
    fn default() -> Self {
        Self {
            max_failures: 5,
            healthy_ms: 30_000,
            idle: Duration::from_secs(90),
            backoff_base_ms: 500,
        }
    }
}

/// One event delivered to a subscriber, as stream.py's `(kind, payload)`.
#[derive(Debug)]
pub(crate) enum StreamEvent {
    /// A data message of the subscriber's symbol and channels.
    Msg(Value),
    /// A frame received from the venue (a delivery proof), with its time.
    Frame(u64),
    /// The connection reconnected: data may have been missed.
    Reset(u64),
    /// The stream gave up.
    Error(MarketError),
}

/// One command of a subscription to the connection task.
enum Command {
    /// A subscriber joined; the connection subscribes its symbol if up.
    Subscribe {
        /// Symbol of the joiner.
        symbol: String,
        /// Channels of the joiner.
        channels: BTreeSet<String>,
    },
    /// A subscriber left; unused channels are unsubscribed.
    Unsubscribe {
        /// Symbol of the leaver.
        symbol: String,
        /// Channels of the leaver.
        channels: BTreeSet<String>,
    },
}

/// One subscriber's routing keys and delivery queue.
struct Subscriber {
    /// Alpaca symbol.
    symbol: String,
    /// Channels (``trades``, `quotes`, `bars`, ...).
    channels: BTreeSet<String>,
    /// Delivered events.
    sender: mpsc::UnboundedSender<StreamEvent>,
}

/// Shared state of the connection task and its subscribers.
struct State {
    /// Live subscribers.
    subs: Vec<Subscriber>,
    /// Trading halt state per symbol from `statuses` messages (True while
    /// halted or paused; absent until a status arrived).
    halted: HashMap<String, bool>,
}

/// The connection task and its command sender of one stream generation.
#[derive(Default)]
struct Generation {
    /// The running connection task, if any.
    task: Option<JoinHandle<()>>,
    /// Command sender of the task, None once it ended.
    commands: Option<mpsc::UnboundedSender<Command>>,
}

/// The parts of a stream the connection task owns.
struct Runner {
    /// API key id.
    key_id: Secret,
    /// API secret.
    secret_key: Secret,
    /// WebSocket URL.
    url: String,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Connection timing.
    timing: Timing,
    /// Subscribers and halt state.
    state: Arc<Mutex<State>>,
    /// Commands of the subscribers.
    commands: mpsc::UnboundedReceiver<Command>,
}

/// One authenticated, multiplexed Alpaca stream connection.
pub(crate) struct AlpacaStream {
    /// API key id.
    key_id: Secret,
    /// API secret.
    secret_key: Secret,
    /// WebSocket URL of the configured feed.
    url: String,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Connection timing.
    timing: Timing,
    /// Subscribers and halt state.
    state: Arc<Mutex<State>>,
    /// The current connection task generation.
    generation: Mutex<Generation>,
}

/// The event stream of one subscription.
pub(crate) struct EventStream(mpsc::UnboundedReceiver<StreamEvent>);

impl Stream for EventStream {
    type Item = StreamEvent;

    /// Polls the next delivered event.
    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<StreamEvent>> {
        self.0.poll_recv(cx)
    }
}

/// One subscriber of the multiplexed connection; dropping it unsubscribes.
pub(crate) struct Subscription {
    /// Subscribers and halt state, for the drop removal.
    state: Arc<Mutex<State>>,
    /// Command sender of the running task, None when it ended.
    commands: Option<mpsc::UnboundedSender<Command>>,
    /// Subscribed symbol.
    symbol: String,
    /// Subscribed channels.
    channels: BTreeSet<String>,
    /// Delivered events.
    events: EventStream,
}

impl Subscription {
    /// Returns the event stream.
    pub(crate) fn events(&mut self) -> &mut EventStream {
        &mut self.events
    }
}

impl Drop for Subscription {
    /// Removes the subscriber and asks the connection task to unsubscribe
    /// the channels nobody else needs; a dead task or sender only means the
    /// next subscriber reconnects and subscribes everything wanted.
    fn drop(&mut self) {
        {
            let mut state = lock(&self.state);
            if let Some(index) = state
                .subs
                .iter()
                .position(|sub| sub.symbol == self.symbol && sub.channels == self.channels)
            {
                state.subs.remove(index);
            }
        }
        if let Some(commands) = self.commands.as_ref() {
            let _ = commands.send(Command::Unsubscribe {
                symbol: self.symbol.clone(),
                channels: self.channels.clone(),
            });
        }
    }
}

impl AlpacaStream {
    /// Builds a stream for the credentials of `key_id`/`secret_key` on the
    /// `url` feed, timing connections with `timing` and stamping events with
    /// `clock`. It connects on the first subscription.
    pub(crate) fn new(
        key_id: Secret,
        secret_key: Secret,
        url: String,
        clock: Arc<dyn Clock>,
        timing: Timing,
    ) -> Self {
        Self {
            key_id,
            secret_key,
            url,
            clock,
            timing,
            state: Arc::new(Mutex::new(State {
                subs: Vec::new(),
                halted: HashMap::new(),
            })),
            generation: Mutex::default(),
        }
    }

    /// Returns the trading halt state of `symbol`, None until a status
    /// arrived.
    #[allow(dead_code)] // The US listings port marks halted instruments; nothing reads it yet.
    pub(crate) fn halted(&self, symbol: &str) -> Option<bool> {
        lock(&self.state).halted.get(symbol).copied()
    }

    /// Adds a subscriber, connecting or extending the subscription.
    ///
    /// # Args
    ///
    /// - `symbol`: Alpaca symbol.
    /// - `channels`: Channels (``trades``, `quotes`, `bars`, ...).
    ///
    /// # Returns
    ///
    /// The subscription handle.
    pub(crate) fn subscribe(&self, symbol: &str, channels: &[&str]) -> Subscription {
        let (sender, events) = mpsc::unbounded_channel();
        let channels: BTreeSet<String> = channels
            .iter()
            .map(|channel| (*channel).to_owned())
            .collect();
        let (spawn, mut commands) = {
            let mut generation = lock(&self.generation);
            // A task that gave up ends its generation; the next subscriber
            // starts a new one.
            if generation
                .task
                .as_ref()
                .is_some_and(JoinHandle::is_finished)
            {
                generation.task = None;
                generation.commands = None;
            }
            lock(&self.state).subs.push(Subscriber {
                symbol: symbol.to_owned(),
                channels: channels.clone(),
                sender,
            });
            (generation.task.is_none(), generation.commands.clone())
        };
        if spawn {
            let (commands_tx, commands_rx) = mpsc::unbounded_channel();
            let runner = Runner {
                key_id: self.key_id.clone(),
                secret_key: self.secret_key.clone(),
                url: self.url.clone(),
                clock: self.clock.clone(),
                timing: self.timing,
                state: self.state.clone(),
                commands: commands_rx,
            };
            let task = tokio::spawn(run(runner));
            let mut generation = lock(&self.generation);
            generation.task = Some(task);
            generation.commands = Some(commands_tx.clone());
            commands = Some(commands_tx);
        } else if let Some(commands) = commands.as_ref() {
            // A running connection subscribes the new symbol right away; a
            // handshake in progress subscribes everything wanted (including
            // this subscriber) when it completes.
            let _ = commands.send(Command::Subscribe {
                symbol: symbol.to_owned(),
                channels: channels.clone(),
            });
        }
        Subscription {
            state: self.state.clone(),
            commands,
            symbol: symbol.to_owned(),
            channels,
            events: EventStream(events),
        }
    }
}

/// Runs the connection loop until no one listens, as stream.py's `_run`.
async fn run(mut runner: Runner) {
    let mut failures = 0u32;
    let mut connected_before = false;
    while !lock(&runner.state).subs.is_empty() {
        let mut connected_at: Option<u64> = None;
        let mut delivered = false;
        match connect_once(
            &mut runner,
            &mut connected_at,
            &mut delivered,
            &mut connected_before,
        )
        .await
        {
            Outcome::Closed => return,
            Outcome::Terminal(err) => {
                broadcast(&runner, &StreamEvent::Error(err));
                return;
            }
            Outcome::Failed => {}
        }
        // A connection that delivered market data or stayed up long enough
        // was healthy: the failure count starts again at 0.
        let now = runner.clock.now_ms();
        let healthy = delivered
            || connected_at.is_some_and(|at| now.saturating_sub(at) >= runner.timing.healthy_ms);
        failures = if healthy { 0 } else { failures + 1 };
        if failures >= runner.timing.max_failures {
            broadcast(&runner, &StreamEvent::Error(MarketError::Disconnected));
            return;
        }
        backoff(&runner, failures).await;
    }
}

/// Outcome of one connection attempt.
enum Outcome {
    /// The connection ended cleanly: no subscribers or a close command.
    Closed,
    /// The venue gave a terminal error: a retry cannot help.
    Terminal(MarketError),
    /// The connection failed; the attempt counts as a failure.
    Failed,
}

/// Connects, authenticates and dispatches until the connection ends, as
/// stream.py's `_handshake` plus its receive loop.
///
/// # Args
///
/// - `runner`: the shared stream parts.
/// - `connected_at`: set to the subscribe time once authenticated.
/// - `delivered`: set once a market-data message arrived.
/// - `connected_before`: set once a connection authenticated; an existing
///   value makes the reconnect broadcast a reset.
///
/// # Returns
///
/// How the connection ended.
async fn connect_once(
    runner: &mut Runner,
    connected_at: &mut Option<u64>,
    delivered: &mut bool,
    connected_before: &mut bool,
) -> Outcome {
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE_BYTES))
        .max_frame_size(Some(MAX_MESSAGE_BYTES));
    let socket = match timeout(
        crate::http::REQUEST_TIMEOUT,
        connect_async_with_config(runner.url.as_str(), Some(config), false),
    )
    .await
    {
        Err(_) => return Outcome::Failed,
        Ok(Err(err)) => {
            if let WsError::Http(ref response) = err
                && matches!(response.status().as_u16(), 418 | 429)
            {
                return Outcome::Failed;
            }
            return Outcome::Failed;
        }
        Ok(Ok((socket, _))) => socket,
    };
    let mut socket = socket;
    let key_id = match runner.key_id.read(MISSING_KEYS).await {
        Ok(key_id) => key_id,
        // A missing or unreadable key cannot heal by retrying.
        Err(err) => return Outcome::Terminal(err),
    };
    let secret = match runner.secret_key.read(MISSING_KEYS).await {
        Ok(secret) => secret,
        Err(err) => return Outcome::Terminal(err),
    };
    let auth = json!({
        "action": "auth",
        "key": key_id,
        "secret": secret,
    });
    if send_text(&mut socket, &auth.to_string()).await.is_err() {
        return Outcome::Failed;
    }
    // Wait for the `authenticated` confirmation: 402 auth failed, 406
    // connection limit exceeded and 409 insufficient subscription are
    // terminal; other error codes retry.
    let mut authenticated = false;
    let mut attempts = 0;
    while attempts < 3 {
        let text = match timeout(AUTH_TIMEOUT, socket.next()).await {
            Err(_) => return Outcome::Failed,
            Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => {
                return Outcome::Failed;
            }
            Ok(Some(Ok(Message::Ping(_) | Message::Pong(_)))) => continue,
            Ok(Some(Ok(Message::Text(text)))) => {
                attempts += 1;
                text.as_str().to_owned()
            }
            Ok(Some(Ok(_))) => continue,
        };
        let Ok(value) = serde_json::from_str::<Value>(&text) else {
            continue;
        };
        let Some(list) = value.as_array() else {
            continue;
        };
        for message in list {
            if message.get("T").and_then(Value::as_str) == Some("error") {
                let code = message.get("code").and_then(Value::as_u64).unwrap_or(0);
                // 402 auth failed, 406 connection limit exceeded and 409
                // insufficient subscription cannot heal by retrying.
                return match code {
                    402 => Outcome::Terminal(MarketError::NotConfigured(REJECTED_KEYS)),
                    406 | 409 => Outcome::Terminal(MarketError::InvalidRequest(
                        "alpaca stream subscription does not permit the feed",
                    )),
                    _ => Outcome::Failed,
                };
            }
            if message.get("msg").and_then(Value::as_str) == Some("authenticated") {
                authenticated = true;
                break;
            }
        }
        if authenticated {
            break;
        }
    }
    if !authenticated {
        return Outcome::Failed;
    }
    let sent = wanted(runner);
    if send_text(&mut socket, &subscription_message("subscribe", &sent))
        .await
        .is_err()
    {
        return Outcome::Failed;
    }
    *connected_at = Some(runner.clock.now_ms());
    // Subscribers added during the handshake.
    let current = wanted(runner);
    let added: BTreeMap<String, Vec<String>> = current
        .into_iter()
        .filter_map(|(channel, symbols)| {
            let missing: Vec<String> = symbols
                .into_iter()
                .filter(|symbol| !sent.get(&channel).is_some_and(|sent| sent.contains(symbol)))
                .collect();
            (!missing.is_empty()).then_some((channel, missing))
        })
        .collect();
    if !added.is_empty()
        && send_text(&mut socket, &subscription_message("subscribe", &added))
            .await
            .is_err()
    {
        // A failed send means the connection is dropping; the reconnect
        // subscribes everything wanted again.
        return Outcome::Failed;
    }
    if *connected_before {
        broadcast(runner, &StreamEvent::Reset(runner.clock.now_ms()));
    }
    *connected_before = true;
    // No idle reseed: protocol pings and the venue's pings prove the link.
    // The select yields what arrived; the handling runs after it, so the
    // socket is free for the sends below.
    loop {
        enum Received {
            /// A frame from the venue.
            Frame(Message),
            /// The connection went silent for the idle period.
            Idle,
            /// The venue ended the connection.
            Closed,
            /// A subscriber command.
            Command(Command),
            /// Every subscription sender is gone.
            Drained,
        }
        let received = tokio::select! {
            frame = timeout(runner.timing.idle, socket.next()) => match frame {
                Err(_) => Received::Idle,
                Ok(None) | Ok(Some(Err(_))) => Received::Closed,
                Ok(Some(Ok(message))) => Received::Frame(message),
            },
            command = runner.commands.recv() => match command {
                Some(command) => Received::Command(command),
                None => Received::Drained,
            },
        };
        match received {
            Received::Idle | Received::Closed => return Outcome::Failed,
            Received::Drained => return Outcome::Closed,
            Received::Frame(Message::Text(text)) => {
                // An unparseable frame proves nothing (Python skips it); a
                // non-list frame proves the link only.
                let Ok(value) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let mut data = false;
                for message in value.as_array().into_iter().flatten() {
                    let kind = message.get("T").and_then(Value::as_str).unwrap_or("");
                    if kind == "error" {
                        continue;
                    }
                    if is_data_type(kind) {
                        data = true;
                    }
                    dispatch(runner, message);
                }
                if data {
                    *delivered = true;
                }
                broadcast(runner, &StreamEvent::Frame(runner.clock.now_ms()));
            }
            Received::Frame(Message::Ping(_)) => {
                // Tungstenite already queued the pong; flush it even if data
                // are idle.
                match timeout(crate::http::REQUEST_TIMEOUT, socket.flush()).await {
                    Err(_) | Ok(Err(_)) => return Outcome::Failed,
                    Ok(Ok(())) => {}
                }
            }
            Received::Frame(Message::Close(_)) => return Outcome::Failed,
            Received::Frame(Message::Pong(_)) | Received::Frame(_) => {}
            Received::Command(Command::Subscribe { symbol, channels }) => {
                let subscribe: BTreeMap<String, Vec<String>> = channels
                    .into_iter()
                    .map(|channel| (channel, vec![symbol.clone()]))
                    .collect();
                if send_text(&mut socket, &subscription_message("subscribe", &subscribe))
                    .await
                    .is_err()
                {
                    return Outcome::Failed;
                }
            }
            Received::Command(Command::Unsubscribe { symbol, channels }) => {
                let empty = {
                    let mut state = lock(&runner.state);
                    if let Some(index) = state
                        .subs
                        .iter()
                        .position(|sub| sub.symbol == symbol && sub.channels == channels)
                    {
                        state.subs.remove(index);
                    }
                    state.subs.is_empty()
                };
                if empty {
                    return Outcome::Closed;
                }
                let wanted = wanted(runner);
                // A failed send means the connection is dropping; the
                // reconnect subscribes everything wanted again.
                let unused: BTreeMap<String, Vec<String>> = channels
                    .iter()
                    .filter(|channel| {
                        !wanted
                            .get(*channel)
                            .is_some_and(|symbols| symbols.contains(&symbol))
                    })
                    .map(|channel| (channel.clone(), vec![symbol.clone()]))
                    .collect();
                if !unused.is_empty() {
                    let _ =
                        send_text(&mut socket, &subscription_message("unsubscribe", &unused)).await;
                }
            }
        }
    }
}

/// Routes one data message to the subscribers of its symbol and channel, as
/// stream.py's `_dispatch`; `statuses` messages also update the halt state.
///
/// # Args
///
/// - `runner`: the shared stream parts.
/// - `message`: message with `T` and `S`.
fn dispatch(runner: &Runner, message: &Value) {
    let kind = message.get("T").and_then(Value::as_str).unwrap_or("");
    let symbol = message.get("S").and_then(Value::as_str).unwrap_or("");
    if kind == "s" {
        let code = message.get("sc").and_then(Value::as_str).unwrap_or("");
        let mut state = lock(&runner.state);
        if HALT_CODES.contains(&code) {
            state.halted.insert(symbol.to_owned(), true);
        } else if RESUME_CODES.contains(&code) {
            state.halted.insert(symbol.to_owned(), false);
        }
    }
    let Some(channel) = type_channel(kind) else {
        return;
    };
    let state = lock(&runner.state);
    for sub in &state.subs {
        if sub.symbol == symbol && sub.channels.contains(channel) {
            let _ = sub.sender.send(StreamEvent::Msg(message.clone()));
        }
    }
}

/// Delivers an event to every subscriber, as stream.py's `_broadcast`.
///
/// # Args
///
/// - `runner`: the shared stream parts.
/// - `event`: event to deliver.
fn broadcast(runner: &Runner, event: &StreamEvent) {
    let state = lock(&runner.state);
    for sub in &state.subs {
        let event = match event {
            StreamEvent::Msg(message) => StreamEvent::Msg(message.clone()),
            StreamEvent::Frame(now) => StreamEvent::Frame(*now),
            StreamEvent::Reset(now) => StreamEvent::Reset(*now),
            StreamEvent::Error(err) => StreamEvent::Error(err.clone()),
        };
        let _ = sub.sender.send(event);
    }
}

/// Returns the symbols wanted per channel, as stream.py's `_wanted`.
///
/// # Args
///
/// - `runner`: the shared stream parts.
///
/// # Returns
///
/// Channel to symbols, each list sorted.
fn wanted(runner: &Runner) -> BTreeMap<String, Vec<String>> {
    let state = lock(&runner.state);
    let mut wanted: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for sub in &state.subs {
        for channel in &sub.channels {
            wanted
                .entry(channel.clone())
                .or_default()
                .insert(sub.symbol.clone());
        }
    }
    wanted
        .into_iter()
        .map(|(channel, symbols)| (channel, symbols.into_iter().collect()))
        .collect()
}

/// Builds a subscribe or unsubscribe message of `channels`, as stream.py's
/// `_send_subscription`.
///
/// # Args
///
/// - `action`: ``subscribe`` or `unsubscribe`.
/// - `channels`: channel to symbols.
///
/// # Returns
///
/// The JSON message text.
fn subscription_message(action: &str, channels: &BTreeMap<String, Vec<String>>) -> String {
    let mut message = serde_json::Map::new();
    message.insert("action".into(), Value::String(action.to_owned()));
    for (channel, symbols) in channels {
        message.insert(
            channel.clone(),
            Value::Array(
                symbols
                    .iter()
                    .map(|symbol| Value::String(symbol.clone()))
                    .collect(),
            ),
        );
    }
    Value::Object(message).to_string()
}

/// Sends one text frame, failing on a closed socket.
///
/// # Args
///
/// - `socket`: the connection.
/// - `text`: frame payload.
///
/// # Returns
///
/// Whether the frame was queued.
async fn send_text(
    socket: &mut WebSocketStream<MaybeTlsStream<TcpStream>>,
    text: &str,
) -> Result<(), MarketError> {
    timeout(
        crate::http::REQUEST_TIMEOUT,
        socket.send(Message::text(text)),
    )
    .await
    .map_err(|_| MarketError::Disconnected)?
    .map_err(|_| MarketError::Disconnected)
}

/// Sleeps the reconnect backoff of `failures` attempts: `0.5 s * 2**failures`
/// capped at 30 s, full-jittered from the clock like Python's
/// `random.random()`.
///
/// # Args
///
/// - `runner`: the shared stream parts.
/// - `failures`: consecutive failed connections.
async fn backoff(runner: &Runner, failures: u32) {
    let nominal = runner
        .timing
        .backoff_base_ms
        .saturating_mul(1u64 << failures.min(6))
        .min(30_000);
    let jitter = runner.clock.now_ms() % 1_000;
    tokio::time::sleep(Duration::from_millis(nominal * jitter / 1_000)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::atomic::{AtomicU64, Ordering};
    use tokio::{net::TcpListener, sync::Notify};
    use tokio_tungstenite::accept_async;

    /// Manually advanced UTC clock.
    struct ManualClock(AtomicU64);

    impl Clock for ManualClock {
        /// Returns the manually set time.
        fn now_ms(&self) -> u64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// One frame of a script.
    enum ScriptFrame {
        /// A JSON frame.
        Json(Value),
        /// A raw text frame.
        Raw(&'static str),
    }

    /// One scripted connection of the mock venue.
    struct Script {
        /// Frames sent after the subscribe message.
        frames: Vec<ScriptFrame>,
        /// True: the venue drops the connection after the frames.
        drop_after: bool,
        /// True: the venue refuses the WebSocket handshake.
        refuse: bool,
        /// Some code: the venue sends this error instead of authenticating.
        auth_error: Option<u64>,
        /// Some notify: the venue waits for it before dropping.
        wait_for: Option<Arc<Notify>>,
    }

    impl Script {
        /// Returns a script of `frames`, kept open.
        fn open(frames: Vec<ScriptFrame>) -> Self {
            Self {
                frames,
                drop_after: false,
                refuse: false,
                auth_error: None,
                wait_for: None,
            }
        }

        /// Returns a script that drops the connection after `frames`.
        fn dropped(frames: Vec<ScriptFrame>) -> Self {
            Self {
                drop_after: true,
                ..Self::open(frames)
            }
        }

        /// Returns a script that refuses the handshake.
        fn refused() -> Self {
            Self {
                refuse: true,
                ..Self::open(Vec::new())
            }
        }
    }

    /// Starts the mock stream server, one script per connection. Returns the
    /// ws:// URL and the decoded messages the client sent.
    async fn start_server(scripts: Vec<Script>) -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}", listener.local_addr().unwrap());
        let sent = Arc::new(Mutex::new(Vec::<Value>::new()));
        let scripts = Arc::new(Mutex::new(scripts));
        let (acceptor_sent, acceptor_scripts) = (sent.clone(), scripts.clone());
        tokio::spawn(async move {
            while let Ok((tcp, _)) = listener.accept().await {
                let sent = acceptor_sent.clone();
                let scripts = acceptor_scripts.clone();
                tokio::spawn(async move {
                    let script = lock(&scripts).remove(0);
                    if script.refuse {
                        drop(tcp);
                        return;
                    }
                    let Ok(socket) = accept_async(tcp).await else {
                        return;
                    };
                    serve(socket, script, sent).await;
                });
            }
        });
        (url, sent)
    }

    /// Plays one scripted connection: authenticates, reads the subscribe and
    /// sends the frames, recording every client message.
    async fn serve(
        socket: WebSocketStream<TcpStream>,
        script: Script,
        sent: Arc<Mutex<Vec<Value>>>,
    ) {
        let mut socket = socket;
        // Wait for the auth message, then authenticate or refuse.
        let mut authenticated = false;
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            let Ok(value) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if value.get("action").and_then(Value::as_str) == Some("auth") {
                lock(&sent).push(value);
                let reply = match script.auth_error {
                    Some(code) => json!([{"T": "error", "code": code, "msg": "refused"}]),
                    None => json!([{"T": "success", "msg": "authenticated"}]),
                };
                if socket.send(Message::text(reply.to_string())).await.is_err() {
                    return;
                }
                authenticated = script.auth_error.is_none();
                break;
            }
        }
        if !authenticated {
            return;
        }
        // Read the subscribe message.
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                let subscribed = value.get("action").and_then(Value::as_str) == Some("subscribe");
                lock(&sent).push(value);
                if subscribed {
                    break;
                }
            }
        }
        for frame in &script.frames {
            tokio::time::sleep(Duration::from_millis(5)).await;
            let text = match frame {
                ScriptFrame::Json(value) => value.to_string(),
                ScriptFrame::Raw(raw) => (*raw).to_owned(),
            };
            if socket.send(Message::text(text)).await.is_err() {
                return;
            }
        }
        if let Some(wait_for) = &script.wait_for {
            let _ = tokio::time::timeout(Duration::from_secs(5), wait_for.notified()).await;
        }
        if script.drop_after {
            return;
        }
        // Idle: record further messages until the client leaves.
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            if let Ok(value) = serde_json::from_str::<Value>(&text) {
                lock(&sent).push(value);
            }
        }
    }

    /// Waits for the next non-frame event of `events`, within 5 s.
    async fn next_event(events: &mut EventStream) -> StreamEvent {
        loop {
            let event = tokio::time::timeout(Duration::from_secs(5), events.next())
                .await
                .expect("no event within 5 s")
                .expect("the stream ended");
            if !matches!(event, StreamEvent::Frame(_)) {
                return event;
            }
        }
    }

    /// Returns the stream under test with a fast backoff.
    fn stream(url: String, clock: Arc<ManualClock>, max_failures: u32) -> AlpacaStream {
        AlpacaStream::new(
            Secret::Value("kid".into()),
            Secret::Value("sek".into()),
            url,
            clock,
            Timing {
                max_failures,
                backoff_base_ms: 1,
                ..Timing::default()
            },
        )
    }

    /// Returns the `sc` of a statuses message.
    fn status_sc(event: &StreamEvent) -> String {
        match event {
            StreamEvent::Msg(message) => message
                .get("sc")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            _ => panic!("expected a message"),
        }
    }

    /// Subscriptions share one connection, survive a drop and track halts.
    #[tokio::test]
    async fn multiplexes_reconnects_and_tracks_status() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let (url, sent) = start_server(vec![
            Script::dropped(vec![
                ScriptFrame::Raw("not json"),
                ScriptFrame::Json(json!([{"T": "error", "code": 405, "msg": "limit"}])),
                ScriptFrame::Json(json!([{"T": "s", "S": "AAPL", "sc": "H"}])),
            ]),
            Script::open(vec![
                ScriptFrame::Json(json!([{"T": "s", "S": "AAPL", "sc": "T"}])),
                ScriptFrame::Json(json!([{"T": "x", "S": "AAPL"}])),
            ]),
        ])
        .await;
        let stream = stream(url, clock, 3);
        let mut first = stream.subscribe("AAPL", &["statuses", "trades"]);
        assert_eq!(status_sc(&next_event(first.events()).await), "H");
        assert!(matches!(
            next_event(first.events()).await,
            StreamEvent::Reset(_)
        ));
        assert_eq!(status_sc(&next_event(first.events()).await), "T");
        match next_event(first.events()).await {
            StreamEvent::Msg(message) => {
                assert_eq!(message, json!({"T": "x", "S": "AAPL"}));
            }
            _ => panic!("expected the cancel message"),
        }
        assert_eq!(stream.halted("AAPL"), Some(false));
        // A second subscriber joins the running connection.
        let second = stream.subscribe("MSFT", &["bars"]);
        drop(second);
        // The running connection unsubscribes the channels nobody needs;
        // wait for it before the last subscriber leaves, or the task ends
        // the connection without the wire message (as Python does).
        for _ in 0..200 {
            if lock(&sent).contains(&json!({"action": "unsubscribe", "bars": ["MSFT"]})) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        drop(first);
        // The task ends once no one listens.
        for _ in 0..200 {
            if lock(&stream.generation)
                .task
                .as_ref()
                .is_some_and(JoinHandle::is_finished)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(
            lock(&stream.generation)
                .task
                .as_ref()
                .is_some_and(JoinHandle::is_finished)
        );
        let sent = lock(&sent);
        assert!(sent.contains(&json!({
            "action": "subscribe",
            "statuses": ["AAPL"],
            "trades": ["AAPL"],
        })));
        assert!(sent.contains(&json!({"action": "subscribe", "bars": ["MSFT"]})));
        assert!(sent.contains(&json!({"action": "unsubscribe", "bars": ["MSFT"]})));
    }

    /// Refused connections end in an error event.
    #[tokio::test]
    async fn gives_up_after_repeated_failures() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let (url, _sent) = start_server(vec![Script::refused(), Script::refused()]).await;
        let stream = stream(url, clock, 2);
        let mut sub = stream.subscribe("AAPL", &["trades"]);
        assert!(matches!(
            next_event(sub.events()).await,
            StreamEvent::Error(MarketError::Disconnected)
        ));
    }

    /// Failed auth and insufficient subscription are terminal, not retried.
    #[tokio::test]
    async fn terminal_auth_errors_are_not_retried() {
        for (code, expected) in [
            (402u64, MarketError::NotConfigured(REJECTED_KEYS)),
            (
                409,
                MarketError::InvalidRequest("alpaca stream subscription does not permit the feed"),
            ),
        ] {
            let clock = Arc::new(ManualClock(AtomicU64::new(0)));
            let (url, _sent) = start_server(vec![Script {
                auth_error: Some(code),
                ..Script::open(Vec::new())
            }])
            .await;
            let stream = stream(url, clock, 3);
            let mut sub = stream.subscribe("AAPL", &["trades"]);
            match next_event(sub.events()).await {
                StreamEvent::Error(err) => assert_eq!(err.to_string(), expected.to_string()),
                _ => panic!("expected an error event"),
            }
            drop(sub);
        }
    }

    /// A long-lived quiet connection drop never counts as a failure.
    #[tokio::test]
    async fn long_lived_quiet_connection_drop_never_counts() {
        let clock = Arc::new(ManualClock(AtomicU64::new(0)));
        let wake = Arc::new(Notify::new());
        let (url, _sent) = start_server(vec![
            // A control frame proves the link without delivering data.
            Script {
                frames: vec![ScriptFrame::Json(
                    json!([{"T": "subscription", "trades": ["AAPL"]}]),
                )],
                drop_after: true,
                wait_for: Some(wake.clone()),
                ..Script::open(Vec::new())
            },
            Script::open(vec![ScriptFrame::Json(
                json!([{"T": "s", "S": "AAPL", "sc": "T"}]),
            )]),
        ])
        .await;
        // One failure would end the stream: the drop must not count.
        let stream = stream(url, clock.clone(), 1);
        let mut sub = stream.subscribe("AAPL", &["statuses"]);
        // Wait for the first connection's frame, then age it past health.
        let _ = tokio::time::timeout(Duration::from_secs(5), sub.events().next())
            .await
            .expect("no frame")
            .expect("the stream ended");
        clock.0.store(31_000, Ordering::SeqCst);
        wake.notify_waiters();
        // The reconnect reseeds the subscribers and delivers the second
        // connection's message.
        assert!(matches!(
            next_event(sub.events()).await,
            StreamEvent::Reset(_)
        ));
        assert!(matches!(
            next_event(sub.events()).await,
            StreamEvent::Msg(_)
        ));
    }
}
