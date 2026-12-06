// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Interactive Brokers adapter (US stocks and ETFs: Nasdaq, NYSE, Cboe);
//! port of `adapters/brokers/ibkr.py`.
//!
//! Talks to IB Gateway or TWS over the TWS API socket protocol, which this
//! crate implements natively ([`wire`]: the subset `ib_async` 2.1 uses, at
//! the same client versions 157-178; [`session`]: the `ib_async` client
//! state the Python adapter reads). IB Gateway ports: paper 4002 / live
//! 4001 (TWS: 7497 / 7496); the `gnzsnz/ib-gateway` container relays them
//! on 4004 / 4003.
//!
//! * Contracts: `Stock(symbol, "SMART", "USD", primaryExchange=...)` with
//!   the primary exchange from the instrument's `listing_exchange`
//!   (NASDAQ, NYSE, ARCA, AMEX, and BATS for Cboe BZX), qualified with
//!   `reqContractDetails`.
//! * Orders: MKT, LMT, STP, STP LMT; TIF DAY/GTC/IOC; `outsideRth`; the
//!   Joseph client order id travels in `orderRef` and is used to find the
//!   order again after a timeout or restart.
//! * Events: order status, open orders (answers to modifications),
//!   executions, commission reports (fills wait briefly for their
//!   commission), errors (201 rejected, 202 canceled, refused cancels and
//!   modifications, 1100/1101/1102 connectivity, 100 pacing) and
//!   disconnects (jittered reconnect followed by a resync of
//!   open/completed orders and executions, which rebinds tracked orders to
//!   the new session's trades).
//! * Refusals: like `ib_async`, the session marks a trade `Cancelled` on
//!   any non-warning order error, including IBKR's refusal of a cancel or
//!   a modification, which leaves the order as it was. The adapter
//!   recognizes those errors, reports `CONFLICT` and puts the status back.
//! * Pacing: at most `max_messages_per_s` order-path requests per second
//!   (IBKR allows 50 messages/s; the client also throttles at 45/s).
//!
//! The adapter holds no credentials: IB Gateway or TWS performs the login.
//! `capabilities` reports `TRADING_UNAVAILABLE` unless the Joseph account's
//! IBKR account number is one of the login's managed accounts and the API
//! connection is read-write. Nothing connects while the deployment gates
//! the adapter (LIVE off or IBKR not enabled): every call is refused before
//! a socket is even opened.

pub mod mapping;
pub mod model;
pub mod session;
pub mod wire;

use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{BuildHasher, Hasher};
use std::io::{ErrorKind, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::{Duration, Instant};

use joseph_execution_core::decimals;
use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::domain::equities;
use joseph_execution_core::enums::{HealthState, OrderState};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    Clock, MarketData, PortResult, TradingAdapter, VenueAccountSnapshot, VenueEvent, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;

use self::mapping::{CANCEL_ERRORS, CANCELED_CODE, DONE, ORDER_ERRORS, TRANSITIONAL, WORKING};
use self::model::{FillRef, Trade, TradeRef};
use self::session::{ConnState, Emitted, ReqKey, Session};
use self::wire::{Contract, Order, Py};
use crate::base::{
    self, AccountLookup, BrokerAdapter, EventBuffer, EventStream, Ordered, Pacer, lock,
};
use crate::capabilities;
use crate::log::log;
use crate::pyfloat;

/// Broker code.
pub const BROKER: &str = "ibkr";
/// Longest wait for an answer to a resync, account summary or contract
/// lookup (Python waits until the answer or a disconnect).
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Read timeout of the socket reader (its timer tick).
const READ_TICK: Duration = Duration::from_millis(50);

/// Connection and behaviour settings (`IbkrConfig`).
#[derive(Debug, Clone, PartialEq)]
pub struct IbkrConfig {
    /// IB Gateway/TWS host.
    pub host: String,
    /// API port (gateway paper 4002 / live 4001).
    pub port: u16,
    /// API client id (unique per connection).
    pub client_id: i64,
    /// The login is the IBKR paper account.
    pub simulation: bool,
    /// The account may short (margin accounts only).
    pub short_selling: bool,
    /// Connect read-only (orders refused by the gateway).
    pub readonly: bool,
    /// Connection and sync timeout.
    pub connect_timeout: Duration,
    /// Wait for an order acknowledgement before reporting the outcome as
    /// unknown.
    pub ack_timeout: Duration,
    /// Order-path pacing (IBKR limit 50/s).
    pub max_messages_per_s: usize,
    /// First reconnect delay (doubles, jittered).
    pub reconnect_base: Duration,
    /// Longest reconnect delay.
    pub reconnect_max: Duration,
    /// How long a fill waits for its commission report before it is
    /// emitted without a fee.
    pub commission_wait: Duration,
}

impl Default for IbkrConfig {
    /// Returns the Python defaults.
    fn default() -> Self {
        Self {
            host: "127.0.0.1".to_owned(),
            port: 4002,
            client_id: 17,
            simulation: true,
            short_selling: false,
            readonly: false,
            connect_timeout: Duration::from_secs(10),
            ack_timeout: Duration::from_secs(3),
            max_messages_per_s: 40,
            reconnect_base: Duration::from_secs(1),
            reconnect_max: Duration::from_secs(60),
            commission_wait: Duration::from_secs(2),
        }
    }
}

/// An order this adapter placed or resolved.
#[derive(Debug, Clone)]
struct Tracked {
    /// Joseph account.
    account_id: String,
    /// Live trade.
    trade: TradeRef,
    /// Joseph instrument id (kept for parity with Python's bookkeeping).
    _instrument_id: String,
}

/// Adapter state guarded by one lock, with the session it drives.
struct Inner {
    /// `ib_async` client state.
    session: Session,
    /// The adapter has connected at least once (Python `self._ib`).
    started: bool,
    /// Connection health.
    health: HealthState,
    /// Joseph account -> IBKR account number, in binding order.
    accounts: Ordered<String, String>,
    /// Orders by client order id.
    tracked: HashMap<String, Tracked>,
    /// Qualified contracts by instrument id.
    contracts: HashMap<String, Contract>,
    /// Instrument ids by IBKR contract id.
    instruments: HashMap<i64, String>,
    /// Order errors by IBKR order id: (code, masked message).
    order_errors: HashMap<i64, (i64, String)>,
    /// Cancel refusals by IBKR order id (masked message).
    cancel_errors: HashMap<i64, String>,
    /// Modification refusals by IBKR order id (masked message).
    amend_errors: HashMap<i64, String>,
    /// Modifications waiting for IBKR's answer: the requested order
    /// fields as floats, by IBKR order id.
    amending: HashMap<i64, Vec<(&'static str, f64)>>,
    /// Modifications IBKR echoed with the requested values.
    amend_echoes: HashSet<i64>,
    /// Contract ids of positions outside Nasdaq/NYSE/Cboe BZX stocks.
    unlisted: HashSet<i64>,
    /// Cancel request times by client order id.
    cancel_requested: HashMap<String, i64>,
    /// Fills waiting for their commission, with their deadline.
    pending_fills: Ordered<String, (FillRef, Instant)>,
    /// Buffered events.
    events: EventBuffer,
    /// `close` was called.
    closed: bool,
    /// A reconnect loop is running.
    reconnecting: bool,
}

/// Everything the adapter's threads share.
struct Shared {
    /// Settings.
    config: IbkrConfig,
    /// Market gateway (listing exchanges).
    market: Arc<dyn MarketData>,
    /// Time source of reported timestamps.
    clock: Arc<dyn Clock>,
    /// Joseph account id -> IBKR account number.
    lookup: AccountLookup,
    /// Why the adapter is gated, if it is.
    gate: Option<String>,
    /// Documented capabilities.
    documented: TradingCapabilities,
    /// Order-path pacing.
    pacer: Pacer,
    /// Adapter and session state.
    inner: Mutex<Inner>,
    /// Signalled whenever the session changes.
    changed: Condvar,
    /// Serializes connection attempts (`_connect_lock`).
    connect_lock: Mutex<()>,
    /// Methods invoked, recorded before the gate check.
    calls: Mutex<Vec<String>>,
    /// Socket connections opened (diagnostics and safety tests).
    connects: AtomicU64,
    /// Connection generations handed out.
    generation: AtomicU64,
}

/// `TradingAdapter` for Interactive Brokers.
pub struct IbkrAdapter {
    /// Shared state.
    shared: Arc<Shared>,
}

impl std::fmt::Debug for IbkrAdapter {
    /// Writes the gateway address.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IbkrAdapter")
            .field("host", &self.shared.config.host)
            .field("port", &self.shared.config.port)
            .field("gated", &self.shared.gate.is_some())
            .finish_non_exhaustive()
    }
}

/// Returns a random number in `[0, 1)` (reconnect jitter, not crypto).
fn jitter_fraction() -> f64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(0x9e37_79b9_7f4a_7c15);
    // 53 random bits make a uniform float in [0, 1).
    (hasher.finish() >> 11) as f64 / (1_u64 << 53) as f64
}

