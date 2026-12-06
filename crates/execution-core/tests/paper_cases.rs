// SPDX-License-Identifier: MIT
//! PAPER venue simulator: crypto fills, faults and paper securities.
//!
//! Ports of the paper cases of the Python `tests/unit/test_adapters.py`,
//! of `tests/unit/test_paper_equities.py` and of the paper case of
//! `tests/unit/test_equity_failure_paths.py`, on the synchronous
//! [`TradingAdapter`] API.

mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use common::{
    AAPL, BTC, FlakyMarket, Market, TSMC, YUANTA_US20, d, new_york, taipei, xtai_sessions, ymd,
};
use joseph_execution_core::domain::accounts::paper_account_id;
use joseph_execution_core::domain::market::{
    BookView, InstrumentMeta, MarketQuote, TradingSession,
};
use joseph_execution_core::enums::{
    HealthState, MarginMode, OrderSide, OrderState, OrderType, TimeInForce,
};
use joseph_execution_core::memory::StaticMarketData;
use joseph_execution_core::paper::{FaultPlan, PaperVenue, QuoteCache};
use joseph_execution_core::ports::{MarketData, PortResult, TradingAdapter, VenueOrderRequest};
use rust_decimal::Decimal;

/// Start time of the crypto cases (the Python `ManualClock` default).
const START_MS: i64 = 1_795_000_000_000;

/// Builds a paper venue over the mock crypto market at `START_MS`.
fn crypto_setup() -> (PaperVenue, Market) {
    let market = Market::new(START_MS);
    (market.paper(), market)
}

/// Builds a venue request for client id `cid`, by default a 0.01 BTC IOC
/// market buy of account `a`.
fn crypto_req(cid: &str) -> VenueOrderRequest {
    VenueOrderRequest {
        account_id: "a".into(),
        instrument_id: BTC.into(),
        client_order_id: cid.into(),
        side: OrderSide::Buy,
        order_type: OrderType::Market,
        quantity_base: d("0.01"),
        time_in_force: TimeInForce::Ioc,
        reduce_only: false,
        limit_price: None,
        trigger_price: None,
        trigger_basis: None,
        leverage: Decimal::ONE,
        margin_mode: MarginMode::Isolated,
        outside_rth: false,
    }
}

/// Returns the crypto request for `cid` changed by `edit`.
fn crypto_req_with(cid: &str, edit: impl FnOnce(&mut VenueOrderRequest)) -> VenueOrderRequest {
    let mut req = crypto_req(cid);
    edit(&mut req);
    req
}

/// Turns `r` into a GTC limit order at `price`.
fn gtc_limit(r: &mut VenueOrderRequest, price: &str) {
    r.order_type = OrderType::Limit;
    r.limit_price = Some(d(price));
    r.time_in_force = TimeInForce::Gtc;
}

/// Fills market orders at once at the ask, as taker, opening a position.
#[test]
fn market_order_fills_at_ask_with_taker_fee() {
    let (adapter, _) = crypto_setup();
    let result = adapter.submit_order(&crypto_req("c1")).unwrap();
    assert!(result.accepted);
    assert_eq!(result.state.status, OrderState::Filled);
    assert_eq!(result.fills[0].price, d("95000.1"));
    assert_eq!(result.fills[0].liquidity, "taker");
    let positions = adapter.list_positions("a").unwrap();
    assert_eq!(positions[0].signed_qty, d("0.01"));
}

/// Returns the existing order when a client id is resubmitted.
#[test]
fn duplicate_client_id_is_deduplicated() {
    let (adapter, _) = crypto_setup();
    adapter.submit_order(&crypto_req("c1")).unwrap();
    let again = adapter.submit_order(&crypto_req("c1")).unwrap();
    assert_eq!(again.state.status, OrderState::Filled);
    assert_eq!(adapter.list_recent_fills("a", 0).unwrap().len(), 1);
}

