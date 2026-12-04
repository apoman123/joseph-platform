// SPDX-License-Identifier: AGPL-3.0-only
//! Exercises pagination, provenance and API error handling through local HTTP.

use axum::{
    Json, Router,
    extract::Query,
    http::{HeaderMap, StatusCode},
    routing::get,
};
use joseph_candles_client::{CandleRequest, CandlesClient, ClientError};
use serde_json::{Value, json};
use std::{collections::HashMap, time::Duration};
use tokio::{net::TcpListener, task::JoinHandle};

/// Returns a mock v1 page with optional fields omitted as allowed by the schema.
async fn candles(
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> (StatusCode, Json<Value>) {
    assert_eq!(headers["authorization"], "Bearer fixture-token");
    let instrument = &query["instrument_id"];
    if instrument == "nasdaq:stock:UNKNOWN" {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({"code": "NOT_FOUND", "message": "unknown instrument"})),
        );
    }
    assert_eq!(query["tf"], "1h");
    let paged = query.contains_key("to_ms");
    let (limit, starts) = if paged {
        assert_eq!(query["to_ms"], "10800000");
        (1, vec![7_200_000])
    } else {
        (4, vec![10_800_000, 14_400_000, 18_000_000])
    };
    assert_eq!(query["limit"], limit.to_string());
    let bars: Vec<_> = starts
        .into_iter()
        .map(|start_ms| {
            json!({
                "instrument_id": instrument, "timeframe": "1h", "start_ms": start_ms,
                "end_ms": start_ms + 3_600_000, "open": "94.125", "high": "98.125",
                "low": "93.25", "close": "94.5", "base_volume": "1000.125",
                "is_final": start_ms < 18_000_000, "revision": 0,
                "received_at_ms": 19_000_000, "source": "alpaca.iex",
                "feed_state": "POLL"
            })
        })
        .collect();
    let epoch = if paged && instrument == "nasdaq:stock:CHANGED" {
        18_900_000
    } else {
        18_000_000
    };
    (
        StatusCode::OK,
        Json(json!({
            "schema_version": 1, "instrument_id": instrument, "timeframe": "1h",
            "candles": bars, "feed_state": "POLL", "source": "alpaca.iex",
            "as_of_ms": 19_000_000, "complete": true, "gaps": [],
            "price_adjustment": "SPLIT", "price_adjustment_epoch_ms": epoch
        })),
    )
}

/// Starts a mock Market API on loopback with a client and shutdown task.
async fn setup() -> (CandlesClient, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route("/v1/candles", get(candles));
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let client =
        CandlesClient::new(&origin, Some("fixture-token"), Duration::from_secs(2)).unwrap();
    (client, server)
}

/// Requests three confirmed hourly bars for the supplied test symbol.
fn request(symbol: &str) -> CandleRequest {
    CandleRequest {
        instrument_id: format!("nasdaq:stock:{symbol}"),
        timeframe: "1h".into(),
        count: 3,
        to_ms: None,
        include_open: false,
    }
}

/// Pages through a short first page, excluding the open bar and preserving decimals.
#[tokio::test]
async fn reads_exact_closed_prices_and_retains_batch_order() {
    let (client, server) = setup().await;
    let mut results = client
        .batch(&[request("UNKNOWN"), request("AAPL")])
        .await
        .into_iter();
    assert!(matches!(
        results.next().unwrap(),
        Err(ClientError::Http { status: 404, code, .. }) if code == "NOT_FOUND"
    ));
    let data = results.next().unwrap().unwrap();
    assert_eq!(
        data.candles
            .iter()
            .map(|bar| bar.start_ms)
            .collect::<Vec<_>>(),
        [7_200_000, 10_800_000, 14_400_000]
    );
    assert!(data.candles.iter().all(|bar| bar.is_final));
    assert_eq!(data.candles[0].open.to_string(), "94.125");
    assert_eq!(data.price_adjustment_epoch_ms, Some(18_000_000));
    server.abort();
}

/// Detects an adjustment refresh between pages instead of joining price bases.
#[tokio::test]
async fn rejects_adjustment_epoch_changes() {
    let (client, server) = setup().await;
    assert!(matches!(
        client.candles(&request("CHANGED")).await,
        Err(ClientError::HistoryChanged)
    ));
    server.abort();
}
