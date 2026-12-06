// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The reconnecting private stream loop (port of the stream cases of
//! `tests/unit/venues/test_venue_infra.py`) on scripted connections, and
//! the default `tokio-tungstenite` connector against a local WebSocket
//! server.

use std::sync::{Arc, Mutex, PoisonError};

use axum::extract::WebSocketUpgrade;
use axum::extract::ws::Message;
use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use joseph_execution_core::ports::{PortResult, VenueFill, VenuePosition};
use joseph_execution_venues::errors;
use joseph_execution_venues::testing::{Script, ScriptedConnector};
use joseph_execution_venues::timer::{ManualTimer, Timer};
use joseph_execution_venues::ws::{
    Connector, Frame, RetryPolicy, StreamDeps, StreamDriver, StreamSettings, StreamStats,
    StreamUpdate, TungsteniteConnector, WsConnection, run_private_stream,
};
use rust_decimal::Decimal;
use serde_json::Value;

/// A test stream driver (Python's `_spec`).
struct TestDriver {
    /// Timing.
    settings: StreamSettings,
    /// Text of every frame parsed.
    parsed: Mutex<Vec<String>>,
    /// Number of `on_open` calls.
    opens: Mutex<u32>,
    /// Number of keepalives.
    keepalives: Mutex<u32>,
    /// Updates each resync replays.
    snapshot: Vec<StreamUpdate>,
}

impl TestDriver {
    /// Returns a driver with `settings` replaying `snapshot`.
    fn new(settings: StreamSettings, snapshot: Vec<StreamUpdate>) -> Arc<Self> {
        Arc::new(Self {
            settings,
            parsed: Mutex::new(Vec::new()),
            opens: Mutex::new(0),
            keepalives: Mutex::new(0),
            snapshot,
        })
    }
}

/// Returns a fill whose venue fill id is `id`.
fn fill(id: &str) -> StreamUpdate {
    StreamUpdate::fill(VenueFill {
        exchange_fill_id: id.to_owned(),
        client_order_id: "c".to_owned(),
        price: Decimal::ONE,
        quantity_base: Decimal::ONE,
        fee: Decimal::ZERO,
        fee_asset: "USDT".to_owned(),
        liquidity: "taker".to_owned(),
        ts_ms: 1,
    })
}

impl StreamDriver for TestDriver {
    /// Returns the timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the test URL.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        Box::pin(std::future::ready(Ok("wss://venue.test/ws".to_owned())))
    }

    /// Counts the open and subscribes.
    fn on_open<'a>(
        &'a self,
        connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(async move {
            *self.opens.lock().unwrap_or_else(PoisonError::into_inner) += 1;
            connection.send(r#"{"op":"subscribe"}"#.to_owned()).await
        })
    }

    /// Parses a JSON frame: `reconnect`, `bad` (unparsable), `deny`
    /// (permission refusal) or a fill with the frame's `id`.
    fn parse(&self, frame: Frame) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        let outcome = (|| {
            let text = frame.into_text()?;
            let message: Value =
                serde_json::from_str(&text).map_err(|_| errors::bad_payload("test", "frame"))?;
            self.parsed
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(text);
            if message.get("reconnect").is_some() {
                return Ok(vec![StreamUpdate::reconnect()]);
            }
            if message.get("bad").is_some() {
                return Err(errors::bad_payload("test", "bad frame"));
            }
            if message.get("deny").is_some() {
                return Err(errors::venue_permission("permission missing", "t", None));
            }
            Ok(vec![fill(&message["id"].to_string())])
        })();
        Box::pin(std::future::ready(outcome))
    }

    /// Returns the snapshot.
    fn resync(&self) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        Box::pin(std::future::ready(Ok(self.snapshot.clone())))
    }

    /// Counts keepalives.
    fn keepalive(&self) -> BoxFuture<'_, PortResult<()>> {
        *self
            .keepalives
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += 1;
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Returns stream collaborators over `connector` and `timer` with jitter
/// 1.0 and `max_failures`.
fn deps(
    connector: Arc<dyn Connector>,
    timer: &Arc<ManualTimer>,
    max_failures: u32,
) -> (StreamDeps, Arc<Mutex<StreamStats>>) {
    let stats = Arc::new(Mutex::new(StreamStats::default()));
    (
        StreamDeps {
            connector,
            timer: Arc::clone(timer) as Arc<dyn Timer>,
            jitter: Arc::new(|| 1.0),
            stats: Arc::clone(&stats),
            policy: RetryPolicy {
                max_failures,
                ..RetryPolicy::default()
            },
        },
        stats,
    )
}

