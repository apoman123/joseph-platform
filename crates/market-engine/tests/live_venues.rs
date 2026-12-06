// SPDX-License-Identifier: MIT
//! `/v1/venues` lists the enabled live venues as the Python service does:
//! the Python adapters' recorded descriptions
//! (`fixtures/v1/venue-capabilities.json`, `tools/market_v1_goldens.py`)
//! with the market types and timeframes the Rust adapters serve, and each
//! venue's observed feed health. Nothing here contacts a venue: the
//! adapters' capabilities are static, and the health scenario points one
//! adapter at a closed local port.

mod support;

use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{
    HistoryQuery, Market, MarketDataPort, MarketRouter, Series, aggregate::Aggregated,
};
use joseph_market_engine::{
    api::{V1Options, venues::VenueStatusPort},
    router_with,
    venue_status::{LiveVenue, Tracked, VenueHealth},
};
use joseph_market_feeds::{
    Binance, BinanceEndpoints, Bybit, BybitEndpoints, Coinbase, CoinbaseEndpoints, Hyperliquid,
    HyperliquidEndpoints, Kraken, KrakenEndpoints, Okx, OkxEndpoints,
};
use serde_json::Value;
use std::{path::PathBuf, sync::Arc, time::Duration};
use support::{Contracts, NOW_MS, TestClock, serve};

/// A venue's health with its routed market types.
type Routed = (Arc<VenueHealth>, Vec<MarketType>);

/// Python's recorded description of `venue`.
fn python(venue: &str) -> Value {
    let records: Vec<Value> =
        serde_json::from_str(include_str!("../fixtures/v1/venue-capabilities.json")).unwrap();
    records
        .into_iter()
        .find(|record| record["venue"] == venue)
        .unwrap()
}

/// Returns the minute-and-above timeframes of a capabilities `field`.
fn minutes(field: &Value) -> Vec<String> {
    field
        .as_array()
        .unwrap()
        .iter()
        .map(|tf| tf.as_str().unwrap().to_owned())
        .filter(|tf| !tf.ends_with('s'))
        .collect()
}

/// Routes the six default venues with their default (unused) endpoints,
/// except Coinbase, which points at `coinbase`; returns the router and each
/// venue's health and market types.
fn default_venues(clock: Arc<TestClock>, coinbase: String) -> (MarketRouter, Vec<Routed>) {
    let clock: Arc<dyn joseph_market_core::Clock> = clock;
    let routes: Vec<(Venue, Vec<MarketType>, Arc<dyn MarketDataPort>)> = vec![
        (
            Venue::Binance,
            vec![MarketType::Spot, MarketType::Perp],
            Arc::new(Binance::new(BinanceEndpoints::default(), clock.clone()).unwrap()),
        ),
        (
            Venue::Bybit,
            vec![MarketType::Spot, MarketType::Perp],
            Arc::new(Bybit::new(BybitEndpoints::default(), clock.clone()).unwrap()),
        ),
        (
            Venue::Okx,
            vec![MarketType::Spot, MarketType::Perp],
            Arc::new(Okx::new(OkxEndpoints::default(), clock.clone()).unwrap()),
        ),
        (
            Venue::Coinbase,
            vec![MarketType::Spot],
            Arc::new(
                Coinbase::new(
                    CoinbaseEndpoints { rest: coinbase },
                    clock.clone(),
                    Duration::from_secs(5),
                )
                .unwrap(),
            ),
        ),
        (
            Venue::Kraken,
            vec![MarketType::Spot],
            Arc::new(Kraken::new(KrakenEndpoints::default(), clock.clone()).unwrap()),
        ),
        (
            Venue::Hyperliquid,
            vec![MarketType::Perp],
            Arc::new(Hyperliquid::new(HyperliquidEndpoints::default(), clock.clone()).unwrap()),
        ),
    ];
    let mut router = MarketRouter::new();
    let mut healths = Vec::new();
    for (venue, market_types, provider) in routes {
        let health = Arc::new(VenueHealth::new(venue, clock.clone(), 30_000));
        for market_type in &market_types {
            let tracked = Arc::new(Tracked::new(provider.clone(), health.clone()));
            router = router.route(venue, *market_type, tracked);
        }
        healths.push((health, market_types));
    }
    (router, healths)
}

