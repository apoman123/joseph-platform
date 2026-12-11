// SPDX-License-Identifier: MIT
//! Contract tests of the v1 REST routes: Rust responses validate against the
//! JSON Schemas and match goldens recorded from the Python Market service
//! (`tools/market_v1_goldens.py`) for the same Binance fixtures.

mod support;

use futures_util::future::BoxFuture;
use joseph_contracts::{CandleBatch, FeedState, Instrument, Timeframe, Venue};
use joseph_market_core::{Market, MarketError};
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::{Listing, StaticDirectory},
        snapshot::{Funding, FundingKind, MarketSnapshot, OpenInterest, SnapshotPort},
    },
    router_with,
};
use reqwest::StatusCode;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc};
use support::{Contracts, NOW_MS, ScriptedProvider, TestClock, bar, serve, without_trace};

/// Reads the golden `name` recorded from the Python service.
fn golden(name: &str) -> Value {
    let path = format!("{}/fixtures/v1/{name}", env!("CARGO_MANIFEST_DIR"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Reads the recorded Binance USD-M response `name` used by both services.
fn venue_fixture(name: &str) -> Value {
    let path = format!(
        "{}/../../joseph-market-engine/fixtures/venues/binance/{name}.json",
        env!("CARGO_MANIFEST_DIR")
    );
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

/// Parses the decimal string at `pointer` of `value`.
fn decimal(value: &Value, pointer: &str) -> Decimal {
    value
        .pointer(pointer)
        .unwrap()
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

/// Snapshot port assembling Binance's snapshot from the recorded responses,
/// field by field as the Python adapter does.
struct RecordedSnapshots;

impl SnapshotPort for RecordedSnapshots {
    /// Returns the recorded snapshot of `instrument` as of the golden clock.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move {
            let premium = venue_fixture("premium_index");
            let ticker = venue_fixture("ticker_24hr");
            let book = venue_fixture("book_ticker");
            let interest = venue_fixture("open_interest");
            let mark = decimal(&premium, "/markPrice");
            let base = decimal(&interest, "/openInterest");
            let next = premium["nextFundingTime"].as_u64().unwrap();
            Ok(MarketSnapshot {
                instrument: instrument.clone(),
                feed_state: FeedState::Live,
                source: "binance.rest".into(),
                as_of_ms: NOW_MS,
                last: Some(decimal(&ticker, "/lastPrice")),
                mark: Some(mark),
                index: Some(decimal(&premium, "/indexPrice")),
                best_bid: Some(decimal(&book, "/bidPrice")),
                best_ask: Some(decimal(&book, "/askPrice")),
                turnover_24h_quote: Some(decimal(&ticker, "/quoteVolume")),
                volume_24h_base: Some(decimal(&ticker, "/volume")),
                change_24h_pct: Some(decimal(&ticker, "/priceChangePercent")),
                funding: Some(Funding {
                    instrument: instrument.clone(),
                    rate: decimal(&premium, "/lastFundingRate"),
                    interval_hours: 8.0,
                    kind: FundingKind::Predicted,
                    effective_time_ms: next,
                    next_funding_ms: Some(next),
                    source: "binance.rest".into(),
                    as_of_ms: premium["time"].as_u64().unwrap(),
                }),
                open_interest: Some(OpenInterest {
                    instrument: instrument.clone(),
                    base_quantity: base,
                    notional_usd: base * mark,
                    mark_price: Some(mark),
                    source: "binance.rest".into(),
                    as_of_ms: interest["time"].as_u64().unwrap(),
                }),
            })
        })
    }
}

/// Serves the v1 routes over the scripted provider with the golden clock,
/// the Python-derived catalog and `auth`.
async fn start(auth: AuthPolicy) -> (String, Arc<ScriptedProvider>) {
    let provider = Arc::new(ScriptedProvider::default());
    let clock = TestClock::at(NOW_MS);
    let catalog = std::fs::read_to_string(format!(
        "{}/fixtures/v1/instruments-catalog.json",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap();
    let options = V1Options {
        venues: vec![Venue::Binance],
        auth,
        instruments: Arc::new(StaticDirectory::new(Listing::parse_list(&catalog).unwrap())),
        snapshots: Some(Arc::new(RecordedSnapshots)),
        ..V1Options::default()
    };
    let market = Market::new(provider.clone(), clock.clone());
    let (addr, _) = serve(router_with(market, clock, PathBuf::new(), false, options)).await;
    (format!("http://{addr}"), provider)
}

/// Requests `path` with the `query` object of a golden case and returns
/// the status and body.
async fn request(base: &str, path: &str, query: &Value) -> (StatusCode, Value) {
    let pairs: Vec<(String, String)> = query
        .as_object()
        .unwrap()
        .iter()
        .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
        .collect();
    let response = reqwest::Client::new()
        .get(format!("{base}{path}"))
        .query(&pairs)
        .send()
        .await
        .unwrap();
    let status = response.status();
    let trace = response
        .headers()
        .get("x-trace-id")
        .map(|value| value.to_str().unwrap().to_owned());
    let body: Value = response.json().await.unwrap();
    if let Some(trace) = trace {
        assert_eq!(body["trace_id"], trace.as_str());
    }
    (status, body)
}

/// Replays every golden case of `file` against `path`, comparing status and
/// body and validating success bodies as `definition` and errors as
/// `ErrorResponse`.
async fn assert_cases(base: &str, path: &str, file: &str, definition: &str) {
    let contracts = Contracts::load();
    let cases = golden(file);
    assert!(!cases.as_array().unwrap().is_empty());
    for case in cases.as_array().unwrap() {
        let (status, body) = request(base, path, &case["query"]).await;
        assert_eq!(status.as_u16(), case["status"], "{path} {}", case["query"]);
        if status.is_success() {
            contracts.assert_valid("market", definition, &body);
        } else {
            contracts.assert_valid("common", "ErrorResponse", &body);
        }
        assert_eq!(
            without_trace(body),
            case["body"],
            "{path} {}",
            case["query"]
        );
    }
}

/// Searches, filters, limits and rejects like the Python instrument route.
#[tokio::test]
async fn instruments_match_python_goldens() {
    let (base, _) = start(AuthPolicy::default()).await;
    assert_cases(
        &base,
        "/v1/instruments",
        "instruments-cases.json",
        "InstrumentList",
    )
    .await;
}

/// Serializes snapshots, staleness and errors like the Python route.
#[tokio::test]
async fn snapshots_match_python_goldens() {
    let (base, _) = start(AuthPolicy::default()).await;
    assert_cases(
        &base,
        "/v1/market/snapshot",
        "snapshot-cases.json",
        "MarketSnapshot",
    )
    .await;
}

/// Answers snapshot batches, their failures and refusals like Python.
#[tokio::test]
async fn snapshot_batches_match_python_goldens() {
    let (base, _) = start(AuthPolicy::default()).await;
    assert_cases(
        &base,
        "/v1/market/snapshots",
        "snapshots-cases.json",
        "MarketSnapshotList",
    )
    .await;
}

/// Rejects malformed candle requests with the Python codes and messages.
#[tokio::test]
async fn candle_errors_match_python_goldens() {
    let (base, _) = start(AuthPolicy::default()).await;
    assert_cases(
        &base,
        "/v1/candles",
        "candles-error-cases.json",
        "CandleBatch",
    )
    .await;
}

/// Round-trips an adjusted, incomplete Python batch through the Rust types.
#[test]
fn candle_batch_round_trips_the_python_serializer() {
    let python = golden("candle-batch-split.json");
    let batch: CandleBatch = serde_json::from_value(python.clone()).unwrap();
    assert_eq!(batch.candles[0].revision, 1);
    let rust = serde_json::to_value(&batch).unwrap();
    Contracts::load().assert_valid("market", "CandleBatch", &rust);
    assert_eq!(rust, python);
}

/// Validates the existing Binance golden and a served batch against the schema.
#[tokio::test]
async fn candle_batches_validate_against_the_schema() {
    let contracts = Contracts::load();
    let existing: Value =
        serde_json::from_str(include_str!("../fixtures/perpetual-5m-v1.json")).unwrap();
    contracts.assert_valid("market", "CandleBatch", &existing);
    let (base, provider) = start(AuthPolicy::default()).await;
    let first = Timeframe::FiveMinutes.floor(NOW_MS).unwrap() - 600_000;
    *provider.bars.lock().unwrap() = vec![
        bar(
            "binance:perp:BTCUSDT",
            Timeframe::FiveMinutes,
            first,
            "100.75",
            true,
        ),
        bar(
            "binance:perp:BTCUSDT",
            Timeframe::FiveMinutes,
            first + 600_000,
            "100.8",
            false,
        ),
    ];
    let (status, body) = request(
        &base,
        "/v1/candles",
        &json!({"instrument_id": "binance:perp:BTCUSDT", "tf": "5m", "limit": "3"}),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    contracts.assert_valid("market", "CandleBatch", &body);
    assert_eq!(
        body["gaps"],
        json!([{"from_ms": first + 300_000, "to_ms": first + 600_000}])
    );
    assert_eq!(body["complete"], false);
}

/// Answers unknown routes and methods with the error envelope.
#[tokio::test]
async fn unknown_routes_use_the_error_envelope() {
    let (base, _) = start(AuthPolicy::default()).await;
    let contracts = Contracts::load();
    let (status, body) = request(&base, "/v1/nothing", &json!({})).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    contracts.assert_valid("common", "ErrorResponse", &body);
    assert_eq!(body["code"], "NOT_FOUND");
    let response = reqwest::Client::new()
        .post(format!("{base}/v1/candles"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], "VALIDATION_FAILED");
}

/// Requires a bearer token on the v1 routes once authentication is required.
#[tokio::test]
async fn required_auth_guards_the_rest_routes() {
    let policy = AuthPolicy {
        authenticator: Arc::new(StaticTokens::parse("secret:tenant-a:user-a").unwrap()),
        required: true,
    };
    let (base, _) = start(policy).await;
    let url = format!("{base}/v1/instruments?q=btc");
    let client = reqwest::Client::new();
    let anonymous = client.get(&url).send().await.unwrap();
    assert_eq!(anonymous.status(), StatusCode::UNAUTHORIZED);
    let body: Value = anonymous.json().await.unwrap();
    Contracts::load().assert_valid("common", "ErrorResponse", &body);
    assert_eq!(body["code"], "UNAUTHENTICATED");
    assert_eq!(body["message"], "Sign in to use this endpoint.");
    let wrong = client.get(&url).bearer_auth("guess").send().await.unwrap();
    let body: Value = wrong.json().await.unwrap();
    assert_eq!(body["message"], "The session token is invalid or expired.");
    let basic = client
        .get(&url)
        .basic_auth("secret", Some("x"))
        .send()
        .await
        .unwrap();
    let body: Value = basic.json().await.unwrap();
    assert_eq!(
        body["message"],
        "Use an Authorization: Bearer <token> header."
    );
    let signed = client.get(&url).bearer_auth("secret").send().await.unwrap();
    assert_eq!(signed.status(), StatusCode::OK);
    let public = client
        .get(format!("{base}/spike/config"))
        .send()
        .await
        .unwrap();
    assert_eq!(public.status(), StatusCode::OK);
}
