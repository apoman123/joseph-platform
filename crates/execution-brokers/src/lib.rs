// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Securities broker adapters of the Execution service: a port of the
//! Python `joseph_execution.adapters.brokers` package.
//!
//! * [`ibkr`] — Interactive Brokers over the TWS API socket protocol,
//!   implemented natively (the subset `ib_async` 2.1 uses);
//! * [`sinopac`] — SinoPac through a thin Python sidecar that hosts the
//!   Shioaji SDK and speaks a versioned JSON-lines protocol over stdio;
//!   every mapping, validation and state rule stays in Rust;
//! * [`cathay`] — fail-closed until Cathay publishes an SDK;
//! * [`catalog`] — builds the three behind the deployment's gates
//!   (`JOSEPH_LIVE_TRADING_ENABLED`, `JOSEPH_IBKR_ENABLED`,
//!   `JOSEPH_SINOPAC_ENABLED` and the presence of the configuration).
//!
//! Every adapter implements the execution core's synchronous
//! [`TradingAdapter`](joseph_execution_core::ports::TradingAdapter) port
//! plus the broker pump hooks of [`base::BrokerAdapter`]. The core's LIVE
//! gates (account arming, preview tokens, AUTO_LIVE consent, the Risk
//! Gateway and kill switches) apply to every order before an adapter sees
//! it.

pub mod base;
pub mod capabilities;
pub mod catalog;
pub mod cathay;
pub mod ibkr;
pub mod log;
pub mod pyfloat;
pub mod sinopac;
