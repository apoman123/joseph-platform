// SPDX-License-Identifier: MIT
//! Adapter registry: PAPER and SHADOW resolve to the simulators, LIVE to the
//! venue's adapter (port of `adapters/resolver.py` and
//! `adapters/venues/base.FailClosedVenueAdapter`).
//!
//! The crypto venues ported to `joseph-execution-venues` (Binance, Bitget,
//! MEXC) resolve to their live adapters ([`AdapterRegistry::with_venue_adapters`]),
//! which apply Python's gates themselves, and the securities brokers to
//! their `joseph-execution-brokers` adapters
//! ([`AdapterRegistry::with_broker_adapters`]): IBKR and SinoPac behind
//! `JOSEPH_LIVE_TRADING_ENABLED`, their own enable flags and their
//! configuration, Cathay always fail-closed. Every other venue resolves to
//! a fail-closed adapter that refuses every call with
//! `LIVE_TRADING_DISABLED` before anything leaves the process. The
//! documented capabilities are kept (status `TRADING_UNAVAILABLE`) so
//! account pages show what the venue would support.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use joseph_execution_core::domain::accounts::{Account, TradingCapabilities};
use joseph_execution_core::enums::{
    HealthState, MarginMode, OrderMode, OrderType, TimeInForce, TradingStatus,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::paper::PaperVenue;
use joseph_execution_core::ports::{
    AdapterResolver, PortResult, TradingAdapter, VenueAccountSnapshot, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;

use joseph_execution_brokers::base::BrokerAdapter;
use joseph_execution_venues::live::StreamingAdapter;

use crate::shadow::ShadowVenue;

/// Why every LIVE adapter of this service refuses.
pub const NO_LIVE_ADAPTER: &str = "No live trading adapter or credentials are configured for \
     this venue; trading is disabled.";

/// Why every LIVE adapter refuses while the global gate is off (Python's
/// wording).
pub const LIVE_OFF: &str =
    "Live trading is switched off on this deployment (JOSEPH_LIVE_TRADING_ENABLED=false).";

/// Venues and brokers that accept a connection.
pub const LIVE_VENUES: &[&str] = &[
    "binance",
    "hyperliquid",
    "lighter",
    "bitget",
    "mexc",
    "ibkr",
    "sinopac",
    "cathay",
];

/// Returns the documented capabilities of `venue` (status
/// `TRADING_UNAVAILABLE`), from Python `adapters/venues/catalog.DOCUMENTED`
/// for crypto venues and a cash-account profile for brokers.
pub fn documented(venue: &str) -> TradingCapabilities {
    use MarginMode::{Cross, Isolated};
    use OrderType::{Limit, Market, StopLimit, StopMarket};
    use TimeInForce::{Fok, Gtc, Ioc, PostOnly};
    let mut caps = TradingCapabilities::full(venue, TradingStatus::TradingUnavailable);
    caps.order_types = vec![Market, Limit, StopMarket, StopLimit];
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
        _ => {
            caps.order_types = vec![Market, Limit];
            caps.native_stop_loss = false;
            caps.native_take_profit = false;
            caps.native_reduce_only = false;
            caps.cash_account = true;
            caps.margin_modes = Vec::new();
            caps.notes = vec![NO_LIVE_ADAPTER.to_owned()];
            caps.time_in_force = vec![TimeInForce::Day, Gtc, Ioc];
            return caps;
        }
    };
    caps.time_in_force = tifs;
    caps.amend = amend;
    caps.batch = batch;
    caps.position_modes = modes.into_iter().map(str::to_owned).collect();
    caps.margin_modes = margins;
    caps.notes = vec![note.to_owned()];
    caps
}

/// Declares documented capabilities but refuses every trading call.
pub struct FailClosedAdapter {
    /// Documented capabilities (status forced to `TRADING_UNAVAILABLE`).
    documented: TradingCapabilities,
    /// Why trading is refused.
    reason: String,
    /// Names of the port methods called (for safety tests).
    calls: Mutex<Vec<String>>,
}

impl std::fmt::Debug for FailClosedAdapter {
    /// Writes the venue.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FailClosedAdapter")
            .field("venue", &self.documented.venue)
            .finish_non_exhaustive()
    }
}

