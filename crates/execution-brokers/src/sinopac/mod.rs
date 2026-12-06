// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! SinoPac Shioaji adapter (TWSE and TPEx stocks and ETFs); port of
//! `adapters/brokers/sinopac.py`.
//!
//! Shioaji is a Python-only SDK with native components, so the SDK runs in
//! a sidecar process ([`bridge`]) that only hosts SDK objects; every
//! mapping, validation, tag, fee and order-state rule below is the Python
//! adapter's, in Rust ([`mapping`]). Behaviour verified against Shioaji
//! 1.7.11 by the Python adapter:
//!
//! * `StockOrder(action, price, quantity, price_type LMT/MKT,
//!   time_in_force ROD/IOC/FOK, order_lot Common/IntradayOdd, order_cond
//!   Cash, custom_field, account)`; Common quantities are lots of
//!   `contract.unit` (1000) shares, IntradayOdd quantities are shares.
//! * TWSE codes are looked up in the `TSE` contract group and TPEx codes in
//!   `OTC`; the emerging board (`OES`) is never routed. Held codes take the
//!   exchange of their contract; emerging-board and unknown codes are
//!   reported as unmanaged holdings.
//! * Order and deal callbacks (`op_code` "00" = success) and session
//!   events (0 up, 1 down, 2 connect failed, 12 reconnecting, 13
//!   reconnected).
//!
//! Limits: 250 order calls per 10 s and 25 account queries per 5 s. SinoPac
//! requires the API agreement and a simulation-mode test before production
//! trading; until then production accounts report `signed=False` and stay
//! `TRADING_UNAVAILABLE`. Shioaji keeps no client order id: Joseph tags
//! each order with a 6-character `custom_field` and tracks the trade id.
//!
//! Callback events are applied in arrival order between adapter
//! operations, and right after each SDK call returns (after a placed order
//! is registered, so its own acknowledgement and deals are never lost).

pub mod bridge;
pub mod mapping;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use joseph_execution_core::decimals;
use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::domain::equities::{self, TaiwanTaxClass};
use joseph_execution_core::enums::{HealthState, OrderSide, OrderState};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    Clock, MarketData, PortResult, TradingAdapter, VenueAccountSnapshot, VenueEvent, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use self::bridge::{Bridge, CallError, Launcher, SidecarEvent, StartError};
use self::mapping::{COMMON, ODD, SjTrade};
use crate::base::{
    self, AccountLookup, BrokerAdapter, EventBuffer, EventStream, Ordered, Pacer, lock,
};
use crate::capabilities;
use crate::log::log;
use crate::pyfloat;

/// Broker code.
pub const BROKER: &str = "sinopac";
/// Orders younger than this are still in the session's trade list, so their
/// absence there is conclusive.
const TODAY_WINDOW_MS: i64 = 12 * 3_600_000;
/// Account snapshots are cached this long (SinoPac allows 25 account
/// queries per 5 s).
const SNAPSHOT_TTL_MS: i64 = 5_000;
/// Wait for the sidecar's hello (Python start-up and the SDK import).
const HELLO_TIMEOUT: Duration = Duration::from_secs(60);
/// Wait for a login or CA activation (the SDK downloads contracts).
const LOGIN_TIMEOUT: Duration = Duration::from_secs(120);
/// Wait for any other SDK call that has no SDK timeout of its own.
const QUERY_TIMEOUT: Duration = Duration::from_secs(30);
/// Margin over the SDK's own order-call timeout.
const ORDER_MARGIN: Duration = Duration::from_secs(5);

/// Shioaji login and behaviour settings (`SinopacConfig`); secrets never
/// appear in `Debug` output.
#[derive(Clone, PartialEq, Eq)]
pub struct SinopacConfig {
    /// API key.
    pub api_key: String,
    /// Secret key.
    pub secret_key: String,
    /// Path of the `Sinopac.pfx` certificate.
    pub ca_path: Option<String>,
    /// Certificate password.
    pub ca_password: Option<String>,
    /// National id for `activate_ca`.
    pub person_id: Option<String>,
    /// Shioaji simulation mode.
    pub simulation: bool,
    /// SDK order-call timeout in milliseconds (inside the OMS's 5 s submit
    /// timeout).
    pub call_timeout_ms: u64,
    /// Order-call pacing (SinoPac limit 250 per 10 s).
    pub orders_per_10s: usize,
    /// Account-query pacing (SinoPac limit 25 per 5 s).
    pub queries_per_5s: usize,
    /// How long a requested cancel stays pending.
    pub cancel_grace_ms: i64,
}

impl SinopacConfig {
    /// Returns a configuration with `api_key`, `secret_key` and the Python
    /// defaults.
    pub fn new(api_key: &str, secret_key: &str) -> Self {
        Self {
            api_key: api_key.to_owned(),
            secret_key: secret_key.to_owned(),
            ca_path: None,
            ca_password: None,
            person_id: None,
            simulation: true,
            call_timeout_ms: 4_000,
            orders_per_10s: 200,
            queries_per_5s: 20,
            cancel_grace_ms: 30_000,
        }
    }
}

impl std::fmt::Debug for SinopacConfig {
    /// Writes the non-secret settings only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SinopacConfig")
            .field("ca_path", &self.ca_path)
            .field("simulation", &self.simulation)
            .field("call_timeout_ms", &self.call_timeout_ms)
            .finish_non_exhaustive()
    }
}

/// An order this adapter placed or resolved.
#[derive(Debug, Clone)]
struct Tracked {
    /// Joseph account.
    account_id: String,
    /// Latest view of the trade.
    trade: SjTrade,
    /// Joseph instrument id.
    instrument_id: String,
    /// Order side.
    side: OrderSide,
    /// Shares per lot.
    unit: i64,
    /// Order lot.
    lot: String,
    /// Transaction tax class of the listing (fill fees).
    tax_class: TaiwanTaxClass,
}

/// A stock account of the login.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SjAccount {
    /// `S` or `Stock` for stock accounts.
    account_type: String,
    /// Branch code.
    broker_id: String,
    /// Account number.
    account_id: String,
    /// API agreement signed (production).
    signed: bool,
}

impl SjAccount {
    /// Returns the account reference of protocol requests.
    fn reference(&self) -> Value {
        json!({"broker_id": self.broker_id, "account_id": self.account_id})
    }
}

