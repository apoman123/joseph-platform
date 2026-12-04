// SPDX-License-Identifier: AGPL-3.0-only
//! Port of `system-tests/tests/test_cross_service_system.py`: signal →
//! deployment → paper order, streams, security boundaries and a latency
//! smoke check.

use std::collections::BTreeSet;
use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use joseph_system_tests::client::{IDEMPOTENCY_HEADER, SERVICE_TOKEN_HEADER};
use joseph_system_tests::clock::now_ms;
use joseph_system_tests::session::fixtures_dir;
use joseph_system_tests::values::{dec, decimal, new_key, quantize};
use joseph_system_tests::ws::Stream;
use joseph_system_tests::{Api, MOCK_BTC, PAPER, SERVICE_TOKEN, TENANT_A, TOKEN_A, session};
use reqwest::Method;
use serde_json::{Value, json};

use crate::support::q;

/// Builds a PAPER contract Signal for tenant A on the DEMO instrument.
///
/// Starts from the first valid `signal.fixture.json` entry with a fresh id,
/// bound to `strategy_version_id` (`<strategy_id>:<version>`), priced at
/// `entry`, `stop` and `target`, on a bar closing now.
fn signal(strategy_version_id: &str, entry: &str, stop: &str, target: &str) -> Value {
    let path = fixtures_dir().join("signal.fixture.json");
    let fixture: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("signal fixture")).expect("JSON");
    let mut signal = fixture["valid"][0].clone();
    let id = new_key();
    let now = now_ms();
    let strategy_id = strategy_version_id
        .split_once(':')
        .map_or(strategy_version_id, |(head, _)| head);
    for (key, value) in [
        ("signal_id", json!(id)),
        ("tenant_id", json!(TENANT_A)),
        ("strategy_id", json!(strategy_id)),
        ("strategy_version_id", json!(strategy_version_id)),
        ("instrument_id", json!(MOCK_BTC)),
        ("entry_price", json!(entry)),
        ("stop_price", json!(stop)),
        ("target_price", json!(target)),
        ("mode", json!("PAPER")),
        ("data_source", json!("DEMO")),
        ("bar_close_ms", json!(now)),
        ("evaluated_at_ms", json!(now)),
        ("dedupe_key", json!(format!("system|{id}"))),
    ] {
        signal[key] = value;
    }
    signal
}

/// Returns a 0.001 BTC market IOC manual paper order request on `side`.
fn probe_order(side: &str) -> Value {
    json!({
        "account_id": PAPER,
        "instrument_id": MOCK_BTC,
        "side": side,
        "position_effect": "open",
        "order_type": "market",
        "quantity_base": "0.001",
        "time_in_force": "IOC",
        "reduce_only": false,
        "mode": "PAPER",
        "source": "MANUAL_TICKET",
    })
}

/// Posts `signal` to the internal signal endpoint with the service token.
fn post_signal(s: &joseph_system_tests::Session, signal: &Value) -> joseph_system_tests::Reply {
    s.anonymous_execution().post_with(
        "/internal/v1/signals",
        signal,
        &[(SERVICE_TOKEN_HEADER, SERVICE_TOKEN)],
    )
}

