// SPDX-License-Identifier: MIT
//! Contract tests of `/v1/stream/market`: several channels per socket,
//! hub-wide sequences, resume and `snapshot_required`, control envelopes,
//! tenant-scoped channels and token checks, validated against the stream
//! JSON Schema.

mod support;

use futures_util::{SinkExt, StreamExt};
use joseph_contracts::{Timeframe, Venue};
use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        venues::VenueStatusPort,
    },
    router_with,
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::{Contracts, ScriptedProvider, TestClock, bar, serve};
use tokio::{net::TcpStream, time::timeout};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};

/// Client WebSocket of the tests.
type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Start of the current one-minute bar at the test clock.
const MINUTE: u64 = 1_795_277_520_000;
/// Test clock, one second into the current minute.
const NOW: u64 = MINUTE + 1_000;
/// Perpetual one-minute channel of the tests.
const PERP: &str = "candles:binance:perp:BTCUSDT:1m";
/// Spot five-minute native channel of the tests.
const SPOT: &str = "candles:binance:spot:ETHUSDT:5m:NATIVE_WS";

/// Running server and the provider behind it.
struct Harness {
    /// Server origin without a scheme.
    addr: String,
    /// Scripted provider.
    provider: Arc<ScriptedProvider>,
    /// Contract schemas.
    contracts: Contracts,
}

impl Harness {
    /// Starts a server with `auth` whose provider holds the closed bars the
    /// feeds repair on connect.
    async fn start(auth: AuthPolicy) -> Self {
        Self::start_with(auth, Vec::new()).await
    }

    /// Starts a server reporting `venues` through `feed_health` and
    /// `/v1/venues`, in configuration order.
    async fn start_with(auth: AuthPolicy, venues: Vec<Arc<dyn VenueStatusPort>>) -> Self {
        let provider = Arc::new(ScriptedProvider::default());
        let five = Timeframe::FiveMinutes.floor(NOW).unwrap();
        *provider.bars.lock().unwrap() = vec![
            bar(
                "binance:perp:BTCUSDT",
                Timeframe::Minute,
                MINUTE - 60_000,
                "100",
                true,
            ),
            bar(
                "binance:spot:ETHUSDT",
                Timeframe::FiveMinutes,
                five - 300_000,
                "50",
                true,
            ),
        ];
        let clock = TestClock::at(NOW);
        let options = V1Options {
            venues: vec![Venue::Binance],
            auth,
            venue_status: venues,
            ..V1Options::default()
        };
        let market = Market::new(provider.clone(), clock.clone());
        let (addr, _) = serve(router_with(market, clock, PathBuf::new(), false, options)).await;
        Self {
            addr: addr.to_string(),
            provider,
            contracts: Contracts::load(),
        }
    }

    /// Opens a market socket with the optional `query`.
    async fn connect(&self, query: &str) -> Socket {
        connect_async(format!("ws://{}/v1/stream/market{query}", self.addr))
            .await
            .unwrap()
            .0
    }

    /// Reads the next envelope of `socket`, validating it against the schema.
    async fn next(&self, socket: &mut Socket) -> Value {
        let frame = timeout(Duration::from_secs(5), socket.next())
            .await
            .expect("an envelope within five seconds")
            .unwrap()
            .unwrap();
        let event: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
        self.contracts
            .assert_valid("stream", "StreamEnvelope", &event);
        if event["type"] == "snapshot_required" {
            self.contracts
                .assert_valid("stream", "SnapshotRequiredPayload", &event["payload"]);
        }
        if event["type"] == "candle.updated" {
            self.contracts
                .assert_valid("market", "Candle", &event["payload"]);
        }
        if event["type"] == "feed.health" {
            self.contracts
                .assert_valid("market", "FeedHealth", &event["payload"]);
        }
        event
    }
}

/// Sends `message` as a text frame on `socket`.
async fn send(socket: &mut Socket, message: Value) {
    socket
        .send(Message::Text(message.to_string().into()))
        .await
        .unwrap();
}

/// Returns the candle channel spec of `instrument` at `timeframe` in `mode`.
fn candles(instrument: &str, timeframe: &str, mode: Option<&str>) -> Value {
    let mut spec =
        json!({"channel": "candles", "instrument_id": instrument, "timeframe": timeframe});
    if let Some(mode) = mode {
        spec["feed_mode"] = json!(mode);
    }
    spec
}