/// Adapter state, held for the whole of each operation (one SDK call at a
/// time, as Python's SDK lock).
struct State {
    /// The running sidecar.
    bridge: Option<Arc<Bridge>>,
    /// Logged in (Python `self._api`).
    logged_in: bool,
    /// Session health.
    health: HealthState,
    /// Joseph account -> SinoPac account number, in binding order.
    accounts: Ordered<String, String>,
    /// Tax classes by instrument id.
    tax_classes: HashMap<String, TaiwanTaxClass>,
    /// Orders by client id, in placement order.
    tracked: Ordered<String, Tracked>,
    /// Client ids by trade id.
    by_trade: HashMap<String, String>,
    /// Fills received by this process, by Joseph account.
    fills: HashMap<String, Vec<VenueFill>>,
    /// Filled shares by client id.
    filled: HashMap<String, Decimal>,
    /// Cancel request times by client id.
    cancel_requested: HashMap<String, i64>,
    /// Failed update/cancel messages by client id.
    failures: HashMap<String, String>,
    /// Cached account snapshots by Joseph account.
    snapshots: HashMap<String, VenueAccountSnapshot>,
    /// Resolved holdings by code: (instrument id, unmanaged note).
    position_ids: HashMap<String, (String, Option<String>)>,
    /// Buffered events.
    events: EventBuffer,
}

/// Identifiers masked in sidecar diagnostics (kept apart from [`State`] so
/// the diagnostics thread never waits for an operation).
#[derive(Debug, Default)]
struct Known {
    /// Bound account numbers.
    accounts: Vec<String>,
    /// Configured person id.
    person_ids: Vec<String>,
}

/// Everything the adapter's threads share.
struct Shared {
    /// Settings (`None` when SinoPac is not configured).
    config: Option<SinopacConfig>,
    /// Starts sidecars.
    launcher: Arc<dyn Launcher>,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Joseph account id -> SinoPac account number.
    lookup: AccountLookup,
    /// Why the adapter is gated, if it is.
    gate: Option<String>,
    /// Market gateway (asset class of a listing, which selects the
    /// transaction tax of fill fees).
    market: Option<Arc<dyn MarketData>>,
    /// Documented capabilities.
    documented: TradingCapabilities,
    /// Order-call pacing.
    order_pacer: Pacer,
    /// Account-query pacing.
    query_pacer: Pacer,
    /// Adapter state.
    state: Mutex<State>,
    /// Identifiers for masking diagnostics.
    known: Arc<Mutex<Known>>,
    /// Methods invoked, recorded before the gate check.
    calls: Mutex<Vec<String>>,
    /// Sidecars started (diagnostics and safety tests).
    launches: AtomicU64,
}

/// `TradingAdapter` for SinoPac Shioaji (TWSE and TPEx).
pub struct SinopacAdapter {
    /// Shared state.
    shared: Arc<Shared>,
}

impl std::fmt::Debug for SinopacAdapter {
    /// Writes whether the adapter is gated.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SinopacAdapter")
            .field("gated", &self.shared.gate.is_some())
            .finish_non_exhaustive()
    }
}

/// Returns the `AdapterTimeoutError` of an SDK call that failed without a
/// defined outcome (`method` raised or the sidecar did not answer).
fn unknown(method: &str, error: &CallError) -> ExecutionError {
    ExecutionError::adapter_timeout(format!("SinoPac {method} failed ({})", error.name()))
}

impl SinopacAdapter {
    /// Returns an adapter for `config` (`None` when SinoPac is not
    /// configured, which gates it), starting sidecars with `launcher`,
    /// stamping events with `clock` and resolving account numbers with
    /// `lookup`; `gate_reason` gates it (nothing starts and every call is
    /// refused); `market` classifies listings for the transaction tax
    /// (without it bond ETFs are charged the ETF rate).
    pub fn new(
        config: Option<SinopacConfig>,
        launcher: Arc<dyn Launcher>,
        clock: Arc<dyn Clock>,
        lookup: AccountLookup,
        gate_reason: Option<String>,
        market: Option<Arc<dyn MarketData>>,
    ) -> Self {
        let gate = gate_reason.or_else(|| {
            config.is_none().then(|| {
                "SinoPac credentials are not configured (JOSEPH_SINOPAC_API_KEY and \
                 JOSEPH_SINOPAC_SECRET_KEY)"
                    .to_owned()
            })
        });
        let simulation = config.as_ref().is_none_or(|c| c.simulation);
        let orders = config.as_ref().map_or(0, |c| c.orders_per_10s);
        let queries = config.as_ref().map_or(0, |c| c.queries_per_5s);
        let person_ids = config
            .as_ref()
            .and_then(|c| c.person_id.clone())
            .into_iter()
            .collect();
        Self {
            shared: Arc::new(Shared {
                config,
                launcher,
                clock,
                lookup,
                gate,
                market,
                documented: capabilities::sinopac(simulation),
                order_pacer: Pacer::new(orders, 10.0),
                query_pacer: Pacer::new(queries, 5.0),
                state: Mutex::new(State {
                    bridge: None,
                    logged_in: false,
                    health: HealthState::Unavailable,
                    accounts: Ordered::default(),
                    tax_classes: HashMap::new(),
                    tracked: Ordered::default(),
                    by_trade: HashMap::new(),
                    fills: HashMap::new(),
                    filled: HashMap::new(),
                    cancel_requested: HashMap::new(),
                    failures: HashMap::new(),
                    snapshots: HashMap::new(),
                    position_ids: HashMap::new(),
                    events: EventBuffer::new(),
                }),
                known: Arc::new(Mutex::new(Known {
                    accounts: Vec::new(),
                    person_ids,
                })),
                calls: Mutex::new(Vec::new()),
                launches: AtomicU64::new(0),
            }),
        }
    }

    /// Returns how many sidecars the adapter started.
    pub fn launches(&self) -> u64 {
        self.shared.launches.load(Ordering::Relaxed)
    }

    /// Returns the instrument id tracked for `client_order_id`.
    pub fn tracked_instrument(&self, client_order_id: &str) -> Option<String> {
        self.shared
            .lock()
            .tracked
            .get(&client_order_id.to_owned())
            .map(|t| t.instrument_id.clone())
    }
}