/// Returns the Python exception name of a socket error.
fn io_error_name(error: &std::io::Error) -> &'static str {
    match error.kind() {
        ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        ErrorKind::ConnectionReset => "ConnectionResetError",
        ErrorKind::ConnectionAborted => "ConnectionAbortedError",
        ErrorKind::TimedOut | ErrorKind::WouldBlock => "TimeoutError",
        _ => "OSError",
    }
}

impl IbkrAdapter {
    /// Returns an adapter with `config`, reading listing exchanges from
    /// `market`, stamping events with `clock` and resolving IBKR account
    /// numbers with `lookup`; a `gate_reason` gates it (nothing connects
    /// and every call is refused with that reason).
    pub fn new(
        config: IbkrConfig,
        market: Arc<dyn MarketData>,
        clock: Arc<dyn Clock>,
        lookup: AccountLookup,
        gate_reason: Option<String>,
    ) -> Self {
        let documented = capabilities::ibkr(config.short_selling, config.simulation);
        let pacer = Pacer::new(config.max_messages_per_s, 1.0);
        let session = Session::new(config.client_id);
        Self {
            shared: Arc::new(Shared {
                config,
                market,
                clock,
                lookup,
                gate: gate_reason,
                documented,
                pacer,
                inner: Mutex::new(Inner {
                    session,
                    started: false,
                    health: HealthState::Unavailable,
                    accounts: Ordered::default(),
                    tracked: HashMap::new(),
                    contracts: HashMap::new(),
                    instruments: HashMap::new(),
                    order_errors: HashMap::new(),
                    cancel_errors: HashMap::new(),
                    amend_errors: HashMap::new(),
                    amending: HashMap::new(),
                    amend_echoes: HashSet::new(),
                    unlisted: HashSet::new(),
                    cancel_requested: HashMap::new(),
                    pending_fills: Ordered::default(),
                    events: EventBuffer::new(),
                    closed: false,
                    reconnecting: false,
                }),
                changed: Condvar::new(),
                connect_lock: Mutex::new(()),
                calls: Mutex::new(Vec::new()),
                connects: AtomicU64::new(0),
                generation: AtomicU64::new(0),
            }),
        }
    }

    /// Returns how many socket connections the adapter opened.
    pub fn connects(&self) -> u64 {
        self.shared.connects.load(Ordering::Relaxed)
    }

    /// Returns how often the order-path pacer had to wait.
    pub fn pacer_waits(&self) -> u64 {
        self.shared.pacer.waits()
    }
}

