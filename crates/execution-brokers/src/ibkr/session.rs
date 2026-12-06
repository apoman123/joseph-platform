// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The `ib_async` client state the adapter relies on: connection and
//! handshake (`Client`), the order, fill, position and account-summary
//! bookkeeping of `Wrapper`, and the request futures of `IB`.
//!
//! [`Session`] is driven by the adapter under one lock: the socket reader
//! feeds it decoded messages ([`Session::handle`]) and it returns the
//! events `ib_async` would emit ([`Emitted`]) for the adapter's handlers,
//! in the order `ib_async` emits them. Request methods only encode and
//! queue messages; waiting for answers is the adapter's job.

use std::collections::{HashMap, VecDeque};
use std::io::Write;
use std::net::{Shutdown, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::model::{Fill, FillRef, LogEntry, OrderStatus, Position, Trade, TradeRef};
use super::wire::{self, CommissionReport, Contract, Incoming, Order, UNSET_INTEGER};
use crate::base::{Ordered, lock};
use crate::pyfloat::{self, UNSET_DOUBLE};

/// `ib_async`'s own request throttle: messages per second.
const MAX_REQUESTS: usize = 45;
/// Window of the request throttle.
const REQUESTS_INTERVAL: Duration = Duration::from_secs(1);
/// Error codes `ib_async` treats as warnings (the order stays live).
const WARNING_CODES: &[i64] = &[105, 110, 165, 321, 329, 399, 404, 434, 492, 10_167];

/// Key of a trade in `Wrapper.trades` (`Wrapper.orderKey`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrderKey {
    /// Orders placed manually in TWS, keyed by permanent id.
    Perm(i64),
    /// API orders, keyed by client id and order id.
    Client(i64, i64),
}

/// Returns the key of an order of `client_id`, `order_id` and `perm_id`.
pub fn order_key(client_id: i64, order_id: i64, perm_id: i64) -> OrderKey {
    if order_id <= 0 {
        OrderKey::Perm(perm_id)
    } else {
        OrderKey::Client(client_id, order_id)
    }
}

/// Key of a pending request (`Wrapper._futures`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReqKey {
    /// `reqOpenOrders` / `reqAllOpenOrders`.
    OpenOrders,
    /// `reqCompletedOrders`.
    CompletedOrders,
    /// `reqPositions`.
    Positions,
    /// A request with a numeric id (executions, contract details, account
    /// summary).
    Id(i64),
}

/// The state of a request future.
#[derive(Debug, Default)]
pub struct Pending {
    /// The answer is complete.
    pub done: bool,
    /// Contracts of `contractData` answers.
    pub contracts: Vec<Contract>,
}

/// Connection state (`Client.connState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnState {
    /// No connection.
    Disconnected,
    /// Socket open, handshake running.
    Connecting,
    /// Handshake done.
    Connected,
}

/// What `ib_async` emits while handling a message.
#[derive(Debug, Clone)]
pub enum Emitted {
    /// `orderStatusEvent(trade)`.
    Status(TradeRef),
    /// `openOrderEvent(trade)`: an `openOrder` outside an open-orders
    /// request, such as IBKR's echo of a modification.
    OpenOrder(TradeRef),
    /// `execDetailsEvent(trade, fill)`.
    Exec(TradeRef, FillRef),
    /// `commissionReportEvent(trade, fill, report)`.
    Commission(TradeRef, FillRef),
    /// `errorEvent(reqId, errorCode, errorString, contract)`.
    Error {
        /// Request or order id.
        req_id: i64,
        /// TWS error code.
        code: i64,
        /// Error text.
        message: String,
    },
    /// `disconnectedEvent()`.
    Disconnected,
}

/// An `AccountValue` of the account summary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountValue {
    /// Account number.
    pub account: String,
    /// Tag.
    pub tag: String,
    /// Value text.
    pub value: String,
    /// Currency.
    pub currency: String,
}

/// The write half of the socket with `ib_async`'s throttle.
struct Link {
    /// Where messages are written (the socket; a recorder in tests).
    writer: Box<dyn Write + Send>,
    /// The socket, shut down on disconnect (none in tests).
    socket: Option<TcpStream>,
    /// Send times inside the throttle window.
    sent: VecDeque<Instant>,
    /// Messages waiting for the throttle.
    queue: VecDeque<Vec<u8>>,
}

