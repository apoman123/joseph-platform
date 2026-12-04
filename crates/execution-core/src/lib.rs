// SPDX-License-Identifier: AGPL-3.0-only
//! Execution domain: order intents, risk gateway, OMS state machine and audit.
//!
//! A pure port of the Python `joseph_execution` domain, risk, OMS and
//! reconciliation packages: no async runtime, HTTP, database or broker
//! crates. Side effects go through the synchronous traits in `ports`;
//! `memory` and `paper` provide in-memory implementations and the PAPER
//! venue simulator.

pub mod decimals;
pub mod demo_market;
pub mod domain;
pub mod enums;
pub mod error;
pub mod ids;
pub mod memory;
pub mod oms;
pub mod paper;
pub mod ports;
pub mod reconciliation;
pub mod risk;

pub use error::{ErrorCode, ErrorKind, ExecutionError};

#[cfg(test)]
pub(crate) mod testkit {
    //! Shared helpers of the unit tests.

    use rust_decimal::Decimal;

    /// Parses a decimal literal of a test.
    pub fn d(text: &str) -> Decimal {
        text.parse().expect("test decimals are valid")
    }
}
