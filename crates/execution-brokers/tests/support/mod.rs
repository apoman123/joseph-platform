// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Shared helpers of the broker tests: the golden vectors, venue requests,
//! a manual clock, a market with the US and Taiwan fixtures, a mock TWS
//! server and a fake Shioaji sidecar. Nothing here reaches a real broker.

#![allow(dead_code)]

pub mod fake_sidecar;
pub mod mock_tws;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use joseph_execution_brokers::sinopac::bridge::{Launcher, Pipes};
use joseph_execution_core::demo_market::DemoMarket;
use joseph_execution_core::domain::market::InstrumentMeta;
use joseph_execution_core::enums::{
    AssetClass, InstrumentStatus, MarginMode, OrderSide, OrderType, TimeInForce,
};
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{Clock, MarketData, VenueOrderRequest};
use rust_decimal::Decimal;
use serde_json::Value;

/// 2026-11-23 10:00 New York, in epoch milliseconds.
pub const NEW_YORK_MONDAY_10: i64 = 1_795_446_000_000;
/// 2026-11-23 10:00 Taipei, in epoch milliseconds.
pub const TAIPEI_MONDAY_10: i64 = 1_795_399_200_000;
/// AAPL on Nasdaq.
pub const AAPL: &str = "nasdaq:stock:AAPL";
/// SPY on NYSE Arca.
pub const SPY: &str = "nyse:etf:SPY";
/// GOVT on Cboe BZX.
pub const GOVT: &str = "cboe:etf:GOVT";
/// TSMC on TWSE.
pub const TSMC: &str = "twse:stock:2330";
/// Yuanta 50 on TWSE.
pub const YUANTA_50: &str = "twse:etf:0050";
/// GlobalWafers on TPEx.
pub const GLOBALWAFERS: &str = "tpex:stock:6488";
/// Yuanta US 20-year bond ETF on TPEx.
pub const YUANTA_US20: &str = "tpex:etf:00679B";

/// Returns the repository root.
pub fn repository_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("the crate is inside the repository")
}

/// Returns the golden vectors (parsed once).
pub fn golden() -> &'static Value {
    static GOLDEN: OnceLock<Value> = OnceLock::new();
    GOLDEN.get_or_init(|| {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/broker-goldens.json");
        let text = std::fs::read_to_string(path).expect("the golden fixture exists");
        serde_json::from_str(&text).expect("the golden fixture is JSON")
    })
}

/// Parses a decimal text.
pub fn d(text: &str) -> Decimal {
    text.parse()
        .or_else(|_| Decimal::from_scientific(text))
        .expect("test decimals are valid")
}

/// Builds a venue request from its golden JSON.
pub fn request_from(value: &Value) -> VenueOrderRequest {
    let text = |key: &str| value[key].as_str().map(str::to_owned);
    VenueOrderRequest {
        account_id: "acct".to_owned(),
        instrument_id: text("instrument_id").unwrap_or_default(),
        client_order_id: text("client_order_id").unwrap_or_default(),
        side: text("side").unwrap().parse().unwrap(),
        order_type: text("order_type").unwrap().parse().unwrap(),
        quantity_base: d(&text("quantity_base").unwrap()),
        time_in_force: text("time_in_force").unwrap().parse().unwrap(),
        reduce_only: false,
        limit_price: text("limit_price").map(|t| d(&t)),
        trigger_price: text("trigger_price").map(|t| d(&t)),
        trigger_basis: None,
        leverage: Decimal::ONE,
        margin_mode: MarginMode::Isolated,
        outside_rth: value["outside_rth"].as_bool().unwrap_or(false),
    }
}

/// Returns a DAY limit buy of 10 AAPL at 190.01 for `account`.
pub fn us_request(account: &str, cid: &str) -> VenueOrderRequest {
    VenueOrderRequest {
        account_id: account.to_owned(),
        instrument_id: AAPL.to_owned(),
        client_order_id: cid.to_owned(),
        side: OrderSide::Buy,
        order_type: OrderType::Limit,
        quantity_base: Decimal::from(10),
        time_in_force: TimeInForce::Day,
        reduce_only: false,
        limit_price: Some(d("190.01")),
        trigger_price: None,
        trigger_basis: None,
        leverage: Decimal::ONE,
        margin_mode: MarginMode::Isolated,
        outside_rth: false,
    }
}

/// Returns a DAY limit buy of 2000 TSMC at 600 for `account`.
pub fn tw_request(account: &str, cid: &str) -> VenueOrderRequest {
    VenueOrderRequest {
        instrument_id: TSMC.to_owned(),
        quantity_base: Decimal::from(2000),
        limit_price: Some(Decimal::from(600)),
        ..us_request(account, cid)
    }
}

/// Returns a Joseph client id created at `now_ms` with random part `n`.
pub fn cid(now_ms: i64, n: u64) -> String {
    format!("j{now_ms:012x}{n:018x}")
}

/// Returns a clock at 10:00 New York on the Monday fixture.
pub fn clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(NEW_YORK_MONDAY_10))
}

/// Returns `meta` of a listing with `listing_exchange` and `asset_class`.
fn listing(instrument_id: &str, exchange: &str, asset_class: AssetClass) -> InstrumentMeta {
    let venue = instrument_id.split(':').next().unwrap_or_default();
    let mut meta = InstrumentMeta::new(
        instrument_id,
        venue,
        Decimal::new(1, 2),
        Decimal::ONE,
        Decimal::ONE,
        InstrumentStatus::Trading,
    );
    meta.listing_exchange = Some(exchange.to_owned());
    meta.asset_class = asset_class;
    meta
}

/// Returns a market with the US and Taiwan fixtures of the Python tests.
pub fn market() -> Arc<dyn MarketData> {
    let clock: Arc<dyn Clock> = clock();
    let market = DemoMarket::new(clock);
    for (id, exchange, class) in [
        (AAPL, "Nasdaq", AssetClass::Equity),
        (SPY, "NYSE Arca", AssetClass::Equity),
        (GOVT, "Cboe BZX", AssetClass::Equity),
        (TSMC, "TWSE", AssetClass::Equity),
        (YUANTA_50, "TWSE", AssetClass::Equity),
        (GLOBALWAFERS, "TPEx", AssetClass::Equity),
        (YUANTA_US20, "TPEx", AssetClass::Bond),
    ] {
        market.add_instrument(listing(id, exchange, class), Some(Decimal::from(100)));
    }
    Arc::new(market)
}

/// A launcher that must never run (gated adapters start nothing).
#[derive(Debug)]
pub struct NoLauncher;

impl Launcher for NoLauncher {
    /// Fails the test.
    fn launch(&self) -> std::io::Result<Pipes> {
        panic!("a gated adapter started a sidecar");
    }
}

/// Recorded log lines of the broker adapters.
pub fn log_lines() -> Arc<Mutex<Vec<String>>> {
    static LINES: OnceLock<Arc<Mutex<Vec<String>>>> = OnceLock::new();
    Arc::clone(LINES.get_or_init(|| {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        joseph_execution_brokers::log::set_sink(Arc::new(move |level: &str, message: &str| {
            sink.lock().unwrap().push(format!("{level} {message}"));
        }));
        lines
    }))
}

/// Waits up to two seconds for `condition`.
pub fn eventually(mut condition: impl FnMut() -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while std::time::Instant::now() < deadline {
        if condition() {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    condition()
}