/// Asserts that `event` is an `error` control envelope with `code` and `message`.
fn assert_error(event: &Value, code: &str, message: &str) {
    assert_eq!(event["type"], "error", "{event}");
    assert_eq!(event["sequence"], 0);
    assert_eq!(event["payload"], json!({"code": code, "message": message}));
}

/// A venue status port reporting one fixed health, one second behind the
/// snapshot time.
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
            "last_message_ms": now_ms - 1_000,
            "lag_ms": 1_000,
            "reconnects": 0,
            "gaps_detected": 0,
            "last_error": null,
            "as_of_ms": now_ms,
        })
    }
}

/// Subscribes several channels on one socket, answering each unusable spec
/// with its own error, and numbers updates hub-wide.
#[tokio::test]
async fn serves_several_channels_on_one_socket() {
    let harness = Harness::start(AuthPolicy::default()).await;
    let live = harness.provider.stream("binance:perp:BTCUSDT@1m");
    let mut socket = harness.connect("").await;
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [
            candles("binance:perp:BTCUSDT", "1m", None),
            {"channel": "orders"},
            "candles",
            candles("binance:spot:ETHUSDT", "5m", Some("NATIVE_WS")),
            candles("BTCUSDT", "1m", None),
            candles("binance:perp:BTCUSDT", "7m", None),
            candles("binance:perp:BTCUSDT", "1m", Some("FAST")),
            {"channel": "signals"},
            {"channel": "feed_health"},
        ]}),
    )
    .await;
    let mut errors = Vec::new();
    let ack = loop {
        let event = harness.next(&mut socket).await;
        if event["type"] == "subscribed" {
            break event;
        }
        errors.push(event);
    };
    assert_error(
        &errors[0],
        "VALIDATION_FAILED",
        "unsupported market channel: 'orders'",
    );
    assert_error(
        &errors[1],
        "VALIDATION_FAILED",
        "channel specs must be objects",
    );
    assert_error(
        &errors[2],
        "VALIDATION_FAILED",
        "invalid instrument id: 'BTCUSDT'",
    );
    assert_error(
        &errors[3],
        "VALIDATION_FAILED",
        "unsupported timeframe: '7m'",
    );
    assert_error(&errors[4], "VALIDATION_FAILED", "unknown feed_mode");
    assert_error(
        &errors[5],
        "UNAUTHENTICATED",
        "Connect with ?token=<session token> to receive signals.",
    );
    assert_eq!(errors.len(), 6);
    assert_eq!(ack["sequence"], 0);
    assert_eq!(ack["channel"], Value::Null);
    // No venue reports through `feed_health` on this harness, so the ack is
    // followed by the candle repairs, not by health envelopes.
    assert_eq!(
        ack["payload"]["channels"],
        json!([PERP, SPOT, "feed_health"])
    );
    let mut seen = Vec::new();
    for _ in 0..2 {
        seen.push(harness.next(&mut socket).await);
    }
    live.send(Ok(bar(
        "binance:perp:BTCUSDT",
        Timeframe::Minute,
        MINUTE,
        "101",
        false,
    )))
    .await
    .unwrap();
    seen.push(harness.next(&mut socket).await);
    let sequences: Vec<u64> = seen
        .iter()
        .map(|event| event["sequence"].as_u64().unwrap())
        .collect();
    assert_eq!(sequences, [1, 2, 3]);
    let mut channels: Vec<&str> = seen[..2]
        .iter()
        .map(|event| event["channel"].as_str().unwrap())
        .collect();
    channels.sort_unstable();
    assert_eq!(channels, [PERP, SPOT]);
    assert!(seen.iter().all(|event| event["type"] == "candle.updated"));
    assert_eq!(seen[2]["channel"], PERP);
    assert_eq!(seen[2]["payload"]["close"], "101");
    send(
        &mut socket,
        json!({"action": "unsubscribe", "channels": [candles("binance:spot:ETHUSDT", "5m", Some("NATIVE_WS")), 7]}),
    )
    .await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["payload"]["channels"], json!([PERP, "feed_health"]));
}

/// REST_POLL stays available on a venue that streams candles natively —
/// the Python feed router rejects NATIVE_WS on unsupported venues only —
/// and the accepted channel carries the requested mode.
#[tokio::test]
async fn rest_poll_serves_a_native_venue() {
    let harness = Harness::start(AuthPolicy::default()).await;
    let _live = harness.provider.stream("binance:spot:ETHUSDT@5m");
    let mut socket = harness.connect("").await;
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [
            candles("binance:spot:ETHUSDT", "5m", Some("REST_POLL")),
        ]}),
    )
    .await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["type"], "subscribed", "{ack}");
    assert_eq!(
        ack["payload"]["channels"],
        json!(["candles:binance:spot:ETHUSDT:5m:REST_POLL"])
    );
}

