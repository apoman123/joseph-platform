// SPDX-License-Identifier: MIT
//! The Rust Execution service around `joseph-execution-core`.
//!
//! Composition of the pure execution domain with its adapters, ported from
//! the Python `joseph_execution` service:
//!
//! * [`storage`] — SQLx repositories on the Python schema (SQLite and
//!   PostgreSQL), with transactions, compare-and-set and the database's
//!   unique constraints;
//! * [`vault`] — the AES-256-GCM credential envelope of the Python vault,
//!   byte-compatible in both directions;
//! * [`api`] — the Axum HTTP/WS API with the Python routes, auth, request
//!   validation, response shapes and error envelopes;
//! * [`services`] — account, deployment and signal-intake services;
//! * [`shadow`], [`resolver`] — the SHADOW recorder and the adapter
//!   registry (PAPER and SHADOW simulate; LIVE resolves to the crypto venue
//!   adapters of `joseph-execution-venues` and the broker adapters of
//!   `joseph-execution-brokers` behind Python's gates, or to fail-closed
//!   adapters);
//! * [`brokers`] — the broker account lookup, adapter factory and broker
//!   event pump;
//! * [`venues`], [`live_streams`] — venue settings, the vault credential
//!   source, the OMS order directory and the private stream supervisor;
//! * [`market_http`] — the HTTP market gateway (`JOSEPH_MARKET_GATEWAY=http`);
//! * [`jobs`] — background loops (simulator pump, outbox delivery,
//!   broker events, reconciliation, kill-switch enforcement) with graceful
//!   shutdown.

pub mod api;
pub mod app;
pub mod brokers;
pub mod config;
pub mod handover;
pub mod jobs;
pub mod live_streams;
pub mod market_http;
pub mod metrics;
pub mod redact;
pub mod resolver;
pub mod services;
pub mod shadow;
pub mod step_up;
pub mod storage;
pub mod streams;
pub mod vault;
pub mod venues;
