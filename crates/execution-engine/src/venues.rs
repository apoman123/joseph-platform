// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Live crypto venue adapters wired into the service: venue settings
//! (`platform/config.venue_settings`), the vault credential source
//! (`credentials.VaultCredentialSource`), the OMS order directory
//! (`directory.RepositoryOrderDirectory`) and the adapter factory
//! (`bootstrap._live_adapters`).
//!
//! Like Python, every ported venue gets its live adapter whatever the
//! global gate says; the adapters themselves refuse trading calls while
//! `JOSEPH_LIVE_TRADING_ENABLED` is off and every call of an account
//! without stored credentials. Python has no per-venue enable flag for
//! crypto venues, so neither has this service.

use std::collections::BTreeMap;
use std::sync::Arc;

use joseph_execution_core::enums::OrderMode;
use joseph_execution_core::ports::{
    Clock, CredentialVault, OrderQuery, OrderRepository, PortResult, Store,
};
use joseph_execution_venues::catalog::{self, CRYPTO_VENUES};
use joseph_execution_venues::credentials::{self, CredentialSource, VenueCredentials};
use joseph_execution_venues::directory::{KnownOrder, OrderDirectory};
use joseph_execution_venues::live::{StreamingAdapter, VenueDeps, VenueOptions};
use joseph_execution_venues::runtime::VenueRuntime;

use crate::config::ConfigError;
use crate::storage::SqlStore;

/// Values of `JOSEPH_LIVE_STREAMS` that mean true (Python `_TRUE`).
const TRUE: &[&str] = &["1", "true", "yes", "on"];

/// Live venue adapter settings (no secrets: keys live in the vault).
#[derive(Debug, Clone, PartialEq)]
pub struct VenueSettings {
    /// Venues whose accounts default to the test environment
    /// (`JOSEPH_VENUE_SANDBOX`: comma-separated names or `all`).
    pub sandbox_venues: Vec<String>,
    /// Venue HTTP timeout in seconds (`JOSEPH_VENUE_TIMEOUT_S`, 10).
    pub timeout_s: f64,
    /// Signed-request validity window (`JOSEPH_VENUE_RECV_WINDOW_MS`, 5000).
    pub recv_window_ms: i64,
    /// Market-order price band in basis points
    /// (`JOSEPH_VENUE_MARKET_SLIPPAGE_BPS`, 50).
    pub market_slippage_bps: i64,
    /// Endpoint overrides per venue (`JOSEPH_VENUE_URLS`:
    /// `venue.key=url`, comma separated).
    pub urls: BTreeMap<String, BTreeMap<String, String>>,
    /// Run private account streams (`JOSEPH_LIVE_STREAMS`, true); they
    /// also need LIVE trading enabled.
    pub streams: bool,
}

impl Default for VenueSettings {
    /// Returns Python's defaults.
    fn default() -> Self {
        Self {
            sandbox_venues: Vec::new(),
            timeout_s: 10.0,
            recv_window_ms: 5_000,
            market_slippage_bps: 50,
            urls: BTreeMap::new(),
            streams: true,
        }
    }
}

/// Parses `JOSEPH_VENUE_URLS` entries `venue.key=url` separated by commas.
///
/// # Errors
///
/// A malformed entry or an unknown venue.
pub fn parse_venue_urls(
    raw: &str,
) -> Result<BTreeMap<String, BTreeMap<String, String>>, ConfigError> {
    let mut result: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    for entry in raw.split(',').map(str::trim).filter(|e| !e.is_empty()) {
        let (name, url) = entry.split_once('=').unwrap_or((entry, ""));
        let (venue, key) = name.split_once('.').unwrap_or((name, ""));
        if !CRYPTO_VENUES.contains(&venue) || key.is_empty() || url.is_empty() {
            return Err(ConfigError(
                "JOSEPH_VENUE_URLS entries are venue.key=url".into(),
            ));
        }
        result
            .entry(venue.to_owned())
            .or_default()
            .insert(key.to_owned(), url.to_owned());
    }
    Ok(result)
}

