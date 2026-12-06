// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! A fake Shioaji sidecar: speaks sidecar protocol 1 over in-memory pipes
//! and stands in for the SDK the way `joseph_execution.testing.fake_shioaji`
//! does for the Python adapter (calls return at once, callbacks are written
//! before the call's answer, and test drivers script deals and session
//! events).

use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use joseph_execution_brokers::sinopac::bridge::{Launcher, Pipes};
use serde_json::{Value, json};

/// The write end of an in-memory pipe.
#[derive(Debug)]
pub struct PipeWriter(Sender<Vec<u8>>);

impl Write for PipeWriter {
    /// Sends `buf` to the reader.
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(buf.to_vec())
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::BrokenPipe))?;
        Ok(buf.len())
    }

    /// Does nothing.
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// The read end of an in-memory pipe.
pub struct PipeReader {
    /// Chunks from the writer.
    chunks: Receiver<Vec<u8>>,
    /// Unread bytes of the current chunk.
    pending: Vec<u8>,
}

impl Read for PipeReader {
    /// Reads buffered bytes, blocking for the next chunk; 0 at the end.
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            match self.chunks.recv() {
                Ok(chunk) => self.pending = chunk,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

/// Returns a connected in-memory pipe.
pub fn pipe() -> (PipeWriter, PipeReader) {
    let (tx, rx) = channel();
    (
        PipeWriter(tx),
        PipeReader {
            chunks: rx,
            pending: Vec::new(),
        },
    )
}

/// A `sj.Trade` of the fake SDK.
#[derive(Debug, Clone)]
pub struct FakeTrade {
    /// Trade id.
    pub id: String,
    /// Contract code.
    pub code: String,
    /// Contract exchange.
    pub exchange: String,
    /// `Buy` or `Sell`.
    pub action: String,
    /// Price.
    pub price: f64,
    /// Lots or shares.
    pub quantity: i64,
    /// Order lot.
    pub order_lot: String,
    /// Tag.
    pub custom_field: String,
    /// Status.
    pub status: String,
    /// Message.
    pub msg: String,
    /// Dealt quantity.
    pub deal_quantity: i64,
}

impl FakeTrade {
    /// Returns the sidecar's view of the trade.
    fn view(&self) -> Value {
        json!({
            "id": self.id,
            "action": self.action,
            "quantity": self.quantity,
            "order_lot": self.order_lot,
            "custom_field": self.custom_field,
            "status": self.status,
            "deal_quantity": self.deal_quantity,
            "msg": self.msg,
            "contract": {"code": self.code, "exchange": self.exchange},
        })
    }
}

/// The fake SDK's state and knobs (the `FakeShioaji` attributes).
#[derive(Debug)]
pub struct FakeSdk {
    /// Simulation mode requested.
    pub simulation: Option<bool>,
    /// Accounts: (type, broker id, account id, signed).
    pub accounts: Vec<(String, String, String, bool)>,
    /// Logins that fail first (`ConnectionError`).
    pub login_failures: usize,
    /// Error type of the next login, if any.
    pub login_error: Option<String>,
    /// CA activation result, or the error type it raises.
    pub ca: Result<bool, String>,
    /// Error type raised by the next place_order.
    pub place_error: Option<String>,
    /// Rejection message of the next order.
    pub reject_next: Option<String>,
    /// `ok`, `fail` or `hold`.
    pub cancel_mode: String,
    /// Message of a failed update, if updates fail.
    pub update_failure: Option<String>,
    /// Bank balance.
    pub balance: f64,
    /// Settlements: (t1, t2).
    pub settlements: Vec<(f64, f64)>,
    /// Trading limit.
    pub limit: Option<i64>,
    /// Positions: (code, direction, quantity, price, last price).
    pub positions: Vec<(String, String, i64, f64, f64)>,
    /// Contracts: code -> (exchange, unit).
    pub contracts: Vec<(String, String, f64)>,
    /// SDK methods called.
    pub calls: Vec<String>,
    /// Trades of the session.
    pub trades: Vec<FakeTrade>,
    /// Sidecars started.
    pub launches: usize,
    /// Protocol version announced.
    pub protocol: i64,
    /// The SDK is importable.
    pub sdk_available: bool,
    /// Output of the live sidecar.
    output: Option<Arc<Mutex<PipeWriter>>>,
}

impl Default for FakeSdk {
    /// Returns the defaults of `FakeShioaji`.
    fn default() -> Self {
        Self {
            simulation: None,
            accounts: vec![
                ("S".into(), "9A95".into(), "0000001".into(), true),
                ("F".into(), "9A95".into(), "F01".into(), true),
            ],
            login_failures: 0,
            login_error: None,
            ca: Ok(true),
            place_error: None,
            reject_next: None,
            cancel_mode: "ok".into(),
            update_failure: None,
            balance: 1_000_000.0,
            settlements: vec![(-120_000.0, 30_000.0)],
            limit: Some(5_000_000),
            positions: Vec::new(),
            contracts: vec![
                ("2330".into(), "TSE".into(), 1000.0),
                ("0050".into(), "TSE".into(), 1000.0),
                ("6488".into(), "OTC".into(), 1000.0),
                ("00679B".into(), "OTC".into(), 1000.0),
                ("7777".into(), "OES".into(), 1000.0),
            ],
            calls: Vec::new(),
            trades: Vec::new(),
            launches: 0,
            protocol: 1,
            sdk_available: true,
            output: None,
        }
    }
}

/// Launches fake sidecars sharing one fake SDK.
#[derive(Clone, Default)]
pub struct FakeLauncher {
    /// The fake SDK.
    pub sdk: Arc<Mutex<FakeSdk>>,
}

impl FakeLauncher {
    /// Locks the fake SDK.
    pub fn sdk(&self) -> std::sync::MutexGuard<'_, FakeSdk> {
        self.sdk.lock().unwrap()
    }

    /// Emits a deal of `quantity` at `price` with sequence `seq` at `ts`
    /// for trade `index` (the `deal` test driver).
    pub fn deal(&self, index: usize, quantity: i64, price: f64, seq: &str, ts: f64) {
        let mut sdk = self.sdk();
        let trade = &mut sdk.trades[index];
        trade.deal_quantity += quantity;
        trade.status = if trade.deal_quantity >= trade.quantity {
            "Filled".into()
        } else {
            "PartFilled".into()
        };
        let event = json!({
            "trade_id": trade.id,
            "exchange_seq": seq,
            "order_lot": trade.order_lot,
            "quantity": quantity,
            "price": price,
            "custom_field": trade.custom_field,
            "ts": ts,
        });
        let view = trade.view();
        sdk.emit(&json!({"type": "order", "state": "SDEAL", "event": event, "trade": view}));
    }

    /// Emits session event `code` with `info`.
    pub fn session_event(&self, code: i64, info: &str) {
        self.sdk().emit(&json!({
            "type": "session",
            "resp_code": 0,
            "event_code": code,
            "info": info,
            "event": "event",
        }));
    }

    /// Sets the status of trade `index` (as an exchange would, unseen).
    pub fn set_status(&self, index: usize, status: &str, deal_quantity: i64) {
        let mut sdk = self.sdk();
        sdk.trades[index].status = status.into();
        sdk.trades[index].deal_quantity = deal_quantity;
    }
}

impl FakeSdk {
    /// Writes one protocol line to the live sidecar's output.
    fn emit(&self, message: &Value) {
        if let Some(output) = &self.output {
            let mut line = message.to_string();
            line.push('\n');
            let _ = output.lock().unwrap().write_all(line.as_bytes());
        }
    }

