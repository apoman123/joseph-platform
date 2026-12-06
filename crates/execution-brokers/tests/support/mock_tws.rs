// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! A mock IB Gateway: a local TCP server speaking the TWS API protocol at
//! server version 178 with the server messages recorded from `ib_async`
//! (`broker-goldens.json` templates, named slots filled in). It keeps a
//! tiny broker model (orders, executions, positions, account summary) and
//! test knobs that script what IBKR would decide.

use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::Value;

use super::golden;

/// Server version the mock negotiates.
pub const SERVER_VERSION: i64 = 178;
/// API client id of the adapter under test.
pub const CLIENT_ID: i64 = 17;

/// How the mock answers a new order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ack {
    /// openOrder + orderStatus Submitted.
    Submitted,
    /// No answer at all.
    Silent,
    /// TWS error `code` with `message`.
    Reject(i64, String),
}

/// How the mock answers a modification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModifyMode {
    /// openOrder echo + orderStatus (unchanged status).
    Ok,
    /// TWS error `code` with `message` (the order stays as it was).
    Reject(i64, String),
    /// No answer.
    Silent,
}

/// How the mock answers a cancel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CancelMode {
    /// orderStatus Cancelled + error 202.
    Ok,
    /// error 10148 (cannot cancel: the order is filled).
    Error,
    /// No answer.
    Hold,
}

/// An order at the mock broker.
#[derive(Debug, Clone)]
pub struct MockOrder {
    /// Order id.
    pub order_id: i64,
    /// Permanent id.
    pub perm_id: i64,
    /// Symbol.
    pub symbol: String,
    /// Contract id.
    pub con_id: i64,
    /// `BUY` or `SELL`.
    pub action: String,
    /// Total quantity text.
    pub quantity: String,
    /// Order type.
    pub order_type: String,
    /// Limit price text.
    pub lmt: String,
    /// Stop price text.
    pub aux: String,
    /// Time in force.
    pub tif: String,
    /// Account.
    pub account: String,
    /// `orderRef`.
    pub order_ref: String,
    /// IBKR status.
    pub status: String,
    /// Filled shares.
    pub filled: f64,
}

/// An execution at the mock broker.
#[derive(Debug, Clone)]
pub struct MockExec {
    /// Order id.
    pub order_id: i64,
    /// Execution id.
    pub exec_id: String,
    /// Shares.
    pub shares: String,
    /// Price.
    pub price: String,
    /// Commission, if reported.
    pub commission: Option<String>,
}

/// State and knobs of the mock broker.
#[derive(Debug)]
pub struct Broker {
    /// Managed accounts of the login.
    pub managed: Vec<String>,
    /// Next valid order id.
    pub next_order_id: i64,
    /// Orders.
    pub orders: Vec<MockOrder>,
    /// Executions.
    pub executions: Vec<MockExec>,
    /// Positions: (account, symbol, conId, primary-less exchange, qty, avg).
    pub positions: Vec<(String, String, i64, String, String, String)>,
    /// Account summary rows: (account, tag, value, currency).
    pub summary: Vec<(String, String, String, String)>,
    /// Symbols without a security definition.
    pub unknown_symbols: BTreeSet<String>,
    /// Contracts by id, for lookups by contract id: (conId, symbol,
    /// primary exchange).
    pub listings: Vec<(i64, String, String)>,
    /// Contract-details requests received: (conId, symbol).
    pub lookups: Vec<(i64, String)>,
    /// Answer to the next new order.
    pub ack: Ack,
    /// Status of acknowledged new orders (`Submitted`, `PreSubmitted`).
    pub ack_status: String,
    /// Answer to modifications.
    pub modify: ModifyMode,
    /// Answer to cancels.
    pub cancel: CancelMode,
    /// Connections to close right after accepting them.
    pub refuse: usize,
    /// Connections accepted.
    pub connections: usize,
    /// Message ids received.
    pub requests: Vec<i64>,
    /// placeOrder messages received (fields).
    pub placed: Vec<Vec<String>>,
    /// cancelOrder order ids received.
    pub canceled: Vec<i64>,
    /// The live connection.
    stream: Option<TcpStream>,
}

/// A running mock IB Gateway.
#[derive(Clone)]
pub struct MockTws {
    /// Listening port.
    pub port: u16,
    /// Broker state.
    pub broker: Arc<Mutex<Broker>>,
}

