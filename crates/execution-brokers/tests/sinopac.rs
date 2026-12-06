// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The SinoPac adapter against a fake Shioaji sidecar (port of the Python
//! `tests/unit/test_sinopac_adapter.py` cases; every call crosses the
//! sidecar protocol).

mod support;

use std::sync::Arc;

use joseph_execution_brokers::base::BrokerAdapter;
use joseph_execution_brokers::sinopac::{SinopacAdapter, SinopacConfig};
use joseph_execution_core::enums::{
    HealthState, OrderSide, OrderState, OrderType, TimeInForce, TradingStatus,
};
use joseph_execution_core::error::ErrorCode;
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{Clock, TradingAdapter, VenueOrderRequest};
use rust_decimal::Decimal;

use support::fake_sidecar::FakeLauncher;
use support::{AAPL, GLOBALWAFERS, TSMC, YUANTA_50, YUANTA_US20, cid, d, eventually, tw_request};

/// Joseph account of the tests.
const ACCOUNT: &str = "acct-sp";
/// Its SinoPac account number (an obviously fake one).
const NUMBER: &str = "9A95-0000001";
/// Default deal time: 2026-11-23 10:13 Taipei, epoch seconds.
const DEAL_TS: f64 = 1_795_400_000.5;

/// Returns the test configuration (fake keys, a fake certificate).
fn config() -> SinopacConfig {
    let mut config = SinopacConfig::new("key-123456", "secret-123456");
    config.ca_path = Some("/run/secrets/Sinopac.pfx".into());
    config.ca_password = Some("ca-pass-123".into());
    config.person_id = Some("A123456789".into());
    config
}

/// An adapter wired to a fake sidecar and a manual clock.
struct Rig {
    /// Adapter under test.
    adapter: SinopacAdapter,
    /// Fake sidecar launcher (and its SDK).
    sdk: FakeLauncher,
    /// Manual clock at 10:00 Taipei on the Monday fixture.
    clock: Arc<ManualClock>,
}

impl Rig {
    /// Builds a rig with `config`, `gate` and optional market data.
    fn with(config: Option<SinopacConfig>, gate: Option<&str>, market: bool) -> Self {
        Self::on(FakeLauncher::default(), config, gate, market)
    }

    /// Builds a rig on the fake SDK of `sdk`.
    fn on(
        sdk: FakeLauncher,
        config: Option<SinopacConfig>,
        gate: Option<&str>,
        market: bool,
    ) -> Self {
        let clock = Arc::new(ManualClock::new(support::TAIPEI_MONDAY_10));
        let clock_port: Arc<dyn Clock> = clock.clone();
        let adapter = SinopacAdapter::new(
            config,
            Arc::new(sdk.clone()),
            clock_port,
            Arc::new(|account: &str| (account == ACCOUNT).then(|| NUMBER.to_owned())),
            gate.map(str::to_owned),
            market.then(support::market),
        );
        Self {
            adapter,
            sdk,
            clock,
        }
    }

    /// Builds an open rig.
    fn new() -> Self {
        Self::with(Some(config()), None, false)
    }

    /// Returns a Joseph client id created `age_ms` ago.
    fn cid(&self, n: u64, age_ms: i64) -> String {
        cid(self.clock.now_ms() - age_ms, n)
    }
}

/// Returns a TSMC request with `edit` applied.
fn request(cid: &str, edit: impl FnOnce(&mut VenueOrderRequest)) -> VenueOrderRequest {
    let mut request = tw_request(ACCOUNT, cid);
    edit(&mut request);
    request
}