impl Shared {
    /// Locks the adapter state.
    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }

    /// Returns the current time in epoch milliseconds.
    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    /// Records a call of `method` and refuses it while gated (the
    /// fail-closed check: it runs before any lookup or connection).
    fn require_open(&self, method: &str) -> PortResult<()> {
        lock(&self.calls).push(method.to_owned());
        match &self.gate {
            Some(reason) => Err(base::gated_error(BROKER, reason)),
            None => Ok(()),
        }
    }

    /// Resolves (and remembers) the IBKR account of `account_id`.
    fn broker_account(&self, account_id: &str) -> PortResult<String> {
        if let Some(number) = self.lock().accounts.get(&account_id.to_owned()) {
            return Ok(number.clone());
        }
        let number = (self.lookup)(account_id)
            .filter(|n| !n.is_empty())
            .ok_or_else(|| {
                base::unavailable_error("no IBKR account number is connected to this account")
            })?;
        self.lock()
            .accounts
            .insert(account_id.to_owned(), number.clone());
        Ok(number)
    }

    /// Opens a gated, connected session for `account_id` (records
    /// `method`); returns the IBKR account number.
    fn session(self: &Arc<Self>, method: &str, account_id: &str) -> PortResult<String> {
        self.require_open(method)?;
        let number = self.broker_account(account_id)?;
        self.connected()?;
        Ok(number)
    }

    /// Connects when needed; a new connection rebinds tracked orders to
    /// the session's trades and is followed by a resync.
    fn connected(self: &Arc<Self>) -> PortResult<()> {
        {
            let _guard = lock(&self.connect_lock);
            if self.lock().session.is_ready() {
                return Ok(());
            }
            self.lock().started = true;
            if let Err(name) = self.connect() {
                self.lock().health = HealthState::Unavailable;
                return Err(base::unavailable_error(format!(
                    "IB Gateway unreachable at {}:{} ({name})",
                    self.config.host, self.config.port
                )));
            }
            // The new session's trades (open and completed orders) replace
            // the old ones before any call can use them.
            let mut inner = self.lock();
            inner.rebind();
            inner.health = HealthState::Healthy;
        }
        self.resync_now();
        Ok(())
    }

    /// Connects and synchronizes like `IB.connectAsync`; returns the
    /// Python exception name on failure (the socket is closed then).
    fn connect(self: &Arc<Self>) -> Result<(), String> {
        let cfg = &self.config;
        let start = Instant::now();
        let overall = start + cfg.connect_timeout + Duration::from_secs(1);
        let addrs: Vec<_> = (cfg.host.as_str(), cfg.port)
            .to_socket_addrs()
            .map_err(|e| io_error_name(&e).to_owned())?
            .collect();
        let mut last = "OSError".to_owned();
        let mut stream = None;
        for addr in addrs {
            match TcpStream::connect_timeout(&addr, cfg.connect_timeout) {
                Ok(s) => {
                    stream = Some(s);
                    break;
                }
                Err(e) => io_error_name(&e).clone_into(&mut last),
            }
        }
        let mut stream = stream.ok_or(last)?;
        self.connects.fetch_add(1, Ordering::Relaxed);
        let _ = stream.set_nodelay(true);
        let reader = stream
            .try_clone()
            .map_err(|e| io_error_name(&e).to_owned())?;
        let _ = reader.set_read_timeout(Some(READ_TICK));
        stream
            .write_all(&wire::handshake())
            .map_err(|e| io_error_name(&e).to_owned())?;
        let generation = self.generation.fetch_add(1, Ordering::Relaxed) + 1;
        self.lock().session.begin(generation, stream);
        let weak = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("ibkr-reader".to_owned())
            .spawn(move || read_loop(&weak, generation, reader))
            .map_err(|_| "OSError".to_owned())?;
        let result = self.synchronize(start, overall);
        if result.is_err() {
            let mut inner = self.lock();
            if inner.session.generation == generation {
                let emitted = if inner.session.state == ConnState::Connected {
                    vec![Emitted::Disconnected]
                } else {
                    Vec::new()
                };
                inner.session.disconnect();
                self.dispatch(&mut inner, emitted);
            }
        }
        result
    }

    /// Waits for the API to become ready, then runs the startup requests of
    /// `IB.connectAsync` (positions, open and completed orders unless
    /// read-only, then executions), each bounded by the connect timeout and
    /// all by `overall`.
    fn synchronize(&self, start: Instant, overall: Instant) -> Result<(), String> {
        let cfg = &self.config;
        let mut inner = self.lock();
        let ready_by = (start + cfg.connect_timeout).min(overall);
        loop {
            if inner.session.is_ready() {
                break;
            }
            if inner.session.state == ConnState::Disconnected {
                return Err("ConnectionResetError".to_owned());
            }
            let now = Instant::now();
            if now >= ready_by {
                return Err("TimeoutError".to_owned());
            }
            inner = self
                .changed
                .wait_timeout(inner, ready_by - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
        if cfg.client_id == 0 {
            let _ = inner.session.send(wire::req_auto_open_orders(true));
        }
        let mut keys = vec![ReqKey::Positions];
        inner.session.start_request(ReqKey::Positions);
        let _ = inner.session.send(wire::req_positions());
        if !cfg.readonly {
            inner.session.start_request(ReqKey::OpenOrders);
            let _ = inner.session.send(wire::req_open_orders());
            inner.session.start_request(ReqKey::CompletedOrders);
            let _ = inner.session.send(wire::req_completed_orders(false));
            keys.extend([ReqKey::OpenOrders, ReqKey::CompletedOrders]);
        }
        let deadline = (Instant::now() + cfg.connect_timeout).min(overall);
        for key in keys {
            let (guard, outcome) = self.wait_request(inner, key, deadline);
            inner = guard;
            match outcome {
                Outcome::Done => {}
                Outcome::Timeout => log("ERROR", &format!("{} request timed out", key_name(key))),
                Outcome::Disconnected => return Err("ConnectionError".to_owned()),
            }
        }
        let id = inner.session.next_req_id().map_err(str::to_owned)?;
        inner.session.start_request(ReqKey::Id(id));
        let _ = inner.session.send(wire::req_executions(id));
        let deadline = (Instant::now() + cfg.connect_timeout).min(overall);
        let (guard, outcome) = self.wait_request(inner, ReqKey::Id(id), deadline);
        inner = guard;
        match outcome {
            Outcome::Done => {}
            Outcome::Timeout => log("ERROR", "executions request timed out"),
            Outcome::Disconnected => return Err("ConnectionError".to_owned()),
        }
        if Instant::now() >= overall {
            return Err("TimeoutError".to_owned());
        }
        if !inner.session.is_ready() {
            return Err("ConnectionError".to_owned());
        }
        Ok(())
    }

    /// Waits until request `key` completes, the session drops or
    /// `deadline` passes; removes the request.
    fn wait_request<'a>(
        &'a self,
        mut inner: MutexGuard<'a, Inner>,
        key: ReqKey,
        deadline: Instant,
    ) -> (MutexGuard<'a, Inner>, Outcome) {
        loop {
            match inner.session.pending.get(&key) {
                Some(pending) if pending.done => break,
                Some(_) => {}
                None => return (inner, Outcome::Disconnected),
            }
            let now = Instant::now();
            if now >= deadline {
                inner.session.pending.remove(&key);
                return (inner, Outcome::Timeout);
            }
            inner = self
                .changed
                .wait_timeout(inner, deadline - now)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
        (inner, Outcome::Done)
    }

    /// Sends request `key` with `bytes` and waits for its answer; returns
    /// the contracts of a `contractData` answer.
    fn request(&self, key: ReqKey, bytes: Vec<u8>) -> Result<Vec<Contract>, &'static str> {
        let mut inner = self.lock();
        inner.session.start_request(key);
        if let Err(name) = inner.session.send(bytes) {
            inner.session.pending.remove(&key);
            return Err(name);
        }
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let (mut inner, outcome) = self.wait_request(inner, key, deadline);
        match outcome {
            Outcome::Done => Ok(inner
                .session
                .pending
                .remove(&key)
                .map(|p| p.contracts)
                .unwrap_or_default()),
            Outcome::Timeout => Err("TimeoutError"),
            Outcome::Disconnected => Err("ConnectionError"),
        }
    }

    /// Sends a request with a new numeric id built by `build`.
    fn request_with_id(
        &self,
        build: impl FnOnce(i64) -> Vec<u8>,
    ) -> Result<Vec<Contract>, &'static str> {
        let id = self.lock().session.next_req_id()?;
        self.request(ReqKey::Id(id), build(id))
    }

    /// Re-reads open and completed orders and executions and buffers
    /// changes (`_resync`); 0 when the requests fail (logged). Tracked
    /// orders are rebound to the session's trades ([`Inner::rebind`]).
    fn resync_now(&self) -> usize {
        let mut step = 0;
        let outcome = loop {
            self.pacer.acquire();
            let result = match step {
                0 => self.request(ReqKey::OpenOrders, wire::req_all_open_orders()),
                1 => self.request(ReqKey::CompletedOrders, wire::req_completed_orders(true)),
                _ => self.request_with_id(wire::req_executions),
            };
            step += 1;
            if result.is_err() || step == 3 {
                break result;
            }
        };
        if let Err(name) = outcome {
            log("WARNING", &format!("IBKR resync failed: {name}"));
            self.lock().rebind();
            return 0;
        }
        let mut inner = self.lock();
        inner.rebind();
        let now = self.now_ms();
        let mut emitted = 0;
        for trade in inner.session.trade_list() {
            let (cid, account, order_id) = {
                let guard = lock(&trade);
                (
                    guard.order.text("orderRef"),
                    guard.order.text("account"),
                    guard.order.int("orderId"),
                )
            };
            let Some(joseph) = inner.route(&cid, &account) else {
                continue;
            };
            let code = inner.order_errors.get(&order_id).map_or(0, |e| e.0);
            let state = inner.state(&trade, now, code);
            if let Some(state) = state
                && inner.events.order(&joseph, state)
            {
                emitted += 1;
            }
        }
        for fill in inner.session.fill_list() {
            let guard = lock(&fill);
            let route = inner.route(&guard.execution.order_ref, &guard.execution.acct_number);
            if let Some(joseph) = route
                && inner.events.fill(&joseph, mapping::venue_fill(&guard))
            {
                emitted += 1;
            }
        }
        emitted
    }

    /// Applies what the session emitted to the adapter (`ib_async` event
    /// handlers), in order.
    fn dispatch(self: &Arc<Self>, inner: &mut Inner, emitted: Vec<Emitted>) {
        for event in emitted {
            match event {
                Emitted::Status(trade) => inner.emit_state(&trade, self.now_ms()),
                Emitted::OpenOrder(trade) => inner.on_open_order(&trade),
                Emitted::Exec(_, fill) => {
                    let exec_id = lock(&fill).execution.exec_id.clone();
                    let deadline = Instant::now() + self.config.commission_wait;
                    inner.pending_fills.insert(exec_id, (fill, deadline));
                }
                Emitted::Commission(_, fill) => {
                    let exec_id = lock(&fill).execution.exec_id.clone();
                    inner
                        .pending_fills
                        .insert(exec_id.clone(), (fill, Instant::now()));
                    inner.flush_fill(&exec_id);
                }
                Emitted::Error {
                    req_id,
                    code,
                    message,
                } => self.on_error(inner, req_id, code, &message),
                Emitted::Disconnected => self.on_disconnected(inner),
            }
        }
    }

    /// Handles `errorEvent` (order errors and connectivity codes); account
    /// numbers are masked before the message is stored or logged.
    fn on_error(self: &Arc<Self>, inner: &mut Inner, req_id: i64, code: i64, message: &str) {
        let message = mapping::mask_accounts(
            message,
            inner
                .accounts
                .values()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        );
        match code {
            // Connectivity between IBKR and the gateway lost.
            1100 => inner.health = HealthState::Unavailable,
            // Connectivity restored (data lost / kept): events may have
            // been missed, so resync.
            1101 | 1102 => {
                inner.health = HealthState::Healthy;
                let weak = Arc::downgrade(self);
                let _ = std::thread::Builder::new()
                    .name("ibkr-resync".to_owned())
                    .spawn(move || {
                        if let Some(shared) = weak.upgrade() {
                            shared.resync_now();
                        }
                    });
            }
            // Message rate exceeded; gateway-server link broken.
            100 | 2110 => inner.health = HealthState::Degraded,
            // Cannot connect, not connected, socket port reset.
            502 | 504 | 1300 => inner.health = HealthState::Unavailable,
            _ if inner.undo_refusal(req_id, code, &message) => {}
            _ if CANCEL_ERRORS.contains(&code) => {
                inner.cancel_errors.insert(req_id, message.clone());
            }
            _ if ORDER_ERRORS.contains(&code) || code == CANCELED_CODE => {
                inner.order_errors.insert(req_id, (code, message.clone()));
                if let Some(trade) = inner.trade_by_order_id(req_id) {
                    inner.emit_state(&trade, self.now_ms());
                }
            }
            _ => {}
        }
        log(
            "INFO",
            &format!("IBKR message {code} (req {req_id}): {message}"),
        );
    }

    /// Marks the adapter down and, unless closed or gated, starts the
    /// reconnect loop.
    fn on_disconnected(self: &Arc<Self>, inner: &mut Inner) {
        inner.health = HealthState::Unavailable;
        if inner.closed || self.gate.is_some() || inner.reconnecting {
            return;
        }
        inner.reconnecting = true;
        let weak = Arc::downgrade(self);
        let _ = std::thread::Builder::new()
            .name("ibkr-reconnect".to_owned())
            .spawn(move || reconnect_loop(&weak));
    }

    /// Builds and qualifies the SMART stock contract of `instrument_id`.
    fn contract(&self, instrument_id: &str) -> PortResult<Contract> {
        if let Some(cached) = self.lock().contracts.get(instrument_id) {
            return Ok(cached.clone());
        }
        let parts = equities::parse_instrument_id(instrument_id);
        if !equities::SECURITY_TYPES.contains(&parts.market_type.as_str()) {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("{instrument_id} is not a stock or ETF"),
            ));
        }
        let meta = self.market.instrument(instrument_id).ok().flatten();
        let primary = mapping::primary_exchange(
            meta.as_ref().and_then(|m| m.listing_exchange.as_deref()),
            &parts.venue,
        )?;
        let request = Contract::stock(&mapping::ib_symbol(&parts.symbol), &primary);
        let contract = self.qualify(&request)?.ok_or_else(|| {
            ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("IBKR could not identify {instrument_id} on {primary}"),
            )
        })?;
        let mut inner = self.lock();
        inner
            .contracts
            .insert(instrument_id.to_owned(), contract.clone());
        inner
            .instruments
            .insert(contract.con_id, instrument_id.to_owned());
        Ok(contract)
    }

    /// Qualifies `request` (paced, bounded by the request timeout): the
    /// qualified contract, `None` when IBKR does not know it or the answer
    /// is ambiguous (`qualifyContractsAsync`).
    fn qualify(&self, request: &Contract) -> PortResult<Option<Contract>> {
        self.pacer.acquire();
        let server_version = self.lock().session.server_version;
        let details = self
            .request_with_id(|id| wire::req_contract_details(server_version, id, request))
            .map_err(|name| {
                base::unavailable_error(format!("IBKR contract lookup failed ({name})"))
            })?;
        Ok(match details.as_slice() {
            [] => None,
            [one] => Some(session::qualified(request, one)),
            _ if request.sec_type.is_empty() => None,
            many => {
                let matching: Vec<&Contract> = many
                    .iter()
                    .filter(|c| c.sec_type == request.sec_type)
                    .collect();
                match matching.as_slice() {
                    [one] => Some(session::qualified(request, one)),
                    _ => None,
                }
            }
        })
    }

    /// Maps the contract of a position, qualifying it by contract id when
    /// it has no primary exchange (TWS position messages carry none);
    /// results are cached. `None` for non-stock contracts, unknown
    /// contract ids and listings outside Nasdaq/NYSE/Cboe BZX.
    fn position_instrument(&self, contract: &Contract) -> PortResult<Option<String>> {
        let con_id = contract.con_id;
        {
            let inner = self.lock();
            if let Some(known) = inner.instruments.get(&con_id) {
                return Ok(Some(known.clone()));
            }
            if contract.sec_type != "STK" || inner.unlisted.contains(&con_id) {
                return Ok(None);
            }
        }
        let mut contract = contract.clone();
        if con_id != 0 && contract.primary_exchange.is_empty() {
            let request = Contract {
                con_id,
                ..Contract::default()
            };
            match self.qualify(&request)? {
                Some(qualified) => contract = qualified,
                None => return Ok(None),
            }
        }
        let mut inner = self.lock();
        let found = inner.instrument_for(&contract);
        if con_id != 0 {
            match &found {
                Some(id) => {
                    inner.instruments.insert(con_id, id.clone());
                }
                None => {
                    inner.unlisted.insert(con_id);
                }
            }
        }
        Ok(found)
    }

    /// Waits until `done` holds for `trade` (true) or the acknowledgement
    /// timeout passes (false); `failed` returning a problem stops the wait
    /// with `CONFLICT`.
    fn await_trade(
        &self,
        trade: &TradeRef,
        done: impl Fn(&Inner, &Trade) -> bool,
        failed: impl Fn(&Inner) -> Option<String>,
    ) -> PortResult<bool> {
        let deadline = Instant::now() + self.config.ack_timeout;
        let mut inner = self.lock();
        loop {
            if done(&inner, &lock(trade)) {
                return Ok(true);
            }
            if let Some(problem) = failed(&inner) {
                return Err(ExecutionError::new(ErrorCode::Conflict, problem));
            }
            let now = Instant::now();
            if now >= deadline {
                return Ok(false);
            }
            let wait = (deadline - now).min(Duration::from_millis(20));
            inner = self
                .changed
                .wait_timeout(inner, wait)
                .map_or_else(|e| e.into_inner().0, |(guard, _)| guard);
        }
    }

    /// Returns the account summary rows of IBKR `number`, requesting the
    /// summary once (it stays subscribed, as in `accountSummaryAsync`).
    fn summary(&self, number: &str) -> PortResult<Vec<session::AccountValue>> {
        let empty = self.lock().session.summary.values().next().is_none();
        if empty {
            self.request_with_id(wire::req_account_summary)
                .map_err(|name| {
                    base::unavailable_error(format!("IBKR account summary failed ({name})"))
                })?;
        }
        Ok(self
            .lock()
            .session
            .summary
            .values()
            .filter(|v| v.account == number)
            .cloned()
            .collect())
    }
}

