// SPDX-License-Identifier: MIT
//! The instrument catalog refreshes from the venues: a local Hyperliquid
//! whose `xyz/NBIS` tick follows its mark price from 0.001 to 0.01 between
//! two listings, as in the cutover rehearsal, and a local Binance listing a
//! perpetual named in Chinese characters, which the catalog skips, and a
//! spot pair, which search finds beside the perpetual of the same symbol.
//! The served `/v1/instruments` reads the market store the refresh writes.

mod support;

use axum::{
    Json, Router,
    extract::State,
    routing::{get, post},
};
use joseph_contracts::Venue;
use joseph_market_core::{Clock, Market};
use joseph_market_engine::{
    api::{V1Options, instruments::CatalogDirectory},
    catalog::{CatalogRefresher, LISTING_TTL_MS, Refreshed, StoreSink},
    router_with,
};
use joseph_market_feeds::listings::{BinanceListing, HyperliquidListing, VenueListing};
use joseph_market_store::{InstrumentCatalog, SqlStore};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, atomic::Ordering},
};
use support::{NOW_MS, ScriptedProvider, TestClock, serve};

/// Mark price of `xyz:NBIS` the mock venue reports.
type Mark = Arc<Mutex<&'static str>>;

/// Answers Hyperliquid `POST /info`: BTC on the main dex and NBIS on the
/// `xyz` builder dex at the current mark.
async fn info(State(mark): State<Mark>, Json(body): Json<Value>) -> Json<Value> {
    let mark = *mark.lock().unwrap();
    Json(match (body["type"].as_str(), body["dex"].as_str()) {
        (Some("metaAndAssetCtxs"), None) => json!([
            {"universe": [{"name": "BTC", "szDecimals": 5, "maxLeverage": 40}]},
            [{"markPx": "59780.5"}]
        ]),
        (Some("metaAndAssetCtxs"), Some("xyz")) => json!([
            {"collateralToken": 0, "universe": [
                {"name": "xyz:NBIS", "szDecimals": 2, "maxLeverage": 10}
            ]},
            [{"markPx": mark}]
        ]),
        (Some("perpDexs"), _) => json!([null, {"name": "xyz"}]),
        (Some("perpCategories"), _) => json!([["xyz:NBIS", "stocks"]]),
        _ => json!(null),
    })
}

/// Answers Binance `exchangeInfo` with a valid and a Chinese-named perpetual.
async fn exchange_info() -> Json<Value> {
    let symbol = |name: &str, base: &str| {
        json!({"symbol": name, "contractType": "PERPETUAL", "status": "TRADING",
               "baseAsset": base, "quoteAsset": "USDT", "marginAsset": "USDT",
               "underlyingType": "COIN", "filters": [
                   {"filterType": "PRICE_FILTER", "tickSize": "0.10"},
                   {"filterType": "LOT_SIZE", "stepSize": "0.001", "minQty": "0.001"}]})
    };
    Json(json!({"symbols": [symbol("BTCUSDT", "BTC"), symbol("龙虾USDT", "龙虾")]}))
}

/// Answers the Binance spot `exchangeInfo` with one pair.
async fn spot_exchange_info() -> Json<Value> {
    Json(json!({"symbols": [{
        "symbol": "BTCUSDT", "status": "TRADING", "baseAsset": "BTC", "quoteAsset": "USDT",
        "filters": [
            {"filterType": "PRICE_FILTER", "tickSize": "0.01000000"},
            {"filterType": "LOT_SIZE", "stepSize": "0.00001000", "minQty": "0.00001000",
             "maxQty": "9000.00000000"},
            {"filterType": "NOTIONAL", "minNotional": "5.00000000"}]}]}))
}

/// Answers Binance `fundingInfo` with no adjusted symbol.
async fn funding_info() -> Json<Value> {
    Json(json!([]))
}

