// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The IBKR adapter against a mock IB Gateway (port of the Python
//! `tests/unit/test_ibkr_adapter.py` cases, which ran against a fake
//! `ib_async`; here every call crosses the real TWS wire protocol).

mod support;

use std::sync::Arc;
use std::time::Duration;

use joseph_execution_brokers::base::BrokerAdapter;
use joseph_execution_brokers::ibkr::{IbkrAdapter, IbkrConfig};
use joseph_execution_core::enums::{
    HealthState, OrderState, OrderType, TimeInForce, TradingStatus,
};
use joseph_execution_core::error::ErrorCode;
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{Clock, TradingAdapter, VenueOrderRequest};
use rust_decimal::Decimal;

use support::mock_tws::{Ack, CancelMode, MockTws, ModifyMode};
use support::{AAPL, GOVT, SPY, cid, d, eventually, us_request};

/// Joseph account of the tests.
const ACCOUNT: &str = "acct-ib";
/// Its IBKR account number (an obviously fake paper account).
const NUMBER: &str = "DU1234567";

/// An adapter wired to a mock gateway and a manual clock.
struct Rig {
    /// Adapter under test.
    adapter: IbkrAdapter,
    /// Mock gateway.
    tws: MockTws,
    /// Manual clock at 10:00 New York on the Monday fixture.
    clock: Arc<ManualClock>,
}

/// Returns test settings for `port`: short timeouts.
fn config(port: u16) -> IbkrConfig {
    IbkrConfig {
        port,
        ack_timeout: Duration::from_millis(300),
        commission_wait: Duration::from_millis(50),
        reconnect_base: Duration::from_millis(5),
        reconnect_max: Duration::from_millis(20),
        connect_timeout: Duration::from_secs(2),
        ..IbkrConfig::default()
    }
}

impl Rig {
    /// Builds a rig with `edit` applied to the settings and `gate`.
    fn with(edit: impl FnOnce(&mut IbkrConfig), gate: Option<&str>) -> Self {
        let tws = MockTws::start(&[NUMBER]);
        let mut cfg = config(tws.port);
        edit(&mut cfg);
        Self::on(tws, cfg, gate)
    }

    /// Builds an open rig.
    fn new() -> Self {
        Self::with(|_| {}, None)
    }

    /// Builds a rig on `tws` with `cfg`.
    fn on(tws: MockTws, cfg: IbkrConfig, gate: Option<&str>) -> Self {
        let clock = support::clock();
        let clock_port: Arc<dyn Clock> = clock.clone();
        let adapter = IbkrAdapter::new(
            cfg,
            support::market(),
            clock_port,
            Arc::new(|account: &str| (account == ACCOUNT).then(|| NUMBER.to_owned())),
            gate.map(str::to_owned),
        );
        Self {
            adapter,
            tws,
            clock,
        }
    }

    /// Returns a Joseph client id created `age_ms` ago.
    fn cid(&self, n: u64, age_ms: i64) -> String {
        cid(self.clock.now_ms() - age_ms, n)
    }

    /// Returns the order id of the latest placed order.
    fn last_order_id(&self) -> i64 {
        self.tws.broker().orders.last().map_or(0, |o| o.order_id)
    }
}

/// Returns an AAPL request with `edit` applied.
fn request(cid: &str, edit: impl FnOnce(&mut VenueOrderRequest)) -> VenueOrderRequest {
    let mut request = us_request(ACCOUNT, cid);
    edit(&mut request);
    request
}