/// How a request wait ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Outcome {
    /// The answer is complete.
    Done,
    /// The deadline passed.
    Timeout,
    /// The connection dropped.
    Disconnected,
}

/// Returns `ib_async`'s name of startup request `key`.
fn key_name(key: ReqKey) -> &'static str {
    match key {
        ReqKey::Positions => "positions",
        ReqKey::OpenOrders => "open orders",
        ReqKey::CompletedOrders => "completed orders",
        ReqKey::Id(_) => "executions",
    }
}

impl Inner {
    /// Finds the Joseph account of an IBKR order: the tracked order's
    /// account, else the first bound account with `ib_account`; `None` for
    /// foreign (non-Joseph) or unbound orders.
    fn route(&self, client_order_id: &str, ib_account: &str) -> Option<String> {
        if !base::is_joseph_client_id(client_order_id) {
            return None;
        }
        if let Some(tracked) = self.tracked.get(client_order_id) {
            return Some(tracked.account_id.clone());
        }
        self.accounts
            .iter()
            .find(|(_, number)| *number == ib_account)
            .map(|(joseph, _)| joseph.clone())
    }

    /// Builds the venue state of `trade`, masking the bound account
    /// numbers.
    fn state(&self, trade: &TradeRef, now_ms: i64, error_code: i64) -> Option<VenueOrderState> {
        let guard = lock(trade);
        mapping::venue_state(
            &guard,
            now_ms,
            error_code,
            self.accounts
                .values()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        )
    }

