// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! HTTP market gateway against a mock Market service: contract parsing,
//! request shapes, caches, fail-closed answers (status, body, redirect,
//! timeout, refused connection) and the engine wired with
//! `JOSEPH_MARKET_GATEWAY=http` (port of the Python gateway tests in
//! `tests/unit/test_adapters.py`, extended to every port method).

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::extract::{Query, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use joseph_execution_core::enums::FeedState;
use joseph_execution_core::ports::MarketData;
use joseph_execution_engine::app::{Engine, Overrides};
use joseph_execution_engine::config::Settings;
use joseph_execution_engine::market_http::HttpMarketData;
use rust_decimal::Decimal;
use serde_json::{Value, json};

/// Canned answer of one mock route.
#[derive(Clone)]
enum Answer {
    /// 200 with this JSON body.
    Json(Value),
    /// This status with this text body.
    Raw(u16, &'static str),
    /// A redirect to this location.
    Redirect(&'static str),
    /// Waits this long, then answers `{}`.
    Slow(Duration),
}

/// State of the mock Market service.
#[derive(Clone, Default)]
struct Mock {
    /// Answers by path.
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    /// Every request as `path?query`.
    seen: Arc<Mutex<Vec<String>>>,
}

impl Mock {
    /// Sets the answer of `path`.
    fn answer(&self, path: &str, answer: Answer) {
        self.answers.lock().unwrap().insert(path.to_owned(), answer);
    }

    /// Returns how many requests went to `path`.
    fn hits(&self, path: &str) -> usize {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .filter(|seen| seen.split('?').next() == Some(path))
            .count()
    }

    /// Returns the requests seen so far.
    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

/// Answers every request from the mock's table (404 when unset).
async fn handle(
    State(mock): State<Mock>,
    uri: Uri,
    Query(_): Query<HashMap<String, String>>,
) -> Response {
    mock.seen.lock().unwrap().push(uri.to_string());
    let answer = mock.answers.lock().unwrap().get(uri.path()).cloned();
    match answer {
        None => StatusCode::NOT_FOUND.into_response(),
        Some(Answer::Json(body)) => axum::Json(body).into_response(),
        Some(Answer::Raw(status, body)) => {
            (StatusCode::from_u16(status).unwrap(), body).into_response()
        }
        Some(Answer::Redirect(location)) => {
            (StatusCode::FOUND, [("location", location)], "").into_response()
        }
        Some(Answer::Slow(delay)) => {
            tokio::time::sleep(delay).await;
            axum::Json(json!({})).into_response()
        }
    }
}

/// Serves `mock` on a free loopback port in a background thread; returns
/// the base URL.
fn serve(mock: &Mock) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(handle).with_state(mock.clone());
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
    });
    base
}

/// Canonical id used by the contract fixtures.
const BTC: &str = "binance:perp:BTCUSDT";

/// The Python test's instrument row.
fn instrument_row() -> Value {
    json!({
        "instrument_id": BTC,
        "key": {"venue": "binance", "quote": "USDT"},
        "tick_size": "0.1", "lot_size": "0.001", "min_qty": "0.001",
        "min_notional": "100", "contract_multiplier": "1",
        "status": "TRADING", "max_leverage": "125"
    })
}

/// Sets the Python test's instrument, snapshot and book answers.
fn contract_answers(mock: &Mock, as_of_ms: i64) {
    mock.answer(
        "/v1/instruments",
        Answer::Json(json!({"instruments": [
            {"instrument_id": "binance:perp:BTCUSDT_250926", "tick_size": "1",
             "lot_size": "1", "min_qty": "1"},
            instrument_row()
        ], "as_of_ms": 1})),
    );
    mock.answer(
        "/v1/market/snapshot",
        Answer::Json(json!({
            "instrument_id": BTC, "mark": "95000", "last": "95001",
            "best_bid": "94999", "best_ask": "95001", "feed_state": "LIVE",
            "as_of_ms": as_of_ms, "stale": false, "data_age_ms": 1, "source": "binance.ws"
        })),
    );
    mock.answer(
        "/v1/market/orderbook",
        Answer::Json(json!({
            "instrument_id": BTC, "bids": [["94999", "1"]], "asks": [["95001", "2"]],
            "snapshot_ts_ms": as_of_ms, "received_at_ms": as_of_ms, "depth": 1,
            "stale": false, "source": "binance.rest"
        })),
    );
}

/// Checks the Python gateway test: contracts parse, near matches are
/// skipped, the request carries the venue and native symbol, and the
/// metadata is cached.
#[test]
fn parses_market_engine_contracts_and_caches_metadata() {
    let mock = Mock::default();
    contract_answers(&mock, 5);
    let gateway = HttpMarketData::new(&format!("{}/", serve(&mock))).unwrap();
    let meta = gateway.instrument(BTC).unwrap().unwrap();
    assert_eq!(meta.min_notional, Some(Decimal::from(100)));
    assert_eq!(
        (meta.venue.as_str(), meta.quote.as_str()),
        ("binance", "USDT")
    );
    assert_eq!(meta.max_leverage, Some(Decimal::from(125)));
    assert_eq!(gateway.instrument(BTC).unwrap(), Some(meta));
    assert_eq!(mock.hits("/v1/instruments"), 1, "metadata is cached");
    assert!(
        mock.seen()
            .contains(&"/v1/instruments?venue=binance&q=BTCUSDT".to_owned())
    );
    assert_eq!(gateway.instrument("binance:perp:ETHUSDT").unwrap(), None);
    let quote = gateway.quote(BTC).unwrap().unwrap();
    assert_eq!(quote.feed_state, FeedState::Live);
    assert_eq!(quote.mark, Some(Decimal::from(95_000)));
    let book = gateway.order_book(BTC, 50).unwrap().unwrap();
    assert_eq!(book.asks[0], (Decimal::from(95_001), Decimal::TWO));
    assert!(!book.stale);
    assert!(mock.seen().contains(
        &"/v1/market/orderbook?instrument_id=binance%3Aperp%3ABTCUSDT&depth=50".to_owned()
    ));
    mock.answer(
        "/v1/market/snapshot",
        Answer::Json(
            json!({"instrument_id": BTC, "feed_state": "LIVE", "stale": true, "as_of_ms": 1}),
        ),
    );
    let stale = gateway.quote(BTC).unwrap().unwrap();
    assert_eq!(stale.feed_state, FeedState::Stale);
}

/// Checks that every failure answers `None` (or an error for a broken
/// contract) and that nothing is fabricated.
#[test]
fn fails_closed() {
    let mock = Mock::default();
    let gateway = HttpMarketData::with_options(
        &serve(&mock),
        Duration::from_millis(300),
        Duration::from_secs(300),
    )
    .unwrap();
    // Unset routes answer 404.
    assert_eq!(gateway.instrument(BTC).unwrap(), None);
    assert_eq!(gateway.quote(BTC).unwrap(), None);
    assert_eq!(gateway.order_book(BTC, 5).unwrap(), None);
    assert_eq!(gateway.previous_close(BTC).unwrap(), None);
    assert_eq!(gateway.sessions("XNYS", 0, 1).unwrap(), None);
    for (answer, label) in [
        (Answer::Raw(500, "{}"), "server error"),
        (Answer::Raw(200, "not json"), "not JSON"),
        (Answer::Json(json!([1, 2])), "not an object"),
        (Answer::Redirect("/elsewhere"), "redirect"),
        (Answer::Slow(Duration::from_secs(2)), "timeout"),
    ] {
        mock.answer("/v1/market/snapshot", answer);
        assert_eq!(gateway.quote(BTC).unwrap(), None, "{label}");
    }
    mock.answer("/elsewhere", Answer::Json(json!({"instrument_id": BTC})));
    mock.answer(
        "/v1/market/snapshot",
        Answer::Json(json!({"instrument_id": BTC, "feed_state": "MAYBE"})),
    );
    assert!(gateway.quote(BTC).is_err(), "unknown feed state");
    mock.answer(
        "/v1/instruments",
        Answer::Json(json!({"instruments": [{"instrument_id": BTC, "tick_size": "x"}]})),
    );
    assert!(gateway.instrument(BTC).is_err(), "broken instrument");
    let refused = HttpMarketData::new("http://127.0.0.1:9").unwrap();
    assert_eq!(refused.quote(BTC).unwrap(), None);
    assert_eq!(refused.instrument(BTC).unwrap(), None);
}

/// Checks the session and previous-close requests and caches: `24x7`
/// needs no request, windows in the same hours share an entry, malformed
/// lists and failures are not cached.
#[test]
fn caches_sessions_and_previous_closes() {
    let mock = Mock::default();
    let gateway = HttpMarketData::new(&serve(&mock)).unwrap();
    assert_eq!(gateway.sessions("24x7", 0, 1).unwrap(), Some(Vec::new()));
    assert!(mock.seen().is_empty());
    mock.answer(
        "/v1/calendars/XNYS/sessions",
        Answer::Json(json!({"sessions": "soon"})),
    );
    assert_eq!(gateway.sessions("XNYS", 0, 1).unwrap(), None);
    mock.answer(
        "/v1/calendars/XNYS/sessions",
        Answer::Json(json!({"calendar": "XNYS", "sessions": [
            {"day": "2026-11-27", "open_ms": 300, "close_ms": 400},
            {"day": "2026-11-25", "open_ms": 100, "close_ms": 200}
        ]})),
    );
    let sessions = gateway
        .sessions("XNYS", 3_600_001, 7_200_000)
        .unwrap()
        .unwrap();
    assert_eq!(sessions[0].day, "2026-11-25");
    assert!(
        mock.seen()
            .contains(&"/v1/calendars/XNYS/sessions?from_ms=3600001&to_ms=7200000".to_owned())
    );
    let _ = gateway.sessions("XNYS", 3_600_500, 7_200_999).unwrap();
    assert_eq!(mock.hits("/v1/calendars/XNYS/sessions"), 2, "same hours");
    let _ = gateway.sessions("XNYS", 0, 7_200_000).unwrap();
    assert_eq!(mock.hits("/v1/calendars/XNYS/sessions"), 3, "other hours");

    assert_eq!(gateway.previous_close(BTC).unwrap(), None);
    assert_eq!(gateway.previous_close(BTC).unwrap(), None);
    assert_eq!(mock.hits("/v1/candles"), 2, "failures are not cached");
    mock.answer(
        "/v1/candles",
        Answer::Json(json!({"candles": [
            {"start_ms": 1, "close": "10", "is_final": true},
            {"start_ms": 2, "close": "11", "is_final": false}
        ]})),
    );
    assert_eq!(
        gateway.previous_close(BTC).unwrap(),
        Some(Decimal::from(10))
    );
    assert_eq!(
        gateway.previous_close(BTC).unwrap(),
        Some(Decimal::from(10))
    );
    assert_eq!(mock.hits("/v1/candles"), 3, "closes are cached");
    assert!(
        mock.seen().contains(
            &"/v1/candles?instrument_id=binance%3Aperp%3ABTCUSDT&tf=1d&limit=5".to_owned()
        )
    );
}

/// Checks that an engine built with `JOSEPH_MARKET_GATEWAY=http` prices
/// previews from the Market service and fails closed when it is down.
#[tokio::test(flavor = "multi_thread")]
async fn engine_with_the_http_gateway_prices_from_the_market_service() {
    let mock = Mock::default();
    let base = serve(&mock);
    let mut settings = Settings::for_tests();
    settings.market_gateway = "http".into();
    settings.market_url = base;
    let clock = Arc::new(joseph_execution_core::memory::ManualClock::new(
        support::START_MS,
    ));
    let engine = tokio::task::spawn_blocking(move || {
        Engine::build(
            settings,
            Overrides {
                clock: Some(clock),
                ..Overrides::default()
            },
        )
        .unwrap()
    })
    .await
    .unwrap();
    assert!(engine.demo_market.is_none());
    let served = support::serve(&Arc::new(engine)).await;
    let client = reqwest::Client::new();
    let preview = |client: reqwest::Client, url: String| async move {
        let body = json!({
            "account_id": support::PAPER_A, "instrument_id": BTC, "side": "buy",
            "position_effect": "open", "order_type": "market", "quantity_base": "0.0104",
            "time_in_force": "IOC", "reduce_only": false, "margin_mode": "isolated",
            "leverage": "2", "mode": "PAPER", "source": "MANUAL_TICKET"
        });
        let response = client
            .post(format!("{url}/v1/orders/preview"))
            .bearer_auth(support::TOKEN_A)
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        response.json::<Value>().await.unwrap()
    };
    let down = preview(client.clone(), served.base.clone()).await;
    assert_eq!(
        down["allowed"], false,
        "no market data fails closed: {down}"
    );
    contract_answers(&mock, support::START_MS);
    let up = preview(client, served.base.clone()).await;
    assert_eq!(up["allowed"], true, "{up}");
    assert_eq!(
        up["normalized"]["quantity_base"], "0.01",
        "lot from the Market service"
    );
    assert_eq!(up["mark_price"], "95000");
    served.stop().await;
}