/// Returns the template `name` with `slots` filled in.
pub fn message(name: &str, slots: &[(&str, String)]) -> Vec<String> {
    let template = &golden()["wire"][SERVER_VERSION.to_string()]["server"]["templates"][name];
    let mut fields: Vec<String> = template["fields"]
        .as_array()
        .unwrap_or_else(|| panic!("template {name}"))
        .iter()
        .map(|v| v.as_str().unwrap_or_default().to_owned())
        .collect();
    for (slot, value) in slots {
        let index = template["slots"][*slot]
            .as_u64()
            .unwrap_or_else(|| panic!("slot {slot} of {name}"));
        fields[usize::try_from(index).unwrap()] = value.clone();
    }
    fields
}

/// Frames `fields` as a TWS message.
fn frame(fields: &[String]) -> Vec<u8> {
    let mut payload = Vec::new();
    for field in fields {
        payload.extend_from_slice(field.as_bytes());
        payload.push(0);
    }
    let mut out = u32::try_from(payload.len()).unwrap().to_be_bytes().to_vec();
    out.extend(payload);
    out
}

/// Formats a float text the way Java TWS prints whole numbers (`10`).
fn number(value: f64) -> String {
    if value.fract() == 0.0 {
        format!("{value:.0}")
    } else {
        format!("{value}")
    }
}

impl MockOrder {
    /// Returns the openOrder message of the order.
    fn open_order(&self) -> Vec<String> {
        message(
            "open_order",
            &[
                ("orderId", self.order_id.to_string()),
                ("conId", self.con_id.to_string()),
                ("symbol", self.symbol.clone()),
                ("localSymbol", self.symbol.clone()),
                ("action", self.action.clone()),
                ("totalQuantity", self.quantity.clone()),
                ("orderType", self.order_type.clone()),
                ("lmtPrice", self.lmt.clone()),
                ("auxPrice", self.aux.clone()),
                ("tif", self.tif.clone()),
                ("account", self.account.clone()),
                ("orderRef", self.order_ref.clone()),
                ("clientId", CLIENT_ID.to_string()),
                ("permId", self.perm_id.to_string()),
                ("status", self.status.clone()),
            ],
        )
    }

    /// Returns the completedOrder message of the order.
    fn completed_order(&self) -> Vec<String> {
        message(
            "completed_order",
            &[
                ("conId", self.con_id.to_string()),
                ("symbol", self.symbol.clone()),
                ("localSymbol", self.symbol.clone()),
                ("action", self.action.clone()),
                ("totalQuantity", self.quantity.clone()),
                ("orderType", self.order_type.clone()),
                ("lmtPrice", self.lmt.clone()),
                ("auxPrice", self.aux.clone()),
                ("tif", self.tif.clone()),
                ("account", self.account.clone()),
                ("orderRef", self.order_ref.clone()),
                ("permId", self.perm_id.to_string()),
                ("status", self.status.clone()),
                ("filledQuantity", number(self.filled)),
            ],
        )
    }

    /// Returns the orderStatus message of the order.
    fn order_status(&self) -> Vec<String> {
        let total: f64 = self.quantity.parse().unwrap_or(0.0);
        message(
            "order_status",
            &[
                ("orderId", self.order_id.to_string()),
                ("status", self.status.clone()),
                ("filled", number(self.filled)),
                ("remaining", number(total - self.filled)),
                ("permId", self.perm_id.to_string()),
                ("clientId", CLIENT_ID.to_string()),
            ],
        )
    }

    /// Returns whether the order is finished.
    fn done(&self) -> bool {
        matches!(self.status.as_str(), "Filled" | "Cancelled" | "Inactive")
    }
}

impl MockExec {
    /// Returns the execDetails message for request `req_id`.
    fn exec_details(&self, order: &MockOrder, req_id: i64) -> Vec<String> {
        message(
            "exec_details",
            &[
                ("reqId", req_id.to_string()),
                ("orderId", order.order_id.to_string()),
                ("conId", order.con_id.to_string()),
                ("symbol", order.symbol.clone()),
                ("localSymbol", order.symbol.clone()),
                ("execId", self.exec_id.clone()),
                ("time", "20261123 10:13:00 US/Eastern".to_owned()),
                ("acctNumber", order.account.clone()),
                (
                    "side",
                    if order.action == "BUY" { "BOT" } else { "SLD" }.to_owned(),
                ),
                ("shares", self.shares.clone()),
                ("price", self.price.clone()),
                ("permId", order.perm_id.to_string()),
                ("clientId", CLIENT_ID.to_string()),
                ("cumQty", self.shares.clone()),
                ("avgPrice", self.price.clone()),
                ("orderRef", order.order_ref.clone()),
                ("lastLiquidity", "2".to_owned()),
            ],
        )
    }