    /// Buffers the state of `trade` for its Joseph account.
    fn emit_state(&mut self, trade: &TradeRef, now_ms: i64) {
        let (cid, account, order_id) = {
            let guard = lock(trade);
            (
                guard.order.text("orderRef"),
                guard.order.text("account"),
                guard.order.int("orderId"),
            )
        };
        let Some(joseph) = self.route(&cid, &account) else {
            return;
        };
        let code = self.order_errors.get(&order_id).map_or(0, |e| e.0);
        if let Some(state) = self.state(trade, now_ms, code) {
            self.events.order(&joseph, state);
        }
    }

    /// Emits the pending fill `exec_id` with whatever commission is known.
    fn flush_fill(&mut self, exec_id: &str) {
        let Some((fill, _)) = self.pending_fills.get(&exec_id.to_owned()).cloned() else {
            return;
        };
        self.pending_fills.remove(&exec_id.to_owned());
        let guard = lock(&fill);
        let route = self.route(&guard.execution.order_ref, &guard.execution.acct_number);
        if let Some(joseph) = route {
            let mapped = mapping::venue_fill(&guard);
            drop(guard);
            self.events.fill(&joseph, mapped);
        }
    }

    /// Emits every pending fill whose commission wait has passed.
    fn flush_expired(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .pending_fills
            .iter()
            .filter(|(_, (_, deadline))| *deadline <= now)
            .map(|(exec_id, _)| exec_id.clone())
            .collect();
        for exec_id in expired {
            self.flush_fill(&exec_id);
        }
    }

    /// Handles `openOrderEvent`: IBKR's echo of a modified order answers
    /// the modification when it carries the requested values (the session
    /// copied them into the trade's order). For an order whose status the
    /// modification leaves unchanged, such as a `PreSubmitted` stop, the
    /// echo is the only answer.
    fn on_open_order(&mut self, trade: &TradeRef) {
        let guard = lock(trade);
        let order_id = guard.order.int("orderId");
        let Some(wanted) = self.amending.get(&order_id) else {
            return;
        };
        let echoed = wanted
            .iter()
            .all(|(name, value)| guard.order.get(name).as_float() == *value);
        drop(guard);
        if echoed {
            self.amend_echoes.insert(order_id);
        }
    }

