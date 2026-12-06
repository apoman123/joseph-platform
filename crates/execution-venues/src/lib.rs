// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Live crypto venue adapters behind the `joseph-execution-core` trading
//! port (port of `joseph_execution.adapters.venues`).
//!
//! The shared layer mirrors the Python package module by module:
//!
//! * [`live`] — [`live::LiveVenueAdapter`], the guards every venue shares
//!   (global LIVE gate, credentials, health and permission caches,
//!   venue-rejection mapping) around a venue's [`live::VenueProtocol`];
//! * [`http`], [`ratelimit`], [`signing`], [`wire`], [`ws`] — the
//!   rate-limited HTTP transport, sliding-window budgets, HMAC signing,
//!   wire codecs and the reconnecting private stream;
//! * [`credentials`], [`directory`] — the credential source (the vault in
//!   production) and the read-only OMS order directory;
//! * [`catalog`] — documented capabilities and the adapter factory;
//! * [`binance`], [`bitget`], [`mexc`] — the HMAC-signed venues;
//! * [`hyperliquid`], [`hyperliquid_signing`] — the API wallet (EIP-712)
//!   signed venue.
//!
//! The trading port is synchronous; adapters run their async I/O on a
//! [`runtime::VenueRuntime`] and block the calling thread for the answer,
//! so callers on an async runtime use `spawn_blocking`.

pub mod binance;
pub mod bitget;
pub mod catalog;
pub mod credentials;
pub mod directory;
pub mod errors;
pub mod http;
pub mod hyperliquid;
pub mod hyperliquid_signing;
pub mod lighter;
pub mod lighter_crypto;
pub mod lighter_signer;
pub mod live;
pub mod log;
pub mod mexc;
pub mod mexc_protobuf;
pub mod pyjson;
pub mod ratelimit;
pub mod runtime;
pub mod signing;
pub mod testing;
pub mod timer;
pub mod wire;
pub mod ws;