/// Fills resting limits as maker at their price once the market crosses.
#[test]
fn limit_rests_then_fills_as_maker_on_tick() {
    let (adapter, market) = crypto_setup();
    let req = crypto_req_with("c1", |r| gtc_limit(r, "94000"));
    let result = adapter.submit_order(&req).unwrap();
    assert_eq!(result.state.status, OrderState::Acknowledged);
    assert!(result.fills.is_empty());
    assert_eq!(adapter.tick(), 0);
    market.set_mark(BTC, d("93990"));
    assert_eq!(adapter.tick(), 1);
    let state = adapter.get_order_by_client_id("a", "c1").unwrap();
    assert_eq!(state.map(|s| s.status), Some(OrderState::Filled));
    let fills = adapter.list_recent_fills("a", 0).unwrap();
    assert_eq!(fills[0].price, d("94000"));
    assert_eq!(fills[0].liquidity, "maker");
}

/// Splits a resting fill by the partial-fill fraction until it completes.
#[test]
fn partial_fills_on_tick() {
    let (adapter, market) = crypto_setup();
    adapter.faults(|f| f.partial_fill_fraction = Some(d("0.5")));
    adapter
        .submit_order(&crypto_req_with("c1", |r| {
            gtc_limit(r, "94000");
            r.quantity_base = d("0.02");
        }))
        .unwrap();
    market.set_mark(BTC, d("93000"));
    adapter.tick();
    let state = adapter
        .get_order_by_client_id("a", "c1")
        .unwrap()
        .expect("the order exists");
    assert_eq!(state.status, OrderState::PartiallyFilled);
    assert_eq!(state.filled_base, d("0.01"));
    for _ in 0..20 {
        adapter.tick();
    }
    let state = adapter
        .get_order_by_client_id("a", "c1")
        .unwrap()
        .expect("the order exists");
    assert_eq!(state.status, OrderState::Filled);
    let fills = adapter.list_recent_fills("a", 0).unwrap();
    let total: Decimal = fills.iter().map(|f| f.quantity_base).sum();
    assert_eq!(total, d("0.02"));
}

/// Triggers stops on the mark and never opens a position reduce-only.
#[test]
fn stop_triggers_and_reduce_only_is_enforced() {
    let (adapter, market) = crypto_setup();
    let lonely = adapter
        .submit_order(&crypto_req_with("r1", |r| {
            r.side = OrderSide::Sell;
            r.reduce_only = true;
        }))
        .unwrap();
    assert_eq!(lonely.state.status, OrderState::Canceled);
    adapter.submit_order(&crypto_req("open")).unwrap();
    adapter
        .submit_order(&crypto_req_with("sl", |r| {
            r.side = OrderSide::Sell;
            r.reduce_only = true;
            r.order_type = OrderType::StopMarket;
            r.trigger_price = Some(d("94000"));
            r.time_in_force = TimeInForce::Gtc;
            r.quantity_base = d("1");
        }))
        .unwrap();
    market.set_mark(BTC, d("94500"));
    assert_eq!(adapter.tick(), 0);
    market.set_mark(BTC, d("93900"));
    assert_eq!(adapter.tick(), 1);
    assert!(adapter.list_positions("a").unwrap().is_empty());
    let stop = adapter
        .get_order_by_client_id("a", "sl")
        .unwrap()
        .expect("the stop exists");
    assert_eq!(stop.filled_base, d("0.01"));
}

/// Rejects crossing post-only orders and cancels non-crossing IOC limits.
#[test]
fn post_only_and_ioc_semantics() {
    let (adapter, _) = crypto_setup();
    let post = adapter
        .submit_order(&crypto_req_with("p", |r| {
            r.order_type = OrderType::Limit;
            r.limit_price = Some(d("96000"));
            r.time_in_force = TimeInForce::PostOnly;
        }))
        .unwrap();
    assert_eq!(post.state.status, OrderState::Rejected);
    let ioc = adapter
        .submit_order(&crypto_req_with("i", |r| {
            r.order_type = OrderType::Limit;
            r.limit_price = Some(d("90000"));
        }))
        .unwrap();
    assert_eq!(ioc.state.status, OrderState::Canceled);
}