/// Gated or unconfigured adapters refuse without starting a sidecar.
#[test]
fn gated_and_unconfigured_adapters_never_log_in() {
    for rig in [
        Rig::with(Some(config()), Some("live trading is disabled"), false),
        Rig::with(None, None, false),
    ] {
        let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
        assert_eq!(caps.status, TradingStatus::TradingUnavailable);
        let error = rig
            .adapter
            .submit_order(&request(&rig.cid(1, 0), |_| {}))
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::LiveTradingDisabled);
        let errors = [
            rig.adapter.cancel_order(ACCOUNT, "x").err(),
            rig.adapter
                .amend_order(ACCOUNT, "x", Some(Decimal::ONE), None, None)
                .err(),
            rig.adapter.get_order_by_client_id(ACCOUNT, "x").err(),
            rig.adapter.account_snapshot(ACCOUNT).err(),
            rig.adapter.list_positions(ACCOUNT).err(),
            rig.adapter.list_open_orders(ACCOUNT).err(),
            rig.adapter.list_recent_fills(ACCOUNT, 0).err(),
            rig.adapter.stream_account_events(ACCOUNT).err(),
        ];
        assert!(
            errors
                .iter()
                .all(|e| e.as_ref().is_some_and(|e| e.is_unavailable()))
        );
        assert!(!rig.adapter.bind(ACCOUNT));
        assert_eq!(rig.adapter.resync(), 0);
        assert_eq!(rig.adapter.health().unwrap(), HealthState::Unavailable);
        assert_eq!(rig.adapter.launches(), 0);
        assert!(rig.sdk.sdk().calls.is_empty());
    }
    let unconfigured = Rig::with(None, None, false)
        .adapter
        .capabilities(ACCOUNT)
        .unwrap();
    assert!(
        unconfigured
            .notes
            .last()
            .unwrap()
            .contains("JOSEPH_SINOPAC_API_KEY")
    );
    assert!(!format!("{:?}", config()).contains("secret-123456"));
}

/// Login and CA activation precede trading; simulation is reported.
#[test]
fn login_activates_the_ca_and_negotiates() {
    let rig = Rig::new();
    let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(caps.status, TradingStatus::Available);
    assert_eq!(caps.tradable_venues, ["twse", "tpex"]);
    assert!(caps.odd_lot && caps.simulation);
    assert_eq!(rig.sdk.sdk().simulation, Some(true));
    assert_eq!(rig.sdk.sdk().calls[..2], ["login", "activate_ca"]);
    assert_eq!(rig.adapter.health().unwrap(), HealthState::Healthy);
    assert!(rig.adapter.bind(ACCOUNT) && !rig.adapter.bind("nobody"));
    let missing = rig.adapter.capabilities("nobody").unwrap();
    assert!(
        missing
            .notes
            .last()
            .unwrap()
            .contains("no SinoPac account number")
    );
}

/// Production needs the CA and a signed (simulation-tested) account.
#[test]
fn production_requires_ca_and_signing() {
    let mut production = config();
    production.simulation = false;
    let rig = Rig::with(Some(production.clone()), None, false);
    rig.sdk.sdk().accounts[0].3 = false;
    let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
    assert!(caps.notes.last().unwrap().contains("simulation-mode test"));
    let mut no_ca = production.clone();
    no_ca.ca_path = None;
    let caps = Rig::with(Some(no_ca), None, false)
        .adapter
        .capabilities(ACCOUNT)
        .unwrap();
    assert!(caps.notes.last().unwrap().contains("CA certificate"));
    let refused = Rig::with(Some(production), None, false);
    refused.sdk.sdk().ca = Ok(false);
    let caps = refused.adapter.capabilities(ACCOUNT).unwrap();
    assert!(caps.notes.last().unwrap().contains("refused"));
    let broken = Rig::new();
    broken.sdk.sdk().login_failures = 1;
    let caps = broken.adapter.capabilities(ACCOUNT).unwrap();
    assert!(caps.notes.last().unwrap().contains("login failed"));
    let other = Rig::new();
    other.sdk.sdk().accounts = vec![("S".into(), "9A95".into(), "9".into(), true)];
    let caps = other.adapter.capabilities(ACCOUNT).unwrap();
    assert!(caps.notes.last().unwrap().contains("***0001"));
}

/// SDK errors name their type only; refused orders are unavailable,
/// unknown outcomes are timeouts.
#[test]
fn sdk_errors_keep_their_meaning() {
    let ca = Rig::new();
    ca.sdk.sdk().ca = Err("ValueError".into());
    let caps = ca.adapter.capabilities(ACCOUNT).unwrap();
    assert!(
        caps.notes
            .last()
            .unwrap()
            .contains("CA activation failed (ValueError)")
    );
    let login = Rig::new();
    login.sdk.sdk().login_error = Some("RuntimeError".into());
    let error = login
        .adapter
        .submit_order(&request(&login.cid(1, 0), |_| {}))
        .unwrap_err();
    assert!(error.message.contains("RuntimeError"));
    let rig = Rig::new();
    rig.sdk.sdk().place_error = Some("AccountNotSignError".into());
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(2, 0), |_| {}))
        .unwrap_err();
    assert!(error.is_unavailable() && error.message.contains("AccountNotSignError"));
    rig.sdk.sdk().place_error = Some("OrderOutcomeUnknownError".into());
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(3, 0), |_| {}))
        .unwrap_err();
    assert!(error.is_timeout() && error.message.contains("OrderOutcomeUnknownError"));
}