    /// Puts back the status of tracked order `order_id` when error `code`
    /// refused a cancel or a modification ([`mapping::refused`]: the
    /// session has just marked it `Cancelled`, but IBKR left the order as
    /// it was) and records the refusal for the waiting call; false for
    /// any other error.
    fn undo_refusal(&mut self, order_id: i64, code: i64, message: &str) -> bool {
        let Some(trade) = self.trade_by_order_id(order_id) else {
            return false;
        };
        {
            let mut guard = lock(&trade);
            let latest = guard.log.last().map_or(0, |entry| entry.error_code);
            if !mapping::refused(&guard) || latest != code {
                return false;
            }
            guard.status.status = mapping::status_before_refusal(&guard);
        }
        if CANCEL_ERRORS.contains(&code) {
            self.cancel_errors.insert(order_id, message.to_owned());
        } else {
            self.amend_errors.insert(order_id, message.to_owned());
        }
        true
    }

    /// Points tracked orders at the session's trade objects: the session
    /// clears its trades on a disconnect and builds new ones from the open
    /// and completed orders after the reconnect, and the old ones never
    /// change again. An order the session does not know keeps its old
    /// trade.
    fn rebind(&mut self) {
        let mut current: HashMap<String, TradeRef> = HashMap::new();
        for trade in self.session.trade_list() {
            let order_ref = lock(&trade).order.text("orderRef");
            current.entry(order_ref).or_insert(trade);
        }
        for (cid, tracked) in &mut self.tracked {
            if let Some(fresh) = current.get(cid)
                && !Arc::ptr_eq(fresh, &tracked.trade)
            {
                tracked.trade = Arc::clone(fresh);
            }
        }
    }

    /// Finds a tracked trade by IBKR `order_id`.
    fn trade_by_order_id(&self, order_id: i64) -> Option<TradeRef> {
        self.tracked
            .values()
            .find(|t| lock(&t.trade).order.int("orderId") == order_id)
            .map(|t| Arc::clone(&t.trade))
    }

    /// Finds a trade by `orderRef`, tracked trades first.
    fn find(&self, client_order_id: &str) -> Option<TradeRef> {
        if let Some(tracked) = self.tracked.get(client_order_id) {
            return Some(Arc::clone(&tracked.trade));
        }
        self.session
            .trade_list()
            .into_iter()
            .find(|t| lock(t).order.text("orderRef") == client_order_id)
    }

    /// Maps an IBKR contract to a Joseph instrument id: a qualified
    /// contract keeps its id; `None` for non-stock contracts and listings
    /// outside Nasdaq/NYSE/Cboe BZX.
    fn instrument_for(&self, contract: &Contract) -> Option<String> {
        if let Some(known) = self.instruments.get(&contract.con_id) {
            return Some(known.clone());
        }
        let venue = mapping::venue_by_primary(&contract.primary_exchange)?;
        if contract.sec_type != "STK" {
            return None;
        }
        Some(format!(
            "{venue}:stock:{}",
            mapping::joseph_symbol(&contract.symbol)
        ))
    }
}

/// Reads the socket of connection `generation`, applying every message to
/// the session and the adapter; ends when the socket closes (reporting the
/// disconnect) or the adapter is gone.
fn read_loop(shared: &Weak<Shared>, generation: u64, mut stream: TcpStream) {
    let mut frames = wire::FrameReader::default();
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let closed = match stream.read(&mut buffer) {
            Ok(0) => true,
            Ok(n) => {
                frames.extend(&buffer[..n]);
                false
            }
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => false,
            Err(e) if e.kind() == ErrorKind::Interrupted => false,
            Err(_) => true,
        };
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let mut inner = shared.lock();
        if inner.session.generation != generation {
            // A newer connection replaced this one.
            return;
        }
        if inner.session.state != ConnState::Disconnected {
            while let Some(fields) = frames.next_message() {
                let emitted = inner.session.handle(&fields);
                shared.dispatch(&mut inner, emitted);
            }
            inner.session.flush();
        }
        inner.flush_expired();
        if closed {
            if inner.session.state != ConnState::Disconnected {
                let emitted = inner.session.on_socket_closed();
                shared.dispatch(&mut inner, emitted);
            }
            shared.changed.notify_all();
            return;
        }
        shared.changed.notify_all();
    }
}

/// Reconnects with jittered exponential backoff until connected or closed.
fn reconnect_loop(shared: &Weak<Shared>) {
    let Some(first) = shared.upgrade() else {
        return;
    };
    let mut delay = first.config.reconnect_base;
    let max = first.config.reconnect_max;
    drop(first);
    loop {
        let jitter = 0.5 + jitter_fraction() / 2.0;
        std::thread::sleep(delay.mul_f64(jitter));
        let Some(shared) = shared.upgrade() else {
            return;
        };
        if shared.lock().closed {
            shared.lock().reconnecting = false;
            return;
        }
        match shared.connected() {
            Ok(()) => {
                log("INFO", "IBKR reconnected");
                shared.lock().reconnecting = false;
                return;
            }
            Err(error) => {
                log(
                    "WARNING",
                    &format!("IBKR reconnect failed: {}", error.message),
                );
                delay = (delay * 2).min(max);
            }
        }
    }
}

impl TradingAdapter for IbkrAdapter {
    /// Returns `ibkr`.
    fn name(&self) -> String {
        BROKER.to_owned()
    }