impl FailClosedAdapter {
    /// Returns an adapter declaring `documented` and refusing with `reason`.
    pub fn new(documented: TradingCapabilities, reason: &str) -> Self {
        Self {
            documented,
            reason: reason.to_owned(),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Returns the methods called so far.
    pub fn calls(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Records a call of `method` and returns the refusal.
    fn refuse(&self, method: &str) -> ExecutionError {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(method.to_owned());
        ExecutionError::adapter_unavailable(
            ErrorCode::LiveTradingDisabled,
            format!(
                "{} live trading is not available: {}",
                self.documented.venue, self.reason
            ),
        )
    }
}

impl TradingAdapter for FailClosedAdapter {
    /// Returns the venue code.
    fn name(&self) -> String {
        self.documented.venue.clone()
    }

    /// Returns the documented capabilities, `TRADING_UNAVAILABLE`, with
    /// the reason appended to the notes.
    fn capabilities(&self, _account_id: &str) -> PortResult<TradingCapabilities> {
        let mut caps = self.documented.clone();
        caps.status = TradingStatus::TradingUnavailable;
        if !caps.notes.contains(&self.reason) {
            caps.notes.push(self.reason.clone());
        }
        Ok(caps)
    }

    /// Returns `UNAVAILABLE`: the adapter never probes the venue.
    fn health(&self) -> PortResult<HealthState> {
        Ok(HealthState::Unavailable)
    }

    /// Refuses.
    fn account_snapshot(&self, _account_id: &str) -> PortResult<VenueAccountSnapshot> {
        Err(self.refuse("account_snapshot"))
    }

    /// Refuses.
    fn list_open_orders(&self, _account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        Err(self.refuse("list_open_orders"))
    }

    /// Refuses.
    fn list_positions(&self, _account_id: &str) -> PortResult<Vec<VenuePosition>> {
        Err(self.refuse("list_positions"))
    }

    /// Refuses.
    fn list_recent_fills(&self, _account_id: &str, _since_ms: i64) -> PortResult<Vec<VenueFill>> {
        Err(self.refuse("list_recent_fills"))
    }

    /// Refuses before anything is sent.
    fn submit_order(&self, _request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        Err(self.refuse("submit_order"))
    }

    /// Refuses.
    fn cancel_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        Err(self.refuse("cancel_order"))
    }

    /// Refuses.
    fn amend_order(
        &self,
        _account_id: &str,
        _client_order_id: &str,
        _limit_price: Option<Decimal>,
        _trigger_price: Option<Decimal>,
        _quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        Err(self.refuse("amend_order"))
    }

    /// Refuses.
    fn get_order_by_client_id(
        &self,
        _account_id: &str,
        _client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        Err(self.refuse("get_order_by_client_id"))
    }
}

/// Resolves the adapter of an account and order mode.
pub struct AdapterRegistry {
    /// PAPER simulator.
    pub paper: Arc<PaperVenue>,
    /// SHADOW recorder.
    pub shadow: Arc<ShadowVenue>,
    /// LIVE adapters by venue (all fail-closed in this service).
    pub live: BTreeMap<String, Arc<FailClosedAdapter>>,
    /// Adapter of unknown venues (the demo venue never trades live).
    fallback: Arc<FailClosedAdapter>,
    /// Live crypto venue adapters; they take precedence over `live`.
    pub venues: BTreeMap<String, Arc<dyn StreamingAdapter>>,
    /// Securities broker adapters; they take precedence over `live`.
    pub brokers: BTreeMap<String, Arc<dyn BrokerAdapter>>,
}

impl std::fmt::Debug for AdapterRegistry {
    /// Writes the LIVE venues.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdapterRegistry")
            .field("live", &self.live.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl AdapterRegistry {
    /// Returns a registry over `paper` and `shadow` with a fail-closed
    /// adapter for every venue in [`LIVE_VENUES`]; their reason is
    /// [`LIVE_OFF`] unless `live_trading_enabled`, else [`NO_LIVE_ADAPTER`].
    pub fn new(
        paper: Arc<PaperVenue>,
        shadow: Arc<ShadowVenue>,
        live_trading_enabled: bool,
    ) -> Self {
        let reason = if live_trading_enabled {
            NO_LIVE_ADAPTER
        } else {
            LIVE_OFF
        };
        let live = LIVE_VENUES
            .iter()
            .map(|venue| {
                (
                    (*venue).to_owned(),
                    Arc::new(FailClosedAdapter::new(documented(venue), reason)),
                )
            })
            .collect();
        let mut unknown = TradingCapabilities::full("mock", TradingStatus::TradingUnavailable);
        unknown.order_types = Vec::new();
        unknown.time_in_force = Vec::new();
        unknown.native_reduce_only = false;
        unknown.native_stop_loss = false;
        unknown.native_take_profit = false;
        unknown.amend = false;
        unknown.position_modes = Vec::new();
        unknown.margin_modes = Vec::new();
        unknown.client_order_id = false;
        unknown.query_by_client_id = false;
        unknown.notes = vec!["The demo venue never trades live.".to_owned()];
        Self {
            paper,
            shadow,
            live,
            fallback: Arc::new(FailClosedAdapter::new(unknown, NO_LIVE_ADAPTER)),
            venues: BTreeMap::new(),
            brokers: BTreeMap::new(),
        }
    }

    /// Returns the registry with the live crypto venue `adapters`
    /// replacing the fail-closed adapters of their venues.
    #[must_use]
    pub fn with_venue_adapters(
        mut self,
        adapters: BTreeMap<String, Arc<dyn StreamingAdapter>>,
    ) -> Self {
        self.venues = adapters;
        self
    }

    /// Returns the registry with the broker `adapters` (`ibkr`,
    /// `sinopac`, `cathay`) replacing the fail-closed adapters of their
    /// brokers; they apply the deployment's gates themselves.
    #[must_use]
    pub fn with_broker_adapters(
        mut self,
        adapters: BTreeMap<String, Arc<dyn BrokerAdapter>>,
    ) -> Self {
        self.brokers = adapters;
        self
    }

    /// Returns the LIVE adapter of `venue`: its live venue or broker
    /// adapter, else its fail-closed adapter, else the fallback.
    fn live_adapter(&self, venue: &str) -> Arc<dyn TradingAdapter> {
        if let Some(adapter) = self.venues.get(venue) {
            return Arc::clone(adapter) as Arc<dyn TradingAdapter>;
        }
        if let Some(adapter) = self.brokers.get(venue) {
            return Arc::clone(adapter) as Arc<dyn TradingAdapter>;
        }
        self.live
            .get(venue)
            .map_or_else(|| Arc::clone(&self.fallback), Arc::clone)
            as Arc<dyn TradingAdapter>
    }

    /// Returns every LIVE trading call made so far, by venue.
    pub fn live_calls(&self) -> BTreeMap<String, Vec<String>> {
        let mut calls: BTreeMap<String, Vec<String>> = self
            .live
            .iter()
            .map(|(venue, adapter)| (venue.clone(), adapter.calls()))
            .collect();
        calls.insert("<fallback>".to_owned(), self.fallback.calls());
        for (venue, adapter) in &self.venues {
            calls
                .entry(venue.clone())
                .or_default()
                .extend(adapter.calls());
        }
        for (broker, adapter) in &self.brokers {
            calls
                .entry(broker.clone())
                .or_default()
                .extend(adapter.calls());
        }
        calls
    }
}

impl AdapterResolver for AdapterRegistry {
    /// Returns the simulator for PAPER and SHADOW, else the venue's
    /// fail-closed adapter.
    fn resolve(&self, account: &Account, mode: OrderMode) -> Arc<dyn TradingAdapter> {
        match mode {
            OrderMode::Paper => Arc::clone(&self.paper) as Arc<dyn TradingAdapter>,
            OrderMode::Shadow => Arc::clone(&self.shadow) as Arc<dyn TradingAdapter>,
            OrderMode::Live => self.live_adapter(&account.venue),
        }
    }
}