    /// Returns the commissionReport message, if one was reported.
    fn commission_report(&self) -> Option<Vec<String>> {
        let commission = self.commission.clone()?;
        Some(message(
            "commission_report",
            &[
                ("execId", self.exec_id.clone()),
                ("commission", commission),
                ("currency", "USD".to_owned()),
            ],
        ))
    }
}

impl Broker {
    /// Sends `fields` on the live connection.
    fn send(&mut self, fields: &[String]) {
        if let Some(stream) = self.stream.as_mut() {
            let _ = stream.write_all(&frame(fields));
        }
    }

    /// Answers one request.
    fn handle(&mut self, fields: &[String]) {
        let id: i64 = fields[0].parse().unwrap_or(-1);
        self.requests.push(id);
        let int = |i: usize| -> i64 { fields.get(i).and_then(|f| f.parse().ok()).unwrap_or(0) };
        match id {
            71 => {
                let next = self.next_order_id.to_string();
                self.send(&message("next_valid_id", &[("orderId", next)]));
                let accounts = self.managed.join(",");
                self.send(&message("managed_accounts", &[("accounts", accounts)]));
            }
            61 => {
                for (account, symbol, con_id, exchange, qty, avg) in self.positions.clone() {
                    self.send(&message(
                        "position",
                        &[
                            ("account", account),
                            ("conId", con_id.to_string()),
                            ("symbol", symbol.clone()),
                            ("localSymbol", symbol),
                            ("exchange", exchange),
                            ("position", qty),
                            ("avgCost", avg),
                        ],
                    ));
                }
                self.send(&message("position_end", &[]));
            }
            5 | 16 => {
                for order in self.orders.clone() {
                    if !order.done() {
                        self.send(&order.open_order());
                        self.send(&order.order_status());
                    }
                }
                self.send(&message("open_order_end", &[]));
            }
            99 => {
                for order in self.orders.clone() {
                    if order.done() {
                        self.send(&order.completed_order());
                    }
                }
                self.send(&message("completed_orders_end", &[]));
            }
            7 => {
                let req_id = int(2);
                for exec in self.executions.clone() {
                    let Some(order) = self
                        .orders
                        .iter()
                        .find(|o| o.order_id == exec.order_id)
                        .cloned()
                    else {
                        continue;
                    };
                    self.send(&exec.exec_details(&order, req_id));
                    if let Some(report) = exec.commission_report() {
                        self.send(&report);
                    }
                }
                self.send(&message(
                    "exec_details_end",
                    &[("reqId", req_id.to_string())],
                ));
            }
            62 => {
                let req_id = int(2);
                for (account, tag, value, currency) in self.summary.clone() {
                    self.send(&message(
                        "account_summary",
                        &[
                            ("reqId", req_id.to_string()),
                            ("account", account),
                            ("tag", tag),
                            ("value", value),
                            ("currency", currency),
                        ],
                    ));
                }
                self.send(&message(
                    "account_summary_end",
                    &[("reqId", req_id.to_string())],
                ));
            }
            9 => {
                let req_id = int(2);
                let mut symbol = fields.get(4).cloned().unwrap_or_default();
                let mut primary = fields.get(11).cloned().unwrap_or_default();
                let by_id = int(3);
                self.lookups.push((by_id, symbol.clone()));
                if symbol.is_empty() {
                    match self.listings.iter().find(|l| l.0 == by_id) {
                        Some((_, listed, exchange)) => {
                            symbol.clone_from(listed);
                            primary.clone_from(exchange);
                        }
                        None => symbol = "?".to_owned(),
                    }
                }
                if self.unknown_symbols.contains(&symbol) || symbol == "?" {
                    self.send(&message(
                        "error",
                        &[
                            ("reqId", req_id.to_string()),
                            ("code", "200".to_owned()),
                            (
                                "message",
                                "No security definition has been found for the request".to_owned(),
                            ),
                        ],
                    ));
                    return;
                }
                let con_id = if by_id != 0 {
                    by_id
                } else {
                    100_000 + i64::from(symbol.bytes().map(u32::from).sum::<u32>())
                };
                self.send(&message(
                    "contract_data",
                    &[
                        ("reqId", req_id.to_string()),
                        ("symbol", symbol.clone()),
                        ("localSymbol", symbol),
                        ("conId", con_id.to_string()),
                        ("primaryExchange", primary),
                    ],
                ));
                self.send(&message(
                    "contract_data_end",
                    &[("reqId", req_id.to_string())],
                ));
            }
            3 => self.place(fields),
            4 => {
                let order_id = int(2);
                self.canceled.push(order_id);
                self.cancel_order(order_id);
            }
            _ => {}
        }
    }