/// Orders acknowledge via the callback; deals become share fills.
#[test]
fn submit_and_callbacks_report_order_and_deals() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    let result = rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    assert!(result.accepted);
    assert_eq!(result.state.status, OrderState::Acknowledged);
    {
        let sdk = rig.sdk.sdk();
        assert_eq!(
            (sdk.trades[0].quantity, sdk.trades[0].order_lot.as_str()),
            (2, "Common")
        );
    }
    let again = rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    assert!(again.accepted);
    assert_eq!(rig.sdk.sdk().trades.len(), 1);
    rig.sdk.deal(0, 1, 600.0, "1001", DEAL_TS);
    rig.sdk.deal(0, 1, 599.0, "1002", DEAL_TS);
    rig.sdk.deal(0, 1, 599.0, "1002", DEAL_TS);
    let mut events = Vec::new();
    assert!(eventually(|| {
        events.extend(rig.adapter.drain_events(ACCOUNT));
        events.iter().filter(|e| e.fill.is_some()).count() == 2
            && events.iter().filter(|e| e.order.is_some()).count() == 3
    }));
    let fills: Vec<_> = events.iter().filter_map(|e| e.fill.as_ref()).collect();
    assert_eq!(fills[0].quantity_base, Decimal::from(1000));
    assert_eq!(fills[0].fee, Decimal::from(855));
    let states: Vec<_> = events
        .iter()
        .filter_map(|e| e.order.as_ref())
        .map(|o| o.status)
        .collect();
    assert_eq!(
        states,
        [
            OrderState::Acknowledged,
            OrderState::PartiallyFilled,
            OrderState::Filled
        ]
    );
    assert_eq!(rig.adapter.list_recent_fills(ACCOUNT, 0).unwrap().len(), 2);
    assert!(rig.adapter.list_open_orders(ACCOUNT).unwrap().is_empty());
}

/// Odd-lot orders send and fill in shares and cannot change price.
#[test]
fn odd_lot_orders_are_in_shares() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter
        .submit_order(&request(&cid, |r| r.quantity_base = Decimal::from(300)))
        .unwrap();
    {
        let sdk = rig.sdk.sdk();
        assert_eq!(
            (sdk.trades[0].order_lot.as_str(), sdk.trades[0].quantity),
            ("IntradayOdd", 300)
        );
    }
    rig.sdk.deal(0, 300, 601.0, "7", DEAL_TS);
    let mut fills = Vec::new();
    assert!(eventually(|| {
        fills.extend(
            rig.adapter
                .drain_events(ACCOUNT)
                .into_iter()
                .filter_map(|e| e.fill),
        );
        !fills.is_empty()
    }));
    assert_eq!(fills[0].quantity_base, Decimal::from(300));
    let error = rig
        .adapter
        .amend_order(ACCOUNT, &cid, Some(Decimal::from(602)), None, None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
}