/// Returns the instruments the service lists for `venue`.
async fn listed(base: &str, venue: &str) -> Vec<Value> {
    let body: Value = reqwest::get(format!("{base}/v1/instruments?venue={venue}"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    body["instruments"].as_array().unwrap().clone()
}

/// Serves each refreshed listing, keeps refreshing on the Python cadence
/// and skips IDs outside the contract alphabet.
#[tokio::test]
async fn refreshes_the_served_catalog_from_the_venues() {
    let mark: Mark = Arc::new(Mutex::new("99.5"));
    let (venue, _) = serve(
        Router::new()
            .route("/info", post(info))
            .route("/fapi/v1/exchangeInfo", get(exchange_info))
            .route("/fapi/v1/fundingInfo", get(funding_info))
            .route("/api/v3/exchangeInfo", get(spot_exchange_info))
            .with_state(mark.clone()),
    )
    .await;
    let clock = TestClock::at(NOW_MS);
    let clock_port: Arc<dyn Clock> = clock.clone();
    let store = Arc::new(SqlStore::connect("sqlite::memory:").await.unwrap());
    store.migrate().await.unwrap();
    let catalog: Arc<dyn InstrumentCatalog> = store.clone();
    let origin = format!("http://{venue}");
    let sources: Vec<Arc<dyn VenueListing>> = vec![
        Arc::new(
            BinanceListing::new(origin.clone(), clock_port.clone())
                .unwrap()
                .with_spot_origin(origin.clone()),
        ),
        Arc::new(HyperliquidListing::new(origin, clock_port.clone()).unwrap()),
    ];
    let refresher = CatalogRefresher::new(
        sources,
        Arc::new(StoreSink(catalog.clone())),
        clock_port.clone(),
    );
    let options = V1Options {
        venues: vec![Venue::Binance, Venue::Hyperliquid],
        instruments: Arc::new(CatalogDirectory::new(catalog)),
        ..V1Options::default()
    };
    let market = Market::new(Arc::new(ScriptedProvider::default()), clock_port.clone());
    let (api, _) = serve(router_with(
        market,
        clock_port,
        PathBuf::new(),
        false,
        options,
    ))
    .await;
    let base = format!("http://{api}");

    let outcome = refresher.refresh_due().await;
    assert!(outcome.contains(&(
        Venue::Binance,
        Refreshed::Listed {
            rows: 2,
            skipped: vec!["binance:perp:龙虾USDT".into()]
        }
    )));
    let binance = listed(&base, "binance").await;
    assert_eq!(binance.len(), 2);
    let perp = binance
        .iter()
        .find(|row| row["instrument_id"] == "binance:perp:BTCUSDT")
        .unwrap();
    assert_eq!(perp["tick_size"], "0.1");
    // Search finds the spot pair, which streams but had no listing.
    let found: Value = reqwest::get(format!(
        "{base}/v1/instruments?venue=binance&market_type=spot&q=btc"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    let spot = &found["instruments"][0];
    assert_eq!(spot["instrument_id"], "binance:spot:BTCUSDT");
    assert_eq!(spot["min_notional"], "5");
    assert_eq!(found["instruments"].as_array().unwrap().len(), 1);
    let nbis = |rows: Vec<Value>| {
        rows.into_iter()
            .find(|row| row["instrument_id"] == "hyperliquid:perp:xyz/NBIS")
            .unwrap()
    };
    let first = nbis(listed(&base, "hyperliquid").await);
    assert_eq!(first["tick_size"], "0.001");
    assert_eq!(first["asset_class"], "EQUITY");

    // Within the five-minute cache nothing is listed again.
    *mark.lock().unwrap() = "105.25";
    clock.0.store(NOW_MS + LISTING_TTL_MS, Ordering::SeqCst);
    assert!(refresher.refresh_due().await.is_empty());
    assert_eq!(
        nbis(listed(&base, "hyperliquid").await)["tick_size"],
        "0.001"
    );

    clock.0.store(NOW_MS + LISTING_TTL_MS + 1, Ordering::SeqCst);
    assert_eq!(refresher.refresh_due().await.len(), 2);
    let second = nbis(listed(&base, "hyperliquid").await);
    assert_eq!(second["tick_size"], "0.01");
    assert_eq!(second["as_of_ms"], NOW_MS + LISTING_TTL_MS + 1);
}