/// Checks that a PAPER deployment turns one signal into one sized order, once.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_signal_creates_exactly_one_paper_order() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    let version_id = "system-forward:v1";
    let deployment = execution
        .post(
            "/v1/deployments",
            &json!({
                "strategy_version_id": version_id,
                "account_id": PAPER,
                "mode": "PAPER",
                "limits": {
                    "max_notional": "20000",
                    "max_open_positions": 3,
                    "max_daily_loss": "1000",
                    "allowed_instruments": [MOCK_BTC],
                    "max_leverage": "3",
                },
                "sizing": {"model": "RISK_PCT", "risk_pct": "0.5"},
            }),
        )
        .expect_json(&[200, 201]);
    s.validate("execution.schema.json", "Deployment", &deployment);
    // Price the signal around the live DEMO mark: the synthetic price walks
    // with time, and fixed prices would put the stop on the wrong side.
    let probe = execution
        .post("/v1/orders/preview", &probe_order("buy"))
        .expect_json(&[200]);
    let mark = decimal(&probe["mark_price"]);
    let signal = signal(
        version_id,
        &quantize(mark, 1).to_string(),
        &quantize(mark * dec("0.99"), 1).to_string(),
        &quantize(mark * dec("1.02"), 1).to_string(),
    );
    let first = post_signal(&s, &signal).expect_json(&[200, 201, 202]);
    let decisions: Vec<&Value> = first["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| &r["decision"])
        .collect();
    assert_eq!(decisions, [&json!("ALLOW")], "{first}");
    post_signal(&s, &signal).expect_json(&[200, 201, 202]);
    let orders = execution
        .get("/v1/orders", &q(&[("account_id", PAPER)]))
        .expect_json(&[200]);
    let linked: Vec<&Value> = orders["orders"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|o| o["signal_id"] == signal["signal_id"])
        .collect();
    let intents: BTreeSet<String> = linked.iter().map(|o| o["intent_id"].to_string()).collect();
    assert_eq!(intents.len(), 1, "{linked:?}");
    let primary: Vec<&&Value> = linked.iter().filter(|o| o["role"] == "PRIMARY").collect();
    assert_eq!(primary.len(), 1, "{linked:?}");
    assert_eq!(primary[0]["strategy_version_id"], version_id);
    assert!(
        linked
            .iter()
            .all(|o| ["PRIMARY", "STOP_LOSS", "TAKE_PROFIT"]
                .iter()
                .any(|role| o["role"] == *role)),
        "{linked:?}"
    );
}

/// Checks that forged signals without the service token are rejected.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_internal_endpoint_requires_service_token() {
    let Some(s) = session() else { return };
    let response = s
        .anonymous_execution()
        .post("/internal/v1/signals", &signal("x:v1", "1", "0.5", "2"));
    assert!(
        response.status == 401 || response.status == 403,
        "HTTP {}: {}",
        response.status,
        response.text
    );
}

/// Checks that unauthenticated calls get 401 with a contract error body.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_every_private_endpoint_requires_auth() {
    let Some(s) = session() else { return };
    let execution = s.anonymous_execution();
    let market = s.anonymous_market();
    let probes: [(&Api, Method, &str); 9] = [
        (&execution, Method::GET, "/v1/accounts"),
        (&execution, Method::GET, "/v1/orders"),
        (&execution, Method::POST, "/v1/orders/preview"),
        (&execution, Method::POST, "/v1/orders/intents"),
        (&execution, Method::GET, "/v1/audit/events"),
        (&execution, Method::POST, "/v1/risk/kill-switch"),
        (&market, Method::GET, "/v1/strategy-activations"),
        (&market, Method::POST, "/v1/strategy-activations"),
        (&market, Method::GET, "/v1/signals"),
    ];
    for (client, method, path) in probes {
        let response = client.request(method, path, &[], Some(&json!({})), &[]);
        assert_eq!(
            response.status,
            401,
            "{} {path}: {}",
            client.base(),
            response.text
        );
        assert_eq!(response.json()["code"], "UNAUTHENTICATED", "{path}");
    }
}

/// Checks that the market WebSocket streams contract candle envelopes.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_market_stream_delivers_candles() {
    let Some(s) = session() else { return };
    let url = s.market().ws_url("/v1/stream/market", None);
    let mut stream = Stream::connect(&url).expect("market stream connects");
    stream
        .send_json(&json!({
            "action": "subscribe",
            "channels": [
                {"channel": "candles", "instrument_id": MOCK_BTC, "timeframe": "1m"}
            ],
        }))
        .expect("subscribe");
    let envelope = stream
        .first_of_type("candle.updated", Duration::from_secs(90))
        .expect("a candle.updated envelope");
    stream.close();
    s.validate("stream.schema.json", "StreamEnvelope", &envelope);
    s.validate("market.schema.json", "Candle", &envelope["payload"]);
}