/// Lists the six default venues with Python's descriptions, the routed
/// market types, the same folded timeframes and notes as Python, and
/// health that reports a failed REST call.
#[tokio::test]
async fn lists_the_enabled_live_venues() {
    let clock = TestClock::at(NOW_MS);
    // A port that refuses connections: Coinbase history fails at once.
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let coinbase = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let (router, healths) = default_venues(clock.clone(), coinbase);
    let router: Arc<dyn MarketDataPort> = Arc::new(router);
    let statuses: Vec<Arc<dyn VenueStatusPort>> = healths
        .into_iter()
        .map(|(health, market_types)| {
            Arc::new(
                LiveVenue::new(health, market_types, router.clone())
                    .unwrap()
                    .with_book(true),
            ) as Arc<dyn VenueStatusPort>
        })
        .collect();
    let options = V1Options {
        venues: statuses.iter().map(|status| status.venue()).collect(),
        venue_status: statuses,
        ..V1Options::default()
    };
    let provider: Arc<dyn MarketDataPort> = Arc::new(Aggregated::new(router, clock.clone()));
    let market = Market::new(provider, clock.clone());
    let series = Series {
        instrument: "coinbase:spot:BTC-USD".parse().unwrap(),
        timeframe: joseph_contracts::Timeframe::FourHours,
    };
    assert!(
        market
            .history(series.clone(), HistoryQuery::default())
            .await
            .is_err()
    );
    let (addr, _) = serve(router_with(market, clock, PathBuf::new(), false, options)).await;
    let body: Value = reqwest::get(format!("http://{addr}/v1/venues"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    Contracts::load().assert_valid("market", "VenueStatusList", &body);
    let venues = body["venues"].as_array().unwrap();
    let names: Vec<&str> = venues
        .iter()
        .map(|venue| venue["capabilities"]["venue"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "binance",
            "bybit",
            "okx",
            "coinbase",
            "kraken",
            "hyperliquid"
        ]
    );
    for venue in venues {
        let rust = &venue["capabilities"];
        let python = python(rust["venue"].as_str().unwrap());
        let name = rust["venue"].as_str().unwrap();
        assert_eq!(rust["display_name"], python["display_name"], "{name}");
        assert_eq!(rust["docs_url"], python["docs_url"], "{name}");
        for flag in ["native_ws_book", "book_snapshot"] {
            assert_eq!(
                rust["market_data"][flag], python["market_data"][flag],
                "{name} {flag}"
            );
        }
        assert_eq!(
            rust["aggregated_timeframes"], python["aggregated_timeframes"],
            "{name}"
        );
        assert_eq!(
            minutes(&rust["timeframes"]),
            minutes(&python["timeframes"]),
            "{name}"
        );
        let note = |record: &Value| {
            record["notes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|note| {
                    note.as_str()
                        .unwrap()
                        .starts_with("Aggregated by the engine")
                })
                .cloned()
        };
        assert_eq!(note(rust), note(&python), "{name}");
    }
    let coinbase = &venues[3];
    assert_eq!(coinbase["capabilities"]["market_types"][0], "spot");
    assert_eq!(
        coinbase["capabilities"]["market_data"]["native_ws_candles"],
        false
    );
    assert_eq!(coinbase["health"]["state"], "DEGRADED");
    assert_eq!(coinbase["health"]["last_error"], "venue data unavailable");
    assert_eq!(
        venues[0]["capabilities"]["market_types"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(venues[0]["health"]["state"], "DEGRADED");
    assert_eq!(venues[0]["health"]["last_error"], Value::Null);
}
