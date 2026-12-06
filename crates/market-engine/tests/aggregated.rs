// SPDX-License-Identifier: MIT
//! Timeframes the venue does not publish, folded from shorter native bars:
//! Binance `10m` from the recorded `5m` klines must equal the Python
//! service's batches (`tools/market_v1_goldens.py`), served through a local
//! mock of the Binance USD-M REST API.

mod support;

use axum::{Json, Router, extract::Query, routing::get};
use joseph_market_core::{Aggregated, Market, MarketDataPort};
use joseph_market_engine::router;
use joseph_market_feeds::{Binance, BinanceEndpoints};
use serde::Deserialize;
use serde_json::Value;
use std::{path::PathBuf, sync::Arc};
use support::{Contracts, NOW_MS, TestClock, serve, without_trace};

/// Kline query bounds the mock honours, as Binance does.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bounds {
    /// Inclusive start of the first kline, epoch milliseconds.
    start_time: u64,
    /// Inclusive bound on the last kline's start, epoch milliseconds.
    end_time: u64,
}

/// Returns the recorded `5m` klines that open within the query bounds, the
/// only klines the Python golden recording serves.
async fn klines(Query(bounds): Query<Bounds>) -> Json<Value> {
    let rows: Vec<Value> = serde_json::from_str(include_str!(
        "../../../joseph-market-engine/fixtures/venues/binance/klines_5m.json"
    ))
    .unwrap();
    Json(Value::Array(
        rows.into_iter()
            .filter(|row| {
                let start = row[0].as_u64().unwrap();
                bounds.start_time <= start && start <= bounds.end_time
            })
            .collect(),
    ))
}

/// Replays the Python `10m` cases against the Rust service on the same
/// recorded klines and clock, and checks the folded timeframes are listed.
#[tokio::test]
async fn folded_binance_bars_match_python_goldens() {
    let (venue, _) = serve(Router::new().route("/fapi/v1/klines", get(klines))).await;
    let clock = TestClock::at(NOW_MS);
    let endpoints = BinanceEndpoints {
        spot_rest: format!("http://{venue}"),
        perpetual_rest: format!("http://{venue}"),
        spot_ws: format!("ws://{venue}/ws"),
        perpetual_ws: format!("ws://{venue}/market/ws"),
    };
    let binance = Arc::new(Binance::new(endpoints, clock.clone()).unwrap());
    let provider = Arc::new(Aggregated::new(binance, clock.clone()));
    let instrument = "binance:perp:BTCUSDT".parse().unwrap();
    let timeframes = provider.capabilities(&instrument).unwrap().timeframes;
    for token in ["10m", "45m", "8h"] {
        assert!(
            timeframes.iter().any(|tf| tf.to_string() == token),
            "{token}"
        );
    }
    let market = Market::new(provider, clock.clone());
    let (api, _) = serve(router(market, clock, PathBuf::new(), false)).await;
    let cases: Value =
        serde_json::from_str(include_str!("../fixtures/v1/candles-aggregated-cases.json")).unwrap();
    let contracts = Contracts::load();
    for case in cases.as_array().unwrap() {
        let pairs: Vec<(String, String)> = case["query"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
            .collect();
        let response = reqwest::Client::new()
            .get(format!("http://{api}/v1/candles"))
            .query(&pairs)
            .send()
            .await
            .unwrap();
        assert_eq!(response.status().as_u16(), case["status"]);
        let body: Value = response.json().await.unwrap();
        contracts.assert_valid("market", "CandleBatch", &body);
        assert_eq!(without_trace(body), case["body"], "{}", case["query"]);
    }
}