/// While gated nothing connects and every call is refused.
#[test]
fn gated_adapter_never_connects() {
    let rig = Rig::with(|_| {}, Some("live trading is disabled"));
    let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(caps.status, TradingStatus::TradingUnavailable);
    assert!(
        caps.notes
            .last()
            .unwrap()
            .contains("live trading is disabled")
    );
    assert_eq!(rig.adapter.health().unwrap(), HealthState::Unavailable);
    let cid = rig.cid(1, 0);
    let errors = [
        rig.adapter.submit_order(&request(&cid, |_| {})).err(),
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
    for error in errors {
        let error = error.expect("refused");
        assert_eq!(error.code, ErrorCode::LiveTradingDisabled);
        assert!(error.is_unavailable());
    }
    assert!(!rig.adapter.bind(ACCOUNT));
    assert_eq!(rig.adapter.resync(), 0);
    assert_eq!(rig.adapter.connects(), 0);
    assert_eq!(rig.tws.broker().connections, 0);
    assert!(rig.adapter.calls().contains(&"submit_order".to_owned()));
}

/// Capabilities connect, synchronize and verify the managed account.
#[test]
fn capabilities_negotiate_with_the_gateway() {
    let rig = Rig::with(|c| c.client_id = 9, None);
    let caps = rig.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(caps.status, TradingStatus::Available);
    assert_eq!(caps.tradable_venues, ["nasdaq", "nyse", "cboe"]);
    assert!(caps.outside_rth && caps.cash_account && caps.simulation);
    assert_eq!(rig.adapter.health().unwrap(), HealthState::Healthy);
    let requests = rig.tws.broker().requests.clone();
    // startApi, positions, open orders, completed orders, executions,
    // then the resync: all open orders, completed orders, executions.
    for id in [71, 61, 5, 99, 7, 16] {
        assert!(requests.contains(&id), "{id} in {requests:?}");
    }
    let unbound = rig.adapter.capabilities("other").unwrap();
    assert!(
        unbound
            .notes
            .last()
            .unwrap()
            .contains("no IBKR account number")
    );
    let foreign_tws = MockTws::start(&["U7654321"]);
    let foreign = Rig::on(foreign_tws.clone(), config(foreign_tws.port), None);
    let caps = foreign.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(caps.status, TradingStatus::TradingUnavailable);
    assert!(caps.notes.last().unwrap().contains("***4567"));
}

/// Read-only sessions and a down gateway cannot trade.
#[test]
fn readonly_and_unreachable_gateways_are_unavailable() {
    let readonly = Rig::with(|c| c.readonly = true, None);
    let caps = readonly.adapter.capabilities(ACCOUNT).unwrap();
    assert!(caps.notes.last().unwrap().contains("read-only"));
    let requests = readonly.tws.broker().requests.clone();
    assert!(
        !requests.contains(&5),
        "read-only sessions skip open orders"
    );
    let down = Rig::with(|c| c.port = 1, None);
    let caps = down.adapter.capabilities(ACCOUNT).unwrap();
    assert!(
        caps.notes.last().unwrap().contains("unreachable"),
        "{caps:?}"
    );
    assert_eq!(down.adapter.health().unwrap(), HealthState::Unavailable);
    let unbound = Rig::new();
    let error = unbound
        .adapter
        .submit_order(&VenueOrderRequest {
            account_id: "nobody".into(),
            ..us_request(ACCOUNT, "x")
        })
        .unwrap_err();
    assert!(error.is_unavailable());
}

/// Orders are qualified, placed once and acknowledged.
#[test]
fn submit_acknowledges_and_is_idempotent() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    let order = request(&cid, |r| {
        r.instrument_id = SPY.into();
        r.limit_price = Some(Decimal::from(580));
    });
    let result = rig.adapter.submit_order(&order).unwrap();
    assert!(result.accepted);
    assert_eq!(result.state.status, OrderState::Acknowledged);
    assert_eq!(result.state.exchange_order_id.as_deref(), Some("900001"));
    let placed = rig.tws.broker().placed[0].clone();
    // orderRef, account, primary exchange and the plain limit price.
    assert_eq!(placed[26], cid);
    assert_eq!(placed[23], NUMBER);
    assert_eq!(placed[10], "ARCA");
    assert_eq!(placed[9], "SMART");
    assert_eq!(placed[19], "580");
    let again = rig.adapter.submit_order(&order).unwrap();
    assert!(again.accepted);
    assert_eq!(rig.tws.broker().placed.len(), 1);
    let events = rig.adapter.drain_events(ACCOUNT);
    let states: Vec<_> = events
        .iter()
        .filter_map(|e| e.order.as_ref())
        .map(|o| o.status)
        .collect();
    assert_eq!(states, [OrderState::Acknowledged]);
    assert!(rig.adapter.event_accounts().is_empty());
}