impl VenueSettings {
    /// Reads `JOSEPH_VENUE_*` and `JOSEPH_LIVE_STREAMS` from `vars`.
    ///
    /// # Errors
    ///
    /// Unknown sandbox venues, bad numbers or malformed URL overrides.
    pub fn from_vars(vars: &BTreeMap<String, String>) -> Result<Self, ConfigError> {
        let get = |name: &str| vars.get(name).map(String::as_str);
        let raw = get("JOSEPH_VENUE_SANDBOX")
            .unwrap_or("")
            .trim()
            .to_lowercase();
        let sandbox_venues: Vec<String> = if raw == "all" {
            CRYPTO_VENUES.iter().map(|v| (*v).to_owned()).collect()
        } else {
            raw.split(',')
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned)
                .collect()
        };
        let mut unknown: Vec<&String> = sandbox_venues
            .iter()
            .filter(|v| !CRYPTO_VENUES.contains(&v.as_str()))
            .collect();
        unknown.sort();
        unknown.dedup();
        if !unknown.is_empty() {
            return Err(ConfigError(format!(
                "JOSEPH_VENUE_SANDBOX: unknown venues {unknown:?}"
            )));
        }
        let number = |name: &str, default: &str| -> Result<String, ConfigError> {
            Ok(get(name).unwrap_or(default).trim().to_owned())
        };
        let timeout_s: f64 = number("JOSEPH_VENUE_TIMEOUT_S", "10")?
            .parse()
            .ok()
            .filter(|t: &f64| t.is_finite() && *t > 0.0)
            .ok_or_else(|| ConfigError("JOSEPH_VENUE_TIMEOUT_S must be a number".into()))?;
        let recv_window_ms = number("JOSEPH_VENUE_RECV_WINDOW_MS", "5000")?
            .parse()
            .map_err(|_| ConfigError("JOSEPH_VENUE_RECV_WINDOW_MS must be a number".into()))?;
        let market_slippage_bps = number("JOSEPH_VENUE_MARKET_SLIPPAGE_BPS", "50")?
            .parse()
            .map_err(|_| ConfigError("JOSEPH_VENUE_MARKET_SLIPPAGE_BPS must be a number".into()))?;
        Ok(Self {
            sandbox_venues,
            timeout_s,
            recv_window_ms,
            market_slippage_bps,
            urls: parse_venue_urls(get("JOSEPH_VENUE_URLS").unwrap_or(""))?,
            streams: TRUE.contains(
                &get("JOSEPH_LIVE_STREAMS")
                    .unwrap_or("true")
                    .to_lowercase()
                    .as_str(),
            ),
        })
    }
}

/// Opens the account's sealed envelope on every call (no caching, so a
/// revoked credential stops working on the next call).
pub struct VaultCredentialSource {
    /// Storage holding accounts and envelopes.
    store: Arc<SqlStore>,
    /// Vault opening the envelopes.
    vault: Arc<dyn CredentialVault>,
}

impl std::fmt::Debug for VaultCredentialSource {
    /// Writes no key material.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("VaultCredentialSource(vault=[REDACTED])")
    }
}

impl VaultCredentialSource {
    /// Returns a source reading envelopes from `store` through `vault`.
    pub fn new(store: Arc<SqlStore>, vault: Arc<dyn CredentialVault>) -> Self {
        Self { store, vault }
    }
}

impl CredentialSource for VaultCredentialSource {
    /// Loads and decrypts the credentials of `account_id`; `None` for
    /// unknown, paper or revoked accounts.
    fn load(&self, account_id: &str) -> PortResult<Option<VenueCredentials>> {
        let envelope = self.store.read(|uow| {
            let account = uow.accounts().get(account_id)?;
            let credential_id = account.credential_id?;
            uow.credentials().get(&credential_id)
        })?;
        match envelope {
            None => Ok(None),
            Some(envelope) => credentials::from_fields(&self.vault.open(&envelope)?).map(Some),
        }
    }
}

/// Order directory over the OMS repositories.
pub struct RepositoryOrderDirectory {
    /// Storage holding the orders.
    store: Arc<SqlStore>,
    /// Newest orders scanned by `recent`.
    limit: usize,
}

impl std::fmt::Debug for RepositoryOrderDirectory {
    /// Writes the scan limit.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RepositoryOrderDirectory(limit={})", self.limit)
    }
}

impl RepositoryOrderDirectory {
    /// Returns a directory over `store` scanning the newest 500 orders.
    pub fn new(store: Arc<SqlStore>) -> Self {
        Self { store, limit: 500 }
    }
}

/// Projects an OMS `order` onto the fields adapters need.
fn known(order: &joseph_execution_core::domain::orders::Order) -> KnownOrder {
    KnownOrder {
        client_order_id: order.client_order_id.clone(),
        instrument_id: order.instrument_id.clone(),
        mode: order.mode,
        updated_at_ms: order.updated_at_ms,
        terminal: order.state.is_terminal(),
        order_type: order.order_type,
        exchange_order_id: order.exchange_order_id.clone(),
    }
}

