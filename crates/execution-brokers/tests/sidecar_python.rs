// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The SinoPac adapter against the real Python sidecar
//! (`joseph_execution/adapters/brokers/shioaji_sidecar.py`) hosting a fake
//! `shioaji` package (`tests/fixtures/fake_sdk`): protocol, process
//! supervision and SDK output separation, end to end. Runs when an
//! Execution Python environment is available (`JOSEPH_EXECUTION_PYTHON`,
//! `joseph-execution-engine/.venv`, or `uv` with
//! `JOSEPH_REQUIRE_PYTHON_COMPAT=1`); skipped otherwise.

mod support;

use std::path::Path;
use std::sync::Arc;

use joseph_execution_brokers::base::BrokerAdapter;
use joseph_execution_brokers::sinopac::bridge::ProcessLauncher;
use joseph_execution_brokers::sinopac::{SinopacAdapter, SinopacConfig};
use joseph_execution_core::enums::{OrderState, TradingStatus};
use joseph_execution_core::memory::ManualClock;
use joseph_execution_core::ports::{Clock, TradingAdapter};
use rust_decimal::Decimal;

use support::{cid, eventually, repository_root, tw_request};

/// Returns a launcher running the sidecar with the fake SDK, or `None`
/// when no Python environment is available.
fn launcher() -> Option<ProcessLauncher> {
    let root = repository_root();
    let script = root
        .join("joseph-execution-engine/src/joseph_execution/adapters/brokers/shioaji_sidecar.py");
    let fake_sdk = root.join("crates/execution-brokers/tests/fixtures/fake_sdk");
    let sources = root.join("joseph-execution-engine/src");
    let path = std::env::join_paths([fake_sdk.as_path(), sources.as_path()]).unwrap();
    let path = path.to_string_lossy().into_owned();
    let env = vec![("PYTHONPATH".to_owned(), path)];
    let script = script.to_string_lossy().into_owned();
    if let Ok(interpreter) = std::env::var("JOSEPH_EXECUTION_PYTHON") {
        return Some(ProcessLauncher {
            program: interpreter,
            args: vec![script],
            env,
        });
    }
    let venv = root.join("joseph-execution-engine/.venv/bin/python");
    if venv.is_file() {
        return Some(ProcessLauncher {
            program: venv.to_string_lossy().into_owned(),
            args: vec![script],
            env,
        });
    }
    let required = std::env::var("JOSEPH_REQUIRE_PYTHON_COMPAT").as_deref() == Ok("1");
    if required && Path::new("/usr/bin/env").exists() {
        let project = root
            .join("joseph-execution-engine")
            .to_string_lossy()
            .into_owned();
        return Some(ProcessLauncher {
            program: "uv".to_owned(),
            args: vec![
                "run".into(),
                "--project".into(),
                project,
                "python".into(),
                script,
            ],
            env,
        });
    }
    eprintln!("skipping the Python sidecar test: no Execution Python environment");
    None
}

/// Logs in, places an order and receives its acknowledgement and fill
/// through the real sidecar; closing stops the process.
#[test]
fn real_sidecar_round_trip() {
    let Some(launcher) = launcher() else {
        return;
    };
    let clock = Arc::new(ManualClock::new(support::TAIPEI_MONDAY_10));
    let clock_port: Arc<dyn Clock> = clock.clone();
    let mut config = SinopacConfig::new("key-123456", "secret-123456");
    config.ca_path = Some("/run/secrets/Sinopac.pfx".into());
    config.ca_password = Some("ca-pass-123".into());
    let adapter = SinopacAdapter::new(
        Some(config),
        Arc::new(launcher),
        clock_port,
        Arc::new(|account: &str| (account == "acct").then(|| "9A95-0000001".to_owned())),
        None,
        None,
    );
    let caps = adapter.capabilities("acct").unwrap();
    assert_eq!(caps.status, TradingStatus::Available, "{caps:?}");
    let order = cid(clock.now_ms(), 1);
    let result = adapter.submit_order(&tw_request("acct", &order)).unwrap();
    assert!(result.accepted);
    // The fake SDK fills inside place_order, so the trade is already done.
    assert_eq!(result.state.status, OrderState::Filled);
    let mut events = Vec::new();
    assert!(eventually(|| {
        events.extend(adapter.drain_events("acct"));
        events.iter().any(|e| {
            e.order
                .as_ref()
                .is_some_and(|o| o.status == OrderState::Filled)
        })
    }));
    let fill = events.iter().find_map(|e| e.fill.as_ref()).unwrap();
    assert_eq!(fill.quantity_base, Decimal::from(2000));
    assert_eq!(fill.price, Decimal::from(600));
    let snapshot = adapter.account_snapshot("acct").unwrap();
    assert_eq!(snapshot.settled_cash, Some(Decimal::from(1_000_000)));
    adapter.close();
    assert_eq!(adapter.launches(), 1);
}