/// A Cboe BZX ETF is SMART-routed with primaryExchange BATS.
#[test]
fn cboe_listings_qualify_on_bats() {
    let rig = Rig::new();
    let result = rig
        .adapter
        .submit_order(&request(&rig.cid(1, 0), |r| {
            r.instrument_id = GOVT.into();
            r.limit_price = Some(Decimal::from(23));
        }))
        .unwrap();
    assert!(result.accepted);
    let placed = rig.tws.broker().placed[0].clone();
    assert_eq!(
        (placed[3].as_str(), placed[9].as_str(), placed[10].as_str()),
        ("GOVT", "SMART", "BATS")
    );
}

/// Error 201 rejects; a missing acknowledgement is an unknown outcome;
/// unknown contracts and venues are refused before sending.
#[test]
fn rejections_and_unknown_outcomes() {
    let rig = Rig::new();
    rig.tws.broker().ack = Ack::Reject(
        201,
        format!("Order rejected - reason: no permissions for {NUMBER}"),
    );
    let rejected = rig
        .adapter
        .submit_order(&request(&rig.cid(1, 0), |_| {}))
        .unwrap();
    assert!(!rejected.accepted);
    assert_eq!(rejected.state.status, OrderState::Rejected);
    let reason = rejected.state.reason.unwrap();
    assert!(reason.contains("no permissions"), "{reason}");
    assert!(!reason.contains(NUMBER), "{reason}");
    rig.tws.broker().ack = Ack::Silent;
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(2, 0), |_| {}))
        .unwrap_err();
    assert!(error.is_timeout());
    rig.tws.broker().ack = Ack::Submitted;
    rig.tws.broker().unknown_symbols.insert("MSFT".into());
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(3, 0), |r| {
            r.instrument_id = "nasdaq:stock:MSFT".into()
        }))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Unsupported);
    assert!(error.is_unavailable());
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(4, 0), |r| {
            r.instrument_id = "binance:perp:BTCUSDT".into()
        }))
        .unwrap_err();
    assert!(error.is_unavailable());
    let error = rig
        .adapter
        .submit_order(&request(&rig.cid(5, 0), |r| {
            r.time_in_force = TimeInForce::Fok
        }))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::UnsupportedOrderType);
    assert_eq!(rig.tws.broker().placed.len(), 2);
}

/// Fills are emitted with their commission, or after a short wait.
#[test]
fn fills_carry_commissions() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let order_id = rig.last_order_id();
    rig.tws.execute(order_id, 4.0, "190.01", Some("1.25"));
    assert!(eventually(|| !rig.adapter.event_accounts().is_empty()));
    assert!(eventually(|| {
        let fills = rig.adapter.list_recent_fills(ACCOUNT, 0).unwrap();
        fills.len() == 1
    }));
    // The fill can be listed before its event is queued, so drain until
    // the fill event arrives.
    let mut events = Vec::new();
    assert!(eventually(|| {
        events.extend(rig.adapter.drain_events(ACCOUNT));
        events.iter().any(|e| e.fill.is_some())
    }));
    let fills: Vec<_> = events.iter().filter_map(|e| e.fill.as_ref()).collect();
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0].fee, d("1.25"));
    assert_eq!(fills[0].liquidity, "taker");
    let states: Vec<_> = events
        .iter()
        .filter_map(|e| e.order.as_ref())
        .map(|o| o.status)
        .collect();
    assert!(states.contains(&OrderState::PartiallyFilled), "{states:?}");
    rig.tws.execute(order_id, 6.0, "190.0", None);
    let mut late = Vec::new();
    assert!(eventually(|| {
        late.extend(
            rig.adapter
                .drain_events(ACCOUNT)
                .into_iter()
                .filter_map(|e| e.fill),
        );
        !late.is_empty()
    }));
    assert_eq!(late[0].fee, Decimal::ZERO);
    assert_eq!(late[0].quantity_base, Decimal::from(6));
    let listed = rig.adapter.list_recent_fills(ACCOUNT, 0).unwrap();
    let prices: Vec<Decimal> = listed.iter().map(|f| f.price).collect();
    assert_eq!(prices, [d("190.01"), d("190")]);
    assert!(
        rig.adapter
            .list_recent_fills(ACCOUNT, i64::MAX)
            .unwrap()
            .is_empty()
    );
    assert!(rig.adapter.list_open_orders(ACCOUNT).unwrap().is_empty());
}