impl OrderDirectory for RepositoryOrderDirectory {
    /// Finds `client_order_id` of `account_id` (storage failures read as
    /// unknown).
    fn find(&self, account_id: &str, client_order_id: &str) -> Option<KnownOrder> {
        self.store
            .read(|uow| uow.orders().get_by_client_id(account_id, client_order_id))
            .ok()
            .flatten()
            .map(|order| known(&order))
    }

    /// Lists LIVE orders of `account_id` updated since `since_ms` (open
    /// ones whatever their age), newest first.
    fn recent(&self, account_id: &str, since_ms: i64) -> Vec<KnownOrder> {
        let query = OrderQuery {
            account_id: Some(account_id.to_owned()),
            limit: self.limit,
            ..OrderQuery::default()
        };
        self.store
            .read(|uow| OrderRepository::list(uow.orders(), &query))
            .unwrap_or_default()
            .iter()
            .filter(|o| {
                o.mode == OrderMode::Live && (o.updated_at_ms >= since_ms || !o.state.is_terminal())
            })
            .map(known)
            .collect()
    }
}

/// Builds the live adapters of the ported crypto venues over `store`,
/// `vault` and `clock`, with the global gate `live_trading_enabled` and
/// the venue `settings`.
///
/// # Errors
///
/// `VENUE_UNAVAILABLE` when the venue runtime cannot start.
pub fn build_crypto_adapters(
    live_trading_enabled: bool,
    settings: &VenueSettings,
    store: &Arc<SqlStore>,
    vault: Arc<dyn CredentialVault>,
    clock: Arc<dyn Clock>,
) -> PortResult<BTreeMap<String, Arc<dyn StreamingAdapter>>> {
    let mut deps = VenueDeps::new(
        Arc::new(VaultCredentialSource::new(Arc::clone(store), vault)),
        clock,
        VenueRuntime::new()?,
    );
    deps.options = VenueOptions {
        live_trading_enabled,
        timeout_s: settings.timeout_s,
        recv_window_ms: settings.recv_window_ms,
        market_slippage_bps: settings.market_slippage_bps,
        ..VenueOptions::default()
    };
    deps.directory = Arc::new(RepositoryOrderDirectory::new(Arc::clone(store)));
    catalog::build_live_adapters(&deps, &settings.sandbox_venues, &settings.urls)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns `pairs` as a variable map.
    fn vars(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    }

    /// Reads Python's defaults and every variable.
    #[test]
    fn reads_venue_settings() {
        assert_eq!(
            VenueSettings::from_vars(&vars(&[])).unwrap(),
            VenueSettings::default()
        );
        let s = VenueSettings::from_vars(&vars(&[
            ("JOSEPH_VENUE_SANDBOX", " Binance, mexc "),
            ("JOSEPH_VENUE_TIMEOUT_S", "2.5"),
            ("JOSEPH_VENUE_RECV_WINDOW_MS", "7000"),
            ("JOSEPH_VENUE_MARKET_SLIPPAGE_BPS", "25"),
            (
                "JOSEPH_VENUE_URLS",
                "binance.testnet_rest_url=https://testnet.binancefuture.com, mexc.ws_url=wss://x",
            ),
            ("JOSEPH_LIVE_STREAMS", "off"),
        ]))
        .unwrap();
        assert_eq!(s.sandbox_venues, vec!["binance", "mexc"]);
        assert!((s.timeout_s - 2.5).abs() < 1e-9);
        assert_eq!((s.recv_window_ms, s.market_slippage_bps), (7_000, 25));
        assert_eq!(
            s.urls["binance"]["testnet_rest_url"],
            "https://testnet.binancefuture.com"
        );
        assert_eq!(s.urls["mexc"]["ws_url"], "wss://x");
        assert!(!s.streams);
        let all = VenueSettings::from_vars(&vars(&[("JOSEPH_VENUE_SANDBOX", "ALL")])).unwrap();
        assert_eq!(all.sandbox_venues.len(), 5);
        for bad in [
            ("JOSEPH_VENUE_SANDBOX", "kraken"),
            ("JOSEPH_VENUE_TIMEOUT_S", "x"),
            ("JOSEPH_VENUE_RECV_WINDOW_MS", "1.5"),
            ("JOSEPH_VENUE_URLS", "kraken.rest_url=https://x"),
            ("JOSEPH_VENUE_URLS", "binance=https://x"),
        ] {
            assert!(VenueSettings::from_vars(&vars(&[bad])).is_err(), "{bad:?}");
        }
    }
}
