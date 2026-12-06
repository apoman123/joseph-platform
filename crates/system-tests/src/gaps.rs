// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Documented gaps of the Rust services: system tests that cannot pass yet
//! against a Rust engine, with the reason.
//!
//! [`crate::session`] skips a listed test (printing the reason) when the
//! engine it names is the Rust one, so every engine mix runs green with its
//! gaps explicit. `JOSEPH_SYSTEM_RUN_KNOWN_GAPS=1` runs them anyway, to see
//! whether a gap has closed. Results of the last full runs are in
//! `crates/system-tests/README.md`.

use crate::config::Implementation;

/// Variable that runs the listed tests instead of skipping them.
pub const RUN_KNOWN_GAPS: &str = "JOSEPH_SYSTEM_RUN_KNOWN_GAPS";

/// The Rust Market service has no scripts API.
const SCRIPTS: &str = "the Rust Market service has no scripts API (`/v1/scripts/*`, \
                       `/v1/script-scans`, `/v1/strategy-activations`, `/v1/signals`), no \
                       plugin strategies and no signal relay to the Execution service";

/// One test that cannot pass against a Rust engine yet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gap {
    /// Test path (`module::test_name`, the test thread's name).
    pub test: &'static str,
    /// Engine whose Rust implementation lacks the feature.
    pub service: Service,
    /// Why.
    pub reason: &'static str,
}

/// Service a gap belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    /// The Market service.
    Market,
    /// The Execution service.
    Execution,
}

impl Gap {
    /// Returns a gap of the Rust Market service.
    pub const fn market(test: &'static str, reason: &'static str) -> Self {
        Self {
            test,
            service: Service::Market,
            reason,
        }
    }

    /// Returns a gap of the Rust Execution service.
    pub const fn execution(test: &'static str, reason: &'static str) -> Self {
        Self {
            test,
            service: Service::Execution,
            reason,
        }
    }
}

/// Every documented gap, by test.
pub const GAPS: &[Gap] = &[
    Gap::market(
        "anchored_studies_system::test_anchor_beyond_the_run_limit_is_reported",
        SCRIPTS,
    ),
    Gap::market(
        "anchored_studies_system::test_anchored_vwap_starts_at_its_anchor_bar",
        SCRIPTS,
    ),
    Gap::market(
        "cross_service_system::test_every_private_endpoint_requires_auth",
        SCRIPTS,
    ),
    Gap::market(
        "demo_stock_system::test_acme_is_screened_with_listed_security_thresholds",
        SCRIPTS,
    ),
    Gap::market(
        "demo_stock_system::test_volume_delta_on_acme_is_trade_classification",
        SCRIPTS,
    ),
    Gap::market(
        "end_to_end_signal_system::test_activation_signal_becomes_one_paper_order",
        SCRIPTS,
    ),
    Gap::market(
        "end_to_end_signal_system::test_builtin_strategy_activation_evaluates_cleanly",
        SCRIPTS,
    ),
    Gap::market(
        "end_to_end_signal_system::test_probe_catalog_entry_is_a_plugin_strategy",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_auto_live_cannot_be_activated_from_market_engine",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_builtin_indicator_catalog_and_default_studies",
        SCRIPTS,
    ),
    Gap::market("market_system::test_signals_are_tenant_scoped", SCRIPTS),
    Gap::market(
        "market_system::test_snapshot_orderbook_and_builtin_filter_scan",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_strategy_backtest_and_activation_lifecycle",
        SCRIPTS,
    ),
    Gap::market(
        "rates_system::test_rate_series_cannot_be_activated",
        SCRIPTS,
    ),
];

/// Returns the gaps of `test` with `market` and `execution` as the engine
/// implementations (several when both engines lack something).
pub fn gaps_of(test: &str, market: Implementation, execution: Implementation) -> Vec<&'static Gap> {
    GAPS.iter()
        .filter(|gap| gap.test == test)
        .filter(|gap| match gap.service {
            Service::Market => market == Implementation::Rust,
            Service::Execution => execution == Implementation::Rust,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that gaps apply only to the Rust implementation they name.
    #[test]
    fn gaps_follow_the_engine_mix() {
        let test = "market_system::test_signals_are_tenant_scoped";
        assert!(gaps_of(test, Implementation::Python, Implementation::Rust).is_empty());
        assert_eq!(
            gaps_of(test, Implementation::Rust, Implementation::Python).len(),
            1
        );
        assert!(gaps_of(test, Implementation::Python, Implementation::Python).is_empty());
    }

    /// Checks that every gap names a test once per service.
    #[test]
    fn gaps_are_unique() {
        for (index, gap) in GAPS.iter().enumerate() {
            assert!(gap.test.contains("::test_"), "{}", gap.test);
            assert!(
                !GAPS[..index]
                    .iter()
                    .any(|other| other.test == gap.test && other.service == gap.service),
                "{}",
                gap.test
            );
        }
    }
}
