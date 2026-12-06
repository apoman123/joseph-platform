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

/// Every documented gap, by test. Empty: every case passes against every
/// mix of Python and Rust engines (see `crates/system-tests/README.md`).
pub const GAPS: &[Gap] = &[];

/// Returns the gaps of `test` with `market` and `execution` as the engine
/// implementations (several when both engines lack something).
pub fn gaps_of(test: &str, market: Implementation, execution: Implementation) -> Vec<&'static Gap> {
    gaps_in(GAPS, test, market, execution)
}

/// Returns the gaps of `test` in `list` for the `market` and `execution`
/// implementations.
fn gaps_in<'a>(
    list: &'a [Gap],
    test: &str,
    market: Implementation,
    execution: Implementation,
) -> Vec<&'a Gap> {
    list.iter()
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
        let list = [
            Gap::market(test, "no signals"),
            Gap::execution(test, "no orders"),
        ];
        assert_eq!(
            gaps_in(&list, test, Implementation::Rust, Implementation::Python).len(),
            1
        );
        assert_eq!(
            gaps_in(&list, test, Implementation::Python, Implementation::Rust)[0].service,
            Service::Execution
        );
        assert_eq!(
            gaps_in(&list, test, Implementation::Rust, Implementation::Rust).len(),
            2
        );
        assert!(gaps_in(&list, test, Implementation::Python, Implementation::Python).is_empty());
        assert!(gaps_of(test, Implementation::Rust, Implementation::Rust).is_empty());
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