impl std::fmt::Debug for Link {
    /// Writes the queue length.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("queued", &self.queue.len())
            .finish_non_exhaustive()
    }
}

impl Link {
    /// Shuts the socket down (the reader then sees the end).
    fn close(&self) {
        if let Some(socket) = &self.socket {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }

    /// Writes queued messages while the throttle allows.
    fn flush(&mut self) {
        let now = Instant::now();
        while self
            .sent
            .front()
            .is_some_and(|t| now.duration_since(*t) > REQUESTS_INTERVAL)
        {
            self.sent.pop_front();
        }
        while self.sent.len() < MAX_REQUESTS {
            let Some(bytes) = self.queue.pop_front() else {
                break;
            };
            if self.writer.write_all(&bytes).is_err() {
                // The reader sees the broken socket and reports the
                // disconnect.
                self.close();
                self.queue.clear();
                return;
            }
            self.sent.push_back(now);
        }
    }
}

/// `ib_async`'s `Client` + `Wrapper` + `IB` state for one adapter.
#[derive(Debug)]
pub struct Session {
    /// Increases with every connection attempt; readers of older
    /// connections stop touching the session.
    pub generation: u64,
    /// API client id (`Wrapper.clientId`).
    pub client_id: i64,
    /// Connection state.
    pub state: ConnState,
    /// Negotiated server version (0 before the handshake).
    pub server_version: i64,
    /// `nextValidId` and `managedAccounts` arrived (`Client.isReady`).
    pub api_ready: bool,
    /// `nextValidId` arrived.
    has_req_id: bool,
    /// Accounts of the login (`managedAccounts`).
    pub accounts: Vec<String>,
    /// Next request/order id.
    req_id_seq: i64,
    /// Socket write half.
    link: Option<Link>,
    /// Trades by order key (`Wrapper.trades`).
    pub trades: Ordered<OrderKey, TradeRef>,
    /// Trades by permanent id (`Wrapper.permId2Trade`).
    pub perm_to_trade: HashMap<i64, TradeRef>,
    /// Fills by execution id (`Wrapper.fills`).
    pub fills: Ordered<String, FillRef>,
    /// Positions by account and contract id (`Wrapper.positions`).
    pub positions: Ordered<String, Ordered<i64, Position>>,
    /// Account summary values by (account, tag, currency).
    pub summary: Ordered<(String, String, String), AccountValue>,
    /// Pending requests (`Wrapper._futures`).
    pub pending: HashMap<ReqKey, Pending>,
}

impl Session {
    /// Returns a disconnected session for API client `client_id`.
    pub fn new(client_id: i64) -> Self {
        Self {
            generation: 0,
            client_id,
            state: ConnState::Disconnected,
            server_version: 0,
            api_ready: false,
            has_req_id: false,
            accounts: Vec::new(),
            req_id_seq: 0,
            link: None,
            trades: Ordered::default(),
            perm_to_trade: HashMap::new(),
            fills: Ordered::default(),
            positions: Ordered::default(),
            summary: Ordered::default(),
            pending: HashMap::new(),
        }
    }

    /// Starts connection `generation` over `stream` (handshake sent by the
    /// caller).
    pub fn begin(&mut self, generation: u64, stream: TcpStream) {
        let writer: Box<dyn Write + Send> = match stream.try_clone() {
            Ok(clone) => Box::new(clone),
            Err(_) => Box::new(std::io::sink()),
        };
        self.attach(generation, writer, Some(stream));
    }

    /// Starts connection `generation` writing to `writer`, shutting
    /// `socket` down on disconnect (tests attach a recorder and no socket).
    pub fn attach(
        &mut self,
        generation: u64,
        writer: Box<dyn Write + Send>,
        socket: Option<TcpStream>,
    ) {
        self.generation = generation;
        self.state = ConnState::Connecting;
        self.server_version = 0;
        self.api_ready = false;
        self.has_req_id = false;
        self.req_id_seq = 0;
        self.link = Some(Link {
            writer,
            socket,
            sent: VecDeque::new(),
            queue: VecDeque::new(),
        });
    }

    /// Returns whether the API is ready (`IB.isConnected`).
    pub fn is_ready(&self) -> bool {
        self.api_ready
    }