    /// Handles placeOrder (new or modification).
    fn place(&mut self, fields: &[String]) {
        self.placed.push(fields.to_vec());
        let order_id: i64 = fields[1].parse().unwrap_or(0);
        let get = |i: usize| fields.get(i).cloned().unwrap_or_default();
        if let Some(existing) = self.orders.iter_mut().find(|o| o.order_id == order_id) {
            match self.modify.clone() {
                ModifyMode::Ok => {
                    existing.quantity = get(17);
                    existing.lmt = get(19);
                    existing.aux = get(20);
                    let order = existing.clone();
                    self.send(&order.open_order());
                    self.send(&order.order_status());
                }
                ModifyMode::Reject(code, text) => self.send(&message(
                    "error",
                    &[
                        ("reqId", order_id.to_string()),
                        ("code", code.to_string()),
                        ("message", text),
                    ],
                )),
                ModifyMode::Silent => {}
            }
            return;
        }
        let perm_id = 900_000 + i64::try_from(self.orders.len()).unwrap() + 1;
        let order = MockOrder {
            order_id,
            perm_id,
            symbol: get(3),
            con_id: get(2).parse().unwrap_or(0),
            action: get(16),
            quantity: get(17),
            order_type: get(18),
            lmt: get(19),
            aux: get(20),
            tif: get(21),
            account: get(23),
            order_ref: get(26),
            status: self.ack_status.clone(),
            filled: 0.0,
        };
        match self.ack.clone() {
            Ack::Submitted => {
                self.orders.push(order.clone());
                self.send(&order.open_order());
                self.send(&order.order_status());
            }
            Ack::Silent => {
                self.orders.push(MockOrder {
                    status: "PendingSubmit".to_owned(),
                    ..order
                });
            }
            Ack::Reject(code, text) => {
                self.ack = Ack::Submitted;
                self.send(&message(
                    "error",
                    &[
                        ("reqId", order_id.to_string()),
                        ("code", code.to_string()),
                        ("message", text),
                    ],
                ));
            }
        }
    }

    /// Handles cancelOrder.
    fn cancel_order(&mut self, order_id: i64) {
        match self.cancel {
            CancelMode::Ok => {
                let Some(order) = self.orders.iter_mut().find(|o| o.order_id == order_id) else {
                    return;
                };
                order.status = "Cancelled".to_owned();
                let order = order.clone();
                self.send(&order.order_status());
                self.send(&message(
                    "error",
                    &[
                        ("reqId", order_id.to_string()),
                        ("code", "202".to_owned()),
                        ("message", "Order Canceled - reason:".to_owned()),
                    ],
                ));
            }
            CancelMode::Error => self.send(&message(
                "error",
                &[
                    ("reqId", order_id.to_string()),
                    ("code", "10148".to_owned()),
                    (
                        "message",
                        format!(
                            "OrderId {order_id} that needs to be cancelled can not be cancelled"
                        ),
                    ),
                ],
            )),
            CancelMode::Hold => {}
        }
    }
}