/// Cancels confirm, conflict on IBKR errors or stay unknown.
#[test]
fn cancel_paths() {
    let rig = Rig::new();
    let first = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&first, |_| {})).unwrap();
    let state = rig.adapter.cancel_order(ACCOUNT, &first).unwrap();
    assert_eq!(state.status, OrderState::Canceled);
    assert_eq!(
        rig.adapter.cancel_order(ACCOUNT, &first).unwrap().status,
        OrderState::Canceled
    );
    assert_eq!(rig.tws.broker().canceled.len(), 1);
    let second = rig.cid(2, 0);
    rig.adapter.submit_order(&request(&second, |_| {})).unwrap();
    rig.tws.broker().cancel = CancelMode::Error;
    let refused = rig.adapter.cancel_order(ACCOUNT, &second).unwrap_err();
    assert_eq!(refused.code, ErrorCode::Conflict);
    assert!(
        refused.message.contains("can not be cancelled"),
        "{refused:?}"
    );
    let third = rig.cid(3, 0);
    rig.adapter.submit_order(&request(&third, |_| {})).unwrap();
    rig.tws.broker().cancel = CancelMode::Hold;
    assert!(
        rig.adapter
            .cancel_order(ACCOUNT, &third)
            .unwrap_err()
            .is_timeout()
    );
    assert!(
        rig.adapter
            .get_order_by_client_id(ACCOUNT, &third)
            .unwrap_err()
            .is_timeout()
    );
    let missing = rig
        .adapter
        .cancel_order(ACCOUNT, &rig.cid(9, 0))
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

/// A refused cancel (10148) is a CONFLICT, never a REJECTED order: the
/// session marks the trade `Cancelled` (as `ib_async` does) before the
/// adapter sees the error, and the adapter puts the status back.
#[test]
fn cancel_refusal_is_a_conflict_not_a_rejection() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let order_id = rig.last_order_id();
    rig.adapter.drain_events(ACCOUNT);
    rig.tws.broker().cancel = CancelMode::Error;
    let error = rig.adapter.cancel_order(ACCOUNT, &cid).unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(
        rig.adapter
            .drain_events(ACCOUNT)
            .iter()
            .all(|e| e.order.is_none())
    );
    assert!(
        rig.adapter
            .get_order_by_client_id(ACCOUNT, &cid)
            .unwrap_err()
            .is_timeout()
    );
    // IBKR's own report settles it: the order had filled.
    rig.tws.execute(order_id, 10.0, "190.01", Some("1"));
    assert!(eventually(|| rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &cid)
        .is_ok_and(
            |s| s.is_some_and(|s| s.status == OrderState::Filled)
        )));
    let states: Vec<OrderState> = rig
        .adapter
        .drain_events(ACCOUNT)
        .iter()
        .filter_map(|e| e.order.as_ref().map(|o| o.status))
        .collect();
    assert!(!states.contains(&OrderState::Rejected), "{states:?}");
}

