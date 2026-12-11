// SPDX-License-Identifier: MIT
//! Cross-service system tests, ported one-to-one from `system-tests/tests`.
//!
//! Each module ports one Python file (`test_<module>.py`) and keeps its test
//! names, so `market_system::test_health_and_metrics` is
//! `tests/test_market_system.py::test_health_and_metrics`; parametrized
//! Python cases become one Rust test per parameter id. Every test is
//! `#[ignore]`d and also needs `JOSEPH_SYSTEM_TESTS=1`:
//!
//! ```text
//! JOSEPH_SYSTEM_TESTS=1 cargo test -p joseph-system-tests --test system -- --ignored
//! ```
//!
//! All modules share one stack (one test binary), started on first use.

mod alerts_system;
mod anchored_studies_system;
mod crash_recovery_system;
mod cross_service_system;
mod demo_stock_system;
mod end_to_end_signal_system;
mod equity_trading_system;
mod execution_system;
mod live_arming_system;
mod market_system;
mod pine_system;
mod rates_system;
mod screener_system;
mod sdk_strategies_system;
mod sessions_system;
mod support;
