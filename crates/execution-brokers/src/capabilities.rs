// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Documented trading capabilities of the securities brokers (port of
//! `adapters/brokers/capabilities.py`).
//!
//! Values follow each broker's official API documentation (verified for
//! `ib_async` 2.1 / TWS API 10.x and Shioaji 1.7) and describe cash
//! accounts: no leverage, no margin modes, long-only unless short selling
//! is explicitly configured for an IBKR margin account.

use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::enums::{OrderType, TimeInForce, TradingStatus};

/// Why Cathay is fail-closed.
pub const CATHAY_AWAITING_SDK: &str = "Awaiting the Cathay API SDK/spec (available only through a \
     Cathay representative): Cathay Securities publishes no developer API, so this broker is \
     fail-closed and sends nothing.";

/// Returns `values` as owned strings.
fn owned(values: &[&str]) -> Vec<String> {
    values.iter().map(|v| (*v).to_owned()).collect()
}

/// Returns the capabilities shared by every broker entry for `venue`
/// with `status`: one-way cash positions, no margin modes, no batches.
fn broker(venue: &str, status: TradingStatus) -> TradingCapabilities {
    let mut caps = TradingCapabilities::full(venue, status);
    caps.native_reduce_only = false;
    caps.native_oco = false;
    caps.batch = false;
    caps.position_modes = owned(&["ONE_WAY"]);
    caps.margin_modes = Vec::new();
    caps
}

/// Returns Interactive Brokers capabilities (US stocks and ETFs), status
/// `AVAILABLE` (adapters downgrade it); `short_selling` marks a margin
/// account allowed to short and `simulation` the IBKR paper account.
pub fn ibkr(short_selling: bool, simulation: bool) -> TradingCapabilities {
    let mut caps = broker("ibkr", TradingStatus::Available);
    caps.order_types = vec![
        OrderType::Market,
        OrderType::Limit,
        OrderType::StopMarket,
        OrderType::StopLimit,
    ];
    caps.time_in_force = vec![TimeInForce::Day, TimeInForce::Gtc, TimeInForce::Ioc];
    caps.native_stop_loss = true;
    caps.native_take_profit = true;
    caps.amend = true;
    caps.client_order_id = true;
    caps.query_by_client_id = true;
    caps.notes = owned(&[
        "Interactive Brokers through IB Gateway/TWS (ib_async): SMART routing with the listing \
         exchange as primaryExchange; client order id in orderRef; stop orders are held by IBKR.",
        "Outside-RTH applies to limit and stop-limit orders; IBKR queues DAY market orders placed \
         while closed for the open.",
    ]);
    caps.tradable_venues = owned(&["nasdaq", "nyse", "cboe"]);
    caps.cash_account = !short_selling;
    caps.short_selling = short_selling;
    caps.outside_rth = true;
    caps.odd_lot = false;
    caps.queue_market_when_closed = true;
    caps.simulation = simulation;
    caps.currencies = owned(&["USD"]);
    caps
}

/// Returns SinoPac Shioaji capabilities (TWSE and TPEx listings), status
/// `AVAILABLE` (adapters downgrade it); `simulation` is Shioaji
/// simulation mode.
pub fn sinopac(simulation: bool) -> TradingCapabilities {
    let mut caps = broker("sinopac", TradingStatus::Available);
    caps.order_types = vec![OrderType::Market, OrderType::Limit];
    caps.time_in_force = vec![TimeInForce::Day, TimeInForce::Ioc, TimeInForce::Fok];
    caps.native_stop_loss = false;
    caps.native_take_profit = false;
    caps.amend = true;
    caps.client_order_id = false;
    caps.query_by_client_id = true;
    caps.notes = owned(&[
        "SinoPac Shioaji: stock orders with price_type LMT/MKT, order_type ROD (DAY)/IOC/FOK, \
         order_lot Common (board lots of 1000 shares) or IntradayOdd (1-999 shares, limit ROD \
         only), order_cond Cash.",
        "Shioaji keeps no client order id; Joseph tags orders with a 6-character custom_field \
         and tracks the trade id. Stop orders and brackets are not available.",
        "Deal reports carry no fees: commission (0.1425% maximum) and transaction tax (0.3% \
         stocks, 0.1% ETFs) are estimated.",
        "TWSE codes resolve in Shioaji's Stocks.TSE contracts and TPEx codes in Stocks.OTC; \
         emerging-board (OES) stocks are not routed.",
    ]);
    caps.tradable_venues = owned(&["twse", "tpex"]);
    caps.cash_account = true;
    caps.short_selling = false;
    caps.outside_rth = false;
    caps.odd_lot = true;
    caps.queue_market_when_closed = false;
    caps.simulation = simulation;
    caps.currencies = owned(&["TWD"]);
    caps
}

/// Returns the Cathay Securities entry (TWSE, TPEx; fail-closed): no
/// order types or time-in-force values, so nothing can be routed to it.
pub fn cathay() -> TradingCapabilities {
    let mut caps = broker("cathay", TradingStatus::TradingUnavailable);
    caps.order_types = Vec::new();
    caps.time_in_force = Vec::new();
    caps.native_stop_loss = false;
    caps.native_take_profit = false;
    caps.amend = false;
    caps.client_order_id = false;
    caps.query_by_client_id = false;
    caps.notes = Vec::new();
    caps.tradable_venues = owned(&["twse", "tpex"]);
    caps.cash_account = true;
    caps.short_selling = false;
    caps.outside_rth = false;
    caps.odd_lot = false;
    caps.queue_market_when_closed = false;
    caps.simulation = false;
    caps.currencies = owned(&["TWD"]);
    caps
}