/// After a refused cancel, a later real cancel is CANCELED, not REJECTED.
#[test]
fn refused_cancel_then_cancel_reports_canceled() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    rig.tws.broker().cancel = CancelMode::Error;
    assert_eq!(
        rig.adapter.cancel_order(ACCOUNT, &cid).unwrap_err().code,
        ErrorCode::Conflict
    );
    rig.tws.broker().cancel = CancelMode::Ok;
    let state = rig.adapter.cancel_order(ACCOUNT, &cid).unwrap();
    assert_eq!(state.status, OrderState::Canceled);
    assert_eq!(state.reason, None);
}

/// Amend returns IBKR's answer: a refused modification is a CONFLICT with
/// the order left working, no answer is an unknown outcome.
#[test]
fn amend_waits_for_ibkr_and_conflicts_on_refusal() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    rig.adapter.drain_events(ACCOUNT);
    rig.tws.broker().modify =
        ModifyMode::Reject(201, "Order rejected - reason: account DU1234567".to_owned());
    let error = rig
        .adapter
        .amend_order(ACCOUNT, &cid, Some(Decimal::from(150)), None, None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict);
    assert!(error.message.contains("***4567"), "{error:?}");
    assert!(!error.message.contains("DU1234567"));
    assert!(
        rig.adapter
            .drain_events(ACCOUNT)
            .iter()
            .all(|e| e.order.is_none())
    );
    let found = rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &cid)
        .unwrap()
        .unwrap();
    assert_eq!(found.status, OrderState::Acknowledged);
    rig.tws.broker().modify = ModifyMode::Silent;
    assert!(
        rig.adapter
            .amend_order(ACCOUNT, &cid, Some(Decimal::from(151)), None, None)
            .unwrap_err()
            .is_timeout()
    );
    rig.tws.broker().modify = ModifyMode::Ok;
    let state = rig
        .adapter
        .amend_order(ACCOUNT, &cid, Some(Decimal::from(152)), None, None)
        .unwrap();
    assert_eq!(state.status, OrderState::Acknowledged);
    assert_eq!(
        rig.adapter.cancel_order(ACCOUNT, &cid).unwrap().status,
        OrderState::Canceled
    );
}

/// An amendment that leaves a `PreSubmitted` status unchanged is answered
/// by the openOrder echo alone.
#[test]
fn amend_of_a_presubmitted_order_waits_for_the_echo() {
    let rig = Rig::new();
    rig.tws.broker().ack_status = "PreSubmitted".to_owned();
    let stop = rig.cid(1, 0);
    rig.adapter
        .submit_order(&request(&stop, |r| {
            r.order_type = OrderType::StopMarket;
            r.limit_price = None;
            r.trigger_price = Some(Decimal::from(180));
        }))
        .unwrap();
    let state = rig
        .adapter
        .amend_order(ACCOUNT, &stop, None, Some(d("181.5")), None)
        .unwrap();
    assert_eq!(state.status, OrderState::Acknowledged);
    assert_eq!(rig.tws.broker().placed.last().unwrap()[20], "181.5");
}

/// Amendments re-place the same IBKR order id.
#[test]
fn amend_modifies_the_working_order() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let state = rig
        .adapter
        .amend_order(
            ACCOUNT,
            &cid,
            Some(Decimal::from(189)),
            None,
            Some(Decimal::from(20)),
        )
        .unwrap();
    assert_eq!(state.status, OrderState::Acknowledged);
    assert_eq!(rig.tws.broker().placed.len(), 2);
    let placed = rig.tws.broker().placed.last().unwrap().clone();
    assert_eq!(placed[1], rig.tws.broker().placed[0][1], "same order id");
    assert_eq!((placed[17].as_str(), placed[19].as_str()), ("20", "189"));
    let stop = rig.cid(2, 0);
    rig.adapter
        .submit_order(&request(&stop, |r| {
            r.order_type = OrderType::StopMarket;
            r.limit_price = None;
            r.trigger_price = Some(Decimal::from(180));
        }))
        .unwrap();
    rig.adapter
        .amend_order(ACCOUNT, &stop, None, Some(Decimal::from(181)), None)
        .unwrap();
    assert_eq!(rig.tws.broker().placed.len(), 4);
    let placed = rig.tws.broker().placed.last().unwrap().clone();
    assert_eq!(placed[20], "181");
    rig.adapter.cancel_order(ACCOUNT, &cid).unwrap();
    let done = rig
        .adapter
        .amend_order(ACCOUNT, &cid, Some(Decimal::from(188)), None, None)
        .unwrap_err();
    assert_eq!(done.code, ErrorCode::Conflict);
    let missing = rig
        .adapter
        .amend_order(ACCOUNT, &rig.cid(7, 0), Some(Decimal::ONE), None, None)
        .unwrap_err();
    assert_eq!(missing.code, ErrorCode::NotFound);
}