/// Replays retained envelopes to a resuming socket and asks a client from
/// an earlier server run for a snapshot.
#[tokio::test]
async fn resumes_from_the_retention_ring() {
    let harness = Harness::start(AuthPolicy::default()).await;
    let live = harness.provider.stream("binance:perp:BTCUSDT@1m");
    let mut first = harness.connect("").await;
    let spec = json!([candles("binance:perp:BTCUSDT", "1m", None)]);
    send(&mut first, json!({"action": "subscribe", "channels": spec})).await;
    assert_eq!(harness.next(&mut first).await["type"], "subscribed");
    let repaired = harness.next(&mut first).await;
    live.send(Ok(bar(
        "binance:perp:BTCUSDT",
        Timeframe::Minute,
        MINUTE,
        "101",
        false,
    )))
    .await
    .unwrap();
    let update = harness.next(&mut first).await;
    assert_eq!(update["sequence"], 2);

    let mut second = harness.connect("").await;
    send(
        &mut second,
        json!({"action": "subscribe", "channels": spec, "last_sequence": 1}),
    )
    .await;
    let ack = harness.next(&mut second).await;
    assert_eq!(ack["payload"]["channels"], json!([PERP]));
    let replayed = harness.next(&mut second).await;
    assert_eq!(replayed["sequence"], 2);
    assert_eq!(replayed["event_id"], update["event_id"]);
    assert_ne!(replayed["event_id"], repaired["event_id"]);

    let mut third = harness.connect("").await;
    send(
        &mut third,
        json!({"action": "subscribe", "channels": spec, "last_sequence": 99}),
    )
    .await;
    assert_eq!(harness.next(&mut third).await["type"], "subscribed");
    let restart = harness.next(&mut third).await;
    assert_eq!(restart["type"], "snapshot_required");
    assert_eq!(restart["sequence"], 0);
    assert_eq!(
        restart["payload"],
        json!({
            "reason": "resume point is newer than the server's latest sequence (the server restarted)",
            "channels": [PERP],
        })
    );
}

/// Answers pings with the hub's last sequence and rejects malformed frames.
#[tokio::test]
async fn answers_control_messages_like_python() {
    let harness = Harness::start(AuthPolicy::default()).await;
    let mut socket = harness.connect("").await;
    send(&mut socket, json!({"action": "ping"})).await;
    let beat = harness.next(&mut socket).await;
    assert_eq!(beat["type"], "heartbeat");
    assert_eq!(beat["payload"], json!({"last_sequence": 0}));
    socket
        .send(Message::Text("{not json".into()))
        .await
        .unwrap();
    assert_error(
        &harness.next(&mut socket).await,
        "VALIDATION_FAILED",
        "frames must be JSON",
    );
    send(&mut socket, json!({"action": "dance"})).await;
    assert_error(
        &harness.next(&mut socket).await,
        "VALIDATION_FAILED",
        "action must be subscribe, unsubscribe or ping",
    );
    send(&mut socket, json!({"action": "subscribe"})).await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["payload"]["channels"], json!([]));
}

