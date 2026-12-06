// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Parity tests of the DEMO venue (`mock`): the Rust service answers the
//! request cases of `fixtures/v1/demo-venue.json`, recorded from the Python
//! service at fixed clocks (`tools/market_v1_goldens.py`), with the same
//! status and body, and its bodies validate against the contract schemas.
//!
//! Known, documented differences: the Rust venue does not advertise the
//! seconds, `10m` and `45m` timeframes or public trades, which this service
//! does not serve yet.

mod support;

use futures_util::StreamExt;
use joseph_market_core::{BookSettings, Market, Series};
use joseph_market_engine::{
    api::{
        V1Options, instruments::StaticDirectory, snapshot::SnapshotPort, venues::VenueStatusPort,
    },
    demo::{self, DemoVenue},
    router_with,
};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::{Contracts, TestClock, serve};

/// Contract definition of each route's success body.
fn definition(path: &str) -> &'static str {
    match path {
        "/v1/venues" => "VenueStatusList",
        "/v1/instruments" => "InstrumentList",
        "/v1/candles" => "CandleBatch",
        "/v1/market/snapshot" => "MarketSnapshot",
        "/v1/market/orderbook" => "OrderBook",
        other => panic!("no definition for {other}"),
    }
}

/// Serves the DEMO venue as `main.rs` configures it, at `now_ms`.
async fn start(now_ms: u64) -> String {
    let clock = TestClock::at(now_ms);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        instruments: Arc::new(StaticDirectory::new(venue.listings(now_ms))),
        snapshots: Some(venue.clone() as Arc<dyn SnapshotPort>),
        venue_status: vec![venue.clone() as Arc<dyn VenueStatusPort>],
        ..V1Options::default()
    };
    let market =
        Market::new(venue.clone(), clock.clone()).with_books(venue, BookSettings::default());
    let (addr, _) = serve(router_with(market, clock, PathBuf::new(), true, options)).await;
    format!("http://{addr}")
}

/// Replays every golden case at each recorded clock.
#[tokio::test]
async fn demo_venue_matches_python_goldens() {
    let path = format!("{}/fixtures/v1/demo-venue.json", env!("CARGO_MANIFEST_DIR"));
    let goldens: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let contracts = Contracts::load();
    let client = reqwest::Client::new();
    for (clock, document) in goldens.as_object().unwrap() {
        let base = start(document["now_ms"].as_u64().unwrap()).await;
        for case in document["cases"].as_array().unwrap() {
            let route = case["path"].as_str().unwrap();
            let pairs: Vec<(String, String)> = case["query"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(key, value)| (key.clone(), value.as_str().unwrap().to_owned()))
                .collect();
            let response = client
                .get(format!("{base}{route}"))
                .query(&pairs)
                .send()
                .await
                .unwrap();
            let status = response.status().as_u16();
            let body: Value = response.json().await.unwrap();
            let label = format!("{clock} {route} {}", case["query"]);
            assert_eq!(status, case["status"], "{label}: {body}");
            contracts.assert_valid("market", definition(route), &body);
            assert_eq!(body, case["body"], "{label}");
        }
    }
}

/// Streams the live bar and then the closed bar at its boundary.
#[tokio::test]
async fn demo_stream_closes_bars_on_the_clock() {
    let start_ms = 1_795_538_820_000;
    let clock = TestClock::at(start_ms + 5_000);
    let venue = Arc::new(DemoVenue::new(clock.clone(), Duration::from_millis(5)));
    let market = Market::new(venue.clone(), clock.clone());
    let series = Series {
        instrument: "mock:perp:BTCUSD".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::Minute,
    };
    let mut stream = market.subscribe(series).unwrap();
    // The feed first repairs the previous closed bar, then goes live.
    let mut live = stream.next().await.unwrap().unwrap();
    while live.is_final {
        assert!(live.start_ms < start_ms);
        live = stream.next().await.unwrap().unwrap();
    }
    assert_eq!(live.start_ms, start_ms);
    clock
        .0
        .store(start_ms + 61_000, std::sync::atomic::Ordering::SeqCst);
    let mut closed = None;
    while let Some(update) = stream.next().await {
        let candle = update.unwrap();
        if candle.is_final {
            closed = Some(candle);
            break;
        }
    }
    let closed = closed.unwrap();
    assert_eq!(closed.start_ms, start_ms);
    let expected = venue
        .bar(
            &closed.instrument_id,
            closed.timeframe,
            start_ms,
            start_ms + 61_000,
        )
        .unwrap()
        .unwrap();
    assert_eq!(closed, expected);
    assert_eq!(closed.source.to_string(), "mock");
}

/// Streams DEMO seconds bars folded from the synthetic trades, each final
/// bar equal to the history the venue serves for it afterwards.
#[tokio::test]
async fn demo_streams_seconds_bars_from_trades() {
    let start_ms = 1_795_538_820_000;
    let clock = TestClock::at(start_ms + 20_500);
    let venue = Arc::new(DemoVenue::new(clock.clone(), Duration::from_millis(5)));
    let market = Market::new(venue.clone(), clock.clone());
    let series = Series {
        instrument: "mock:perp:BTCUSD".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::FiveSeconds,
    };
    let mut stream = market.subscribe(series).unwrap();
    let first = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(first.source.to_string(), "mock.trades");
    clock
        .0
        .store(start_ms + 31_000, std::sync::atomic::Ordering::SeqCst);
    let mut finals = Vec::new();
    while finals.len() < 2 {
        let bar = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if bar.is_final && bar.start_ms >= start_ms + 20_000 {
            finals.push(bar);
        }
    }
    for bar in finals {
        let history = venue
            .candles(
                &bar.instrument_id,
                bar.timeframe,
                bar.start_ms,
                bar.end_ms,
                None,
                start_ms + 31_000,
            )
            .unwrap();
        assert_eq!(history[0].close, bar.close);
        assert_eq!(history[0].base_volume, bar.base_volume);
        assert_eq!(history[0].taker_buy_base_volume, bar.taker_buy_base_volume);
        assert_eq!(history[0].source.to_string(), "mock.trades");
    }
}
