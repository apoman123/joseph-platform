// SPDX-License-Identifier: MIT
//! The engine-level vector the Python service pins in
//! `test_recorded_trades.py::test_archivable_seconds_from_recorded_bitget_fills`:
//! the recorded Bitget fills-history capture (pinned in 9a18d194, identical
//! to the Python fixture), folded through the feeds Bitget parser into
//! `joseph_market_core::recorded::archivable_seconds`.
//!
//! The crate's fill parser (`Fill::keyed_trade`, `sort_fills`,
//! `parse_fills`) is private to `joseph-market-feeds`, so the engine reaches
//! it through the public `TradePort::trade_history`: the mock serves the
//! capture's rows exactly as the Bitget fills-history endpoint does.

mod support;

use std::{str::FromStr, sync::Arc};

use axum::{
    Json, Router,
    extract::{Query, State},
    routing::get,
};
use joseph_contracts::{Instrument, Source, Transport, Venue};
use joseph_market_core::{recorded, seconds::TradePort, trades::TradeCoverage};
use joseph_market_feeds::{Bitget, BitgetEndpoints};
use rust_decimal::Decimal;
use serde::Deserialize;
use serde_json::{Value, json};
use support::{TestClock, serve};

/// One hour after the capture's newest trade: the adapter's 90-day reach
/// still covers the capture.
const CLOCK_MS: u64 = 1_795_352_268_172;

/// The recorded fills-history capture.
const CAPTURE: &str = include_str!("../../market-feeds/fixtures/bitget/fills_history.json");

/// `fills-history` query of the mock.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FillsQuery {
    /// Venue symbol.
    symbol: String,
    /// Product line of the perpetuals.
    product_type: String,
    /// Inclusive start in epoch milliseconds.
    start_time: u64,
    /// Inclusive end in epoch milliseconds.
    end_time: u64,
    /// Page size.
    limit: usize,
    /// Paging bound below the smallest served trade ID.
    id_less_than: Option<u64>,
}

/// Serves the capture's rows of `[startTime, endTime]`, newest first, as
/// the Bitget fills-history endpoint does.
async fn fills_history(
    State(rows): State<Arc<Vec<Value>>>,
    Query(query): Query<FillsQuery>,
) -> Json<Value> {
    assert_eq!(query.symbol, "BTCUSDT");
    assert_eq!(query.product_type, "USDT-FUTURES");
    let served: Vec<Value> = rows
        .iter()
        .rev()
        .filter(|row| {
            let ts: u64 = row["ts"].as_str().unwrap().parse().unwrap();
            query.start_time <= ts && ts <= query.end_time
        })
        .filter(|row| {
            let id: u64 = row["tradeId"].as_str().unwrap().parse().unwrap();
            query
                .id_less_than
                .is_none_or(|id_less_than| id < id_less_than)
        })
        .take(query.limit)
        .cloned()
        .collect();
    Json(json!({"code": "00000", "msg": "success", "data": served}))
}

/// Recorded fills fold into complete 1s aggregates with true sides (Python's
/// `test_archivable_seconds_from_recorded_bitget_fills`).
#[tokio::test]
async fn archivable_seconds_from_recorded_bitget_fills() {
    let capture: Value = serde_json::from_str(CAPTURE).unwrap();
    let rows: Vec<Value> = capture["data"].as_array().unwrap().to_vec();
    let stamps: Vec<u64> = rows
        .iter()
        .map(|row| row["ts"].as_str().unwrap().parse().unwrap())
        .collect();
    let first = stamps.iter().copied().min().unwrap();
    let last = stamps.iter().copied().max().unwrap();
    let (addr, _server) = serve(
        Router::new()
            .route("/api/v2/mix/market/fills-history", get(fills_history))
            .with_state(Arc::new(rows.clone())),
    )
    .await;
    let bitget = Bitget::new(
        BitgetEndpoints {
            rest: format!("http://{addr}"),
            ws: format!("ws://{addr}/v2/ws/public"),
        },
        TestClock::at(CLOCK_MS),
    )
    .unwrap();
    let instrument: Instrument = "bitget:perp:BTCUSDT".parse().unwrap();
    // The capture fits one page: the coverage spans the requested range
    // `[first, last + 2 s)`, as Python's test builds it.
    let coverage = bitget
        .trade_history(&instrument, first, last + 2_000, 5)
        .await
        .unwrap();
    assert_eq!(coverage.from_ms, first);
    assert_eq!(coverage.to_ms, last + 2_000);
    let source = Source::new(Venue::Bitget, Transport::TradesRest);
    let (bars, window) = recorded::archivable_seconds(&coverage, &instrument, source, 1);
    assert_eq!(window, recorded::whole_seconds(first, last + 2_000));
    let (window_start, window_end) = window.unwrap();
    assert!(!bars.is_empty());
    assert!(bars.iter().all(recorded::archivable));
    assert!(
        bars.iter()
            .all(|bar| window_start <= bar.start_ms && bar.end_ms <= window_end)
    );
    // The sums of the capture's own rows (Python's vectors).
    let inside: Vec<(u64, Decimal, bool)> = rows
        .iter()
        .map(|row| {
            let ts: u64 = row["ts"].as_str().unwrap().parse().unwrap();
            let size = Decimal::from_str(row["size"].as_str().unwrap()).unwrap();
            let buy = row["side"].as_str().unwrap() == "Buy";
            (ts, size, buy)
        })
        .collect();
    let expected_volume: Decimal = inside
        .iter()
        .filter(|(ts, _, _)| *ts >= window_start)
        .map(|(_, size, _)| *size)
        .sum();
    let expected_taker: Decimal = inside
        .iter()
        .filter(|(ts, _, buy)| *ts >= window_start && *buy)
        .map(|(_, size, _)| *size)
        .sum();
    assert_eq!(
        bars.iter().map(|bar| bar.base_volume).sum::<Decimal>(),
        expected_volume
    );
    assert_eq!(
        bars.iter()
            .filter_map(|bar| bar.taker_buy_base_volume)
            .sum::<Decimal>(),
        expected_taker
    );
    // An empty coverage proves nothing (Python's vector).
    let empty = TradeCoverage {
        trades: Vec::new(),
        from_ms: first,
        to_ms: first + 10,
    };
    assert_eq!(
        recorded::archivable_seconds(
            &empty,
            &instrument,
            Source::new(Venue::Bitget, Transport::TradesRest),
            0,
        ),
        (Vec::new(), None)
    );
}