/// Rejections come back as REJECTED; codes on the wrong exchange, unknown
/// codes and other venues are refused before sending.
#[test]
fn rejections_and_refusals() {
    let rig = Rig::new();
    rig.sdk.sdk().reject_next = Some("price outside limit".into());
    let rejected = rig
        .adapter
        .submit_order(&request(&rig.cid(1, 0), |_| {}))
        .unwrap();
    assert!(!rejected.accepted);
    assert_eq!(rejected.state.status, OrderState::Rejected);
    let events = rig.adapter.drain_events(ACCOUNT);
    let last = events.last().unwrap().order.as_ref().unwrap();
    assert_eq!(last.reason.as_deref(), Some("price outside limit"));
    for instrument in [
        "twse:stock:6488",
        "twse:stock:9999",
        "tpex:stock:2330",
        "tpex:stock:7777",
        AAPL,
    ] {
        let error = rig
            .adapter
            .submit_order(&request(&rig.cid(4, 0), |r| {
                r.instrument_id = instrument.into()
            }))
            .unwrap_err();
        assert!(error.is_unavailable(), "{instrument}: {error}");
    }
    for (edit, code) in [
        (
            Box::new(|r: &mut VenueOrderRequest| r.time_in_force = TimeInForce::Gtc)
                as Box<dyn Fn(&mut VenueOrderRequest)>,
            ErrorCode::UnsupportedOrderType,
        ),
        (
            Box::new(|r: &mut VenueOrderRequest| r.quantity_base = Decimal::from(1500)),
            ErrorCode::InvalidLotSize,
        ),
        (
            Box::new(|r: &mut VenueOrderRequest| {
                r.order_type = OrderType::StopMarket;
                r.trigger_price = Some(Decimal::from(590));
            }),
            ErrorCode::UnsupportedOrderType,
        ),
    ] {
        let error = rig
            .adapter
            .submit_order(&request(&rig.cid(5, 0), |r| edit(r)))
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    assert_eq!(rig.sdk.sdk().trades.len(), 1);
}

/// TPEx ids resolve in the OTC group; fills carry Taiwan fees and tax; a
/// second process finds the order by its tag.
#[test]
fn tpex_orders_use_the_otc_contract() {
    let rig = Rig::new();
    let stock = rig.cid(1, 0);
    let result = rig
        .adapter
        .submit_order(&request(&stock, |r| {
            r.instrument_id = GLOBALWAFERS.into();
            r.limit_price = Some(Decimal::from(460));
        }))
        .unwrap();
    assert!(result.accepted);
    {
        let sdk = rig.sdk.sdk();
        assert_eq!(
            (sdk.trades[0].code.as_str(), sdk.trades[0].exchange.as_str()),
            ("6488", "OTC")
        );
        assert_eq!(sdk.trades[0].quantity, 2);
    }
    rig.sdk.deal(0, 1, 460.0, "1", DEAL_TS);
    let mut fills = Vec::new();
    assert!(eventually(|| {
        fills.extend(
            rig.adapter
                .drain_events(ACCOUNT)
                .into_iter()
                .filter_map(|e| e.fill),
        );
        !fills.is_empty()
    }));
    assert_eq!(
        (fills[0].quantity_base, fills[0].fee),
        (Decimal::from(1000), Decimal::from(655))
    );
    let odd = rig.cid(2, 0);
    rig.adapter
        .submit_order(&request(&odd, |r| {
            r.instrument_id = YUANTA_US20.into();
            r.quantity_base = Decimal::from(500);
            r.limit_price = Some(d("26.15"));
            r.side = OrderSide::Sell;
        }))
        .unwrap();
    {
        let sdk = rig.sdk.sdk();
        assert_eq!(
            (
                sdk.trades[1].code.as_str(),
                sdk.trades[1].order_lot.as_str()
            ),
            ("00679B", "IntradayOdd")
        );
    }
    let second = Rig::on(rig.sdk.clone(), Some(config()), None, false);
    let found = second
        .adapter
        .get_order_by_client_id(ACCOUNT, &odd)
        .unwrap();
    assert!(found.is_some());
    assert_eq!(
        second.adapter.tracked_instrument(&odd).as_deref(),
        Some(YUANTA_US20)
    );
}

/// Emerging-board and unknown codes are unmanaged, never TWSE listings;
/// equity adds the market value of holdings.
#[test]
fn unresolved_holdings_are_reported_unmanaged() {
    let rig = Rig::new();
    rig.sdk.sdk().positions = vec![
        ("2330".into(), "Buy".into(), 1000, 590.0, 600.0),
        ("00679B".into(), "Buy".into(), 2000, 26.0, 26.1),
        ("7777".into(), "Buy".into(), 3000, 35.0, 36.0),
        ("9999".into(), "Buy".into(), 500, 10.0, 10.0),
    ];
    let positions = rig.adapter.list_positions(ACCOUNT).unwrap();
    let mut ids: Vec<&str> = positions.iter().map(|p| p.instrument_id.as_str()).collect();
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["oes:stock:7777", YUANTA_US20, TSMC, "unknown:stock:9999"]
    );
    let by_id = |id: &str| positions.iter().find(|p| p.instrument_id == id).unwrap();
    assert!(by_id(TSMC).managed() && by_id(YUANTA_US20).managed());
    let emerging = by_id("oes:stock:7777");
    assert!(!emerging.managed());
    assert_eq!(emerging.signed_qty, Decimal::from(3000));
    assert!(
        emerging
            .unmanaged_note
            .as_deref()
            .unwrap()
            .contains("emerging-board (興櫃)")
    );
    assert!(
        by_id("unknown:stock:9999")
            .unmanaged_note
            .as_deref()
            .unwrap()
            .contains("exchange is unknown")
    );
    let snap = rig.adapter.account_snapshot(ACCOUNT).unwrap();
    let held = 600_000 + 52_200 + 108_000 + 5_000;
    assert_eq!(snap.equity, Decimal::from(1_000_000 - 90_000 + held));
}