/// Returns whether an anonymous user stream is refused: the handshake fails,
/// or two messages do not both arrive within five seconds each.
fn anonymous_user_stream_is_refused(url: &str) -> bool {
    let Ok(mut stream) = Stream::connect(url) else {
        return true;
    };
    let subscribe = json!({"action": "subscribe", "channels": [{"channel": "orders"}]});
    if stream.send_json(&subscribe).is_err() {
        return true;
    }
    let refused = stream.recv_json(Duration::from_secs(5)).is_err()
        || stream.recv_json(Duration::from_secs(5)).is_err();
    stream.close();
    refused
}

/// Checks that the user stream rejects anonymous clients and streams order events.
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_user_stream_requires_token_and_streams_orders() {
    let Some(s) = session() else { return };
    let execution = s.execution();
    assert!(anonymous_user_stream_is_refused(
        &execution.ws_url("/v1/stream/user", None)
    ));
    let mut stream = Stream::connect(&execution.ws_url("/v1/stream/user", Some(TOKEN_A)))
        .expect("user stream connects");
    stream
        .send_json(&json!({"action": "subscribe", "channels": [{"channel": "orders"}]}))
        .expect("subscribe");
    thread::sleep(Duration::from_secs(1));
    let probe = execution
        .post("/v1/orders/preview", &probe_order("sell"))
        .expect_json(&[200]);
    let resting = quantize(decimal(&probe["mark_price"]) * dec("1.07"), 1).to_string();
    let mut body = json!({
        "account_id": PAPER,
        "instrument_id": MOCK_BTC,
        "side": "sell",
        "position_effect": "open",
        "order_type": "limit",
        "quantity_base": "0.001",
        "limit_price": resting,
        "time_in_force": "GTC",
        "reduce_only": false,
        "mode": "PAPER",
        "source": "MANUAL_TICKET",
    });
    let preview = execution
        .post("/v1/orders/preview", &body)
        .expect_json(&[200]);
    body["preview_token"] = preview["preview_token"].clone();
    let key = new_key();
    let submit = execution
        .post_with("/v1/orders/intents", &body, &[(IDEMPOTENCY_HEADER, &key)])
        .expect_json(&[200, 201]);
    let envelope = stream
        .first_of_type("order.updated", Duration::from_secs(20))
        .expect("an order.updated envelope");
    stream.close();
    assert_eq!(envelope["payload"]["account_id"], PAPER, "{envelope}");
    let order_id = submit["orders"][0]["order_id"].as_str().expect("order id");
    execution.post(&format!("/v1/orders/{order_id}/cancel"), &json!({}));
}

/// Checks that 200 sequential candle requests keep p95 under one second
/// (Python marker `load`).
#[test]
#[ignore = "system test: needs JOSEPH_SYSTEM_TESTS=1 and the engines"]
fn test_candle_endpoint_latency_smoke() {
    let Some(s) = session() else { return };
    let market = s.market();
    let query = q(&[("instrument_id", MOCK_BTC), ("tf", "5m"), ("limit", "200")]);
    let mut latencies: Vec<f64> = (0..200)
        .map(|_| {
            let started = Instant::now();
            let response = market.get("/v1/candles", &query);
            let elapsed = started.elapsed().as_secs_f64();
            assert_eq!(response.status, 200, "{}", response.text);
            elapsed
        })
        .collect();
    latencies.sort_by(f64::total_cmp);
    let p50 = latencies[latencies.len() / 2];
    let p95 = p95_exclusive(&latencies);
    println!(
        "candles p50={:.1}ms p95={:.1}ms",
        p50 * 1000.0,
        p95 * 1000.0
    );
    assert!(p95 < 1.0, "p95 {p95:.3}s");
}

/// Returns the 95th percentile of the sorted `values` like Python's
/// `statistics.quantiles(values, n=20)[18]` (exclusive method).
fn p95_exclusive(values: &[f64]) -> f64 {
    let n = values.len();
    if n < 2 {
        return values.first().copied().unwrap_or(0.0);
    }
    // Position (n + 1) * 19 / 20, one-based, interpolated.
    let position = (n as f64 + 1.0) * 0.95;
    let lower = (position.floor() as usize).clamp(1, n);
    let upper = (lower + 1).min(n);
    let fraction = position - position.floor();
    values[lower - 1] + (values[upper - 1] - values[lower - 1]) * fraction
}
