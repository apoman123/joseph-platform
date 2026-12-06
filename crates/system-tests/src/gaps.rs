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

/// The Rust Market service has no `mock` DEMO venue.
const MOCK: &str = "the Rust Market service has no `mock` DEMO venue (Python \
                    `market_data/adapters/mock.py`): it serves no mock:perp:BTCUSD or \
                    mock:stock:ACME instruments, candles, snapshots, books or stream updates";
/// The execution engines price from DEMO instruments the Rust Market lacks.
const MOCK_PRICES: &str = "the execution engine prices mock:perp:BTCUSD and mock:stock:ACME \
                           from the Market service, and the Rust Market service has no `mock` \
                           DEMO venue, so risk sees no mark or metadata and fails closed";
/// The Rust Market service has no scripts API.
const SCRIPTS: &str = "the Rust Market service has no scripts API (`/v1/scripts/*`, \
                       `/v1/script-scans`, `/v1/strategy-activations`, `/v1/signals`), no \
                       plugin strategies and no signal relay to the Execution service";
/// The Rust Market service has no venue list.
const VENUES: &str = "the Rust Market service has no `/v1/venues` route (venue capabilities \
                      and feed health)";
/// The Rust Market service has no metrics.
const METRICS: &str = "the Rust Market service has `/health` but no `/metrics` route \
                       (Prometheus registry)";
/// The Rust Execution service has no broker adapters.
const BROKERS: &str = "the Rust Execution service has no IBKR, SinoPac or Cathay adapter yet \
                       (`crates/execution-brokers` in progress): verifying a broker account \
                       reports the generic no-adapter note instead of Python's gate reason \
                       (`JOSEPH_IBKR_ENABLED=false`, `JOSEPH_SINOPAC_ENABLED=false`, the \
                       Cathay SDK note); every refusal before it matches";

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
    const fn market(test: &'static str, reason: &'static str) -> Self {
        Self {
            test,
            service: Service::Market,
            reason,
        }
    }

    /// Returns a gap of the Rust Execution service.
    const fn execution(test: &'static str, reason: &'static str) -> Self {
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
        "cross_service_system::test_candle_endpoint_latency_smoke",
        MOCK,
    ),
    Gap::market(
        "cross_service_system::test_every_private_endpoint_requires_auth",
        SCRIPTS,
    ),
    Gap::market(
        "cross_service_system::test_market_stream_delivers_candles",
        MOCK,
    ),
    Gap::market(
        "cross_service_system::test_signal_creates_exactly_one_paper_order",
        MOCK_PRICES,
    ),
    Gap::market(
        "cross_service_system::test_user_stream_requires_token_and_streams_orders",
        MOCK_PRICES,
    ),
    Gap::market(
        "demo_stock_system::test_acme_buy_volume_is_classified",
        MOCK,
    ),
    Gap::market("demo_stock_system::test_acme_daily_bars_are_sessions", MOCK),
    Gap::market(
        "demo_stock_system::test_acme_hourly_bars_follow_xnys_sessions",
        MOCK,
    ),
    Gap::market(
        "demo_stock_system::test_acme_instrument_contract_fields",
        MOCK,
    ),
    Gap::market(
        "demo_stock_system::test_acme_is_screened_with_listed_security_thresholds",
        SCRIPTS,
    ),
    Gap::market(
        "demo_stock_system::test_acme_snapshot_has_no_funding_or_open_interest",
        MOCK,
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
        "equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_labor_day",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_weekend",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_weeknight",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_day_limit_rests_in_session_and_expires_at_the_close",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_day_orders_are_refused_on_24x7_markets",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_in_session_fill_settles_t_plus_one",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_paper_account_cannot_flag_outside_rth",
        MOCK_PRICES,
    ),
    Gap::market(
        "equity_trading_system::test_queue_policy_queues_a_closed_market_day_order_for_the_open",
        MOCK_PRICES,
    ),
    Gap::market(
        "execution_system::test_far_limit_is_rejected_by_price_band",
        MOCK_PRICES,
    ),
    Gap::market(
        "execution_system::test_idempotency_key_replays_and_conflicts",
        MOCK_PRICES,
    ),
    Gap::market(
        "execution_system::test_paper_market_order_fills_and_close_flattens",
        MOCK_PRICES,
    ),
    Gap::market(
        "execution_system::test_preview_reports_every_risk_check",
        MOCK_PRICES,
    ),
    Gap::market("execution_system::test_tenant_isolation", MOCK_PRICES),
    Gap::market(
        "market_system::test_auto_live_cannot_be_activated_from_market_engine",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_builtin_indicator_catalog_and_default_studies",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_candles_have_provenance_and_finality",
        MOCK,
    ),
    Gap::market("market_system::test_health_and_metrics", METRICS),
    Gap::market(
        "market_system::test_instrument_search_is_venue_scoped",
        MOCK,
    ),
    Gap::market("market_system::test_signals_are_tenant_scoped", SCRIPTS),
    Gap::market(
        "market_system::test_snapshot_orderbook_and_builtin_filter_scan",
        MOCK,
    ),
    Gap::market(
        "market_system::test_strategy_backtest_and_activation_lifecycle",
        SCRIPTS,
    ),
    Gap::market(
        "market_system::test_venues_report_capabilities_and_health",
        VENUES,
    ),
    Gap::market(
        "rates_system::test_rate_series_cannot_be_activated",
        SCRIPTS,
    ),
    Gap::execution(
        "live_arming_system::test_arming_an_unverified_account_is_refused_cathay",
        BROKERS,
    ),
    Gap::execution(
        "live_arming_system::test_arming_an_unverified_account_is_refused_ibkr",
        BROKERS,
    ),
    Gap::execution(
        "live_arming_system::test_arming_an_unverified_account_is_refused_sinopac",
        BROKERS,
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
        let test = "execution_system::test_tenant_isolation";
        assert!(gaps_of(test, Implementation::Python, Implementation::Rust).is_empty());
        assert_eq!(
            gaps_of(test, Implementation::Rust, Implementation::Python).len(),
            1
        );
        let broker = "live_arming_system::test_arming_an_unverified_account_is_refused_ibkr";
        assert!(gaps_of(broker, Implementation::Rust, Implementation::Python).is_empty());
        assert_eq!(
            gaps_of(broker, Implementation::Python, Implementation::Rust)[0].reason,
            BROKERS
        );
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