/// Classified bond-ETF fills skip the sale tax only through 2026-12-31.
#[test]
fn bond_etf_fills_follow_the_tax_window() {
    let last_day = 1_798_693_200.0; // 2026-12-31 13:00 Taipei
    let first_taxed = 1_798_767_000.0; // 2027-01-01 09:30 Taipei
    let rig = Rig::with(Some(config()), None, true);
    let cid = rig.cid(1, 0);
    rig.adapter
        .submit_order(&request(&cid, |r| {
            r.instrument_id = YUANTA_US20.into();
            r.side = OrderSide::Sell;
            r.limit_price = Some(Decimal::from(26));
        }))
        .unwrap();
    rig.sdk.deal(0, 1, 26.0, "1", last_day);
    rig.sdk.deal(0, 1, 26.0, "2", first_taxed);
    let mut fees = Vec::new();
    assert!(eventually(|| {
        fees.extend(
            rig.adapter
                .drain_events(ACCOUNT)
                .into_iter()
                .filter_map(|e| e.fill)
                .map(|f| f.fee),
        );
        fees.len() == 2
    }));
    assert_eq!(fees, [Decimal::from(37), Decimal::from(37 + 26)]);
    let blind = Rig::new();
    let other = blind.cid(1, 0);
    blind
        .adapter
        .submit_order(&request(&other, |r| {
            r.instrument_id = YUANTA_US20.into();
            r.side = OrderSide::Sell;
            r.limit_price = Some(Decimal::from(26));
        }))
        .unwrap();
    blind.sdk.deal(0, 1, 26.0, "1", last_day);
    let mut fees = Vec::new();
    assert!(eventually(|| {
        fees.extend(
            blind
                .adapter
                .drain_events(ACCOUNT)
                .into_iter()
                .filter_map(|e| e.fill)
                .map(|f| f.fee),
        );
        !fees.is_empty()
    }));
    assert_eq!(fees[0], Decimal::from(37 + 26));
}

/// Cancels confirm via the SDK, fail, or stay pending for reconcile.
#[test]
fn cancel_paths() {
    let rig = Rig::new();
    let first = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&first, |_| {})).unwrap();
    assert_eq!(
        rig.adapter.cancel_order(ACCOUNT, &first).unwrap().status,
        OrderState::Canceled
    );
    assert_eq!(
        rig.adapter.cancel_order(ACCOUNT, &first).unwrap().status,
        OrderState::Canceled
    );
    let second = rig.cid(2, 0);
    rig.adapter.submit_order(&request(&second, |_| {})).unwrap();
    rig.sdk.sdk().cancel_mode = "hold".into();
    assert!(
        rig.adapter
            .cancel_order(ACCOUNT, &second)
            .unwrap_err()
            .is_timeout()
    );
    assert!(
        rig.adapter
            .get_order_by_client_id(ACCOUNT, &second)
            .unwrap_err()
            .is_timeout()
    );
    rig.clock.advance(31_000);
    let still = rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &second)
        .unwrap()
        .unwrap();
    assert_eq!(still.status, OrderState::Acknowledged);
    let third = rig.cid(3, 0);
    rig.adapter.submit_order(&request(&third, |_| {})).unwrap();
    rig.sdk.sdk().cancel_mode = "fail".into();
    assert!(
        rig.adapter
            .cancel_order(ACCOUNT, &third)
            .unwrap_err()
            .is_timeout()
    );
    let state = rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &third)
        .unwrap()
        .unwrap();
    assert_eq!(state.status, OrderState::Acknowledged);
    let missing = rig
        .adapter
        .cancel_order(ACCOUNT, &rig.cid(9, 0))
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