/// Orders are found by orderRef; absence is confirmed only if recent; a
/// restarted adapter finds orders the gateway still has.
#[test]
fn query_by_client_id() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let found = rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &cid)
        .unwrap()
        .unwrap();
    assert_eq!(found.status, OrderState::Acknowledged);
    assert!(
        rig.adapter
            .get_order_by_client_id(ACCOUNT, &rig.cid(2, 0))
            .unwrap()
            .is_none()
    );
    let old = rig.cid(3, 13 * 3_600_000);
    assert!(
        rig.adapter
            .get_order_by_client_id(ACCOUNT, &old)
            .unwrap_err()
            .is_timeout()
    );
    rig.adapter.close();
    let restarted = Rig::on(rig.tws.clone(), config(rig.tws.port), None);
    let state = restarted
        .adapter
        .get_order_by_client_id(ACCOUNT, &cid)
        .unwrap()
        .unwrap();
    assert_eq!(state.client_order_id, cid);
}

/// TWS connectivity codes map to adapter health and trigger resyncs.
#[test]
fn connectivity_codes_drive_health() {
    let rig = Rig::new();
    rig.adapter.capabilities(ACCOUNT).unwrap();
    rig.tws
        .error(-1, 1100, "Connectivity between IB and TWS has been lost");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Unavailable
    ));
    let before = rig.tws.broker().requests.len();
    rig.tws
        .error(-1, 1102, "Connectivity restored - data maintained");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Healthy
    ));
    assert!(eventually(
        || rig.tws.broker().requests[before..].contains(&16)
    ));
    rig.tws
        .error(-1, 100, "Max rate of messages per second has been exceeded");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Degraded
    ));
    rig.tws.error(-1, 504, "Not connected");
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Unavailable
    ));
    rig.tws.error(-1, 2104, "Market data farm connection is OK");
    rig.tws.error(77, 202, "Order Canceled");
}

/// After a disconnect the adapter reconnects and replays missed fills.
#[test]
fn reconnect_resyncs_missed_events() {
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let order_id = rig.last_order_id();
    rig.adapter.drain_events(ACCOUNT);
    rig.tws.broker().refuse = 1;
    rig.tws.execute_offline(order_id, 10.0, "190.01");
    rig.tws.disconnect();
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Unavailable
    ));
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Healthy
    ));
    assert_eq!(rig.tws.broker().connections, 3);
    let mut events = Vec::new();
    assert!(eventually(|| {
        events.extend(rig.adapter.drain_events(ACCOUNT));
        events.iter().any(|e| e.fill.is_some())
            && events.iter().any(|e| {
                e.order
                    .as_ref()
                    .is_some_and(|o| o.status == OrderState::Filled)
            })
    }));
    assert_eq!(rig.adapter.resync(), 0);
    rig.adapter.close();
    assert_eq!(rig.adapter.resync(), 0);
    assert_eq!(rig.adapter.health().unwrap(), HealthState::Unavailable);
}

