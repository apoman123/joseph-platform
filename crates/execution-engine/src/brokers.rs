// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Securities broker adapters wired into the service (port of
//! `bootstrap.broker_account_lookup`, `bootstrap.build_brokers` and
//! `bootstrap.pump_brokers`).
//!
//! The adapters come from `joseph-execution-brokers` behind Python's gates:
//! a broker opens only with `JOSEPH_LIVE_TRADING_ENABLED`, its own
//! `JOSEPH_IBKR_ENABLED` / `JOSEPH_SINOPAC_ENABLED` and its configuration;
//! Cathay is always fail-closed. [`BrokerPump`] binds accounts with working
//! LIVE orders, applies buffered broker events through the OMS and resyncs
//! the brokers periodically.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use joseph_execution_brokers::base::{AccountLookup, BrokerAdapter};
use joseph_execution_brokers::catalog::{self, BrokerSettings};
use joseph_execution_core::enums::{OrderMode, OrderState};
use joseph_execution_core::oms::service::Oms;
use joseph_execution_core::ports::{
    Clock, CredentialVault, MarketData, OrderQuery, OrderRepository, PortResult, Store,
};

use crate::services::accounts::BROKER_ACCOUNT_FIELD;
use crate::storage::SqlStore;

/// Order states in which a LIVE order may be at the broker and still
/// produce events (RESERVED is left out: it has not been sent yet).
const LIVE_OPEN: &[OrderState] = &[
    OrderState::Submitting,
    OrderState::Acknowledged,
    OrderState::PartiallyFilled,
    OrderState::CancelPending,
    OrderState::UnknownReconciling,
];

/// Newest LIVE orders in [`LIVE_OPEN`] states scanned for accounts to
/// bind (the database filters the mode, so an idle pass reads no row).
const BIND_SCAN: usize = 2_000;

/// Returns the Joseph account -> broker account number lookup: the sealed
/// `account` field of the account's credential envelope; `None` for
/// unknown accounts, accounts without credentials, envelopes the vault
/// cannot open and blank numbers.
pub fn broker_account_lookup(
    store: Arc<SqlStore>,
    vault: Arc<dyn CredentialVault>,
) -> AccountLookup {
    Arc::new(move |account_id: &str| {
        let envelope = store
            .read(|uow| {
                let account = uow.accounts().get(account_id)?;
                let credential_id = account.credential_id?;
                uow.credentials().get(&credential_id)
            })
            .ok()
            .flatten()?;
        let fields = vault.open(&envelope).ok()?;
        let number = fields.get(BROKER_ACCOUNT_FIELD)?.trim().to_owned();
        (!number.is_empty()).then_some(number)
    })
}

/// Creates the broker adapters with the deployment's gates
/// (`build_brokers`).
pub fn build_broker_adapters(
    live_trading_enabled: bool,
    settings: &BrokerSettings,
    market: Arc<dyn MarketData>,
    clock: Arc<dyn Clock>,
    store: Arc<SqlStore>,
    vault: Arc<dyn CredentialVault>,
) -> BTreeMap<String, Arc<dyn BrokerAdapter>> {
    catalog::build(
        live_trading_enabled,
        settings,
        market,
        clock,
        broker_account_lookup(store, vault),
    )
}

/// Applies broker events to the OMS and resyncs the brokers.
pub struct BrokerPump {
    /// Adapters by broker code.
    pub adapters: BTreeMap<String, Arc<dyn BrokerAdapter>>,
    /// Time between periodic resyncs.
    interval: Duration,
    /// Time of the last resync.
    last_resync: Mutex<Instant>,
}

impl std::fmt::Debug for BrokerPump {
    /// Writes the brokers.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrokerPump")
            .field("brokers", &self.adapters.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl BrokerPump {
    /// Returns a pump over `adapters` resyncing every `interval`.
    pub fn new(adapters: BTreeMap<String, Arc<dyn BrokerAdapter>>, interval: Duration) -> Self {
        Self {
            adapters,
            interval,
            last_resync: Mutex::new(Instant::now()),
        }
    }

    /// Resyncs every broker when the interval has passed, binds the
    /// accounts of working LIVE orders to their broker and applies every
    /// buffered event through `oms`; returns the events that changed OMS
    /// state (`pump_brokers`).
    ///
    /// # Errors
    ///
    /// A storage failure while listing orders or applying events.
    pub fn run_once(&self, store: &SqlStore, oms: &Oms<SqlStore>) -> PortResult<usize> {
        if self.adapters.is_empty() {
            return Ok(0);
        }
        let due = {
            let mut last = self
                .last_resync
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let due = last.elapsed() >= self.interval;
            if due {
                *last = Instant::now();
            }
            due
        };
        if due {
            for adapter in self.adapters.values() {
                adapter.resync();
            }
        }
        let accounts = store.read(|uow| {
            let query = OrderQuery {
                states: LIVE_OPEN.to_vec(),
                mode: Some(OrderMode::Live),
                limit: BIND_SCAN,
                ..OrderQuery::default()
            };
            let ids: BTreeSet<String> = OrderRepository::list(uow.orders(), &query)
                .into_iter()
                .map(|o| o.account_id)
                .collect();
            ids.into_iter()
                .filter_map(|id| uow.accounts().get(&id))
                .collect::<Vec<_>>()
        })?;
        for account in accounts {
            if let Some(adapter) = self.adapters.get(&account.venue) {
                adapter.bind(&account.account_id);
            }
        }
        let mut applied = 0;
        for adapter in self.adapters.values() {
            for account_id in adapter.event_accounts() {
                let events = adapter.drain_events(&account_id);
                if !events.is_empty() {
                    applied += oms.apply_venue_events(&account_id, &events)?;
                }
            }
        }
        Ok(applied)
    }

    /// Disconnects every broker.
    pub fn close(&self) {
        for adapter in self.adapters.values() {
            adapter.close();
        }
    }
}