/// Produces timeouts, rejects, outages and stream anomalies on demand.
#[test]
fn fault_injection() {
    let (adapter, _) = crypto_setup();
    adapter.faults(|f| f.drop_ack_next = 1);
    let lost = adapter.submit_order(&crypto_req("lost")).unwrap_err();
    assert!(lost.is_timeout(), "{lost}");
    let found = adapter.get_order_by_client_id("a", "lost").unwrap();
    assert_eq!(found.map(|s| s.status), Some(OrderState::Filled));
    adapter.faults(|f| f.timeout_before_next = 1);
    let never = adapter.submit_order(&crypto_req("never")).unwrap_err();
    assert!(never.is_timeout(), "{never}");
    assert_eq!(adapter.get_order_by_client_id("a", "never").unwrap(), None);
    adapter.faults(|f| f.reject_next = 1);
    let rejected = adapter.submit_order(&crypto_req("rej")).unwrap();
    assert!(!rejected.accepted);
    adapter.faults(|f| f.unavailable = true);
    let down = adapter.submit_order(&crypto_req("down")).unwrap_err();
    assert!(down.is_unavailable(), "{down}");
    assert_eq!(adapter.health().unwrap(), HealthState::Unavailable);
    adapter.faults(|f| {
        *f = FaultPlan {
            duplicate_events: true,
            reverse_events: true,
            ..FaultPlan::default()
        };
    });
    adapter.drain_events("a");
    adapter.submit_order(&crypto_req("dup")).unwrap();
    let events = adapter.drain_events("a");
    assert_eq!(events.len(), 4);
    assert!(events[0].order.is_some());
    adapter.faults(|f| {
        *f = FaultPlan {
            query_by_client_id: false,
            ..FaultPlan::default()
        };
    });
    let unsupported = adapter.get_order_by_client_id("a", "dup").unwrap_err();
    assert!(unsupported.is_unavailable(), "{unsupported}");
    assert!(!adapter.capabilities("a").unwrap().query_by_client_id);
}

/// Reports FILLED when a fill lands before the cancel.
#[test]
fn cancel_race_reports_fill() {
    let (adapter, _) = crypto_setup();
    adapter
        .submit_order(&crypto_req_with("c", |r| gtc_limit(r, "94000")))
        .unwrap();
    adapter.faults(|f| f.fill_before_cancel_next = 1);
    let state = adapter.cancel_order("a", "c").unwrap();
    assert_eq!(state.status, OrderState::Filled);
}

// ---------------------------------------------------------------------
// Paper securities (test_paper_equities.py).
// ---------------------------------------------------------------------

/// Returns Monday 2026-11-23 as an epoch day.
fn monday() -> i64 {
    ymd(2026, 11, 23)
}

/// Returns the TWD paper account id of tenant `t`.
fn twd() -> String {
    paper_account_id("t", "TWD")
}

/// Returns the USD paper account id of tenant `t`.
fn usd() -> String {
    paper_account_id("t", "USD")
}

/// Builds a securities market at `now_ms` holding the fixtures from the
/// week before Monday.
fn equity_market(now_ms: i64) -> Market {
    let market = Market::new(now_ms);
    market.install_equities(monday() - 7);
    market
}

/// Builds a paper venue with 3,000,000 TWD of paper cash over a
/// securities market at `now_ms`.
fn equity_setup(now_ms: i64) -> (PaperVenue, Market) {
    let market = equity_market(now_ms);
    let cash = HashMap::from([("TWD".to_owned(), d("3000000"))]);
    let adapter = market.paper().with_equity(d("100000"), cash);
    (adapter, market)
}

/// Builds a request for client id `cid`, by default a DAY limit buy of
/// one board lot (1000 TSMC shares) at 601 TWD on the TWD paper account.
fn eq_req(cid: &str) -> VenueOrderRequest {
    VenueOrderRequest {
        account_id: twd(),
        instrument_id: TSMC.into(),
        client_order_id: cid.into(),
        side: OrderSide::Buy,
        order_type: OrderType::Limit,
        quantity_base: d("1000"),
        time_in_force: TimeInForce::Day,
        reduce_only: false,
        limit_price: Some(d("601")),
        trigger_price: None,
        trigger_basis: None,
        leverage: Decimal::ONE,
        margin_mode: MarginMode::Isolated,
        outside_rth: false,
    }
}