/// Takes up to `count` items of `driver`'s stream; returns them and the
/// ending error, if any.
async fn collect(
    driver: Arc<TestDriver>,
    deps: StreamDeps,
    count: usize,
) -> (
    Vec<(StreamUpdate, bool)>,
    Option<joseph_execution_core::error::ExecutionError>,
) {
    let mut stream = run_private_stream(driver, deps);
    let mut items = Vec::new();
    while items.len() < count {
        match stream.next().await {
            Some(Ok(item)) => items.push(item),
            Some(Err(err)) => return (items, Some(err)),
            None => break,
        }
    }
    (items, None)
}

/// Dropped streams back off, resubscribe and replay the snapshot.
#[tokio::test]
async fn reconnects_resubscribes_and_resyncs() {
    let timer = Arc::new(ManualTimer::default());
    let connector = Arc::new(ScriptedConnector::new(
        vec![
            Script {
                error: Some(errors::unavailable("drop")),
                ..Script::text(&[r#"{"id": 1}"#, r#"{"bad": 1}"#])
            },
            Script {
                refuse: Some(errors::unavailable("refused")),
                ..Script::default()
            },
            Script::text(&[r#"{"id": 2}"#, r#"{"reconnect": 1}"#]),
            Script::text(&[r#"{"id": 3}"#]),
        ],
        Arc::clone(&timer),
    ));
    let snapshot = vec![StreamUpdate::position(VenuePosition {
        instrument_id: "i".to_owned(),
        signed_qty: Decimal::ONE,
        entry_price: None,
        unmanaged_note: None,
    })];
    let driver = TestDriver::new(StreamSettings::new("test stream"), snapshot);
    let (deps, stats) = deps(connector.clone(), &timer, 8);
    let (items, error) = collect(Arc::clone(&driver), deps, 6).await;
    assert!(error.is_none());
    let kinds: Vec<(&str, String)> = items
        .iter()
        .map(|(u, replay)| {
            (
                if *replay { "resync" } else { "live" },
                u.fill
                    .as_ref()
                    .map_or_else(|| "pos".to_owned(), |f| f.exchange_fill_id.clone()),
            )
        })
        .collect();
    let expected: Vec<(&str, String)> = [
        ("resync", "pos"),
        ("live", "1"),
        ("resync", "pos"),
        ("live", "2"),
        ("resync", "pos"),
        ("live", "3"),
    ]
    .iter()
    .map(|(a, b)| (*a, (*b).to_owned()))
    .collect();
    assert_eq!(kinds, expected);
    assert_eq!(*driver.opens.lock().unwrap(), 3);
    assert!(
        connector
            .sent()
            .iter()
            .all(|s| s == &[r#"{"op":"subscribe"}"#])
    );
    let stats = stats.lock().unwrap().clone();
    assert_eq!((stats.parse_errors, stats.failures), (1, 2));
    assert_eq!(timer.sleeps()[..2], [0.5, 1.0]);
}

/// Pings and keepalives run on schedule; silence and failures end the
/// stream.
#[tokio::test]
async fn pings_keeps_alive_and_gives_up() {
    let timer = Arc::new(ManualTimer::default());
    let connector = Arc::new(ScriptedConnector::new(
        vec![Script::default(), Script::default(), Script::default()],
        Arc::clone(&timer),
    ));
    let mut settings = StreamSettings::new("test stream");
    settings.ping_message = Some("ping".to_owned());
    settings.ping_interval_s = 20.0;
    settings.idle_timeout_s = 100.0;
    settings.keepalive = true;
    settings.keepalive_interval_s = 50.0;
    let driver = TestDriver::new(settings, Vec::new());
    let (deps, stats) = deps(connector.clone(), &timer, 3);
    let (items, error) = collect(Arc::clone(&driver), deps, 1).await;
    assert!(items.is_empty());
    let error = error.expect("the stream gives up");
    assert!(error.is_unavailable());
    assert_eq!(error.message, "test stream failed 3 times in a row");
    let stats = stats.lock().unwrap().clone();
    assert!(stats.pings >= 3 && *driver.keepalives.lock().unwrap() > 0);
    assert!(connector.sent()[0].contains(&"ping".to_owned()));
    assert_eq!((stats.failures, stats.connects), (3, 3));
}

/// Login refusals end the stream; sessions are recycled at their maximum
/// age.
#[tokio::test]
async fn permission_errors_end_and_sessions_age_out() {
    let timer = Arc::new(ManualTimer::default());
    let connector = Arc::new(ScriptedConnector::new(
        vec![Script::text(&[r#"{"deny": 1}"#])],
        Arc::clone(&timer),
    ));
    let driver = TestDriver::new(StreamSettings::new("test stream"), Vec::new());
    let (deps_1, _) = deps(connector, &timer, 8);
    let (_, error) = collect(driver, deps_1, 1).await;
    let error = error.expect("refusals end the stream");
    assert!(errors::is_permission(&error));
    let aged = Arc::new(ScriptedConnector::new(
        vec![Script::default(), Script::text(&[r#"{"id": 9}"#])],
        Arc::clone(&timer),
    ));
    let mut settings = StreamSettings::new("test stream");
    settings.max_session_s = Some(10.0);
    settings.idle_timeout_s = 1_000.0;
    let (deps_2, _) = deps(aged.clone(), &timer, 8);
    let (items, error) = collect(TestDriver::new(settings, Vec::new()), deps_2, 1).await;
    assert!(error.is_none());
    assert_eq!((aged.urls().len(), items.len()), (2, 1));
}

/// The default connector talks to a real WebSocket server: text and
/// binary frames arrive, sends reach the server, idle reads time out and
/// a server close is a failure.
#[tokio::test(flavor = "multi_thread")]
async fn tungstenite_connector_round_trips() {
    let received = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&received);
    let app = axum::Router::new().route(
        "/ws",
        axum::routing::get(move |upgrade: WebSocketUpgrade| {
            let seen = Arc::clone(&seen);
            async move {
                upgrade.on_upgrade(move |mut socket| async move {
                    let _ = socket.send(Message::Text("hello".into())).await;
                    let _ = socket.send(Message::Binary(vec![1u8, 2, 3].into())).await;
                    if let Some(Ok(Message::Text(text))) = socket.recv().await {
                        seen.lock().unwrap().push(text.as_str().to_owned());
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
                    let _ = socket.send(Message::Close(None)).await;
                })
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut connection = TungsteniteConnector
        .connect(format!("ws://{address}/ws"))
        .await
        .unwrap();
    assert_eq!(
        connection.recv(5.0).await.unwrap(),
        Some(Frame::Text("hello".to_owned()))
    );
    assert_eq!(
        connection.recv(5.0).await.unwrap(),
        Some(Frame::Binary(vec![1, 2, 3]))
    );
    connection.send("login".to_owned()).await.unwrap();
    assert_eq!(connection.recv(0.05).await.unwrap(), None);
    assert!(connection.recv(5.0).await.is_err(), "a close is a failure");
    assert_eq!(*received.lock().unwrap(), vec!["login".to_owned()]);
    assert!(
        TungsteniteConnector
            .connect("ws://127.0.0.1:9/ws".to_owned())
            .await
            .is_err()
    );
}