/// After a reconnect, cancels, amends and fills reach the session's new
/// trades: the session clears its trades on a disconnect, so the adapter
/// rebinds the orders it tracks.
#[test]
fn reconnect_rebinds_tracked_orders() {
    let rig = Rig::new();
    let first = rig.cid(1, 0);
    let second = rig.cid(2, 0);
    rig.adapter.submit_order(&request(&first, |_| {})).unwrap();
    rig.adapter.submit_order(&request(&second, |_| {})).unwrap();
    let second_id = rig.last_order_id();
    rig.tws.disconnect();
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Unavailable
    ));
    assert!(eventually(
        || rig.adapter.health().unwrap() == HealthState::Healthy
    ));
    let state = rig.adapter.cancel_order(ACCOUNT, &first).unwrap();
    assert_eq!(state.status, OrderState::Canceled);
    let amended = rig
        .adapter
        .amend_order(ACCOUNT, &second, Some(Decimal::from(189)), None, None)
        .unwrap();
    assert_eq!(amended.status, OrderState::Acknowledged);
    rig.tws.execute(second_id, 10.0, "189", Some("1"));
    assert!(eventually(|| rig
        .adapter
        .get_order_by_client_id(ACCOUNT, &second)
        .is_ok_and(
            |s| s.is_some_and(|s| s.status == OrderState::Filled)
        )));
}

/// Bound accounts route events of orders this process did not place.
#[test]
fn bound_accounts_receive_orders_placed_before_restart() {
    let first = Rig::new();
    let cid = first.cid(1, 0);
    first.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let order_id = first.last_order_id();
    first.adapter.close();
    let second = Rig::on(first.tws.clone(), config(first.tws.port), None);
    assert!(second.adapter.bind(ACCOUNT));
    assert!(!second.adapter.bind("unknown"));
    second.adapter.capabilities(ACCOUNT).unwrap();
    assert_eq!(second.adapter.event_accounts(), [ACCOUNT]);
    second.adapter.drain_events(ACCOUNT);
    first.tws.execute(order_id, 10.0, "190.0", Some("1"));
    assert!(eventually(|| second
        .adapter
        .drain_events(ACCOUNT)
        .iter()
        .any(|e| e.fill.is_some())));
}

/// Balances map from the account summary; positions come from the
/// gateway's position messages.
#[test]
fn account_summary_and_positions() {
    let rig = Rig::new();
    {
        let mut broker = rig.tws.broker();
        for (tag, value) in [
            ("NetLiquidation", "25000.5"),
            ("AvailableFunds", "12000"),
            ("SettledCash", "9000"),
            ("TotalCashValue", "10000"),
        ] {
            broker
                .summary
                .push((NUMBER.into(), tag.into(), value.into(), "USD".into()));
        }
        broker.summary.push((
            "U999".into(),
            "NetLiquidation".into(),
            "1".into(),
            "USD".into(),
        ));
    }
    let snap = rig.adapter.account_snapshot(ACCOUNT).unwrap();
    assert_eq!(
        (snap.equity, snap.available_margin),
        (d("25000.5"), Decimal::from(12_000))
    );
    assert_eq!(
        (snap.settled_cash, snap.unsettled_cash),
        (Some(Decimal::from(9000)), Some(Decimal::from(1000)))
    );
    assert_eq!(snap.currency, "USD");
    rig.adapter
        .submit_order(&request(&rig.cid(1, 0), |r| {
            r.instrument_id = SPY.into();
            r.limit_price = Some(Decimal::from(580));
        }))
        .unwrap();
    rig.adapter.close();
    {
        let mut broker = rig.tws.broker();
        let spy = broker.orders[0].con_id;
        broker.positions = vec![
            (
                NUMBER.into(),
                "SPY".into(),
                spy,
                "ARCA".into(),
                "5".into(),
                "579.5".into(),
            ),
            (
                NUMBER.into(),
                "QQQ".into(),
                2,
                "NASDAQ".into(),
                "-3".into(),
                "1".into(),
            ),
        ];
    }
    let restarted = Rig::on(rig.tws.clone(), config(rig.tws.port), None);
    // A fresh process knows no contract ids and TWS position messages carry
    // no primary exchange: holdings are qualified by contract id.
    let spy = rig.tws.broker().orders[0].con_id;
    rig.tws.broker().listings = vec![
        (spy, "SPY".into(), "ARCA".into()),
        (2, "QQQ".into(), "NASDAQ".into()),
    ];
    let mut rows: Vec<(String, Decimal)> = restarted
        .adapter
        .list_positions(ACCOUNT)
        .unwrap()
        .into_iter()
        .map(|p| (p.instrument_id, p.signed_qty))
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            ("nasdaq:stock:QQQ".to_owned(), Decimal::from(-3)),
            ("nyse:stock:SPY".to_owned(), Decimal::from(5)),
        ]
    );
    let by_id = |tws: &MockTws| {
        tws.broker()
            .lookups
            .iter()
            .filter(|(id, _)| *id != 0)
            .count()
    };
    assert_eq!(by_id(&rig.tws), 2);
    restarted.adapter.list_positions(ACCOUNT).unwrap();
    assert_eq!(by_id(&rig.tws), 2, "qualified contracts are cached");
    restarted
        .adapter
        .submit_order(&request(&restarted.cid(2, 0), |r| {
            r.instrument_id = SPY.into();
            r.limit_price = Some(Decimal::from(580));
        }))
        .unwrap();
    restarted.adapter.close();
    let positions = restarted.adapter.list_positions(ACCOUNT).unwrap();
    assert_eq!(positions.len(), 2, "{positions:?}");
    let spy_row = positions.iter().find(|p| p.instrument_id == SPY).unwrap();
    assert_eq!(spy_row.signed_qty, Decimal::from(5));
    assert_eq!(spy_row.entry_price, Some(d("579.5")));
}