/// Returns the securities request for `cid` changed by `edit`.
fn eq_req_with(cid: &str, edit: impl FnOnce(&mut VenueOrderRequest)) -> VenueOrderRequest {
    let mut req = eq_req(cid);
    edit(&mut req);
    req
}

/// Turns `r` into an IOC market order.
fn ioc_market(r: &mut VenueOrderRequest) {
    r.order_type = OrderType::Market;
    r.limit_price = None;
    r.time_in_force = TimeInForce::Ioc;
}

/// Rests orders placed before the open and fills them in session.
#[test]
fn orders_wait_for_the_open_and_fill_in_session() {
    let (adapter, market) = equity_setup(taipei(monday(), 8, 0));
    let result = adapter.submit_order(&eq_req("pre")).unwrap();
    assert_eq!(result.state.status, OrderState::Acknowledged);
    assert!(result.fills.is_empty());
    assert_eq!(adapter.tick(), 0);
    market.set_now(taipei(monday(), 9, 1));
    assert_eq!(adapter.tick(), 1);
    let positions = adapter.list_positions(&twd()).unwrap();
    assert_eq!(positions[0].signed_qty, d("1000"));
    let fill = &adapter.list_recent_fills(&twd(), 0).unwrap()[0];
    assert_eq!(fill.price, d("601"));
    assert_eq!(fill.fee_asset, "TWD");
}

/// Cancels IOC orders while the market is closed.
#[test]
fn ioc_is_canceled_while_closed() {
    let (adapter, _) = equity_setup(taipei(monday(), 14, 0));
    let result = adapter
        .submit_order(&eq_req_with("ioc", |r| r.time_in_force = TimeInForce::Ioc))
        .unwrap();
    assert_eq!(result.state.status, OrderState::Canceled);
    let reason = result.state.reason.unwrap_or_default();
    assert!(reason.contains("closed"), "{reason}");
}

/// Expires a resting DAY order when its session closes.
#[test]
fn day_orders_expire_at_the_close() {
    let (adapter, market) = equity_setup(taipei(monday(), 10, 0));
    let result = adapter
        .submit_order(&eq_req_with("rest", |r| r.limit_price = Some(d("590"))))
        .unwrap();
    assert_eq!(result.state.status, OrderState::Acknowledged);
    market.set_now(taipei(monday(), 13, 31));
    adapter.tick();
    let state = adapter.get_order_by_client_id(&twd(), "rest").unwrap();
    assert_eq!(state.map(|s| s.status), Some(OrderState::Expired));
}

/// Clamps market fills to the +-10% band; without a close there is none.
#[test]
fn market_fills_clamp_to_daily_limits() {
    let (adapter, market) = equity_setup(taipei(monday(), 10, 0));
    market.set_mark(TSMC, d("700"));
    let result = adapter
        .submit_order(&eq_req_with("mkt", ioc_market))
        .unwrap();
    assert_eq!(result.fills[0].price, d("660"));
    market.set_previous_close(TSMC, None);
    let again = adapter
        .submit_order(&eq_req_with("mkt2", ioc_market))
        .unwrap();
    assert_eq!(again.fills[0].price, d("701"));
}

/// Simulates broker or venue account ids in USD, never a made-up currency.
#[test]
fn accounts_without_a_paper_id_simulate_in_usd() {
    let (adapter, _) = equity_setup(taipei(monday(), 10, 0));
    for account_id in ["acct-sinopac-60e50eb275ec", "acct-xyz"] {
        let caps = adapter.capabilities(account_id).unwrap();
        assert_eq!(caps.currencies, ["USD"]);
        let venues: BTreeSet<&str> = caps.tradable_venues.iter().map(String::as_str).collect();
        assert_eq!(venues, BTreeSet::from(["nasdaq", "nyse", "cboe"]));
        let snap = adapter.account_snapshot(account_id).unwrap();
        assert_eq!(snap.currency, "USD");
    }
    assert_eq!(adapter.capabilities(&twd()).unwrap().currencies, ["TWD"]);
}

