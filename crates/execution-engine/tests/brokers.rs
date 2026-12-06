// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Broker wiring of the service (Python `tests/security/test_broker_safety`
//! and `tests/unit/test_broker_wiring` cases): the default deployment never
//! reaches a broker, the LIVE flag alone opens none, and an open broker
//! reads the broker account number sealed in the vault.

mod support;

use std::collections::BTreeMap;
use std::sync::Arc;

use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::enums::TradingStatus;
use joseph_execution_core::ports::Store;

use support::engine_with;

/// Returns tenant A's principal.
fn tenant_a() -> Principal {
    Principal::new("tenant-a", "user-a")
}

/// Every broker refuses with Python's message while the deployment gates
/// it, and nothing is ever connected.
#[test]
fn default_deployment_never_reaches_a_broker() {
    for live in [false, true] {
        let test = engine_with(None, |s| s.live_trading_enabled = live, None, None);
        let brokers = &test.engine.registry.brokers;
        assert_eq!(
            brokers.keys().map(String::as_str).collect::<Vec<_>>(),
            ["cathay", "ibkr", "sinopac"]
        );
        for (name, adapter) in brokers {
            let caps = adapter.capabilities("acct").unwrap();
            assert_eq!(caps.status, TradingStatus::TradingUnavailable, "{name}");
            let error = adapter.cancel_order("acct", "x").unwrap_err();
            assert_eq!(error.code.as_str(), "LIVE_TRADING_DISABLED", "{name}");
            let expected = match (name.as_str(), live) {
                ("cathay", _) => "Awaiting the Cathay API SDK".to_owned(),
                (_, false) => format!(
                    "{name} trading is unavailable: live trading is disabled on this deployment \
                     (JOSEPH_LIVE_TRADING_ENABLED=false)"
                ),
                (_, true) => format!("{name} trading is unavailable: the broker is not enabled"),
            };
            assert!(
                error.message.contains(&expected),
                "{name}: {}",
                error.message
            );
        }
        assert_eq!(
            test.engine
                .brokers
                .run_once(&test.engine.store, &test.engine.oms)
                .unwrap(),
            0
        );
        let calls = test.engine.registry.live_calls();
        assert!(calls["ibkr"].contains(&"cancel_order".to_owned()));
    }
}

/// An enabled IBKR broker resolves the account number sealed in the vault
/// and fails closed while the gateway is unreachable.
#[test]
fn open_broker_reads_the_sealed_account_number() {
    let test = engine_with(
        None,
        |s| {
            s.live_trading_enabled = true;
            s.brokers.ibkr_enabled = true;
            // Nothing listens on port 1: the connection is refused at once.
            s.brokers.ibkr_port = 1;
            s.brokers.ibkr_paper = false;
        },
        None,
        None,
    );
    let credentials = BTreeMap::from([("account".to_owned(), "DU1234567".to_owned())]);
    let summary = test
        .engine
        .accounts
        .connect_start(&tenant_a(), "ibkr", "IB", &credentials, true)
        .unwrap();
    let account_id = summary["account_id"].as_str().unwrap().to_owned();
    let lookup = joseph_execution_engine::brokers::broker_account_lookup(
        Arc::clone(&test.engine.store),
        test.engine.vault.clone(),
    );
    assert_eq!(lookup(&account_id).as_deref(), Some("DU1234567"));
    assert_eq!(lookup("missing"), None);
    let ibkr = &test.engine.registry.brokers["ibkr"];
    let caps = ibkr.capabilities(&account_id).unwrap();
    assert_eq!(caps.status, TradingStatus::TradingUnavailable);
    let note = caps.notes.last().unwrap();
    assert!(
        note.contains("IB Gateway unreachable at 127.0.0.1:1"),
        "{note}"
    );
    let unbound = ibkr.capabilities("acct-unknown").unwrap();
    assert!(
        unbound
            .notes
            .last()
            .unwrap()
            .contains("no IBKR account number")
    );
    assert!(test.engine.store.read(|_| ()).is_ok());
}