    /// Emits an order event of `trade` for `op_type` with `code` and `message`.
    fn order_event(&self, trade: &FakeTrade, op_type: &str, code: &str, message: &str) {
        self.emit(&json!({
            "type": "order",
            "state": "SORDER",
            "event": {
                "operation": {"op_type": op_type, "op_code": code, "op_msg": message},
                "order": {"id": trade.id, "custom_field": trade.custom_field, "order_lot": trade.order_lot},
                "status": {"id": trade.id},
                "contract": {"code": trade.code},
            },
            "trade": trade.view(),
        }));
    }

    /// Answers one request; `Err` carries the error type name.
    fn handle(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        if !self.sdk_available {
            return Err("ImportError".into());
        }
        let trade_index = |sdk: &Self| -> Result<usize, String> {
            let id = params["trade_id"].as_str().unwrap_or_default();
            sdk.trades
                .iter()
                .position(|t| t.id == id)
                .ok_or_else(|| "UnknownTrade".to_owned())
        };
        match method {
            "client" => {
                self.simulation = params["simulation"].as_bool();
                Ok(Value::Null)
            }
            "login" => {
                self.calls.push("login".into());
                if self.login_failures > 0 {
                    self.login_failures -= 1;
                    return Err("ConnectionError".into());
                }
                if let Some(error) = self.login_error.take() {
                    return Err(error);
                }
                Ok(Value::Null)
            }
            "activate_ca" => {
                self.calls.push("activate_ca".into());
                self.ca.clone().map(Value::Bool)
            }
            "logout" => {
                self.calls.push("logout".into());
                Ok(Value::Null)
            }
            "list_accounts" => Ok(Value::Array(
                self.accounts
                    .iter()
                    .map(|(t, b, a, s)| json!({"account_type": t, "broker_id": b, "account_id": a, "signed": s}))
                    .collect(),
            )),
            "contract" => {
                let code = params["code"].as_str().unwrap_or_default();
                let group = params["group"].as_str();
                Ok(self
                    .contracts
                    .iter()
                    .find(|(c, e, _)| c == code && group.is_none_or(|g| g == e))
                    .map_or(Value::Null, |(c, e, u)| json!({"code": c, "exchange": e, "unit": u})))
            }
            "place_order" => {
                self.calls.push("place_order".into());
                if let Some(error) = self.place_error.take() {
                    return Err(error);
                }
                let code = params["contract"]["code"].as_str().unwrap_or_default().to_owned();
                let exchange = self
                    .contracts
                    .iter()
                    .find(|(c, _, _)| *c == code)
                    .map(|(_, e, _)| e.clone())
                    .unwrap_or_default();
                let order = &params["order"];
                let mut trade = FakeTrade {
                    id: format!("t{:04}", self.trades.len() + 1),
                    code,
                    exchange,
                    action: order["action"].as_str().unwrap_or_default().into(),
                    price: order["price"].as_f64().unwrap_or(0.0),
                    quantity: order["quantity"].as_i64().unwrap_or(0),
                    order_lot: order["order_lot"].as_str().unwrap_or_default().into(),
                    custom_field: order["custom_field"].as_str().unwrap_or_default().into(),
                    status: "PendingSubmit".into(),
                    msg: String::new(),
                    deal_quantity: 0,
                };
                if let Some(message) = self.reject_next.take() {
                    trade.status = "Failed".into();
                    trade.msg.clone_from(&message);
                    self.order_event(&trade, "New", "88", &message);
                } else {
                    trade.status = "Submitted".into();
                    self.order_event(&trade, "New", "00", "");
                }
                let view = trade.view();
                self.trades.push(trade);
                Ok(view)
            }
            "cancel_order" => {
                self.calls.push("cancel_order".into());
                let index = trade_index(self)?;
                match self.cancel_mode.as_str() {
                    "ok" => {
                        self.trades[index].status = "Cancelled".into();
                        let trade = self.trades[index].clone();
                        self.order_event(&trade, "Cancel", "00", "");
                    }
                    "fail" => {
                        let trade = self.trades[index].clone();
                        self.order_event(&trade, "Cancel", "99", "already filled");
                    }
                    _ => {}
                }
                Ok(self.trades[index].view())
            }
            "update_order" => {
                self.calls.push("update_order".into());
                let index = trade_index(self)?;
                if let Some(price) = params["price"].as_f64() {
                    self.trades[index].price = price;
                    let trade = self.trades[index].clone();
                    match self.update_failure.clone() {
                        Some(message) => self.order_event(&trade, "UpdatePrice", "77", &message),
                        None => self.order_event(&trade, "UpdatePrice", "00", ""),
                    }
                }
                if let Some(qty) = params["qty"].as_i64() {
                    self.trades[index].quantity = qty;
                    let trade = self.trades[index].clone();
                    self.order_event(&trade, "UpdateQty", "00", "");
                }
                Ok(self.trades[index].view())
            }
            "update_status" => {
                self.calls.push("update_status".into());
                Ok(Value::Null)
            }
            "list_trades" => Ok(Value::Array(self.trades.iter().map(FakeTrade::view).collect())),
            "list_positions" => {
                self.calls.push("list_positions:Share".into());
                Ok(Value::Array(
                    self.positions
                        .iter()
                        .map(|(c, d, q, p, l)| json!({"code": c, "direction": d, "quantity": q, "price": p, "last_price": l}))
                        .collect(),
                ))
            }
            "account_balance" => {
                self.calls.push("account_balance".into());
                Ok(json!({"acc_balance": self.balance}))
            }
            "settlements" => {
                self.calls.push("settlements".into());
                Ok(Value::Array(
                    self.settlements
                        .iter()
                        .map(|(t1, t2)| json!({"t1_money": t1, "t2_money": t2}))
                        .collect(),
                ))
            }
            "trading_limits" => {
                self.calls.push("trading_limits".into());
                Ok(json!({"trading_available": self.limit}))
            }
            _ => Err("UnknownMethod".into()),
        }
    }
}

impl Launcher for FakeLauncher {
    /// Starts a fake sidecar thread on in-memory pipes.
    fn launch(&self) -> std::io::Result<Pipes> {
        let (to_sidecar, requests) = pipe();
        let (output, from_sidecar) = pipe();
        let output = Arc::new(Mutex::new(output));
        {
            let mut sdk = self.sdk();
            sdk.launches += 1;
            sdk.output = Some(Arc::clone(&output));
            let hello = json!({
                "type": "hello",
                "protocol": sdk.protocol,
                "sdk_available": sdk.sdk_available,
                "sdk_version": "fake",
            });
            sdk.emit(&hello);
        }
        let shared = Arc::clone(&self.sdk);
        std::thread::spawn(move || {
            for line in BufReader::new(requests).lines() {
                let Ok(line) = line else {
                    break;
                };
                let Ok(request) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let mut sdk = shared.lock().unwrap();
                let id = request["id"].clone();
                let method = request["method"].as_str().unwrap_or_default().to_owned();
                let answer = match sdk.handle(&method, &request["params"]) {
                    Ok(result) => json!({"type": "result", "id": id, "ok": true, "result": result}),
                    Err(name) => {
                        json!({"type": "result", "id": id, "ok": false, "error": {"type": name}})
                    }
                };
                sdk.emit(&answer);
            }
            // End of input: the sidecar exits and its output closes.
            let mut sdk = shared.lock().unwrap();
            if sdk.output.as_ref().is_some_and(|o| Arc::ptr_eq(o, &output)) {
                sdk.output = None;
            }
        });
        Ok(Pipes {
            input: Box::new(to_sidecar),
            output: Box::new(from_sidecar),
            diagnostics: None,
            child: None,
        })
    }
}