/// A cancel event after partial fills reports CANCELED with the fills.
#[test]
fn cancel_events_and_partial_cancels() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    rig.sdk.deal(0, 1, 600.0, "1", DEAL_TS);
    assert!(eventually(|| rig
        .adapter
        .list_recent_fills(ACCOUNT, 0)
        .unwrap()
        .len()
        == 1));
    rig.adapter.cancel_order(ACCOUNT, &cid).unwrap();
    let events = rig.adapter.drain_events(ACCOUNT);
    let last = events
        .iter()
        .filter_map(|e| e.order.as_ref())
        .next_back()
        .unwrap();
    assert_eq!(last.status, OrderState::Canceled);
    assert_eq!(last.filled_base, Decimal::from(1000));
}

/// Prices change and quantities only shrink, in whole lots; failed updates
/// conflict.
#[test]
fn amend_price_and_quantity() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter
        .submit_order(&request(&cid, |r| r.quantity_base = Decimal::from(3000)))
        .unwrap();
    let state = rig
        .adapter
        .amend_order(
            ACCOUNT,
            &cid,
            Some(Decimal::from(599)),
            None,
            Some(Decimal::from(2000)),
        )
        .unwrap();
    assert_eq!(state.status, OrderState::Acknowledged);
    {
        let sdk = rig.sdk.sdk();
        assert_eq!((sdk.trades[0].price, sdk.trades[0].quantity), (599.0, 2));
    }
    for (limit, trigger, qty, code) in [
        (None, Some(Decimal::from(590)), None, ErrorCode::Unsupported),
        (
            None,
            None,
            Some(Decimal::from(5000)),
            ErrorCode::Unsupported,
        ),
        (
            None,
            None,
            Some(Decimal::from(1500)),
            ErrorCode::InvalidLotSize,
        ),
    ] {
        let error = rig
            .adapter
            .amend_order(ACCOUNT, &cid, limit, trigger, qty)
            .unwrap_err();
        assert_eq!(error.code, code);
    }
    let missing = rig
        .adapter
        .amend_order(ACCOUNT, &rig.cid(5, 0), Some(Decimal::ONE), None, None)
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
    rig.sdk.sdk().update_failure = Some("locked".into());
    let error = rig
        .adapter
        .amend_order(ACCOUNT, &cid, Some(Decimal::from(601)), None, None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert_eq!(error.message, "locked");
}

/// After a restart orders are found by tag; absence is confirmed only if
/// recent; resync reports status changes.
#[test]
fn restart_finds_orders_by_tag() {
    let first = Rig::new();
    let cid = first.cid(1, 0);
    first.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let second = Rig::on(first.sdk.clone(), Some(config()), None, false);
    let found = second
        .adapter
        .get_order_by_client_id(ACCOUNT, &cid)
        .unwrap()
        .unwrap();
    assert_eq!(found.status, OrderState::Acknowledged);
    assert!(
        second
            .adapter
            .get_order_by_client_id(ACCOUNT, &second.cid(2, 0))
            .unwrap()
            .is_none()
    );
    let old = second.cid(3, 13 * 3_600_000);
    assert!(
        second
            .adapter
            .get_order_by_client_id(ACCOUNT, &old)
            .unwrap_err()
            .is_timeout()
    );
    first.sdk.set_status(0, "Filled", 2);
    second.adapter.drain_events(ACCOUNT);
    assert_eq!(second.adapter.resync(), 1);
    let events = second.adapter.drain_events(ACCOUNT);
    let order = events[0].order.as_ref().unwrap();
    assert_eq!(order.status, OrderState::Filled);
    assert_eq!(order.filled_base, Decimal::from(2000));
    second.adapter.bind(ACCOUNT);
    second.adapter.close();
    assert!(first.sdk.sdk().calls.contains(&"logout".to_owned()));
}