/// Keeps purchases unsettled until the T+2 session opens.
#[test]
fn cash_settles_t_plus_two() {
    let (adapter, market) = equity_setup(taipei(monday(), 10, 0));
    let result = adapter.submit_order(&eq_req("buy")).unwrap();
    assert_eq!(result.fills[0].fee, d("856"));
    let snap = adapter.account_snapshot(&twd()).unwrap();
    assert_eq!(snap.currency, "TWD");
    assert_eq!(snap.settled_cash, Some(d("3000000")));
    assert_eq!(snap.unsettled_cash, Some(d("-601856")));
    market.set_now(taipei(monday() + 2, 9, 0));
    let settled = adapter.account_snapshot(&twd()).unwrap();
    assert_eq!(settled.settled_cash, Some(d("2398144")));
    assert_eq!(settled.unsettled_cash, Some(Decimal::ZERO));
    let sell = adapter
        .submit_order(&eq_req_with("sell", |r| {
            r.side = OrderSide::Sell;
            r.limit_price = Some(d("599"));
        }))
        .unwrap();
    assert_eq!(sell.fills[0].fee, d("2650"));
    let after = adapter.account_snapshot(&twd()).unwrap();
    assert_eq!(after.unsettled_cash, Some(d("596350")));
}

/// Taxes no bond ETF sale on 2026-12-31 and 0.1% on 2027-01-01.
#[test]
fn bond_etf_sales_follow_the_tax_suspension() {
    let last_day = ymd(2026, 12, 31);
    let (adapter, market) = equity_setup(taipei(last_day, 10, 0));
    market.set_sessions("XTAI", xtai_sessions(last_day, 7));
    let bought = adapter
        .submit_order(&eq_req_with("bond-buy", |r| {
            r.instrument_id = YUANTA_US20.into();
            r.limit_price = Some(d("26.2"));
        }))
        .unwrap();
    assert_eq!(bought.fills[0].fee, d("37"));
    let sale = |cid: &str| {
        eq_req_with(cid, |r| {
            r.instrument_id = YUANTA_US20.into();
            r.side = OrderSide::Sell;
            r.quantity_base = d("500");
            r.limit_price = Some(d("25.8"));
        })
    };
    let suspended = adapter.submit_order(&sale("bond-sell-1")).unwrap();
    assert_eq!(suspended.fills[0].fee, d("18"));
    market.set_now(taipei(last_day + 1, 10, 0));
    let taxed = adapter.submit_order(&sale("bond-sell-2")).unwrap();
    assert_eq!(taxed.fills[0].fee, d("30"));
}

/// Settles US purchases at the next session open (T+1).
#[test]
fn us_equities_settle_t_plus_one() {
    let (adapter, market) = equity_setup(new_york(monday(), 10, 0));
    let request = eq_req_with("aapl", |r| {
        r.account_id = usd();
        r.instrument_id = AAPL.into();
        r.quantity_base = d("10");
        r.limit_price = Some(d("190.01"));
    });
    let result = adapter.submit_order(&request).unwrap();
    assert!(!result.fills.is_empty());
    assert_eq!(result.fills[0].fee_asset, "USD");
    let snap = adapter.account_snapshot(&usd()).unwrap();
    assert!(snap.unsettled_cash.is_some_and(|c| c < Decimal::ZERO));
    market.set_now(new_york(monday() + 1, 9, 30));
    let settled = adapter.account_snapshot(&usd()).unwrap();
    assert_eq!(settled.unsettled_cash, Some(Decimal::ZERO));
}

