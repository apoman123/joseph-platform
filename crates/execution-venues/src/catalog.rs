// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Documented trading capabilities of the five crypto venues and the
//! factory of the ported live adapters (port of `catalog.py`).
//!
//! Values follow each venue's official API documentation and are
//! re-verified per account at runtime: an adapter reports `AVAILABLE` only
//! with stored credentials, a healthy venue and a passing permission probe,
//! and always negotiates one-way position mode.

use std::collections::BTreeMap;
use std::sync::Arc;

use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::enums::{MarginMode, OrderType, TimeInForce, TradingStatus};
use joseph_execution_core::ports::PortResult;

use crate::binance::Binance;
use crate::bitget::Bitget;
use crate::hyperliquid::Hyperliquid;
use crate::lighter::Lighter;
use crate::live::{LiveVenueAdapter, StreamingAdapter, VenueDeps};
use crate::mexc::Mexc;

/// Crypto venues; the only names venue settings accept.
pub const CRYPTO_VENUES: [&str; 5] = ["binance", "bitget", "hyperliquid", "lighter", "mexc"];

/// Crypto venues with a live adapter in this crate (all of them).
pub const PORTED_VENUES: [&str; 5] = ["binance", "bitget", "hyperliquid", "lighter", "mexc"];

/// Returns the documented capabilities of crypto `venue` (status
/// `TRADING_UNAVAILABLE`), `None` for other venues.
pub fn documented(venue: &str) -> Option<TradingCapabilities> {
    use MarginMode::{Cross, Isolated};
    use OrderType::{Limit, Market, StopLimit, StopMarket};
    use TimeInForce::{Fok, Gtc, Ioc, PostOnly};
    let (tifs, amend, batch, modes, margins, note): (
        Vec<TimeInForce>,
        bool,
        bool,
        Vec<&str>,
        Vec<MarginMode>,
        &str,
    ) = match venue {
        "binance" => (
            vec![Gtc, Ioc, Fok, PostOnly],
            true,
            true,
            vec!["ONE_WAY", "HEDGE"],
            vec![Isolated, Cross],
            "USDⓈ-M /fapi/v1/order with newClientOrderId; stop orders via /fapi/v1/algoOrder \
             (clientAlgoId) since 2025-12-09; only LIMIT orders can be amended; user data on the \
             /private stream.",
        ),
        "hyperliquid" => (
            vec![Gtc, Ioc, PostOnly],
            true,
            true,
            vec!["ONE_WAY"],
            vec![Isolated, Cross],
            "POST /exchange signed by a user-approved API (agent) wallet; cloid for idempotency; \
             market orders are aggressive IOC limits.",
        ),
        "lighter" => (
            vec![Gtc, Ioc, PostOnly],
            true,
            false,
            vec!["ONE_WAY"],
            vec![Cross],
            "Official lighter-sdk SignerClient with API key index and nonce; client_order_index \
             (uint48) for cancel, modify and accountOrders lookups; orders are accepted \
             asynchronously.",
        ),
        "bitget" => (
            vec![Gtc, Ioc, Fok, PostOnly],
            true,
            true,
            vec!["ONE_WAY", "HEDGE"],
            vec![Isolated, Cross],
            "Unified Trading Account (API v3) place-order with clientOid; Classic accounts must \
             upgrade to UTA; stop orders are trigger strategy orders.",
        ),
        "mexc" => (
            vec![Gtc, Ioc, Fok, PostOnly],
            false,
            true,
            vec!["ONE_WAY", "HEDGE"],
            vec![Isolated, Cross],
            "Futures /api/v1/private/order/create with externalOid. Order API eligibility needs \
             KYC and the 'Order Placing' key permission (reopened 2026-03-31) and varies by \
             region; no sandbox.",
        ),
        _ => return None,
    };
    let mut caps = TradingCapabilities::full(venue, TradingStatus::TradingUnavailable);
    caps.order_types = vec![Market, Limit, StopMarket, StopLimit];
    caps.time_in_force = tifs;
    caps.amend = amend;
    caps.batch = batch;
    caps.position_modes = modes.into_iter().map(str::to_owned).collect();
    caps.margin_modes = margins;
    caps.notes = vec![note.to_owned()];
    Some(caps)
}

/// Returns `deps` for `venue`: its sandbox default (when listed in
/// `sandbox_venues`) and its endpoint overrides from `urls`.
fn venue_deps(
    deps: &VenueDeps,
    venue: &str,
    sandbox_venues: &[String],
    urls: &BTreeMap<String, BTreeMap<String, String>>,
) -> VenueDeps {
    let mut own = deps.clone();
    own.options.sandbox = sandbox_venues.iter().any(|v| v == venue);
    own.urls = urls.get(venue).cloned().unwrap_or_default();
    own
}

/// Creates the live adapter of every ported venue ([`PORTED_VENUES`]),
/// sharing `deps` (credentials, clock, options, directory ...); venues in
/// `sandbox_venues` default to their test environment and `urls` holds
/// per-venue endpoint overrides.
///
/// Each adapter still refuses accounts without stored credentials.
///
/// # Errors
///
/// `VENUE_UNAVAILABLE` when an HTTP stack cannot start.
pub fn build_live_adapters(
    deps: &VenueDeps,
    sandbox_venues: &[String],
    urls: &BTreeMap<String, BTreeMap<String, String>>,
) -> PortResult<BTreeMap<String, Arc<dyn StreamingAdapter>>> {
    let mut adapters: BTreeMap<String, Arc<dyn StreamingAdapter>> = BTreeMap::new();
    for venue in PORTED_VENUES {
        let own = venue_deps(deps, venue, sandbox_venues, urls);
        let adapter: Arc<dyn StreamingAdapter> = match venue {
            "binance" => Arc::new(LiveVenueAdapter::new(Binance::new(own))),
            "bitget" => Arc::new(LiveVenueAdapter::new(Bitget::new(own))),
            "hyperliquid" => Arc::new(LiveVenueAdapter::new(Hyperliquid::new(own))),
            "lighter" => Arc::new(LiveVenueAdapter::new(Lighter::new(own))),
            _ => Arc::new(LiveVenueAdapter::new(Mexc::new(own))),
        };
        adapters.insert(venue.to_owned(), adapter);
    }
    Ok(adapters)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Documents every crypto venue and nothing else.
    #[test]
    fn documents_the_crypto_venues() {
        for venue in CRYPTO_VENUES {
            let caps = documented(venue).unwrap();
            assert_eq!(caps.status, TradingStatus::TradingUnavailable);
            assert_eq!(caps.notes.len(), 1);
        }
        assert!(documented("ibkr").is_none());
        assert!(!documented("mexc").unwrap().amend);
    }
}