/// Balances net pending settlements and respect the trading limit.
#[test]
fn balances_positions_and_pacing() {
    let rig = Rig::new();
    rig.sdk.sdk().positions = vec![
        ("2330".into(), "Buy".into(), 1500, 590.0, 600.0),
        ("0050".into(), "Sell".into(), 10, 150.0, 151.0),
        ("6488".into(), "Buy".into(), 0, 440.0, 460.0),
    ];
    let snap = rig.adapter.account_snapshot(ACCOUNT).unwrap();
    assert_eq!(snap.currency, "TWD");
    assert_eq!(snap.settled_cash, Some(Decimal::from(1_000_000)));
    assert_eq!(snap.unsettled_cash, Some(Decimal::from(-90_000)));
    assert_eq!(snap.available_margin, Decimal::from(910_000));
    assert_eq!(
        snap.equity,
        Decimal::from(1_000_000 - 90_000 + 900_000 - 1510)
    );
    assert_eq!(rig.adapter.account_snapshot(ACCOUNT).unwrap(), snap);
    rig.clock.advance(6_000);
    rig.sdk.sdk().limit = Some(100_000);
    let capped = rig.adapter.account_snapshot(ACCOUNT).unwrap();
    assert_eq!(capped.available_margin, Decimal::from(100_000));
    let positions = rig.adapter.list_positions(ACCOUNT).unwrap();
    let rows: Vec<(String, Decimal)> = positions
        .iter()
        .map(|p| (p.instrument_id.clone(), p.signed_qty))
        .collect();
    assert_eq!(
        rows,
        [
            (TSMC.to_owned(), Decimal::from(1500)),
            (YUANTA_50.to_owned(), Decimal::from(-10)),
            (GLOBALWAFERS.to_owned(), Decimal::ZERO),
        ]
    );
    assert!(
        rig.sdk
            .sdk()
            .calls
            .contains(&"list_positions:Share".to_owned())
    );
}

/// Session events update health and resync after reconnects; their text
/// is logged without account numbers or person ids.
#[test]
fn session_events_drive_health_and_mask_logs() {
    let lines = support::log_lines();
    let rig = Rig::new();
    rig.adapter.capabilities(ACCOUNT).unwrap();
    rig.sdk.session_event(12, "info");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Degraded
    ));
    rig.sdk.session_event(1, "info");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Unavailable
    ));
    rig.sdk.session_event(13, "info");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Healthy
    ));
    rig.sdk.session_event(
        0,
        &format!(
            "Login as A123456789 (spouse B287654321) for accounts {NUMBER}, 0000002 and odd-7"
        ),
    );
    assert!(eventually(|| lines
        .lock()
        .unwrap()
        .iter()
        .any(|l| l.contains("Shioaji session event 0"))));
    let logged = lines.lock().unwrap().join("\n");
    assert!(
        logged.contains("***0001") && logged.contains("***0002"),
        "{logged}"
    );
    for secret in [NUMBER, "0000001", "0000002", "A123456789", "B287654321"] {
        assert!(!logged.contains(secret), "{secret} in {logged}");
    }
    rig.adapter
        .submit_order(&request(&rig.cid(1, 0), |_| {}))
        .unwrap();
    let mut stream = rig.adapter.stream_account_events(ACCOUNT).unwrap();
    assert!(stream.next().is_some());
}

/// A sidecar that exits is restarted with a new login on the next call;
/// an incompatible or SDK-less sidecar fails closed.
#[test]
fn sidecar_failures_fail_closed() {
    let rig = Rig::new();
    rig.adapter.capabilities(ACCOUNT).unwrap();
    rig.adapter.close();
    let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(caps.status, TradingStatus::Available);
    assert_eq!(rig.sdk.sdk().launches, 2);
    let old = Rig::new();
    old.sdk.sdk().protocol = 2;
    let caps = old.adapter.capabilities(ACCOUNT).unwrap();
    assert!(
        caps.notes.last().unwrap().contains("protocol 2"),
        "{caps:?}"
    );
    let missing = Rig::new();
    missing.sdk.sdk().sdk_available = false;
    let caps = missing.adapter.capabilities(ACCOUNT).unwrap();
    assert!(
        caps.notes
            .last()
            .unwrap()
            .contains("shioaji is not installed")
    );
}