/// Settles on weekdays only when no session data covers T+2.
///
/// Python reads the private pending entry; here the settlement time is
/// observed through the snapshot: the Friday purchase stays unsettled
/// until Tuesday 10:00 Taipei, two weekdays after the trade.
#[test]
fn settlement_falls_back_to_weekdays() {
    let (adapter, market) = equity_setup(taipei(monday(), 10, 0));
    adapter.submit_order(&eq_req("buy")).unwrap();
    market.set_sessions("XTAI", Vec::new());
    let friday = monday() + 4;
    market.set_now(taipei(friday, 10, 0));
    market.set_sessions("XTAI", xtai_sessions(friday, 1));
    let fri = adapter
        .submit_order(&eq_req_with("fri", |r| r.limit_price = Some(d("601"))))
        .unwrap();
    assert!(!fri.fills.is_empty());
    market.set_sessions("XTAI", Vec::new());
    let tuesday = monday() + 8;
    market.set_now(taipei(tuesday, 10, 0) - 1);
    let before = adapter.account_snapshot(&twd()).unwrap();
    assert_eq!(before.unsettled_cash, Some(d("-601856")));
    market.set_now(taipei(tuesday, 10, 0));
    let after = adapter.account_snapshot(&twd()).unwrap();
    assert_eq!(after.unsettled_cash, Some(Decimal::ZERO));
}

/// Never sells shares the paper cash account does not hold.
#[test]
fn long_only_sells_are_capped() {
    let (adapter, _) = equity_setup(taipei(monday(), 10, 0));
    let result = adapter
        .submit_order(&eq_req_with("naked", |r| {
            r.side = OrderSide::Sell;
            r.limit_price = Some(d("599"));
        }))
        .unwrap();
    assert_eq!(result.state.status, OrderState::Canceled);
    let reason = result.state.reason.unwrap_or_default();
    assert!(reason.contains("long-only"), "{reason}");
}

/// Keeps partial fills of board-lot orders in whole board lots.
///
/// Python rewrites the private resting request to a crossing price; here
/// the venue amendment does the same.
#[test]
fn partial_fills_keep_board_lots() {
    let (adapter, _) = equity_setup(taipei(monday(), 10, 0));
    adapter
        .submit_order(&eq_req_with("big", |r| {
            r.quantity_base = d("3000");
            r.limit_price = Some(d("590"));
        }))
        .unwrap();
    adapter.faults(|f| f.partial_fill_fraction = Some(d("0.5")));
    adapter
        .amend_order(&twd(), "big", Some(d("605")), None, None)
        .unwrap();
    adapter.tick();
    let state = adapter
        .get_order_by_client_id(&twd(), "big")
        .unwrap()
        .expect("the order exists");
    assert_eq!(state.filled_base, d("1000"));
}

/// Keeps securities orders waiting without a calendar.
#[test]
fn unknown_sessions_keep_orders_waiting() {
    let (adapter, market) = equity_setup(taipei(monday(), 10, 0));
    market.set_unavailable(true);
    let result = adapter.submit_order(&eq_req("blind")).unwrap();
    assert_eq!(result.state.status, OrderState::Acknowledged);
    assert!(result.fills.is_empty());
}

/// Describes a long-only cash account per paper currency.
#[test]
fn capabilities_follow_the_account_currency() {
    let (adapter, _) = equity_setup(taipei(monday(), 10, 0));
    let twd_caps = adapter.capabilities(&twd()).unwrap();
    assert_eq!(twd_caps.tradable_venues, ["twse", "tpex"]);
    assert_eq!(twd_caps.currencies, ["TWD"]);
    assert!(twd_caps.cash_account && !twd_caps.short_selling && twd_caps.odd_lot);
    let usd_caps = adapter.capabilities(&usd()).unwrap();
    assert_eq!(usd_caps.tradable_venues, ["nasdaq", "nyse", "cboe"]);
    assert!(usd_caps.time_in_force.contains(&TimeInForce::Day));
    let crypto = adapter
        .submit_order(&eq_req_with("btc", |r| {
            r.account_id = usd();
            r.instrument_id = BTC.into();
            r.quantity_base = d("0.01");
            ioc_market(r);
        }))
        .unwrap();
    assert!(!crypto.fills.is_empty());
    assert_eq!(crypto.fills[0].fee_asset, "USD");
    let snap = adapter.account_snapshot(&usd()).unwrap();
    assert_eq!(snap.unsettled_cash, Some(Decimal::ZERO));
    assert_eq!(snap.settled_cash, Some(snap.equity));
}