/// A tag listed with a blank value makes the balance unavailable; an
/// incomplete summary too.
#[test]
fn blank_summary_value_is_unavailable() {
    for blank in ["NetLiquidation", "AvailableFunds"] {
        let rig = Rig::new();
        {
            let mut broker = rig.tws.broker();
            for (tag, value) in [("NetLiquidation", "25000.5"), ("AvailableFunds", "12000")] {
                let value = if tag == blank { "" } else { value };
                broker
                    .summary
                    .push((NUMBER.into(), tag.into(), value.into(), "USD".into()));
            }
        }
        let error = rig.adapter.account_snapshot(ACCOUNT).unwrap_err();
        assert!(error.message.contains("blank"), "{error}");
    }
    let rig = Rig::new();
    rig.tws.broker().summary.push((
        NUMBER.into(),
        "NetLiquidation".into(),
        "1".into(),
        "USD".into(),
    ));
    let error = rig.adapter.account_snapshot(ACCOUNT).unwrap_err();
    assert!(error.message.contains("incomplete"));
}

/// The private stream yields buffered events.
#[test]
fn streams_buffered_events() {
    let rig = Rig::new();
    rig.adapter
        .submit_order(&request(&rig.cid(1, 0), |_| {}))
        .unwrap();
    let mut stream = rig.adapter.stream_account_events(ACCOUNT).unwrap();
    assert!(stream.next().unwrap().order.is_some());
}

/// TWS error text naming the account is masked in reasons and logs.
#[test]
fn account_numbers_never_reach_logs_or_reasons() {
    let lines = support::log_lines();
    let rig = Rig::new();
    let cid = rig.cid(1, 0);
    rig.adapter.submit_order(&request(&cid, |_| {})).unwrap();
    let order_id = rig.last_order_id();
    rig.tws
        .error(order_id, 201, &format!("account {NUMBER} is not permitted"));
    assert!(eventually(|| rig.adapter.drain_events(ACCOUNT).iter().any(
        |e| e
            .order
            .as_ref()
            .is_some_and(|o| o.status == OrderState::Rejected
                && o.reason.as_deref().is_some_and(|r| r.contains("***4567")))
    )));
    let logged = lines.lock().unwrap().join("\n");
    assert!(logged.contains("IBKR message 201"), "{logged}");
    assert!(!logged.contains(NUMBER), "{logged}");
    let _ = AAPL;
}