impl Shared {
    /// Locks the adapter state.
    fn lock(&self) -> MutexGuard<'_, State> {
        lock(&self.state)
    }

    /// Returns the current time in epoch milliseconds.
    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Records a call of `method` and refuses it while gated.
    fn require_open(&self, method: &str) -> PortResult<()> {
        lock(&self.calls).push(method.to_owned());
        match &self.gate {
            Some(reason) => Err(base::gated_error(BROKER, reason)),
            None => Ok(()),
        }
    }

    /// Masks identifiers in SDK `text` with the bound account numbers and
    /// the configured person id.
    fn mask(&self, text: &str) -> String {
        let known = lock(&self.known);
        mapping::mask_identifiers(text, &known.accounts, &known.person_ids)
    }

    /// Resolves (and remembers) the SinoPac account of `account_id`.
    fn broker_account(&self, account_id: &str) -> PortResult<String> {
        if let Some(number) = self.lock().accounts.get(&account_id.to_owned()) {
            return Ok(number.clone());
        }
        let number = (self.lookup)(account_id)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| {
                base::unavailable_error("no SinoPac account number is connected to this account")
            })?;
        self.lock()
            .accounts
            .insert(account_id.to_owned(), number.clone());
        let mut known = lock(&self.known);
        if !known.accounts.contains(&number) {
            known.accounts.push(number.clone());
        }
        Ok(number)
    }

    /// Calls `method` with `params` on the sidecar, waiting up to
    /// `timeout`; a dead sidecar is forgotten (the next call starts one).
    fn call(
        &self,
        state: &mut State,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let bridge = state
            .bridge
            .clone()
            .ok_or(CallError::Bridge("SidecarExited"))?;
        let result = bridge.call(method, params, timeout);
        if !bridge.is_alive() {
            self.forget(state, &bridge);
        }
        result
    }

    /// Calls `method` and then applies the events that arrived meanwhile.
    fn call_and_pump(
        self: &Arc<Self>,
        state: &mut State,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, CallError> {
        let result = self.call(state, method, params, timeout);
        self.pump(state);
        result
    }

    /// Forgets the exited sidecar `bridge`: logged out, unavailable.
    fn forget(&self, state: &mut State, bridge: &Arc<Bridge>) {
        if state
            .bridge
            .as_ref()
            .is_some_and(|b| Arc::ptr_eq(b, bridge))
        {
            state.bridge = None;
            state.logged_in = false;
            state.health = HealthState::Unavailable;
        }
    }

    /// Applies the queued sidecar events.
    fn pump(self: &Arc<Self>, state: &mut State) {
        let Some(bridge) = state.bridge.clone() else {
            return;
        };
        for event in bridge.take_events() {
            match event {
                SidecarEvent::Order {
                    state: kind,
                    event,
                    trade,
                } => self.on_order(state, &kind, &event, trade.as_ref()),
                SidecarEvent::Session { event_code, info } => {
                    self.on_session(state, event_code, &info);
                }
                SidecarEvent::Exited => {
                    log("WARNING", "Shioaji sidecar exited");
                    self.forget(state, &bridge);
                }
            }
        }
    }

    /// Starts the sidecar and its event dispatcher.
    fn start_bridge(self: &Arc<Self>, state: &mut State) -> PortResult<Arc<Bridge>> {
        if let Some(bridge) = &state.bridge {
            return Ok(Arc::clone(bridge));
        }
        self.launches.fetch_add(1, Ordering::Relaxed);
        let known = Arc::clone(&self.known);
        let masker: bridge::Masker = Arc::new(move |text: &str| {
            let known = lock(&known);
            mapping::mask_identifiers(text, &known.accounts, &known.person_ids)
        });
        let bridge =
            Bridge::start(self.launcher.as_ref(), masker, HELLO_TIMEOUT).map_err(|error| {
                base::unavailable_error(match error {
                    StartError::SdkMissing => {
                        "shioaji is not installed (install the 'sinopac' extra)".to_owned()
                    }
                    StartError::Protocol(version) => format!(
                        "the Shioaji sidecar speaks protocol {version}, not {}",
                        bridge::PROTOCOL
                    ),
                    StartError::NoHello => "the Shioaji sidecar did not start".to_owned(),
                    StartError::Launch(kind) => {
                        format!("the Shioaji sidecar could not start ({kind})")
                    }
                })
            })?;
        state.bridge = Some(Arc::clone(&bridge));
        let weak = Arc::downgrade(self);
        let watched = Arc::clone(&bridge);
        let _ = std::thread::Builder::new()
            .name("shioaji-events".to_owned())
            .spawn(move || dispatch_loop(&weak, &watched));
        Ok(bridge)
    }

    /// Logs in (and activates the CA) once. Errors name the SDK
    /// exception's type only, so its text (which may echo credentials)
    /// never leaves the sidecar.
    fn login(self: &Arc<Self>, state: &mut State) -> PortResult<()> {
        if state.logged_in {
            return Ok(());
        }
        let config = self.config.clone().ok_or_else(|| {
            ExecutionError::new(ErrorCode::Internal, "an ungated adapter has a config")
        })?;
        self.start_bridge(state)?;
        self.call(
            state,
            "client",
            json!({"simulation": config.simulation}),
            QUERY_TIMEOUT,
        )
        .map_err(|e| base::unavailable_error(format!("Shioaji login failed ({})", e.name())))?;
        self.call(
            state,
            "login",
            json!({"api_key": config.api_key, "secret_key": config.secret_key}),
            LOGIN_TIMEOUT,
        )
        .map_err(|e| base::unavailable_error(format!("Shioaji login failed ({})", e.name())))?;
        let ca = config
            .ca_path
            .clone()
            .filter(|p| !p.is_empty())
            .zip(config.ca_password.clone().filter(|p| !p.is_empty()));
        if !config.simulation && ca.is_none() {
            return Err(base::unavailable_error(
                "production orders need the SinoPac CA certificate (JOSEPH_SINOPAC_CA_PATH and \
                 JOSEPH_SINOPAC_CA_PASSWORD)",
            ));
        }
        if let Some((path, password)) = ca {
            let active = self
                .call(
                    state,
                    "activate_ca",
                    json!({
                        "ca_path": path,
                        "ca_password": password,
                        "person_id": config.person_id,
                    }),
                    LOGIN_TIMEOUT,
                )
                .map_err(|e| {
                    base::unavailable_error(format!("Shioaji CA activation failed ({})", e.name()))
                })?;
            if active != Value::Bool(true) {
                return Err(base::unavailable_error("Shioaji CA activation was refused"));
            }
        }
        state.logged_in = true;
        state.health = HealthState::Healthy;
        Ok(())
    }

    /// Finds the stock account numbered `number` (`broker-account` or
    /// `account`).
    fn stock_account(&self, state: &mut State, number: &str) -> PortResult<Option<SjAccount>> {
        let rows = self
            .call(state, "list_accounts", Value::Null, QUERY_TIMEOUT)
            .map_err(|e| {
                base::unavailable_error(format!("SinoPac account list failed ({})", e.name()))
            })?;
        let accounts = rows.as_array().cloned().unwrap_or_default();
        for row in accounts {
            let text = |key: &str| {
                row.get(key)
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            let account = SjAccount {
                account_type: text("account_type"),
                broker_id: text("broker_id"),
                account_id: text("account_id"),
                signed: row.get("signed") == Some(&Value::Bool(true)),
            };
            if account.account_type != "S" && account.account_type != "Stock" {
                continue;
            }
            let full = format!("{}-{}", account.broker_id, account.account_id);
            if number == account.account_id || number == full {
                return Ok(Some(account));
            }
        }
        Ok(None)
    }

    /// Opens a gated, logged-in session for `account_id` (records
    /// `method`); returns the locked state and the stock account.
    fn session(
        self: &Arc<Self>,
        method: &str,
        account_id: &str,
    ) -> PortResult<(MutexGuard<'_, State>, SjAccount)> {
        self.require_open(method)?;
        let number = self.broker_account(account_id)?;
        let mut state = self.lock();
        self.pump(&mut state);
        self.login(&mut state)?;
        let account = self.stock_account(&mut state, &number)?.ok_or_else(|| {
            base::unavailable_error(format!(
                "the SinoPac login has no stock account {}",
                base::mask(&number)
            ))
        })?;
        Ok((state, account))
    }

    /// Classifies `instrument` for the transaction tax (cached when market
    /// data knows it).
    fn tax_class(&self, state: &mut State, instrument: &str) -> TaiwanTaxClass {
        if let Some(cached) = state.tax_classes.get(instrument) {
            return *cached;
        }
        let meta = self
            .market
            .as_ref()
            .and_then(|m| m.instrument(instrument).ok().flatten());
        let found = equities::taiwan_tax_class(instrument, meta.as_ref().map(|m| m.asset_class));
        if meta.is_some() {
            state.tax_classes.insert(instrument.to_owned(), found);
        }
        found
    }

    /// Builds the venue state of `trade` with identifiers masked.
    fn state_of(
        &self,
        client_order_id: &str,
        trade: &SjTrade,
        unit: i64,
        now_ms: i64,
    ) -> Option<VenueOrderState> {
        mapping::venue_state(client_order_id, trade, unit, now_ms, &|t| self.mask(t))
    }

    /// Finds the Joseph client id of trade `trade_id` tagged `custom`.
    fn client_id(state: &State, trade_id: &str, custom: &str) -> Option<String> {
        if let Some(cid) = state.by_trade.get(trade_id) {
            return Some(cid.clone());
        }
        let matches: Vec<String> = state
            .tracked
            .iter()
            .map(|(cid, _)| cid)
            .filter(|cid| !custom.is_empty() && mapping::tag(cid) == custom)
            .cloned()
            .collect();
        match matches.as_slice() {
            [one] => Some(one.clone()),
            _ => None,
        }
    }

    /// Dispatches an order or deal callback.
    fn on_order(&self, state: &mut State, kind: &str, event: &Value, trade: Option<&Value>) {
        if let Some(view) = trade.and_then(SjTrade::from_json)
            && let Some(cid) = state.by_trade.get(&view.id).cloned()
            && let Some(tracked) = state.tracked.get_mut(&cid)
        {
            tracked.trade = view;
        }
        match kind {
            "SDEAL" | "StockDeal" => self.on_deal(state, event),
            "SORDER" | "StockOrder" => self.on_order_event(state, event),
            _ => {}
        }
    }

    /// Applies a StockOrder event (new, cancel, update, reject); the SDK's
    /// message is masked before it becomes a reason or a failure.
    fn on_order_event(&self, state: &mut State, event: &Value) {
        let empty = Value::Null;
        let operation = event
            .get("operation")
            .filter(|v| mapping::truthy(v))
            .unwrap_or(&empty);
        let order = event
            .get("order")
            .filter(|v| mapping::truthy(v))
            .unwrap_or(&empty);
        let field = |object: &Value, key: &str| -> String {
            object
                .get(key)
                .filter(|v| mapping::truthy(v))
                .map(mapping::py_str)
                .unwrap_or_default()
        };
        let trade_id = field(order, "id");
        let Some(cid) = Self::client_id(state, &trade_id, &field(order, "custom_field")) else {
            return;
        };
        let Some(account_id) = state.tracked.get(&cid).map(|t| t.account_id.clone()) else {
            return;
        };
        let op_type = field(operation, "op_type");
        let ok = field(operation, "op_code") == "00";
        let masked = self.mask(&field(operation, "op_msg"));
        let message = (!masked.is_empty()).then_some(masked);
        let filled = state.filled.get(&cid).copied().unwrap_or(Decimal::ZERO);
        let status = if op_type == "New" && ok {
            if filled > Decimal::ZERO {
                OrderState::PartiallyFilled
            } else {
                OrderState::Acknowledged
            }
        } else if op_type == "Cancel" && ok {
            state.cancel_requested.remove(&cid);
            OrderState::Canceled
        } else if op_type == "New" || op_type == "Reject" {
            OrderState::Rejected
        } else if ok {
            // A successful price or quantity update changes no state.
            // Python records it as a failure ("UpdatePrice failed"), which
            // turns every successful amendment into a CONFLICT once the
            // callback arrives before the check; the port does not (see
            // the crate README).
            return;
        } else {
            state.cancel_requested.remove(&cid);
            let failure = message.unwrap_or_else(|| format!("{op_type} failed"));
            state.failures.insert(cid, failure);
            return;
        };
        let reason = if status == OrderState::Acknowledged {
            None
        } else {
            message
        };
        let ts_ms = self.now_ms();
        state.events.order(
            &account_id,
            VenueOrderState {
                client_order_id: cid,
                exchange_order_id: (!trade_id.is_empty()).then_some(trade_id),
                status,
                filled_base: filled,
                reason,
                ts_ms,
            },
        );
    }

    /// Applies a StockDeal event (one fill).
    fn on_deal(&self, state: &mut State, event: &Value) {
        let get = |key: &str| event.get(key).cloned().unwrap_or(Value::Null);
        let trade_id = {
            let value = get("trade_id");
            if mapping::truthy(&value) {
                mapping::py_str(&value)
            } else {
                String::new()
            }
        };
        let custom = {
            let value = get("custom_field");
            if mapping::truthy(&value) {
                mapping::py_str(&value)
            } else {
                String::new()
            }
        };
        let Some(cid) = Self::client_id(state, &trade_id, &custom) else {
            return;
        };
        let Some(tracked) = state.tracked.get(&cid).cloned() else {
            return;
        };
        let lot_value = get("order_lot");
        let lot = if mapping::truthy(&lot_value) {
            mapping::py_str(&lot_value)
        } else {
            tracked.lot.clone()
        };
        let Some(qty) = mapping::shares(&get("quantity"), &lot, tracked.unit) else {
            return;
        };
        let price = mapping::exact_decimal(&get("price"));
        let seq = {
            let first = get("exchange_seq");
            if mapping::truthy(&first) {
                first
            } else {
                get("seqno")
            }
        };
        let ts_ms = match mapping::py_float(&get("ts")) {
            Some(seconds) => pyfloat::seconds_to_ms(seconds),
            None => return,
        };
        let ts_ms = if ts_ms == 0 { self.now_ms() } else { ts_ms };
        let fill = VenueFill {
            exchange_fill_id: mapping::fill_key(&trade_id, &mapping::py_str(&seq)),
            client_order_id: cid.clone(),
            price,
            quantity_base: qty,
            fee: equities::taiwan_fee(tracked.side, qty * price, tracked.tax_class, ts_ms, false),
            fee_asset: "TWD".to_owned(),
            liquidity: "taker".to_owned(),
            ts_ms,
        };
        if !state.events.fill(&tracked.account_id, fill.clone()) {
            return;
        }
        state
            .fills
            .entry(tracked.account_id.clone())
            .or_default()
            .push(fill);
        let total = state.filled.get(&cid).copied().unwrap_or(Decimal::ZERO) + qty;
        state.filled.insert(cid.clone(), total);
        let ordered = mapping::shares(&tracked.trade.quantity, &tracked.lot, tracked.unit)
            .unwrap_or_default();
        let now = self.now_ms();
        state.events.order(
            &tracked.account_id,
            VenueOrderState {
                client_order_id: cid,
                exchange_order_id: (!trade_id.is_empty()).then_some(trade_id),
                status: if total >= ordered {
                    OrderState::Filled
                } else {
                    OrderState::PartiallyFilled
                },
                filled_base: total,
                reason: None,
                ts_ms: now,
            },
        );
    }

    /// Tracks session health (0 up, 13 reconnected and resynced, 12
    /// reconnecting, 1 down, 2 connect failed); the text is logged masked.
    fn on_session(self: &Arc<Self>, state: &mut State, event_code: i64, info: &str) {
        match event_code {
            0 | 13 => {
                state.health = HealthState::Healthy;
                if event_code == 13 {
                    let weak = Arc::downgrade(self);
                    let _ = std::thread::Builder::new()
                        .name("shioaji-resync".to_owned())
                        .spawn(move || {
                            if let Some(shared) = weak.upgrade() {
                                shared.resync_now();
                            }
                        });
                }
            }
            12 => state.health = HealthState::Degraded,
            1 | 2 => state.health = HealthState::Unavailable,
            _ => {}
        }
        log(
            "INFO",
            &format!("Shioaji session event {event_code}: {}", self.mask(info)),
        );
    }

    /// Refreshes trade statuses from SinoPac; returns the session's trades.
    fn refresh(
        self: &Arc<Self>,
        state: &mut State,
        account: &SjAccount,
    ) -> Result<Vec<SjTrade>, CallError> {
        self.order_pacer.acquire();
        self.call_and_pump(
            state,
            "update_status",
            json!({"account": account.reference()}),
            QUERY_TIMEOUT,
        )?;
        let rows = self.call_and_pump(state, "list_trades", Value::Null, QUERY_TIMEOUT)?;
        Ok(rows
            .as_array()
            .map(|rows| rows.iter().filter_map(SjTrade::from_json).collect())
            .unwrap_or_default())
    }

    /// Finds the trade of `client_order_id` in `trades` by trade id (a
    /// tracked order keeps its last view when absent) or by a unique tag.
    fn find(state: &State, client_order_id: &str, trades: &[SjTrade]) -> Option<SjTrade> {
        if let Some(tracked) = state.tracked.get(&client_order_id.to_owned()) {
            return Some(
                trades
                    .iter()
                    .find(|t| t.id == tracked.trade.id)
                    .cloned()
                    .unwrap_or_else(|| tracked.trade.clone()),
            );
        }
        let wanted = mapping::tag(client_order_id);
        let found: Vec<&SjTrade> = trades.iter().filter(|t| t.custom_field == wanted).collect();
        match found.as_slice() {
            [one] => Some((*one).clone()),
            _ => None,
        }
    }

    /// Re-reads trade statuses and buffers changes; 0 while gated, logged
    /// out or when SinoPac cannot be read.
    fn resync_now(self: &Arc<Self>) -> usize {
        if self.gate.is_some() {
            return 0;
        }
        let mut state = self.lock();
        if !state.logged_in {
            return 0;
        }
        let mut emitted = 0;
        let mut seen: Vec<String> = Vec::new();
        let accounts: Vec<(String, String)> = state
            .accounts
            .iter()
            .map(|(j, n)| (j.clone(), n.clone()))
            .collect();
        for (joseph, number) in accounts {
            if seen.contains(&number) {
                continue;
            }
            seen.push(number.clone());
            let Ok(Some(account)) = self.stock_account(&mut state, &number) else {
                continue;
            };
            let Ok(trades) = self.refresh(&mut state, &account) else {
                return emitted;
            };
            let cids: Vec<String> = state
                .tracked
                .iter()
                .filter(|(_, t)| t.account_id == joseph)
                .map(|(cid, _)| cid.clone())
                .collect();
            for cid in cids {
                let Some(trade) = Self::find(&state, &cid, &trades) else {
                    continue;
                };
                let Some(tracked) = state.tracked.get_mut(&cid) else {
                    continue;
                };
                tracked.trade = trade.clone();
                let unit = tracked.unit;
                if let Some(venue) = self.state_of(&cid, &trade, unit, self.now_ms())
                    && state.events.order(&joseph, venue)
                {
                    emitted += 1;
                }
            }
        }
        emitted
    }

    /// Reads positions in shares with their market value.
    fn positions(
        self: &Arc<Self>,
        state: &mut State,
        account: &SjAccount,
    ) -> PortResult<Vec<(VenuePosition, Decimal)>> {
        self.query_pacer.acquire();
        let rows = self
            .call_and_pump(
                state,
                "list_positions",
                json!({"account": account.reference()}),
                QUERY_TIMEOUT,
            )
            .map_err(|e| unknown("list_positions", &e))?;
        let mut known: HashMap<String, String> = HashMap::new();
        for (_, tracked) in state.tracked.iter() {
            let parts = equities::parse_instrument_id(&tracked.instrument_id);
            if equities::is_taiwan(&parts.venue) {
                known.insert(parts.symbol, tracked.instrument_id.clone());
            }
        }
        let mut result = Vec::new();
        for row in rows.as_array().cloned().unwrap_or_default() {
            let get = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
            let code = mapping::py_str(&get("code"));
            let Some(count) = mapping::py_int(&get("quantity")) else {
                continue;
            };
            let mut qty = Decimal::from(count);
            if mapping::py_str(&get("direction")) == "Sell" {
                qty = -qty;
            }
            let (held, note) = match known.get(&code) {
                Some(id) => (id.clone(), None),
                None => self.holding(state, &code)?,
            };
            let last = mapping::exact_decimal(&get("last_price"));
            result.push((
                VenuePosition {
                    instrument_id: held,
                    signed_qty: qty,
                    entry_price: Some(mapping::exact_decimal(&get("price"))),
                    unmanaged_note: note,
                },
                qty * last,
            ));
        }
        Ok(result)
    }

    /// Resolves the listing of held `code` by its contract's exchange (TSE
    /// is TWSE, OTC is TPEx, anything else is unmanaged); codes with a
    /// contract are cached.
    fn holding(
        self: &Arc<Self>,
        state: &mut State,
        code: &str,
    ) -> PortResult<(String, Option<String>)> {
        if let Some(cached) = state.position_ids.get(code) {
            return Ok(cached.clone());
        }
        let contract = self
            .call_and_pump(
                state,
                "contract",
                json!({"code": code, "group": Value::Null}),
                QUERY_TIMEOUT,
            )
            .map_err(|e| unknown("contract", &e))?;
        let exchange = contract
            .get("exchange")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let resolved = match mapping::instrument_id(code, &exchange) {
            Some(listed) => (listed, None),
            None => {
                let (held, note) = mapping::unmanaged_holding(code, &exchange);
                (held, Some(note))
            }
        };
        if !exchange.is_empty() {
            state.position_ids.insert(code.to_owned(), resolved.clone());
        }
        Ok(resolved)
    }
}

/// Applies sidecar events between operations until the sidecar exits or
/// the adapter is gone.
fn dispatch_loop(shared: &Weak<Shared>, bridge: &Arc<Bridge>) {
    loop {
        let waiting = bridge.wait_events(Duration::from_millis(200));
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if waiting {
            let mut state = shared.lock();
            if state
                .bridge
                .as_ref()
                .is_some_and(|b| Arc::ptr_eq(b, bridge))
            {
                shared.pump(&mut state);
            } else {
                return;
            }
        }
        if !bridge.is_alive() && !waiting {
            return;
        }
    }
}

impl TradingAdapter for SinopacAdapter {
    /// Returns `sinopac`.
    fn name(&self) -> String {
        BROKER.to_owned()
    }

    /// Negotiates capabilities (logs in when allowed). Fails closed: a
    /// gated deployment, an account without a SinoPac account number or
    /// stock account, a failed login and, in production, an account
    /// SinoPac reports as not signed all report `TRADING_UNAVAILABLE`.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        let shared = &self.shared;
        if let Some(reason) = &shared.gate {
            return Ok(base::unavailable(&shared.documented, reason));
        }
        let account = match shared.session("capabilities", account_id) {
            Ok((_, account)) => account,
            Err(error) => return Ok(base::unavailable(&shared.documented, &error.message)),
        };
        if !shared.documented.simulation && !account.signed {
            return Ok(base::unavailable(
                &shared.documented,
                "SinoPac reports the stock account as not signed: sign the API agreement and \
                 pass the simulation-mode test (login and place_order) before production trading.",
            ));
        }
        Ok(shared.documented.clone())
    }

    /// Returns session health (`UNAVAILABLE` while gated).
    fn health(&self) -> PortResult<HealthState> {
        if self.shared.gate.is_some() {
            return Ok(HealthState::Unavailable);
        }
        Ok(self.shared.lock().health)
    }

    /// Reads cash, pending settlements and the trading limit: buying power
    /// is the bank balance net of pending T+1/T+2 settlements, capped by
    /// the trading limit; equity adds the market value of positions.
    /// Cached for five seconds.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("account_snapshot", account_id)?;
        let now = shared.now_ms();
        if let Some(cached) = state.snapshots.get(account_id)
            && now - cached.ts_ms < SNAPSHOT_TTL_MS
        {
            return Ok(cached.clone());
        }
        let reference = json!({"account": account.reference()});
        shared.query_pacer.acquire();
        let balance = shared
            .call_and_pump(
                &mut state,
                "account_balance",
                reference.clone(),
                QUERY_TIMEOUT,
            )
            .map_err(|e| unknown("account_balance", &e))?;
        let cash = mapping::exact_decimal(balance.get("acc_balance").unwrap_or(&Value::Null));
        shared.query_pacer.acquire();
        let rows = shared
            .call_and_pump(&mut state, "settlements", reference.clone(), QUERY_TIMEOUT)
            .map_err(|e| unknown("settlements", &e))?;
        let unsettled: Decimal = rows
            .as_array()
            .cloned()
            .unwrap_or_default()
            .iter()
            .map(|row| {
                mapping::exact_decimal(row.get("t1_money").unwrap_or(&Value::Null))
                    + mapping::exact_decimal(row.get("t2_money").unwrap_or(&Value::Null))
            })
            .sum();
        shared.query_pacer.acquire();
        let limits = shared
            .call_and_pump(&mut state, "trading_limits", reference, QUERY_TIMEOUT)
            .map_err(|e| unknown("trading_limits", &e))?;
        let mut available = cash + unsettled;
        if let Some(limit) = limits.get("trading_available").filter(|v| !v.is_null()) {
            let whole = match limit {
                Value::Number(n) => pyfloat::parse(&n.to_string()).map(|f| f.trunc()),
                Value::String(s) => s.trim().parse::<i64>().ok().map(|i| i as f64),
                _ => None,
            }
            .and_then(pyfloat::to_decimal)
            .ok_or_else(|| ExecutionError::new(ErrorCode::Internal, "invalid trading limit"))?;
            available = available.min(whole);
        }
        let value: Decimal = shared
            .positions(&mut state, &account)?
            .iter()
            .map(|(_, v)| *v)
            .sum();
        let snapshot = VenueAccountSnapshot {
            equity: cash + unsettled + value,
            available_margin: available,
            currency: "TWD".to_owned(),
            ts_ms: now,
            settled_cash: Some(cash),
            unsettled_cash: Some(unsettled),
        };
        state
            .snapshots
            .insert(account_id.to_owned(), snapshot.clone());
        Ok(snapshot)
    }

    /// Lists the working Joseph orders of the account.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("list_open_orders", account_id)?;
        let trades = shared
            .refresh(&mut state, &account)
            .map_err(|e| unknown("update_status", &e))?;
        let now = shared.now_ms();
        let mut result = Vec::new();
        for (cid, tracked) in state.tracked.iter() {
            if tracked.account_id != account_id {
                continue;
            }
            let Some(trade) = Shared::find(&state, cid, &trades) else {
                continue;
            };
            if let Some(venue) = shared.state_of(cid, &trade, tracked.unit, now)
                && matches!(
                    venue.status,
                    OrderState::Acknowledged | OrderState::PartiallyFilled
                )
            {
                result.push(venue);
            }
        }
        Ok(result)
    }

    /// Lists the account's holdings in shares; TWSE and TPEx listings carry
    /// their instrument id, other holdings an `unmanaged_note`.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("list_positions", account_id)?;
        Ok(shared
            .positions(&mut state, &account)?
            .into_iter()
            .map(|(p, _)| p)
            .collect())
    }

    /// Lists the fills this process received (deal reports of the current
    /// session) at or after `since_ms`.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        self.shared.require_open("list_recent_fills")?;
        Ok(self
            .shared
            .lock()
            .fills
            .get(account_id)
            .map(|fills| {
                fills
                    .iter()
                    .filter(|f| f.ts_ms >= since_ms)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default())
    }

    /// Places a TWSE or TPEx stock order; a client id this process already
    /// placed returns its current state instead of a second order.
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("submit_order", &request.account_id)?;
        let cid = request.client_order_id.clone();
        let now = shared.now_ms();
        if let Some(existing) = state.tracked.get(&cid) {
            let venue = shared
                .state_of(&cid, &existing.trade, existing.unit, now)
                .ok_or_else(|| ExecutionError::adapter_timeout("SinoPac order is unclear"))?;
            return Ok(VenueSubmitResult {
                accepted: venue.status != OrderState::Rejected,
                state: venue,
                fills: Vec::new(),
            });
        }
        let parts = equities::parse_instrument_id(&request.instrument_id);
        let group = mapping::sj_group(&parts.venue).ok_or_else(|| {
            ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!(
                    "SinoPac routes TWSE and TPEx listings only, not {}",
                    request.instrument_id
                ),
            )
        })?;
        let name = equities::lookup(equities::DISPLAY_NAMES, &parts.venue).unwrap_or_default();
        let contract = shared
            .call_and_pump(
                &mut state,
                "contract",
                json!({"code": parts.symbol, "group": group}),
                QUERY_TIMEOUT,
            )
            .map_err(|e| {
                base::unavailable_error(format!("SinoPac contract lookup failed ({})", e.name()))
            })?;
        if contract.is_null() {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("unknown {name} code {}", parts.symbol),
            ));
        }
        let exchange = contract
            .get("exchange")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if mapping::venue_of(exchange) != Some(parts.venue.as_str()) {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("{} is not a {name} listing", parts.symbol),
            ));
        }
        let unit_value = contract.get("unit").cloned().unwrap_or(Value::Null);
        let unit = if mapping::truthy(&unit_value) {
            mapping::py_float(&unit_value).map_or(1000, |u| u.trunc() as i64)
        } else {
            1000
        };
        let fields = mapping::order_fields(request, unit)?;
        let tax_class = shared.tax_class(&mut state, &request.instrument_id);
        let timeout_ms = shared.config.as_ref().map_or(4_000, |c| c.call_timeout_ms);
        shared.order_pacer.acquire();
        let placed = shared.call(
            &mut state,
            "place_order",
            json!({
                "contract": {"code": parts.symbol, "group": group},
                "order": fields.to_json(),
                "account": account.reference(),
                "timeout": timeout_ms,
            }),
            Duration::from_millis(timeout_ms) + ORDER_MARGIN,
        );
        let trade = match placed {
            Ok(value) => SjTrade::from_json(&value),
            Err(CallError::Sdk(name)) if mapping::REFUSED.contains(&name.as_str()) => {
                shared.pump(&mut state);
                return Err(base::unavailable_error(format!(
                    "SinoPac refused the order ({name})"
                )));
            }
            Err(error) => {
                shared.pump(&mut state);
                return Err(ExecutionError::adapter_timeout(format!(
                    "SinoPac order outcome unknown ({})",
                    error.name()
                )));
            }
        };
        let Some(trade) = trade else {
            shared.pump(&mut state);
            return Err(ExecutionError::adapter_timeout(
                "SinoPac order status unclear",
            ));
        };
        state.tracked.insert(
            cid.clone(),
            Tracked {
                account_id: request.account_id.clone(),
                trade: trade.clone(),
                instrument_id: request.instrument_id.clone(),
                side: request.side,
                unit,
                lot: fields.order_lot.to_owned(),
                tax_class,
            },
        );
        state.by_trade.insert(trade.id.clone(), cid.clone());
        let venue = shared
            .state_of(&cid, &trade, unit, shared.now_ms())
            .ok_or_else(|| ExecutionError::adapter_timeout("SinoPac order status unclear"));
        shared.pump(&mut state);
        let venue = venue?;
        Ok(VenueSubmitResult {
            accepted: venue.status != OrderState::Rejected,
            state: venue,
            fills: Vec::new(),
        })
    }

    /// Requests cancellation; returns the state when SinoPac reports it
    /// final (the cancel event arrives through the callback).
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("cancel_order", account_id)?;
        let cid = client_order_id.to_owned();
        let tracked = state.tracked.get(&cid).cloned();
        let trade = match &tracked {
            Some(tracked) => Some(tracked.trade.clone()),
            None => {
                let trades = shared
                    .refresh(&mut state, &account)
                    .map_err(|e| unknown("update_status", &e))?;
                Shared::find(&state, &cid, &trades)
            }
        };
        let trade = trade
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "unknown SinoPac order"))?;
        let unit = tracked.as_ref().map_or(1000, |t| t.unit);
        let now = shared.now_ms();
        let current = shared.state_of(&cid, &trade, unit, now);
        if let Some(current) = &current
            && !matches!(
                current.status,
                OrderState::Acknowledged | OrderState::PartiallyFilled
            )
        {
            return Ok(current.clone());
        }
        state.cancel_requested.insert(cid.clone(), now);
        state.failures.remove(&cid);
        shared.order_pacer.acquire();
        let updated = shared
            .call_and_pump(
                &mut state,
                "cancel_order",
                json!({"trade_id": trade.id}),
                QUERY_TIMEOUT,
            )
            .map_err(|e| unknown("cancel_order", &e))?;
        let latest = SjTrade::from_json(&updated).unwrap_or(trade);
        if let Some(tracked) = state.tracked.get_mut(&cid) {
            tracked.trade = latest.clone();
        }
        let venue = shared.state_of(&cid, &latest, unit, now);
        if let Some(venue) = venue
            && matches!(venue.status, OrderState::Canceled | OrderState::Filled)
        {
            state.cancel_requested.remove(&cid);
            return Ok(venue);
        }
        Err(ExecutionError::adapter_timeout("SinoPac cancel pending"))
    }

    /// Changes the price or reduces the quantity (in whole lots) of a
    /// working order; odd-lot prices cannot change and there are no
    /// trigger prices.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let shared = &self.shared;
        let (mut state, _account) = shared.session("amend_order", account_id)?;
        let cid = client_order_id.to_owned();
        let tracked = state
            .tracked
            .get(&cid)
            .cloned()
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "unknown SinoPac order"))?;
        if trigger_price.is_some() {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "SinoPac stock orders have no trigger price",
            ));
        }
        if limit_price.is_some() && tracked.lot == ODD {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "intraday odd-lot prices cannot be changed",
            ));
        }
        let mut trade = tracked.trade.clone();
        state.failures.remove(&cid);
        if let Some(quantity) = quantity_base {
            let current =
                mapping::shares(&trade.quantity, &tracked.lot, tracked.unit).unwrap_or_default();
            if quantity >= current {
                return Err(ExecutionError::new(
                    ErrorCode::Unsupported,
                    "SinoPac can only reduce an order quantity",
                ));
            }
            let per = if tracked.lot == COMMON {
                tracked.unit
            } else {
                1
            };
            if !decimals::is_multiple(quantity, Decimal::from(per)) {
                return Err(ExecutionError::new(
                    ErrorCode::InvalidLotSize,
                    "quantity must stay in whole lots",
                ));
            }
            let shares: i64 = quantity.trunc().to_string().parse().unwrap_or(0);
            let new_qty = shares.div_euclid(per.max(1));
            shared.order_pacer.acquire();
            let updated = shared
                .call_and_pump(
                    &mut state,
                    "update_order",
                    json!({"trade_id": trade.id, "qty": new_qty}),
                    QUERY_TIMEOUT,
                )
                .map_err(|e| unknown("update_order", &e))?;
            if let Some(view) = SjTrade::from_json(&updated) {
                trade = view;
            }
        }
        if let Some(limit) = limit_price {
            let price = base::exact_float(limit)?;
            let literal: Value = serde_json::from_str(&pyfloat::repr(price)).unwrap_or(Value::Null);
            shared.order_pacer.acquire();
            let updated = shared
                .call_and_pump(
                    &mut state,
                    "update_order",
                    json!({"trade_id": trade.id, "price": literal}),
                    QUERY_TIMEOUT,
                )
                .map_err(|e| unknown("update_order", &e))?;
            if let Some(view) = SjTrade::from_json(&updated) {
                trade = view;
            }
        }
        if let Some(tracked) = state.tracked.get_mut(&cid) {
            tracked.trade = trade.clone();
        }
        if let Some(problem) = state.failures.get(&cid) {
            return Err(ExecutionError::new(ErrorCode::Conflict, problem.clone()));
        }
        shared
            .state_of(&cid, &trade, tracked.unit, shared.now_ms())
            .ok_or_else(|| ExecutionError::new(ErrorCode::Conflict, "SinoPac order is unclear"))
    }

    /// Finds an order after refreshing statuses from SinoPac; `None` only
    /// for orders young enough to be in today's trade list.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let shared = &self.shared;
        let (mut state, account) = shared.session("get_order_by_client_id", account_id)?;
        let trades = shared
            .refresh(&mut state, &account)
            .map_err(|e| unknown("update_status", &e))?;
        let cid = client_order_id.to_owned();
        let found = Shared::find(&state, &cid, &trades);
        let now = shared.now_ms();
        let Some(trade) = found else {
            let created = base::client_order_ms(client_order_id);
            if created.is_none_or(|c| now - c > TODAY_WINDOW_MS) {
                return Err(ExecutionError::adapter_timeout(
                    "SinoPac cannot confirm the absence of an older order",
                ));
            }
            return Ok(None);
        };
        let unit = state.tracked.get(&cid).map_or(1000, |t| t.unit);
        if state.tracked.contains(&cid) {
            if let Some(tracked) = state.tracked.get_mut(&cid) {
                tracked.trade = trade.clone();
            }
        } else {
            let lot = if trade.order_lot.is_empty() {
                COMMON.to_owned()
            } else {
                trade.order_lot.clone()
            };
            let side = if trade.action == "Sell" {
                OrderSide::Sell
            } else {
                OrderSide::Buy
            };
            let instrument_id = match mapping::instrument_id(&trade.code, &trade.exchange) {
                Some(id) => id,
                None => shared.holding(&mut state, &trade.code)?.0,
            };
            let tax_class = shared.tax_class(&mut state, &instrument_id);
            state.tracked.insert(
                cid.clone(),
                Tracked {
                    account_id: account_id.to_owned(),
                    trade: trade.clone(),
                    instrument_id,
                    side,
                    unit,
                    lot,
                    tax_class,
                },
            );
            state.by_trade.insert(trade.id.clone(), cid.clone());
        }
        let venue = shared.state_of(&cid, &trade, unit, now);
        let grace = shared.config.as_ref().map_or(30_000, |c| c.cancel_grace_ms);
        let pending_cancel = state.cancel_requested.get(&cid).is_some_and(|requested| {
            venue.as_ref().is_some_and(|v| {
                matches!(
                    v.status,
                    OrderState::Acknowledged | OrderState::PartiallyFilled
                )
            }) && now - requested < grace
        });
        match venue {
            Some(venue) if !pending_cancel => Ok(Some(venue)),
            _ => Err(ExecutionError::adapter_timeout(
                "SinoPac order state pending",
            )),
        }
    }
}

