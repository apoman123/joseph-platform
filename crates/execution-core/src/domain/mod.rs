// SPDX-License-Identifier: MIT
//! Execution domain kernel: orders, intents, fills, positions, accounts,
//! risk decisions, kill switches, audit records and deployments.
//!
//! Nothing here performs I/O.

pub mod accounts;
pub mod audit;
pub mod deployments;
pub mod equities;
pub mod identity;
pub mod intents;
pub mod kill_switch;
pub mod market;
pub mod orders;
pub mod positions;
pub mod risk;
pub mod simulation;
pub mod wire;