    /// Negotiates capabilities (connects when allowed). Fails closed:
    /// `TRADING_UNAVAILABLE` while gated, when no IBKR account is bound or
    /// the gateway is unreachable, when the login does not manage the
    /// bound account, and when the API is connected read-only.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        let shared = &self.shared;
        if let Some(reason) = &shared.gate {
            return Ok(base::unavailable(&shared.documented, reason));
        }
        let number = match shared.session("capabilities", account_id) {
            Ok(number) => number,
            Err(error) => return Ok(base::unavailable(&shared.documented, &error.message)),
        };
        if !shared.lock().session.accounts.contains(&number) {
            return Ok(base::unavailable(
                &shared.documented,
                &format!(
                    "IB Gateway does not manage account {}.",
                    base::mask(&number)
                ),
            ));
        }
        if shared.config.readonly {
            return Ok(base::unavailable(
                &shared.documented,
                "IB Gateway API is connected read-only.",
            ));
        }
        Ok(shared.documented.clone())
    }

    /// Returns connection health (`UNAVAILABLE` while gated).
    fn health(&self) -> PortResult<HealthState> {
        if self.shared.gate.is_some() {
            return Ok(HealthState::Unavailable);
        }
        Ok(self.shared.lock().health)
    }

    /// Reads NetLiquidation (equity), AvailableFunds (available margin),
    /// SettledCash and TotalCashValue minus SettledCash (unsettled), in the
    /// currency of NetLiquidation (USD when blank).
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        let shared = &self.shared;
        let number = shared.session("account_snapshot", account_id)?;
        let mut rows: BTreeMap<String, (String, String)> = BTreeMap::new();
        for value in shared.summary(&number)? {
            rows.insert(value.tag, (value.value, value.currency));
        }
        let (Some(equity_row), Some(_)) = (rows.get("NetLiquidation"), rows.get("AvailableFunds"))
        else {
            return Err(base::unavailable_error(
                "IBKR account summary is incomplete",
            ));
        };
        let currency = if equity_row.1.is_empty() {
            "USD".to_owned()
        } else {
            equity_row.1.clone()
        };
        let amount = |tag: &str| -> PortResult<Option<Decimal>> {
            match rows.get(tag) {
                None => Ok(None),
                Some((value, _)) => decimals::parse_optional(Some(value)),
            }
        };
        let (Some(equity), Some(available)) =
            (amount("NetLiquidation")?, amount("AvailableFunds")?)
        else {
            return Err(base::unavailable_error(
                "IBKR account summary has a blank NetLiquidation or AvailableFunds",
            ));
        };
        let settled = amount("SettledCash")?;
        let total = amount("TotalCashValue")?;
        let unsettled = match (settled, total) {
            (Some(settled), Some(total)) => Some(total - settled),
            _ => None,
        };
        Ok(VenueAccountSnapshot {
            equity,
            available_margin: available,
            currency,
            ts_ms: shared.now_ms(),
            settled_cash: settled,
            unsettled_cash: unsettled,
        })
    }

    /// Lists the working Joseph orders of the account; orders Joseph did
    /// not place are skipped.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        let shared = &self.shared;
        let number = shared.session("list_open_orders", account_id)?;
        let inner = shared.lock();
        let now = shared.now_ms();
        let mut result = Vec::new();
        for trade in inner.session.trade_list() {
            let (account, cid, status) = {
                let guard = lock(&trade);
                (
                    guard.order.text("account"),
                    guard.order.text("orderRef"),
                    guard.status.status.clone(),
                )
            };
            if account != number || !base::is_joseph_client_id(&cid) {
                continue;
            }
            if DONE.contains(&status.as_str()) {
                continue;
            }
            if let Some(state) = inner.state(&trade, now, 0) {
                result.push(state);
            }
        }
        Ok(result)
    }

    /// Lists the account's stock positions in shares on Nasdaq/NYSE/Cboe
    /// BZX (ETFs traded through Joseph keep their `etf` id; others default
    /// to `stock`); holdings this process never qualified are looked up by
    /// contract id, and a failed lookup fails the call.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        let shared = &self.shared;
        let number = shared.session("list_positions", account_id)?;
        let positions = shared.lock().session.positions_of(&number);
        let decimal = |v: f64| pyfloat::to_decimal(v).unwrap_or(Decimal::ZERO);
        let mut result = Vec::new();
        for pos in positions {
            let Some(instrument_id) = shared.position_instrument(&pos.contract)? else {
                continue;
            };
            result.push(VenuePosition {
                instrument_id,
                signed_qty: decimal(pos.position),
                entry_price: Some(decimal(pos.avg_cost)),
                unmanaged_note: None,
            });
        }
        Ok(result)
    }

    /// Lists the fills of the account's Joseph orders at or after
    /// `since_ms`, from the session's fill list.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        let shared = &self.shared;
        let number = shared.session("list_recent_fills", account_id)?;
        let inner = shared.lock();
        Ok(inner
            .session
            .fill_list()
            .into_iter()
            .filter_map(|fill| {
                let guard = lock(&fill);
                let execution = &guard.execution;
                if execution.acct_number != number
                    || !base::is_joseph_client_id(&execution.order_ref)
                {
                    return None;
                }
                let mapped = mapping::venue_fill(&guard);
                (mapped.ts_ms >= since_ms).then_some(mapped)
            })
            .collect())
    }

    /// Places an order (idempotent by `orderRef`) and waits for IBKR's
    /// acknowledgement or rejection.
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        let shared = &self.shared;
        let number = shared.session("submit_order", &request.account_id)?;
        let cid = request.client_order_id.as_str();
        {
            let inner = shared.lock();
            if let Some(existing) = inner.find(cid) {
                let state = inner
                    .state(&existing, shared.now_ms(), 0)
                    .ok_or_else(|| ExecutionError::adapter_timeout("IBKR order is transitional"))?;
                return Ok(VenueSubmitResult {
                    accepted: state.status != OrderState::Rejected,
                    state,
                    fills: Vec::new(),
                });
            }
        }
        let fields = mapping::order_fields(request, &number)?;
        let contract = shared.contract(&request.instrument_id)?;
        let order = Order::from_fields(&fields);
        shared.pacer.acquire();
        let trade = {
            let mut inner = shared.lock();
            let trade = inner
                .session
                .place_order(&contract, order)
                .map_err(|name| {
                    ExecutionError::adapter_timeout(format!("IBKR placeOrder raised {name}"))
                })?;
            inner.tracked.insert(
                cid.to_owned(),
                Tracked {
                    account_id: request.account_id.clone(),
                    trade: Arc::clone(&trade),
                    _instrument_id: request.instrument_id.clone(),
                },
            );
            trade
        };
        let acknowledged =
            shared.await_trade(&trade, |_, t| t.status.status != "PendingSubmit", |_| None)?;
        let mut inner = shared.lock();
        let state = inner.state(&trade, shared.now_ms(), 0);
        let Some(state) = state.filter(|_| acknowledged) else {
            return Err(ExecutionError::adapter_timeout(
                "IBKR did not acknowledge the order in time",
            ));
        };
        inner.events.order(&request.account_id, state.clone());
        Ok(VenueSubmitResult {
            accepted: state.status != OrderState::Rejected,
            state,
            fills: Vec::new(),
        })
    }

    /// Cancels an order and waits for IBKR's answer: the state after the
    /// cancel (FILLED on a race), or the current state of a finished order.
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        let shared = &self.shared;
        shared.session("cancel_order", account_id)?;
        let trade = shared
            .lock()
            .find(client_order_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "unknown IBKR order"))?;
        let (order_id, status) = {
            let guard = lock(&trade);
            (guard.order.int("orderId"), guard.status.status.clone())
        };
        if !DONE.contains(&status.as_str()) {
            {
                let mut inner = shared.lock();
                let now = shared.now_ms();
                inner
                    .cancel_requested
                    .insert(client_order_id.to_owned(), now);
                inner.cancel_errors.remove(&order_id);
            }
            shared.pacer.acquire();
            {
                let mut inner = shared.lock();
                let emitted = inner.session.cancel_order(&trade).map_err(|name| {
                    base::unavailable_error(format!("IBKR cancelOrder raised {name}"))
                })?;
                shared.dispatch(&mut inner, emitted);
            }
            let settled = shared.await_trade(
                &trade,
                |_, t| DONE.contains(&t.status.status.as_str()),
                |inner| inner.cancel_errors.get(&order_id).cloned(),
            )?;
            if !settled {
                return Err(ExecutionError::adapter_timeout(
                    "IBKR cancel outcome unknown",
                ));
            }
        }
        shared
            .lock()
            .state(&trade, shared.now_ms(), 0)
            .ok_or_else(|| {
                ExecutionError::new(
                    ErrorCode::Internal,
                    "a done IBKR order has a reportable state",
                )
            })
    }

    /// Modifies a working order (re-placed with the same order id after
    /// changing the tracked order in place); returns the state once IBKR
    /// has answered: a status change or `Modified` entry in the trade log,
    /// or an `openOrder` echo with the requested values. A refusal is a
    /// `CONFLICT`; no answer in time is an unknown outcome.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let shared = &self.shared;
        shared.session("amend_order", account_id)?;
        let trade = shared
            .lock()
            .find(client_order_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "unknown IBKR order"))?;
        let (contract, order, marker, wanted) = {
            let _inner = shared.lock();
            let mut guard = lock(&trade);
            if !WORKING.contains(&guard.status.status.as_str()) {
                return Err(ExecutionError::new(
                    ErrorCode::Conflict,
                    "IBKR order is not working",
                ));
            }
            let mut wanted: Vec<(&'static str, f64)> = Vec::new();
            if let Some(price) = limit_price {
                guard.order.set("lmtPrice", mapping::plain(price));
                wanted.push(("lmtPrice", pyfloat::from_decimal(price)));
            }
            if let Some(price) = trigger_price {
                guard.order.set("auxPrice", mapping::plain(price));
                wanted.push(("auxPrice", pyfloat::from_decimal(price)));
            }
            if let Some(quantity) = quantity_base {
                let shares: i64 = quantity.trunc().to_string().parse().unwrap_or(0);
                guard.order.set("totalQuantity", Py::Int(shares));
                wanted.push(("totalQuantity", shares as f64));
            }
            (
                guard.contract.clone(),
                guard.order.clone(),
                guard.log.len(),
                wanted,
            )
        };
        let order_id = order.int("orderId");
        {
            let mut inner = shared.lock();
            inner.amend_errors.remove(&order_id);
            inner.amend_echoes.remove(&order_id);
        }
        shared.pacer.acquire();
        {
            // The session logs "Modify" synchronously; IBKR's answer is
            // whatever follows it.
            let mut inner = shared.lock();
            inner.amending.insert(order_id, wanted);
            if let Err(name) = inner.session.place_order(&contract, order) {
                inner.amending.remove(&order_id);
                return Err(base::unavailable_error(format!(
                    "IBKR placeOrder raised {name}"
                )));
            }
        }
        let answered = shared.await_trade(
            &trade,
            |inner, t| {
                !inner.amend_errors.contains_key(&order_id)
                    && (inner.amend_echoes.contains(&order_id) || mapping::answered(t, marker))
            },
            |inner| inner.amend_errors.get(&order_id).cloned(),
        );
        {
            let mut inner = shared.lock();
            inner.amending.remove(&order_id);
            inner.amend_echoes.remove(&order_id);
        }
        if !answered? {
            return Err(ExecutionError::adapter_timeout(
                "IBKR did not answer the modification in time",
            ));
        }
        shared
            .lock()
            .state(&trade, shared.now_ms(), 0)
            .ok_or_else(|| ExecutionError::new(ErrorCode::Conflict, "IBKR order is transitional"))
    }

    /// Finds an order by `orderRef` after refreshing from IBKR; `None` only
    /// for orders young enough to be covered by IBKR's open and
    /// completed-order lists.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let shared = &self.shared;
        shared.session("get_order_by_client_id", account_id)?;
        shared.resync_now();
        let mut inner = shared.lock();
        let now = shared.now_ms();
        let Some(trade) = inner.find(client_order_id) else {
            let created = base::client_order_ms(client_order_id);
            if created.is_none_or(|c| now - c > mapping::COMPLETED_WINDOW_MS) {
                return Err(ExecutionError::adapter_timeout(
                    "IBKR cannot confirm the absence of an older order",
                ));
            }
            return Ok(None);
        };
        if !inner.tracked.contains_key(client_order_id) {
            let contract = lock(&trade).contract.clone();
            let instrument_id = inner.instrument_for(&contract).unwrap_or_default();
            inner.tracked.insert(
                client_order_id.to_owned(),
                Tracked {
                    account_id: account_id.to_owned(),
                    trade: Arc::clone(&trade),
                    _instrument_id: instrument_id,
                },
            );
        }
        let requested = inner.cancel_requested.get(client_order_id).copied();
        let status = lock(&trade).status.status.clone();
        let pending_cancel = requested.is_some_and(|r| {
            WORKING.contains(&status.as_str()) && now - r < mapping::CANCEL_GRACE_MS
        });
        if TRANSITIONAL.contains(&status.as_str()) || pending_cancel {
            return Err(ExecutionError::adapter_timeout("IBKR cancel still pending"));
        }
        inner
            .state(&trade, now, 0)
            .map(Some)
            .ok_or_else(|| ExecutionError::adapter_timeout("IBKR order is transitional"))
    }
}