/// Treats failing calendars and closes as unknown for paper securities
/// (`test_equity_failure_paths.py::test_paper_maps_market_data_errors_to_unknowns`).
#[test]
fn paper_maps_market_data_errors_to_unknowns() {
    let market = equity_market(taipei(monday(), 10, 0));
    let flaky = Arc::new(FlakyMarket::new(market.data.clone()));
    let adapter = PaperVenue::new(flaky.clone(), market.clock.clone(), "paper");
    flaky.fail_only(&["previous_close"]);
    let filled = adapter.submit_order(&eq_req_with("a", ioc_market)).unwrap();
    assert_eq!(filled.fills[0].price, d("601"));
    let day_limit = |r: &mut VenueOrderRequest| {
        r.order_type = OrderType::Limit;
        r.limit_price = Some(d("601"));
        r.time_in_force = TimeInForce::Day;
    };
    flaky.fail_only(&["sessions"]);
    let waiting = adapter.submit_order(&eq_req_with("b", day_limit)).unwrap();
    assert_eq!(waiting.state.status, OrderState::Acknowledged);
    assert!(waiting.fills.is_empty());
    flaky.fail_only(&["instrument"]);
    let blind = adapter.submit_order(&eq_req_with("c", day_limit)).unwrap();
    assert!(blind.fills.is_empty());
    let us_market = equity_market(new_york(monday(), 10, 0));
    let us = us_market
        .paper()
        .submit_order(&eq_req_with("d", |r| {
            ioc_market(r);
            r.account_id = usd();
            r.instrument_id = AAPL.into();
            r.quantity_base = d("5");
        }))
        .unwrap();
    assert_eq!(us.fills[0].price, d("190.01"));
}

/// Market data that counts quote reads.
#[derive(Debug)]
struct Counting {
    /// Delegate.
    inner: Arc<StaticMarketData>,
    /// Quote reads so far.
    quotes: AtomicUsize,
}

impl MarketData for Counting {
    /// Returns the delegate's metadata.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        self.inner.instrument(instrument_id)
    }
    /// Counts and returns the delegate's quote.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        self.quotes.fetch_add(1, Ordering::SeqCst);
        self.inner.quote(instrument_id)
    }
    /// Returns the delegate's book.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        self.inner.order_book(instrument_id, depth)
    }
    /// Returns the delegate's sessions.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        self.inner.sessions(calendar, start_ms, end_ms)
    }
    /// Returns the delegate's previous close.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        self.inner.previous_close(instrument_id)
    }
}

/// A tick reads each instrument once; ticks reuse it within the interval
/// (Python `test_resting_orders_share_one_quote_per_instrument`).
#[test]
fn resting_orders_share_one_quote_per_instrument() {
    let market = Market::new(START_MS);
    let counting = Arc::new(Counting {
        inner: market.data.clone(),
        quotes: AtomicUsize::new(0),
    });
    let reads = || counting.quotes.load(Ordering::SeqCst);
    let quotes = Arc::new(QuoteCache::new(
        counting.clone(),
        market.clock.clone(),
        3_000,
    ));
    let sim = PaperVenue::new(counting.clone(), market.clock.clone(), "paper").with_quotes(quotes);
    for index in 0..5 {
        sim.submit_order(&crypto_req_with(&format!("rest-{index}"), |r| {
            gtc_limit(r, "90000");
        }))
        .unwrap();
    }
    assert_eq!(reads(), 5);
    sim.tick();
    assert_eq!(reads(), 5);
    market.clock.advance(3_000);
    sim.tick();
    assert_eq!(reads(), 6);
    market.clock.advance(1_000);
    sim.tick();
    assert_eq!(reads(), 6);
    market.clock.advance(2_000);
    sim.tick();
    assert_eq!(reads(), 7);
    let every_tick = PaperVenue::new(counting.clone(), market.clock.clone(), "paper");
    for index in 0..3 {
        every_tick
            .submit_order(&crypto_req_with(&format!("each-{index}"), |r| {
                gtc_limit(r, "90000");
            }))
            .unwrap();
    }
    let before = reads();
    every_tick.tick();
    every_tick.tick();
    assert_eq!(reads(), before + 2);
}
