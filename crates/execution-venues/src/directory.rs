// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Read-only view of the OMS order book for live venue adapters (port of
//! `directory.py`).
//!
//! Binance, Bitget and MEXC need the symbol to query or cancel an order by
//! client id, and Lighter's integer `client_order_index` cannot hold a
//! Joseph client id. Adapters look up the instrument and recent client ids
//! of an account through this directory (backed by the order repository in
//! the service), which keeps working after a restart. It never writes.

use joseph_execution_core::enums::{OrderMode, OrderType};

/// An order the OMS knows for an account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownOrder {
    /// Client order id.
    pub client_order_id: String,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Order mode.
    pub mode: OrderMode,
    /// Last update, UTC epoch milliseconds.
    pub updated_at_ms: i64,
    /// Whether the OMS considers the order finished.
    pub terminal: bool,
    /// Order type.
    pub order_type: OrderType,
    /// Venue order id once acknowledged.
    pub exchange_order_id: Option<String>,
}

impl KnownOrder {
    /// Returns a working LIVE `order_type` order `client_order_id` on
    /// `instrument_id`, updated at 1 ms, without a venue id.
    pub fn new(client_order_id: &str, instrument_id: &str, order_type: OrderType) -> Self {
        Self {
            client_order_id: client_order_id.to_owned(),
            instrument_id: instrument_id.to_owned(),
            mode: OrderMode::Live,
            updated_at_ms: 1,
            terminal: false,
            order_type,
            exchange_order_id: None,
        }
    }
}

/// Looks up OMS orders of an account.
pub trait OrderDirectory: Send + Sync {
    /// Finds the order `client_order_id` of `account_id`; `None` when the
    /// OMS has no such order.
    fn find(&self, account_id: &str, client_order_id: &str) -> Option<KnownOrder>;
    /// Lists LIVE orders of `account_id` updated at or after `since_ms`,
    /// newest first; open orders are included whatever their age.
    fn recent(&self, account_id: &str, since_ms: i64) -> Vec<KnownOrder>;
}

/// A directory that knows no orders.
#[derive(Debug, Default)]
pub struct EmptyDirectory;

impl OrderDirectory for EmptyDirectory {
    /// Returns `None`.
    fn find(&self, _account_id: &str, _client_order_id: &str) -> Option<KnownOrder> {
        None
    }

    /// Returns nothing.
    fn recent(&self, _account_id: &str, _since_ms: i64) -> Vec<KnownOrder> {
        Vec::new()
    }
}

/// A fixed list of orders for any account (tests and sandbox scripts).
#[derive(Debug, Default, Clone)]
pub struct StaticDirectory {
    /// Known orders.
    pub known: Vec<KnownOrder>,
}

impl OrderDirectory for StaticDirectory {
    /// Finds `client_order_id` whatever the account.
    fn find(&self, _account_id: &str, client_order_id: &str) -> Option<KnownOrder> {
        self.known
            .iter()
            .find(|k| k.client_order_id == client_order_id)
            .cloned()
    }

    /// Lists every known order whatever the account and time.
    fn recent(&self, _account_id: &str, _since_ms: i64) -> Vec<KnownOrder> {
        self.known.clone()
    }
}