impl BrokerAdapter for IbkrAdapter {
    /// Binds `account_id` (false while gated or without an IBKR account
    /// number).
    fn bind(&self, account_id: &str) -> bool {
        self.shared.gate.is_none() && self.shared.broker_account(account_id).is_ok()
    }

    /// Lists the Joseph accounts with buffered events.
    fn event_accounts(&self) -> Vec<String> {
        let mut inner = self.shared.lock();
        inner.flush_expired();
        inner.events.account_ids()
    }

    /// Returns and clears the buffered events of `account_id`.
    fn drain_events(&self, account_id: &str) -> Vec<VenueEvent> {
        let mut inner = self.shared.lock();
        inner.flush_expired();
        inner.events.drain(account_id)
    }

    /// Resynchronizes when connected (periodic safety net); 0 while gated
    /// or disconnected.
    fn resync(&self) -> usize {
        let shared = &self.shared;
        if shared.gate.is_some() {
            return 0;
        }
        {
            let inner = shared.lock();
            if !inner.started || !inner.session.is_ready() {
                return 0;
            }
        }
        shared.resync_now()
    }

    /// Disconnects and stops reconnecting.
    fn close(&self) {
        let shared = &self.shared;
        let mut inner = shared.lock();
        inner.closed = true;
        if inner.session.state == ConnState::Connected {
            inner.session.disconnect();
            shared.dispatch(&mut inner, vec![Emitted::Disconnected]);
        }
        shared.changed.notify_all();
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
                let mut inner = shared.lock();
                inner.flush_expired();
                inner.events.drain(&account)
            }),
            Duration::from_millis(100),
        ))
    }
}