    /// Returns a new request id (`Client.getReqId`).
    ///
    /// # Errors
    ///
    /// `ConnectionError` text when the API is not ready.
    pub fn next_req_id(&mut self) -> Result<i64, &'static str> {
        if !self.api_ready {
            return Err("ConnectionError");
        }
        let id = self.req_id_seq;
        self.req_id_seq += 1;
        Ok(id)
    }

    /// Raises the next request id to at least `min_id`.
    fn update_req_id(&mut self, min_id: i64) {
        self.req_id_seq = self.req_id_seq.max(min_id);
    }

    /// Sends framed `bytes` (`Client.send`).
    ///
    /// # Errors
    ///
    /// `ConnectionError` text when not connected.
    pub fn send(&mut self, bytes: Vec<u8>) -> Result<(), &'static str> {
        if self.state != ConnState::Connected {
            return Err("ConnectionError");
        }
        let link = self.link.as_mut().ok_or("ConnectionError")?;
        link.queue.push_back(bytes);
        link.flush();
        Ok(())
    }

    /// Writes messages the throttle held back.
    pub fn flush(&mut self) {
        if let Some(link) = self.link.as_mut() {
            link.flush();
        }
    }

    /// Starts tracking request `key`.
    pub fn start_request(&mut self, key: ReqKey) {
        self.pending.insert(key, Pending::default());
    }

    /// Returns whether request `key` is still waiting for its answer.
    pub fn is_request(&self, key: ReqKey) -> bool {
        self.pending.get(&key).is_some_and(|p| !p.done)
    }

    /// Marks request `key` complete.
    fn end_request(&mut self, key: ReqKey) {
        if let Some(pending) = self.pending.get_mut(&key) {
            pending.done = true;
        }
    }

    /// Closes the socket (`Client.disconnect`) and clears the session
    /// (`IB.disconnect` resets the wrapper).
    pub fn disconnect(&mut self) {
        if let Some(link) = self.link.take() {
            link.close();
        }
        self.reset();
    }

    /// Clears the connection and every piece of session state
    /// (`Client.reset` and `Wrapper.reset`).
    fn reset(&mut self) {
        self.state = ConnState::Disconnected;
        self.server_version = 0;
        self.api_ready = false;
        self.has_req_id = false;
        self.req_id_seq = 0;
        self.accounts.clear();
        self.trades = Ordered::default();
        self.perm_to_trade.clear();
        self.fills = Ordered::default();
        self.positions = Ordered::default();
        self.summary = Ordered::default();
        self.pending.clear();
    }

    /// Handles the end of the socket (`Client._onSocketDisconnected`):
    /// pending requests fail, the session state is cleared and, when the
    /// API was ready, `disconnectedEvent` fires.
    pub fn on_socket_closed(&mut self) -> Vec<Emitted> {
        let was_ready = self.api_ready;
        if let Some(link) = self.link.take() {
            link.close();
        }
        self.reset();
        if was_ready {
            vec![Emitted::Disconnected]
        } else {
            Vec::new()
        }
    }

    /// Handles one incoming message `fields` and returns what `ib_async`
    /// emits for it; malformed messages are dropped (`ib_async` logs them).
    pub fn handle(&mut self, fields: &[String]) -> Vec<Emitted> {
        if self.server_version == 0 && fields.len() == 2 {
            return self.on_handshake(&fields[0]);
        }
        if !self.api_ready {
            self.snoop(fields);
        }
        match wire::decode(fields, self.server_version) {
            Ok(message) => self.dispatch(message),
            Err(_) => Vec::new(),
        }
    }

    /// Completes the handshake with the server's `version`.
    fn on_handshake(&mut self, version: &str) -> Vec<Emitted> {
        let version: i64 = version.trim().parse().unwrap_or(0);
        if version < wire::MIN_CLIENT_VERSION {
            // "TWS/gateway version must be >= 972": the connection ends.
            return self.on_socket_closed();
        }
        self.server_version = version;
        self.state = ConnState::Connected;
        let _ = self.send(wire::start_api(self.client_id));
        Vec::new()
    }

    /// Watches for `nextValidId` and `managedAccounts` until the API is
    /// ready.
    fn snoop(&mut self, fields: &[String]) {
        match (fields.first().map(String::as_str), fields.len()) {
            (Some("9"), 3) => {
                if let Ok(id) = fields[2].trim().parse() {
                    self.update_req_id(id);
                    self.has_req_id = true;
                }
            }
            (Some("15"), 3) => {
                self.accounts = fields[2]
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            _ => {}
        }
        if self.has_req_id && !self.accounts.is_empty() {
            self.api_ready = true;
        }
    }

    /// Applies one decoded message (the `Wrapper` handlers).
    fn dispatch(&mut self, message: Incoming) -> Vec<Emitted> {
        let mut out = Vec::new();
        match message {
            Incoming::ManagedAccounts(list) => {
                self.accounts = list
                    .split(',')
                    .filter(|a| !a.is_empty())
                    .map(str::to_owned)
                    .collect();
            }
            Incoming::OpenOrder {
                order_id,
                contract,
                order,
                status,
            } => out.extend(self.on_open_order(order_id, contract, *order, status)),
            Incoming::OpenOrderEnd => self.end_request(ReqKey::OpenOrders),
            Incoming::CompletedOrder {
                contract,
                order,
                status,
            } => self.on_completed_order(contract, *order, status),
            Incoming::CompletedOrdersEnd => self.end_request(ReqKey::CompletedOrders),
            Incoming::OrderStatus {
                order_id,
                status,
                filled,
                remaining,
                avg_fill_price,
                perm_id,
                parent_id,
                last_fill_price,
                client_id,
                why_held,
                mkt_cap_price,
            } => {
                let new = OrderStatus {
                    order_id,
                    status,
                    filled,
                    remaining,
                    avg_fill_price,
                    perm_id,
                    parent_id,
                    last_fill_price,
                    client_id,
                    why_held,
                    mkt_cap_price,
                };
                out.extend(self.on_order_status(new));
            }
            Incoming::ExecDetails {
                req_id,
                contract,
                execution,
            } => out.extend(self.on_exec_details(req_id, contract, *execution)),
            Incoming::ExecDetailsEnd(req_id) => self.end_request(ReqKey::Id(req_id)),
            Incoming::CommissionReport(report) => out.extend(self.on_commission(report)),
            Incoming::Position {
                account,
                contract,
                position,
                avg_cost,
            } => self.on_position(account, contract, position, avg_cost),
            Incoming::PositionEnd => self.end_request(ReqKey::Positions),
            Incoming::AccountSummary {
                account,
                tag,
                value,
                currency,
                ..
            } => {
                let key = (account.clone(), tag.clone(), currency.clone());
                self.summary.insert(
                    key,
                    AccountValue {
                        account,
                        tag,
                        value,
                        currency,
                    },
                );
            }
            Incoming::AccountSummaryEnd(req_id) => self.end_request(ReqKey::Id(req_id)),
            Incoming::ContractData { req_id, contract } => {
                if let Some(pending) = self.pending.get_mut(&ReqKey::Id(req_id)) {
                    pending.contracts.push(contract);
                }
            }
            Incoming::ContractDataEnd(req_id) => self.end_request(ReqKey::Id(req_id)),
            Incoming::Error {
                req_id,
                code,
                message,
                ..
            } => out.extend(self.on_error(req_id, code, message)),
            Incoming::NextValidId(_) | Incoming::Other(_) => {}
        }
        out
    }

    /// `Wrapper.openOrder`: updates a known trade or creates one; outside
    /// an open-orders request `openOrderEvent` fires.
    fn on_open_order(
        &mut self,
        order_id: i64,
        contract: Contract,
        mut order: Order,
        status: String,
    ) -> Vec<Emitted> {
        let mut out = Vec::new();
        if order.get("whatIf").truthy() {
            // A what-if answer; the adapter never sends what-if orders.
        } else {
            let perm_id = order.int("permId");
            let key = order_key(order.int("clientId"), order.int("orderId"), perm_id);
            let trade = if let Some(trade) = self.trades.get(&key) {
                let trade = Arc::clone(trade);
                {
                    let mut known = lock(&trade);
                    for name in [
                        "permId",
                        "totalQuantity",
                        "lmtPrice",
                        "auxPrice",
                        "orderType",
                        "orderRef",
                    ] {
                        known.order.set(name, order.get(name));
                    }
                }
                trade
            } else {
                order.drop_question_marks();
                let trade = Arc::new(Mutex::new(Trade {
                    contract,
                    order,
                    status: OrderStatus {
                        order_id,
                        status,
                        ..OrderStatus::default()
                    },
                    fills: Vec::new(),
                    log: Vec::new(),
                }));
                self.trades.insert(key, Arc::clone(&trade));
                trade
            };
            self.perm_to_trade
                .entry(perm_id)
                .or_insert_with(|| Arc::clone(&trade));
            if !self.is_request(ReqKey::OpenOrders) {
                out.push(Emitted::OpenOrder(trade));
            }
        }
        self.update_req_id(order_id + 1);
        out
    }

    /// `Wrapper.completedOrder`: records a finished order unless its
    /// permanent id is known (dropped when no request is pending, as the
    /// missing result list makes `ib_async` drop it).
    fn on_completed_order(&mut self, contract: Contract, order: Order, status: String) {
        if !self.pending.contains_key(&ReqKey::CompletedOrders) {
            return;
        }
        let perm_id = order.int("permId");
        let trade = Arc::new(Mutex::new(Trade {
            contract,
            status: OrderStatus {
                order_id: order.int("orderId"),
                status,
                ..OrderStatus::default()
            },
            order,
            fills: Vec::new(),
            log: Vec::new(),
        }));
        if !self.perm_to_trade.contains_key(&perm_id) {
            self.trades
                .insert(OrderKey::Perm(perm_id), Arc::clone(&trade));
            self.perm_to_trade.insert(perm_id, trade);
        }
    }

    /// `Wrapper.orderStatus`: applies a status change and logs it.
    fn on_order_status(&mut self, new: OrderStatus) -> Vec<Emitted> {
        let key = order_key(new.client_id, new.order_id, new.perm_id);
        let Some(trade) = self.trades.get(&key).cloned() else {
            return Vec::new();
        };
        let mut guard = lock(&trade);
        let changed = guard.status != new;
        let message = if changed {
            guard.status = new.clone();
            Some(String::new())
        } else if new.status == "Submitted"
            && guard.log.last().is_some_and(|e| e.message == "Modify")
        {
            Some("Modified".to_owned())
        } else {
            None
        };
        let Some(message) = message else {
            return Vec::new();
        };
        guard.log.push(LogEntry {
            status: new.status,
            message,
            error_code: 0,
        });
        drop(guard);
        vec![Emitted::Status(trade)]
    }

    /// `Wrapper.execDetails`: records a new execution and, when live,
    /// reports it.
    fn on_exec_details(
        &mut self,
        req_id: i64,
        contract: Contract,
        mut execution: wire::Execution,
    ) -> Vec<Emitted> {
        let Some(time_ms) = super::model::parse_ib_datetime(&execution.time_text) else {
            return Vec::new();
        };
        if execution.order_id == UNSET_INTEGER {
            execution.order_id = 0;
        }
        let trade = self
            .perm_to_trade
            .get(&execution.perm_id)
            .cloned()
            .or_else(|| {
                let key = order_key(execution.client_id, execution.order_id, execution.perm_id);
                self.trades.get(&key).cloned()
            });
        let contract = match &trade {
            Some(trade) => {
                let known = lock(trade);
                if contract_equal(&contract, &known.contract) {
                    known.contract.clone()
                } else {
                    contract
                }
            }
            None => contract,
        };
        let live = !self.is_request(ReqKey::Id(req_id));
        let exec_id = execution.exec_id.clone();
        if self.fills.contains(&exec_id) {
            return Vec::new();
        }
        let message = format!(
            "Fill {}@{}",
            pyfloat::repr(execution.shares),
            pyfloat::repr(execution.price)
        );
        let fill = Arc::new(Mutex::new(Fill {
            contract,
            execution,
            commission: CommissionReport::default(),
            time_ms,
        }));
        self.fills.insert(exec_id, Arc::clone(&fill));
        let Some(trade) = trade else {
            return Vec::new();
        };
        {
            let mut guard = lock(&trade);
            guard.fills.push(Arc::clone(&fill));
            let status = guard.status.status.clone();
            guard.log.push(LogEntry {
                status,
                message,
                error_code: 0,
            });
        }
        if live {
            vec![Emitted::Exec(trade, fill)]
        } else {
            Vec::new()
        }
    }

    /// `Wrapper.commissionReport`: attaches the report to its fill.
    fn on_commission(&mut self, mut report: CommissionReport) -> Vec<Emitted> {
        if report.yield_ == UNSET_DOUBLE {
            report.yield_ = 0.0;
        }
        if report.realized_pnl == UNSET_DOUBLE {
            report.realized_pnl = 0.0;
        }
        let Some(fill) = self.fills.get(&report.exec_id).cloned() else {
            return Vec::new();
        };
        let perm_id = {
            let mut guard = lock(&fill);
            guard.commission = report;
            guard.execution.perm_id
        };
        match self.perm_to_trade.get(&perm_id) {
            Some(trade) => vec![Emitted::Commission(Arc::clone(trade), fill)],
            None => Vec::new(),
        }
    }

    /// `Wrapper.position`: sets or removes a position.
    fn on_position(&mut self, account: String, contract: Contract, size: f64, avg_cost: f64) {
        let positions = self
            .positions
            .get_or_insert_with(account.clone(), Ordered::default);
        let con_id = contract.con_id;
        if size == 0.0 {
            positions.remove(&con_id);
        } else {
            positions.insert(
                con_id,
                Position {
                    account,
                    contract,
                    position: size,
                    avg_cost,
                },
            );
        }
    }

    /// `Wrapper.error`: warnings mark a trade `ValidationError`, errors end
    /// a pending request or cancel a live trade; `errorEvent` fires last.
    fn on_error(&mut self, req_id: i64, code: i64, text: String) -> Vec<Emitted> {
        let mut out = Vec::new();
        let is_request = self.is_request(ReqKey::Id(req_id));
        let trade = if req_id == -1 {
            None
        } else {
            self.trades
                .get(&OrderKey::Client(self.client_id, req_id))
                .cloned()
        };
        let mut warning = WARNING_CODES.contains(&code) || (2100..2200).contains(&code);
        if code == 110 && is_request {
            warning = false;
        }
        if code == 110
            && trade
                .as_ref()
                .is_some_and(|t| lock(t).status.status == "PendingSubmit")
        {
            warning = false;
        }
        let kind = if warning { "Warning" } else { "Error" };
        let message = format!("{kind} {code}, reqId {req_id}: {text}");
        if warning {
            if let Some(trade) = trade {
                {
                    let mut guard = lock(&trade);
                    guard.status.status = "ValidationError".to_owned();
                    guard.log.push(LogEntry {
                        status: "ValidationError".to_owned(),
                        message,
                        error_code: code,
                    });
                }
                out.push(Emitted::Status(trade));
            }
        } else if is_request {
            self.end_request(ReqKey::Id(req_id));
        } else if let Some(trade) = trade {
            let mut guard = lock(&trade);
            if !guard.is_done() {
                guard.status.status = "Cancelled".to_owned();
                guard.log.push(LogEntry {
                    status: "Cancelled".to_owned(),
                    message,
                    error_code: code,
                });
                drop(guard);
                out.push(Emitted::Status(trade));
            }
        }
        if code == 1102 {
            // IB._onError: connectivity restored, resubscribe the summary.
            if let Ok(id) = self.next_req_id() {
                let _ = self.send(wire::req_account_summary(id));
            }
        }
        out.push(Emitted::Error {
            req_id,
            code,
            message: text,
        });
        out
    }

    /// Places `order` on `contract` (`IB.placeOrder`): a new order gets an
    /// id and a `PendingSubmit` trade; a known order is modified (a
    /// `Modify` log entry).
    ///
    /// # Errors
    ///
    /// The Python exception name when the order cannot be sent
    /// (`ConnectionError` when disconnected).
    pub fn place_order(
        &mut self,
        contract: &Contract,
        mut order: Order,
    ) -> Result<TradeRef, String> {
        let order_id = match order.int("orderId") {
            0 => self.next_req_id().map_err(str::to_owned)?,
            id => id,
        };
        let bytes = wire::place_order(self.server_version, order_id, contract, &mut order)
            .map_err(|_| "AssertionError".to_owned())?;
        self.send(bytes).map_err(str::to_owned)?;
        let key = order_key(self.client_id, order_id, order.int("permId"));
        if let Some(trade) = self.trades.get(&key).cloned() {
            let mut guard = lock(&trade);
            if guard.is_done() {
                return Err("AssertionError".to_owned());
            }
            let status = guard.status.status.clone();
            guard.order = order;
            guard.log.push(LogEntry {
                status,
                message: "Modify".to_owned(),
                error_code: 0,
            });
            drop(guard);
            return Ok(trade);
        }
        order.set("clientId", wire::Py::Int(self.client_id));
        order.set("orderId", wire::Py::Int(order_id));
        let trade = Arc::new(Mutex::new(Trade {
            contract: contract.clone(),
            order,
            status: OrderStatus {
                order_id,
                status: "PendingSubmit".to_owned(),
                ..OrderStatus::default()
            },
            fills: Vec::new(),
            log: vec![LogEntry {
                status: "PendingSubmit".to_owned(),
                message: String::new(),
                error_code: 0,
            }],
        }));
        self.trades.insert(key, Arc::clone(&trade));
        Ok(trade)
    }

    /// Requests cancellation of `trade` (`IB.cancelOrder`): the trade turns
    /// `PendingCancel` (or `Cancelled` when inactive) and
    /// `orderStatusEvent` fires.
    ///
    /// # Errors
    ///
    /// `ConnectionError` text when disconnected.
    pub fn cancel_order(&mut self, trade: &TradeRef) -> Result<Vec<Emitted>, &'static str> {
        let (order_id, client_id, perm_id, transmit) = {
            let guard = lock(trade);
            (
                guard.order.int("orderId"),
                guard.order.int("clientId"),
                guard.order.int("permId"),
                guard.order.get("transmit").truthy(),
            )
        };
        self.send(wire::cancel_order(self.server_version, order_id))?;
        let key = order_key(client_id, order_id, perm_id);
        let Some(known) = self.trades.get(&key).cloned() else {
            return Ok(Vec::new());
        };
        let mut guard = lock(&known);
        if guard.is_done() {
            return Ok(Vec::new());
        }
        let status = guard.status.status.as_str();
        let new = if (status == "PendingSubmit" && !transmit) || status == "Inactive" {
            "Cancelled"
        } else {
            "PendingCancel"
        };
        guard.status.status = new.to_owned();
        guard.log.push(LogEntry {
            status: new.to_owned(),
            message: String::new(),
            error_code: 0,
        });
        drop(guard);
        Ok(vec![Emitted::Status(known)])
    }

    /// Lists the session's trades in insertion order (`IB.trades`).
    pub fn trade_list(&self) -> Vec<TradeRef> {
        self.trades.values().cloned().collect()
    }

    /// Lists the session's fills in insertion order (`IB.fills`).
    pub fn fill_list(&self) -> Vec<FillRef> {
        self.fills.values().cloned().collect()
    }

    /// Lists the positions of `account` (`IB.positions(account)`).
    pub fn positions_of(&self, account: &str) -> Vec<Position> {
        self.positions
            .get(&account.to_owned())
            .map(|p| p.values().cloned().collect())
            .unwrap_or_default()
    }
}

/// Compares contracts the way `Contract.__eq__` does: equal non-zero
/// contract ids, or equal fields.
fn contract_equal(a: &Contract, b: &Contract) -> bool {
    (a.con_id != 0 && a.con_id == b.con_id) || a == b
}

/// Returns `Stock(...)` updated with the qualified `details` contract
/// (`qualifyContractsAsync`: SMART is kept as the exchange).
pub fn qualified(request: &Contract, details: &Contract) -> Contract {
    let mut contract = details.clone();
    if request.exchange == "SMART" {
        contract.exchange = request.exchange.clone();
    }
    contract
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks Python dict ordering semantics.
    #[test]
    fn ordered_map_keeps_insertion_order() {
        let mut map: Ordered<&str, i32> = Ordered::default();
        map.insert("a", 1);
        map.insert("b", 2);
        map.insert("a", 3);
        assert_eq!(map.values().copied().collect::<Vec<_>>(), [3, 2]);
        map.remove(&"a");
        map.insert("a", 4);
        assert_eq!(map.values().copied().collect::<Vec<_>>(), [2, 4]);
        assert_eq!(order_key(17, 0, 99), OrderKey::Perm(99));
        assert_eq!(order_key(17, 5, 99), OrderKey::Client(17, 5));
    }
}