impl MockTws {
    /// Starts a mock gateway managing `managed` accounts.
    pub fn start(managed: &[&str]) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a local port is free");
        let port = listener.local_addr().unwrap().port();
        let broker = Arc::new(Mutex::new(Broker {
            managed: managed.iter().map(|a| (*a).to_owned()).collect(),
            next_order_id: 12,
            orders: Vec::new(),
            executions: Vec::new(),
            positions: Vec::new(),
            summary: Vec::new(),
            unknown_symbols: BTreeSet::new(),
            listings: Vec::new(),
            lookups: Vec::new(),
            ack: Ack::Submitted,
            ack_status: "Submitted".to_owned(),
            modify: ModifyMode::Ok,
            cancel: CancelMode::Ok,
            refuse: 0,
            connections: 0,
            requests: Vec::new(),
            placed: Vec::new(),
            canceled: Vec::new(),
            stream: None,
        }));
        let shared = Arc::clone(&broker);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else {
                    continue;
                };
                let shared = Arc::clone(&shared);
                std::thread::spawn(move || serve(&shared, stream));
            }
        });
        Self { port, broker }
    }

    /// Locks the broker state.
    pub fn broker(&self) -> std::sync::MutexGuard<'_, Broker> {
        self.broker.lock().unwrap()
    }

    /// Executes `shares` of order `order_id` at `price` and pushes the
    /// execution, the status and (when given) the commission report.
    pub fn execute(&self, order_id: i64, shares: f64, price: &str, commission: Option<&str>) {
        let mut broker = self.broker();
        let index = broker.executions.len() + 1;
        let exec = MockExec {
            order_id,
            exec_id: format!("0000e0d5.65f1a2b3.{index:02}.01"),
            shares: number(shares),
            price: price.to_owned(),
            commission: commission.map(str::to_owned),
        };
        broker.executions.push(exec.clone());
        let Some(order) = broker.orders.iter_mut().find(|o| o.order_id == order_id) else {
            return;
        };
        order.filled += shares;
        let total: f64 = order.quantity.parse().unwrap_or(0.0);
        order.status = if order.filled >= total {
            "Filled"
        } else {
            "Submitted"
        }
        .to_owned();
        let order = order.clone();
        broker.send(&exec.exec_details(&order, -1));
        broker.send(&order.order_status());
        if let Some(report) = exec.commission_report() {
            broker.send(&report);
        }
    }

    /// Records an execution IBKR made while nobody was connected.
    pub fn execute_offline(&self, order_id: i64, shares: f64, price: &str) {
        let mut broker = self.broker();
        let index = broker.executions.len() + 1;
        broker.executions.push(MockExec {
            order_id,
            exec_id: format!("0000e0d5.65f1a2b3.{index:02}.01"),
            shares: number(shares),
            price: price.to_owned(),
            commission: Some("1".to_owned()),
        });
        if let Some(order) = broker.orders.iter_mut().find(|o| o.order_id == order_id) {
            order.filled += shares;
            let total: f64 = order.quantity.parse().unwrap_or(0.0);
            if order.filled >= total {
                order.status = "Filled".to_owned();
            }
        }
    }

    /// Sends TWS error `code` for `req_id` on the live connection.
    pub fn error(&self, req_id: i64, code: i64, text: &str) {
        self.broker().send(&message(
            "error",
            &[
                ("reqId", req_id.to_string()),
                ("code", code.to_string()),
                ("message", text.to_owned()),
            ],
        ));
    }

    /// Closes the live connection.
    pub fn disconnect(&self) {
        if let Some(stream) = self.broker().stream.take() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

/// Serves one connection: handshake, then requests until it closes.
fn serve(broker: &Arc<Mutex<Broker>>, mut stream: TcpStream) {
    {
        let mut state = broker.lock().unwrap();
        state.connections += 1;
        if state.refuse > 0 {
            state.refuse -= 1;
            let _ = stream.shutdown(Shutdown::Both);
            return;
        }
    }
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let mut prefix = [0_u8; 4];
    if stream.read_exact(&mut prefix).is_err() || &prefix != b"API\0" {
        return;
    }
    let Some(version) = read_frame(&mut stream) else {
        return;
    };
    assert_eq!(
        version, b"v157..178",
        "the client offers ib_async's versions"
    );
    let handshake = frame(&[
        SERVER_VERSION.to_string(),
        "20261123 10:00:00 EST".to_owned(),
    ]);
    if stream.write_all(&handshake).is_err() {
        return;
    }
    {
        let mut state = broker.lock().unwrap();
        if let Some(old) = state.stream.take() {
            let _ = old.shutdown(Shutdown::Both);
        }
        state.stream = stream.try_clone().ok();
    }
    while let Some(payload) = read_frame(&mut stream) {
        let text = String::from_utf8_lossy(&payload);
        let mut fields: Vec<String> = text.split('\0').map(str::to_owned).collect();
        fields.pop();
        broker.lock().unwrap().handle(&fields);
    }
}

/// Reads one framed message.
fn read_frame(stream: &mut TcpStream) -> Option<Vec<u8>> {
    let mut len = [0_u8; 4];
    stream.read_exact(&mut len).ok()?;
    let mut payload = vec![0_u8; usize::try_from(u32::from_be_bytes(len)).ok()?];
    stream.read_exact(&mut payload).ok()?;
    Some(payload)
}

/// Returns the field `index` of a recorded placeOrder message as JSON.
pub fn placed_field(placed: &[String], index: usize) -> Value {
    Value::String(placed.get(index).cloned().unwrap_or_default())
}
