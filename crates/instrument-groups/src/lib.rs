// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Preset instrument groups and a deterministic membership resolver for the
//! multi-instrument backtest.
//!
//! # Contract
//!
//! * [`groups`] holds the preset group definitions as data: an id, a name, a
//!   description and a [`groups::GroupRule`] saying how membership resolves
//!   (static list, top-N by market cap, index constituents, or an
//!   asset-class/market-type/venue filter).
//! * [`resolver::resolve`] turns a group definition plus the live instrument
//!   list into the member instrument ids. Runtime data a rule may need (a
//!   market-cap map for top-N groups, an index-constituent set for `sp500`)
//!   is supplied by the caller; missing runtime data is an ``Err(String)``,
//!   never a silent empty group.
//! * [`request`] is the thin JSON wrapper: one request object in, one
//!   resolution object out ([`request::resolve_group_from_json`]).
//!
//! # Determinism
//!
//! [`resolver::resolve`] never reads the clock: the caller passes
//! `resolved_at_ms` and it is stamped through unchanged, so identical inputs
//! always produce identical output. Member ordering is pinned: static,
//! filter and constituent groups sort ids ascending; top-N groups rank by
//! cap descending with ties broken by id ascending.
//!
//! # Presets
//!
//! | id | rule |
//! | -- | ---- |
//! | `crypto-majors` | static BTC/ETH/SOL ids anchored to Binance spot |
//! | `crypto-top-n` | top-N crypto instruments by market cap (N is a runtime parameter, default 50) |
//! | `sp500` | index constituents supplied by the caller |
//! | `us-equities` | filter: EQUITY on nasdaq/nyse/cboe |
//! | `tw-equities` | filter: EQUITY on twse/tpex |
//! | `perps` | filter: market type ``perp`` |
//! | `treasury-rates` | filter: market type ``rate`` |

pub mod groups;
pub mod instrument;
pub mod request;
pub mod resolver;

pub use groups::{
    CRYPTO_MAJORS, CRYPTO_TOP_N, PERPS, SP_500, TREASURY_RATES, TW_EQUITIES, US_EQUITIES,
};
pub use groups::{GroupDef, GroupRule, preset, presets};
pub use instrument::{AssetClass, InstrumentInfo, MarketType};
pub use resolver::{Resolution, ResolveInput, resolve};