impl BrokerAdapter for SinopacAdapter {
    /// Binds `account_id` (false while gated or without an account number).
    fn bind(&self, account_id: &str) -> bool {
        self.shared.gate.is_none() && self.shared.broker_account(account_id).is_ok()
    }

    /// Lists the Joseph accounts with buffered events.
    fn event_accounts(&self) -> Vec<String> {
        let shared = &self.shared;
        let mut state = shared.lock();
        shared.pump(&mut state);
        state.events.account_ids()
    }

    /// Returns and clears the buffered events of `account_id`.
    fn drain_events(&self, account_id: &str) -> Vec<VenueEvent> {
        let shared = &self.shared;
        let mut state = shared.lock();
        shared.pump(&mut state);
        state.events.drain(account_id)
    }

    /// Re-reads trade statuses and buffers changes.
    fn resync(&self) -> usize {
        self.shared.resync_now()
    }

    /// Logs out and stops the sidecar.
    fn close(&self) {
        let shared = &self.shared;
        let mut state = shared.lock();
        if state.logged_in {
            let _ = shared.call(&mut state, "logout", Value::Null, QUERY_TIMEOUT);
        }
        state.logged_in = false;
        if let Some(bridge) = state.bridge.take() {
            bridge.shutdown();
        }
    }

    /// Returns the methods invoked.
    fn calls(&self) -> Vec<String> {
        lock(&self.shared.calls).clone()
    }

    /// Streams the buffered events of `account_id`.
    fn stream_account_events(&self, account_id: &str) -> PortResult<EventStream> {
        self.shared.require_open("stream_account_events")?;
        let shared = Arc::clone(&self.shared);
        let account = account_id.to_owned();
        Ok(EventStream::new(
            Box::new(move || {
                let mut state = shared.lock();
                shared.pump(&mut state);
                state.events.drain(&account)
            }),
            Duration::from_millis(100),
        ))
    }
}
