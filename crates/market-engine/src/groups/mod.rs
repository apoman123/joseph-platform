// SPDX-License-Identifier: MIT
//! Instrument groups: the `joseph-instrument-groups` crate's presets and
//! the caller's groups, a port of the Python Market service's
//! `joseph/instrument_groups` package with the same contracts, status
//! codes, messages and stored rows.
//!
//! Every route requires a bearer token. The catalogue lists the system
//! presets next to the caller's groups, and resolving a group runs its
//! rule through the Rust resolver against the live registry, stamped
//! with its resolution time. User groups follow the watchlist shape:
//! they belong to the token's tenant and user, carry a revision, and
//! mirror a preset or hold explicit instrument IDs.
//!
//! The [`service::GroupResolver`] trait is the seam the multi-instrument
//! backtest package consumes (ADR 0013): it expands group IDs through
//! this service with its registry, CoinGecko and S&P 500 sources, its TTL
//! cache and its `MISSING_DATA` mapping kept entirely on the groups side.

pub mod models;
pub mod routes;
pub mod service;
pub mod sources;

pub use models::{
    MAX_DESCRIPTION, MAX_INSTRUMENTS, MAX_NAME, MAX_USER_GROUPS, PresetSummary, ResolvedGroup,
    UserGroup, UserGroupInput, new_user_group_id,
};
pub use routes::routes;
pub use service::{GroupResolver, Groups, IdSource, TTL_MS};
pub use sources::{Coin, CoinGeckoCoins, CoinMarkets, LicensedSp500, Sp500Constituents};
