// SPDX-License-Identifier: MIT
//! Names of the Execution tables.
//!
//! The tables, indexes and audit triggers are created and changed only by
//! the versioned migrations shared with the Python service
//! ([`super::migrations`]); the repositories read and write these tables.

/// Names of the Execution tables, in creation order.
pub const TABLES: &[&str] = &[
    "account_live_arming",
    "accounts",
    "audit_events",
    "credentials",
    "deployments",
    "fills",
    "kill_switches",
    "order_intents",
    "orders",
    "outbox",
    "positions",
    "reservations",
    "risk_limits",
    "simulator_orders",
    "simulator_settlements",
];