/// Authenticates `?token=`, closes on a bad token and requires one when
/// authentication is required.
#[tokio::test]
async fn checks_stream_tokens() {
    let tokens = Arc::new(StaticTokens::parse("secret:tenant-a:user-a").unwrap());
    let harness = Harness::start(AuthPolicy {
        authenticator: tokens.clone(),
        required: false,
    })
    .await;
    let mut rejected = harness.connect("?token=guess").await;
    assert_error(
        &harness.next(&mut rejected).await,
        "UNAUTHENTICATED",
        "The session token is invalid or expired.",
    );
    let closed = timeout(Duration::from_secs(5), rejected.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match closed {
        Message::Close(Some(frame)) => assert_eq!(u16::from(frame.code), 1008),
        other => panic!("expected a policy close, got {other:?}"),
    }
    let mut signed = harness.connect("?token=secret").await;
    send(
        &mut signed,
        json!({"action": "subscribe", "channels": [{"channel": "signals"}]}),
    )
    .await;
    assert_eq!(
        harness.next(&mut signed).await["payload"]["channels"],
        json!(["signals"])
    );

    let required = Harness::start(AuthPolicy {
        authenticator: tokens,
        required: true,
    })
    .await;
    let mut anonymous = required.connect("").await;
    assert_error(
        &required.next(&mut anonymous).await,
        "UNAUTHENTICATED",
        "Sign in to use this endpoint.",
    );
}

/// Sends one contract `feed.health` control envelope per reporting venue,
/// in configuration order, right after the `subscribed` ack — as the Python
/// service does when `feed_health` is subscribed.
#[tokio::test]
async fn serves_feed_health_after_the_ack() {
    let harness = Harness::start_with(
        AuthPolicy::default(),
        vec![
            Arc::new(FixedVenue {
                venue: Venue::Binance,
            }),
            Arc::new(FixedVenue { venue: Venue::Mock }),
        ],
    )
    .await;
    let mut socket = harness.connect("").await;
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [{"channel": "feed_health"}]}),
    )
    .await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["type"], "subscribed", "{ack}");
    assert_eq!(ack["sequence"], 0);
    assert_eq!(ack["channel"], Value::Null);
    assert_eq!(ack["payload"]["channels"], json!(["feed_health"]));
    for venue in ["binance", "mock"] {
        let event = harness.next(&mut socket).await;
        assert_eq!(event["type"], "feed.health", "{event}");
        assert_eq!(event["sequence"], 0);
        assert_eq!(event["channel"], Value::Null);
        assert_eq!(event["payload"]["venue"], venue);
        assert_eq!(event["payload"]["state"], "HEALTHY");
        assert_eq!(event["payload"]["lag_ms"], 1_000);
        assert_eq!(event["payload"]["as_of_ms"], NOW);
    }
}

/// Mirrors the Python demo test: candles and `feed_health` share one socket,
/// the health snapshot follows the ack, and unsubscribing the candle channel
/// leaves `feed_health` subscribed without resending health.
#[tokio::test]
async fn feed_health_survives_an_unsubscribe() {
    let harness = Harness::start_with(
        AuthPolicy::default(),
        vec![Arc::new(FixedVenue { venue: Venue::Mock })],
    )
    .await;
    let _live = harness.provider.stream("binance:perp:BTCUSDT@1m");
    let mut socket = harness.connect("").await;
    send(
        &mut socket,
        json!({"action": "subscribe", "channels": [
            candles("binance:perp:BTCUSDT", "1m", None),
            {"channel": "feed_health"},
        ]}),
    )
    .await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["type"], "subscribed", "{ack}");
    assert_eq!(ack["payload"]["channels"], json!([PERP, "feed_health"]));
    let health = harness.next(&mut socket).await;
    assert_eq!(health["type"], "feed.health", "{health}");
    assert_eq!(health["payload"]["venue"], "mock");
    let repaired = harness.next(&mut socket).await;
    assert_eq!(repaired["type"], "candle.updated", "{repaired}");
    assert_eq!(repaired["channel"], PERP);
    send(
        &mut socket,
        json!({"action": "unsubscribe", "channels": [
            candles("binance:perp:BTCUSDT", "1m", None),
        ]}),
    )
    .await;
    let after = harness.next(&mut socket).await;
    assert_eq!(after["type"], "subscribed", "{after}");
    assert_eq!(after["payload"]["channels"], json!(["feed_health"]));
}

/// Mirrors the Python restart test: a `feed_health` client resuming past the
/// hub's newest sequence gets the health snapshot first, then
/// `snapshot_required` listing `feed_health`.
#[tokio::test]
async fn feed_health_resume_past_the_hub_requires_snapshot() {
    let harness = Harness::start_with(
        AuthPolicy::default(),
        vec![Arc::new(FixedVenue {
            venue: Venue::Binance,
        })],
    )
    .await;
    let mut socket = harness.connect("").await;
    send(
        &mut socket,
        json!({
            "action": "subscribe",
            "channels": [{"channel": "feed_health"}],
            "last_sequence": 1_000_000_000,
        }),
    )
    .await;
    let ack = harness.next(&mut socket).await;
    assert_eq!(ack["type"], "subscribed", "{ack}");
    let health = harness.next(&mut socket).await;
    assert_eq!(health["type"], "feed.health", "{health}");
    let restart = harness.next(&mut socket).await;
    assert_eq!(restart["type"], "snapshot_required", "{restart}");
    assert_eq!(restart["sequence"], 0);
    assert_eq!(
        restart["payload"],
        json!({
            "reason": "resume point is newer than the server's latest sequence (the server restarted)",
            "channels": ["feed_health"],
        })
    );
}
