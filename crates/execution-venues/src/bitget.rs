// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Bitget USDT-M futures trading adapter, Unified Trading Account API v3
//! (port of `bitget.py`).
//!
//! Protocol facts (Bitget docs, read 2026-11-23, sources cited in the
//! Python module):
//!
//! * REST `https://api.bitget.com`; demo trading uses the same host with
//!   the header `paptrading: 1` and a demo key; private WebSocket
//!   `wss://ws.bitget.com/v3/ws/private` (demo `wss://wspap.bitget.com`).
//! * `ACCESS-SIGN` = Base64(HMAC-SHA256(secret, timestamp + METHOD +
//!   requestPath [+ "?" + query] + body)) with `ACCESS-KEY`,
//!   `ACCESS-TIMESTAMP` (ms) and `ACCESS-PASSPHRASE`; queries are signed
//!   unencoded. The WebSocket login signs `timestamp(seconds) + "GET" +
//!   "/user/verify"`.
//! * Limits: trading 10 req/s and queries 20 req/s per UID; 6000 per IP
//!   per minute.
//! * `GET /api/v3/account/settings` reports `accountMode` and `holdMode`;
//!   a Classic account gets `25245`.
//! * `clientOid` holds at most 32 characters; stop orders are trigger
//!   strategy orders.
//!
//! Joseph trades UTA accounts in one-way mode only.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use joseph_execution_core::enums::{
    MarginMode, OrderSide, OrderState, OrderType, PriceBasis, TimeInForce,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};
use rust_decimal::Decimal;
use serde_json::Value;

use crate::catalog;
use crate::errors;
use crate::http::{Request, VenueHttp, parse_json};
use crate::live::{SessionBase, VenueContext, VenueDeps, VenueProtocol, VenueSession, resync};
use crate::log;
use crate::pyjson::{self, Json, get, py_str, truthy};
use crate::ratelimit::{Budget, WindowLimiter};
use crate::signing;
use crate::wire;
use crate::ws::{Frame, StreamDriver, StreamSettings, StreamUpdate, WsConnection};

/// Venue code.
pub const VENUE: &str = "bitget";
/// Product category of USDT-M perpetuals.
pub const CATEGORY: &str = "USDT-FUTURES";
/// REST host (live and demo).
pub const REST_URL: &str = "https://api.bitget.com";
/// Live private stream.
pub const WS_URL: &str = "wss://ws.bitget.com/v3/ws/private";
/// Demo private stream.
pub const DEMO_WS_URL: &str = "wss://wspap.bitget.com/v3/ws/private";
/// `code` of every successful answer.
const OK: &str = "00000";
/// Margin errors.
const MARGIN: &[&str] = &[
    "25202", "25203", "12001", "43012", "40754", "40798", "40800",
];
/// Permission errors.
const PERMISSION: &[&str] = &[
    "40006", "40009", "40012", "40014", "40018", "40036", "40037", "40038", "25245", "22030",
    "40110",
];
/// Throttling errors.
const RATE: &[&str] = &["429", "25004", "40500", "30006", "30007"];
/// Unknown-outcome errors.
const UNKNOWN: &[&str] = &["40010", "40725", "45001"];
/// Unknown-order errors.
const NOT_FOUND: &[&str] = &["25204", "43001", "22001", "43025"];
/// Duplicate client id errors.
const DUPLICATE: &[&str] = &["25212", "45034", "43118"];
/// Stream topics subscribed after login.
const TOPICS: [&str; 4] = ["order", "fill", "position", "account"];

/// Returns the documented per-UID budgets: `trade` (10/s), `query`
/// (20/s) and `ip` (6000 per minute).
pub fn budgets() -> Vec<Budget> {
    vec![
        Budget::new("trade", 10, 1.0),
        Budget::new("query", 20, 1.0),
        Budget::new("ip", 6_000, 60.0),
    ]
}

/// Maps a Bitget error answer (`status`, `payload`) to a domain error.
///
/// Codes in the unknown set and HTTP 5xx mean the outcome is unknown;
/// `40008` (timestamp out of range) means the request was not executed.
pub fn map_error(status: u16, payload: &Value) -> ExecutionError {
    let mut code = status.to_string();
    let mut message = pyjson::head(&py_str(Some(payload)), 200);
    if pyjson::is_mapping(payload) {
        code = pyjson::str_field(payload, "code", &status.to_string());
        message = pyjson::head(&pyjson::str_field(payload, "msg", ""), 200);
    }
    let text = format!("{message} ({code})");
    let vc = Some(code.as_str());
    let is = |set: &[&str]| set.contains(&code.as_str());
    if is(UNKNOWN) || status >= 500 {
        return errors::timeout(format!(
            "bitget could not confirm the request ({code}); outcome unknown"
        ));
    }
    if is(MARGIN) {
        return errors::insufficient_margin(&text, VENUE, vc);
    }
    if code == "25245" {
        return errors::venue_permission(
            "permission missing: this is a Classic account; Joseph trades Bitget Unified \
             Trading Accounts (upgrade the account to UTA)",
            VENUE,
            vc,
        );
    }
    if is(PERMISSION) || matches!(status, 401 | 403) {
        return errors::venue_permission(
            &format!(
                "permission missing: the API key, passphrase, IP whitelist or UTA trade \
                 permission was refused ({text})"
            ),
            VENUE,
            vc,
        );
    }
    if is(RATE) {
        return errors::rate_limited(format!("bitget throttled: {text}"), None);
    }
    if code == "40008" {
        return errors::unavailable(format!(
            "bitget rejected the request timestamp ({text}); not executed"
        ));
    }
    if is(NOT_FOUND) {
        return errors::order_rejected(&text, VENUE, vc, ErrorCode::NotFound);
    }
    if is(DUPLICATE) {
        return errors::order_rejected(&text, VENUE, vc, ErrorCode::Conflict);
    }
    errors::order_rejected(&text, VENUE, vc, ErrorCode::ValidationFailed)
}

/// Computes `ACCESS-SIGN`: Base64 HMAC-SHA256 under `secret` of
/// `timestamp`, `method`, `path` (with `?query`) and `body` concatenated.
pub fn sign(secret: &str, timestamp: &str, method: &str, path: &str, body: &str) -> String {
    signing::hmac_sha256_b64(secret, &format!("{timestamp}{method}{path}{body}"))
}

/// Maps a Bitget `orderStatus` to an OMS state.
fn order_status(status: &str) -> OrderState {
    match status {
        "partially_filled" => OrderState::PartiallyFilled,
        "filled" => OrderState::Filled,
        "cancelled" | "canceled" => OrderState::Canceled,
        _ => OrderState::Acknowledged,
    }
}

/// Maps a trigger order `status` to an OMS state.
fn trigger_status(status: &str) -> OrderState {
    match status {
        "failed" => OrderState::Rejected,
        "cancelled" => OrderState::Canceled,
        _ => OrderState::Acknowledged,
    }
}

/// Returns Bitget's `timeInForce` of `tif`, `None` when undocumented.
fn tif_code(tif: TimeInForce) -> Option<&'static str> {
    match tif {
        TimeInForce::Gtc => Some("gtc"),
        TimeInForce::Ioc => Some("ioc"),
        TimeInForce::Fok => Some("fok"),
        TimeInForce::PostOnly => Some("post_only"),
        _ => None,
    }
}

/// Returns `str(value or "")` (Python).
fn str_or_empty(value: Option<&Value>) -> String {
    if truthy(value) {
        py_str(value)
    } else {
        String::new()
    }
}

/// Returns the rows of `(data or {}).get("list", [])`.
///
/// # Errors
///
/// `INTERNAL` where Python raises (a truthy non-object, a non-list).
fn list_rows(data: &Value) -> PortResult<&[Value]> {
    if !truthy(Some(data)) {
        return Ok(&[]);
    }
    if !pyjson::is_mapping(data) {
        return Err(errors::bad_payload(VENUE, "expected an object"));
    }
    match get(data, "list") {
        None => Ok(&[]),
        Some(rows) => pyjson::items(rows, VENUE),
    }
}

/// Returns the rows of `data.get("list", []) if Mapping else data`, then
/// `rows or []`.
///
/// # Errors
///
/// `INTERNAL` for a truthy non-list.
fn list_or_rows(data: &Value) -> PortResult<&[Value]> {
    if pyjson::is_mapping(data) {
        return match get(data, "list") {
            None => Ok(&[]),
            Some(rows) => pyjson::items_or_empty(Some(rows), VENUE),
        };
    }
    pyjson::items_or_empty(Some(data), VENUE)
}

/// Mutable per-account Bitget state.
#[derive(Debug, Default)]
pub struct BitgetState {
    /// Venue order id to client id.
    pub order_ids: HashMap<String, String>,
    /// Joseph client id to venue `clientOid`.
    pub venue_ids: HashMap<String, String>,
    /// Client ids placed as trigger (strategy) orders.
    pub triggers: HashSet<String>,
    /// Leverage set per `(symbol, marginMode, posSide)`; `posSide` is empty
    /// for cross margin. Isolated margin keeps one leverage per position
    /// side, so each side is set once.
    pub configured: HashMap<(String, String, String), String>,
}

/// Per-account Bitget session.
#[derive(Debug)]
pub struct BitgetSession {
    /// Shared session part.
    base: SessionBase,
    /// Per-UID limiter.
    limiter: Arc<WindowLimiter>,
    /// Mutable state.
    state: Mutex<BitgetState>,
}

impl VenueSession for BitgetSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

impl BitgetSession {
    /// Locks the mutable state.
    pub fn state(&self) -> MutexGuard<'_, BitgetState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Maps a venue `clientOid` (`venue_id`) and `orderId` (`oid`) back to
    /// a client id (the venue id when unknown, empty when both are
    /// missing), remembering the mapping.
    ///
    /// The `clientOid` wins when the venue sends one, because one `orderId`
    /// may carry rows of different client ids; the `orderId` mapping only
    /// fills in a missing `clientOid`.
    fn cid(&self, venue_id: &str, oid: Option<&Value>) -> String {
        let present = oid.is_some_and(|v| !v.is_null() && v.as_str() != Some(""));
        let key = py_str(oid);
        let mut state = self.state();
        if venue_id.is_empty() {
            return if present {
                state.order_ids.get(&key).cloned().unwrap_or_default()
            } else {
                String::new()
            };
        }
        let cid = wire::client_id_of_compact(venue_id)
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| venue_id.to_owned());
        if present {
            state.order_ids.entry(key).or_insert_with(|| cid.clone());
        }
        cid
    }

    /// Returns (and remembers) the `clientOid` used for client id `cid`.
    fn venue_id(&self, cid: &str) -> String {
        let mut state = self.state();
        let venue_id = state
            .venue_ids
            .get(cid)
            .filter(|v| !v.is_empty())
            .cloned()
            .unwrap_or_else(|| wire::compact_id_of(cid));
        state.venue_ids.insert(cid.to_owned(), venue_id.clone());
        venue_id
    }

    /// Converts an order object `row` (REST or WS push).
    fn order_state(&self, row: &Value) -> PortResult<VenueOrderState> {
        let status = order_status(&py_str(get(row, "orderStatus")));
        let reason = pyjson::text_or_none(get(row, "cancelReason"));
        let client_order_id = self.cid(&str_or_empty(get(row, "clientOid")), get(row, "orderId"));
        let exchange = str_or_empty(get(row, "orderId"));
        Ok(VenueOrderState {
            client_order_id,
            exchange_order_id: (!exchange.is_empty()).then_some(exchange),
            status,
            filled_base: wire::dec(get(row, "cumExecQty"))?,
            reason,
            ts_ms: pyjson::int_or_zero_value(
                pyjson::first_truthy(&[get(row, "updatedTime"), get(row, "createdTime")]),
                VENUE,
            )?,
        })
    }

    /// Converts a trigger (strategy) order object `row`.
    fn trigger_state(&self, row: &Value) -> PortResult<VenueOrderState> {
        let cid = self.cid(&str_or_empty(get(row, "clientOid")), None);
        self.state().triggers.insert(cid.clone());
        Ok(VenueOrderState {
            client_order_id: cid,
            exchange_order_id: Some(format!("trigger:{}", py_str(get(row, "orderId")))),
            status: trigger_status(&py_str(get(row, "status"))),
            filled_base: Decimal::ZERO,
            reason: None,
            ts_ms: pyjson::int_or_zero_value(
                pyjson::first_truthy(&[get(row, "updatedTime"), get(row, "createdTime")]),
                VENUE,
            )?,
        })
    }

    /// Converts a fill `row` (REST `fills` or the `fill` topic); the fee
    /// is positive when paid.
    fn fill(&self, row: &Value) -> PortResult<VenueFill> {
        let empty = Value::Object(serde_json::Map::new());
        let detail = match get(row, "feeDetail") {
            Some(list) if truthy(Some(list)) => {
                let first = pyjson::items(list, VENUE)?
                    .first()
                    .ok_or_else(|| errors::bad_payload(VENUE, "empty feeDetail"))?;
                if truthy(Some(first)) {
                    first.clone()
                } else {
                    empty
                }
            }
            _ => empty,
        };
        let exchange_fill_id = py_str(get(row, "execId"));
        let client_order_id = self.cid(&str_or_empty(get(row, "clientOid")), get(row, "orderId"));
        Ok(VenueFill {
            exchange_fill_id,
            client_order_id,
            price: wire::dec(get(row, "execPrice"))?,
            quantity_base: wire::dec(get(row, "execQty"))?,
            fee: wire::dec(get(&detail, "fee"))?.abs(),
            fee_asset: pyjson::first_truthy(&[get(&detail, "feeCoin")])
                .map_or_else(|| "USDT".to_owned(), |v| py_str(Some(v))),
            liquidity: if get(row, "tradeScope").and_then(Value::as_str) == Some("maker") {
                "maker"
            } else {
                "taker"
            }
            .to_owned(),
            ts_ms: pyjson::int_or_zero_value(
                pyjson::first_truthy(&[get(row, "execTime"), get(row, "createdTime")]),
                VENUE,
            )?,
        })
    }
}

/// Locks `mutex`, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Bitget UTA USDT-M futures over REST v3 and the v3 private stream.
pub struct Bitget {
    /// Adapter context.
    ctx: VenueContext,
    /// REST host.
    rest_url: String,
    /// Private stream URLs: live, demo.
    ws_urls: [String; 2],
    /// REST client (one host for live and demo).
    client: Mutex<Option<Arc<VenueHttp>>>,
}

impl std::fmt::Debug for Bitget {
    /// Writes the venue only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bitget")
    }
}

impl Bitget {
    /// Returns the protocol over `deps` (`urls` accepts `rest_url`,
    /// `ws_url` and `demo_ws_url`).
    pub fn new(deps: VenueDeps) -> Self {
        let documented =
            catalog::documented(VENUE).unwrap_or_else(|| unreachable!("bitget is documented"));
        let ctx = VenueContext::new(documented, deps);
        let rest_url = ctx.url("rest_url", REST_URL);
        let ws_urls = [
            ctx.url("ws_url", WS_URL),
            ctx.url("demo_ws_url", DEMO_WS_URL),
        ];
        Self {
            ctx,
            rest_url,
            ws_urls,
            client: Mutex::new(None),
        }
    }

    /// Returns the REST client; its own budget covers public endpoints
    /// only (signed requests use the session's per-UID limiter).
    fn client(&self) -> PortResult<Arc<VenueHttp>> {
        let mut client = lock(&self.client);
        if let Some(http) = client.as_ref() {
            return Ok(Arc::clone(http));
        }
        let limiter = self.ctx.limiter(
            vec![Budget::new("public", 20, 1.0)],
            self.ctx.options().max_rate_wait_s,
        );
        let http = Arc::new(self.ctx.http(&self.rest_url, limiter)?);
        *client = Some(Arc::clone(&http));
        Ok(http)
    }

    /// Sends a signed request and unwraps `data` of a `00000` answer.
    ///
    /// The query is the sorted `params` joined unencoded (refused before
    /// signing when a parameter needs encoding), the `body` compact JSON;
    /// `ACCESS-SIGN` covers the millisecond timestamp, method, path with
    /// query and body; demo trading adds `paptrading: 1`. `trade` requests
    /// count against the 10/s trading budget.
    async fn private(
        &self,
        session: &BitgetSession,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        body: Option<&Json>,
        trade: bool,
    ) -> PortResult<Value> {
        let mut sorted: Vec<(&str, String)> = params.to_vec();
        sorted.sort();
        let query = signing::plain_query(VENUE, &sorted)?;
        let raw = body.map_or_else(String::new, Json::compact);
        let timestamp = self.ctx.now_ms().to_string();
        let target = if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{query}")
        };
        let creds = &session.base.credentials;
        let mut headers = vec![
            ("ACCESS-KEY", creds.get("api_key")),
            (
                "ACCESS-SIGN",
                sign(&creds.get("api_secret"), &timestamp, method, &target, &raw),
            ),
            ("ACCESS-TIMESTAMP", timestamp.clone()),
            ("ACCESS-PASSPHRASE", creds.get("passphrase")),
            ("Content-Type", "application/json".to_owned()),
            ("locale", "en-US".to_owned()),
        ];
        if session.base.sandbox {
            headers.push(("paptrading", "1".to_owned()));
        }
        let costs: &[(&str, u64)] = if trade {
            &[("trade", 1), ("ip", 1)]
        } else {
            &[("query", 1), ("ip", 1)]
        };
        session.limiter.acquire(costs).await?;
        let reply = self
            .client()?
            .request(Request {
                method,
                path,
                query: &query,
                body: body.map(|_| raw.as_str()),
                headers: &headers,
                costs: &[("public", 0)],
                ..Request::default()
            })
            .await?;
        let payload = reply.payload;
        if reply.status == 200
            && pyjson::is_mapping(&payload)
            && py_str(get(&payload, "code")) == OK
        {
            return Ok(get(&payload, "data").cloned().unwrap_or(Value::Null));
        }
        Err(map_error(reply.status, &payload))
    }

    /// Sends a signed GET with `params`.
    async fn query_get(
        &self,
        session: &BitgetSession,
        path: &str,
        params: &[(&str, String)],
    ) -> PortResult<Value> {
        self.private(session, "GET", path, params, None, false)
            .await
    }

    /// Sends a signed trading POST with `body`.
    async fn post(&self, session: &BitgetSession, path: &str, body: &Json) -> PortResult<Value> {
        self.private(session, "POST", path, &[], Some(body), true)
            .await
    }

    /// Whether client id `cid` was placed as a trigger order (local or OMS
    /// record, else a `-sl` protective leg).
    fn is_trigger(&self, session: &BitgetSession, cid: &str) -> bool {
        if session.state().triggers.contains(cid) {
            return true;
        }
        match self.ctx.directory().find(&session.base.account_id, cid) {
            Some(known) => matches!(
                known.order_type,
                OrderType::StopMarket | OrderType::StopLimit
            ),
            None => cid.ends_with("-sl"),
        }
    }

    /// Sets leverage of `request` on `symbol` before an opening order
    /// (`account/set-leverage`), once per setting.
    async fn configure(
        &self,
        session: &BitgetSession,
        symbol: &str,
        request: &VenueOrderRequest,
    ) -> PortResult<()> {
        if request.reduce_only {
            return Ok(());
        }
        let mode = if request.margin_mode == MarginMode::Isolated {
            "isolated"
        } else {
            "crossed"
        };
        let leverage = wire::text(request.leverage);
        let pos_side = match (mode, request.side) {
            ("isolated", OrderSide::Buy) => "long",
            ("isolated", _) => "short",
            _ => "",
        };
        let key = (symbol.to_owned(), mode.to_owned(), pos_side.to_owned());
        if session.state().configured.get(&key) == Some(&leverage) {
            return Ok(());
        }
        let mut body = Json::obj([
            ("category", Json::str(CATEGORY)),
            ("symbol", Json::str(symbol)),
            ("leverage", Json::str(leverage.clone())),
            ("marginMode", Json::str(mode)),
        ]);
        if !pos_side.is_empty() {
            body.set("posSide", Json::str(pos_side));
        }
        self.post(session, "/api/v3/account/set-leverage", &body)
            .await?;
        session.state().configured.insert(key, leverage);
        Ok(())
    }

    /// Parses one private v3 `frame` of `session` (`pong` and acks give
    /// nothing).
    ///
    /// # Errors
    ///
    /// Unparsable frames (counted and skipped by the stream).
    pub fn parse(&self, session: &BitgetSession, frame: Frame) -> PortResult<Vec<StreamUpdate>> {
        let text = frame.into_text()?;
        if text == "pong" {
            return Ok(Vec::new());
        }
        let message = parse_json(&text).map_err(|_| errors::bad_payload(VENUE, "frame"))?;
        if !pyjson::is_mapping(&message) || get(&message, "data").is_none() {
            if get(&message, "event").and_then(Value::as_str) == Some("error") {
                log::warn(&format!(
                    "bitget stream error {}",
                    py_str(get(&message, "code"))
                ));
            }
            return Ok(Vec::new());
        }
        let arg = get(&message, "arg").filter(|a| truthy(Some(a)));
        let topic = match arg {
            None => "None".to_owned(),
            Some(arg) if pyjson::is_mapping(arg) => py_str(get(arg, "topic")),
            Some(_) => return Err(errors::bad_payload(VENUE, "arg")),
        };
        let rows = pyjson::items_or_empty(get(&message, "data"), VENUE)?;
        let category = |row: &Value| match get(row, "category") {
            None => String::new(),
            present => py_str(present),
        };
        let mut updates = Vec::new();
        for row in rows {
            match topic.as_str() {
                "order" => {
                    if category(row).to_uppercase() != CATEGORY {
                        continue;
                    }
                    updates.push(StreamUpdate::order(session.order_state(row)?));
                }
                "fill" => {
                    if category(row).to_uppercase() != CATEGORY {
                        continue;
                    }
                    updates.push(StreamUpdate::fill(session.fill(row)?));
                }
                "position" => {
                    let mut qty = wire::dec(get(row, "total"))?;
                    if get(row, "posSide").and_then(Value::as_str) == Some("short") {
                        qty = -qty;
                    }
                    let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
                    updates.push(StreamUpdate::position(VenuePosition {
                        instrument_id: self.ctx.instrument(&symbol),
                        signed_qty: qty,
                        entry_price: wire::opt_dec(get(row, "avgPrice"))?,
                        unmanaged_note: None,
                    }));
                }
                "account" => {
                    let equity = wire::dec(get(row, "accountEquity"))?;
                    let effective = if truthy(get(row, "effEquity")) {
                        wire::dec(get(row, "effEquity"))?
                    } else {
                        equity
                    };
                    updates.push(StreamUpdate::balance(VenueAccountSnapshot {
                        equity,
                        available_margin: Decimal::ZERO
                            .max(effective - wire::dec(get(row, "imr"))?),
                        currency: "USD".to_owned(),
                        ts_ms: pyjson::int_field(&message, "ts", 0, VENUE)?,
                        settled_cash: None,
                        unsettled_cash: None,
                    }));
                }
                _ => {}
            }
        }
        Ok(updates)
    }
}

impl VenueProtocol for Bitget {
    type Session = BitgetSession;
    const REQUIRED_FIELDS: &'static [&'static str] = &["api_key", "api_secret", "passphrase"];
    const SANDBOX_NAME: Option<&'static str> = Some("Bitget demo trading (paptrading)");

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds a session with its own per-UID limiter.
    fn new_session(&self, base: SessionBase) -> BitgetSession {
        BitgetSession {
            base,
            limiter: self
                .ctx
                .limiter(budgets(), self.ctx.options().max_rate_wait_s),
            state: Mutex::new(BitgetState::default()),
        }
    }

    /// Checks `GET /api/v3/market/time` (one host for live and demo).
    async fn probe_health(&self, _sandbox: bool) -> PortResult<()> {
        let reply = self
            .client()?
            .request(Request {
                method: "GET",
                path: "/api/v3/market/time",
                costs: &[("public", 1)],
                ..Request::default()
            })
            .await?;
        let payload = reply.payload;
        if reply.status == 200
            && pyjson::is_mapping(&payload)
            && py_str(get(&payload, "code")) == OK
        {
            return Ok(());
        }
        Err(map_error(reply.status, &payload))
    }

    /// Checks `GET /api/v3/account/settings` (UTA, one-way mode) and
    /// learns the configured leverage per symbol.
    async fn probe_permissions(&self, session: &BitgetSession) -> PortResult<Vec<String>> {
        let settings = self
            .query_get(session, "/api/v3/account/settings", &[])
            .await?;
        if !pyjson::is_mapping(&settings) {
            return Err(errors::bad_payload(VENUE, "settings"));
        }
        let mode = pyjson::str_field(&settings, "accountMode", "");
        if matches!(mode.as_str(), "upgrading" | "switching") {
            return Err(ExecutionError::new(
                ErrorCode::VenueUnavailable,
                format!("the Bitget account is {mode}; retry when it finishes"),
            ));
        }
        if get(&settings, "holdMode").and_then(Value::as_str) != Some("one_way_mode") {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "the Bitget account uses hedge mode; switch to one-way mode to trade with Joseph",
            ));
        }
        // The settings carry one leverage per symbol; under isolated margin
        // the two position sides may differ, so only the cross leverage is
        // known from them.
        for row in pyjson::items_or_empty(get(&settings, "symbolConfigList"), VENUE)? {
            if get(row, "category").and_then(Value::as_str) == Some(CATEGORY)
                && get(row, "marginMode").and_then(Value::as_str) == Some("crossed")
            {
                let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
                session.state().configured.insert(
                    (symbol, "crossed".to_owned(), String::new()),
                    py_str(get(row, "leverage")),
                );
            }
        }
        let shown = if mode.is_empty() { "unified" } else { &mode };
        Ok(vec![
            format!("Unified Trading Account ({shown}), one-way mode (verified)."),
            "Stop orders are Bitget trigger (strategy) orders.".to_owned(),
        ])
    }

    /// Reads `GET /api/v3/account/assets`; available margin is effective
    /// equity minus the initial margin requirement.
    async fn snapshot(&self, session: &BitgetSession) -> PortResult<VenueAccountSnapshot> {
        let data = self
            .query_get(session, "/api/v3/account/assets", &[])
            .await?;
        if !pyjson::is_mapping(&data) {
            return Err(errors::bad_payload(VENUE, "assets"));
        }
        let equity = wire::dec(get(&data, "accountEquity"))?;
        let effective = wire::dec(pyjson::first_truthy(&[
            get(&data, "effEquity"),
            get(&data, "accountEquity"),
        ]))?;
        Ok(VenueAccountSnapshot {
            equity,
            available_margin: Decimal::ZERO.max(effective - wire::dec(get(&data, "imr"))?),
            currency: "USD".to_owned(),
            ts_ms: self.ctx.now_ms(),
            settled_cash: None,
            unsettled_cash: None,
        })
    }

    /// Reads unfilled orders and pending trigger orders.
    async fn open_orders(&self, session: &BitgetSession) -> PortResult<Vec<VenueOrderState>> {
        let data = self
            .query_get(
                session,
                "/api/v3/trade/unfilled-orders",
                &[
                    ("category", CATEGORY.to_owned()),
                    ("limit", "100".to_owned()),
                ],
            )
            .await?;
        let mut result = Vec::new();
        for row in list_rows(&data)? {
            result.push(session.order_state(row)?);
        }
        let triggers = self
            .query_get(
                session,
                "/api/v3/trade/unfilled-strategy-orders",
                &[("category", CATEGORY.to_owned())],
            )
            .await?;
        for row in list_or_rows(&triggers)? {
            result.push(session.trigger_state(row)?);
        }
        Ok(result)
    }

    /// Reads `GET /api/v3/position/current-position` (`short` is
    /// negative).
    async fn positions(&self, session: &BitgetSession) -> PortResult<Vec<VenuePosition>> {
        let data = self
            .query_get(
                session,
                "/api/v3/position/current-position",
                &[("category", CATEGORY.to_owned())],
            )
            .await?;
        let mut result = Vec::new();
        for row in list_rows(&data)? {
            let mut qty = wire::dec(get(row, "total"))?;
            if qty.is_zero() {
                continue;
            }
            if get(row, "posSide").and_then(Value::as_str) == Some("short") {
                qty = -qty;
            }
            let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
            result.push(VenuePosition {
                instrument_id: self.ctx.instrument(&symbol),
                signed_qty: qty,
                entry_price: wire::opt_dec(get(row, "avgPrice"))?,
                unmanaged_note: None,
            });
        }
        Ok(result)
    }

    /// Reads `GET /api/v3/trade/fills` in cursor pages of 100 (at most ten
    /// pages) within the 30-day window.
    async fn fills(&self, session: &BitgetSession, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        // Bitget keeps 30 days of fills; one day of margin keeps startTime
        // inside the window.
        let start = since_ms.max(self.ctx.now_ms() - 29 * 86_400_000);
        let mut fills = Vec::new();
        let mut cursor = String::new();
        for _ in 0..10 {
            let mut params = vec![
                ("category", CATEGORY.to_owned()),
                ("startTime", start.to_string()),
                ("limit", "100".to_owned()),
            ];
            if !cursor.is_empty() {
                params.push(("cursor", cursor.clone()));
            }
            let data = self
                .query_get(session, "/api/v3/trade/fills", &params)
                .await?;
            let rows = list_rows(&data)?;
            for row in rows {
                fills.push(session.fill(row)?);
            }
            cursor = if truthy(Some(&data)) {
                str_or_empty(get(&data, "cursor"))
            } else {
                String::new()
            };
            if rows.len() < 100 || cursor.is_empty() {
                break;
            }
        }
        fills.sort_by_key(|f| f.ts_ms);
        Ok(fills)
    }

    /// Places `place-order` or a trigger `place-strategy-order`; a
    /// duplicate client id resolves to the existing order.
    async fn submit(
        &self,
        session: &BitgetSession,
        request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        let symbol = self.ctx.symbol(&request.instrument_id)?;
        let kind = request.order_type;
        if kind == OrderType::Market && request.time_in_force == TimeInForce::PostOnly {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "post-only market orders are not possible",
            ));
        }
        self.configure(session, &symbol, request).await?;
        let cid = request.client_order_id.clone();
        let venue_id = session.venue_id(&cid);
        let side = if request.side == OrderSide::Buy {
            "buy"
        } else {
            "sell"
        };
        let margin = if request.margin_mode == MarginMode::Isolated {
            "isolated"
        } else {
            "crossed"
        };
        let mut body = Json::obj([
            ("category", Json::str(CATEGORY)),
            ("symbol", Json::str(symbol.clone())),
            ("qty", Json::str(wire::text(request.quantity_base))),
            ("side", Json::str(side)),
            ("clientOid", Json::str(venue_id)),
            ("marginMode", Json::str(margin)),
            (
                "reduceOnly",
                Json::str(if request.reduce_only { "yes" } else { "no" }),
            ),
        ]);
        let path = if matches!(kind, OrderType::StopMarket | OrderType::StopLimit) {
            let trigger = request
                .trigger_price
                .ok_or_else(|| missing("a trigger price"))?;
            body.set("type", Json::str("trigger"));
            body.set(
                "triggerBy",
                Json::str(if request.trigger_basis == Some(PriceBasis::Last) {
                    "market"
                } else {
                    "mark"
                }),
            );
            body.set("triggerPrice", Json::str(wire::text(trigger)));
            body.set(
                "triggerOrderType",
                Json::str(if kind == OrderType::StopMarket {
                    "market"
                } else {
                    "limit"
                }),
            );
            if kind == OrderType::StopLimit {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                body.set("triggerOrderPrice", Json::str(wire::text(price)));
            }
            session.state().triggers.insert(cid.clone());
            "/api/v3/trade/place-strategy-order"
        } else {
            body.set(
                "orderType",
                Json::str(if kind == OrderType::Market {
                    "market"
                } else {
                    "limit"
                }),
            );
            if kind == OrderType::Limit {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                let tif = tif_code(request.time_in_force).ok_or_else(|| {
                    ExecutionError::adapter_unavailable(
                        ErrorCode::UnsupportedOrderType,
                        "bitget has no such time in force",
                    )
                })?;
                body.set("price", Json::str(wire::text(price)));
                body.set("timeInForce", Json::str(tif));
            }
            "/api/v3/trade/place-order"
        };
        let data = match self.post(session, path, &body).await {
            Ok(data) => data,
            Err(err) if errors::is_order_rejected_with(&err, ErrorCode::Conflict) => {
                return match self.query(session, &cid).await? {
                    Some(existing) => Ok(VenueSubmitResult {
                        accepted: true,
                        state: existing,
                        fills: Vec::new(),
                    }),
                    None => Err(err),
                };
            }
            Err(err) => return Err(err),
        };
        let oid = if truthy(Some(&data)) {
            if !pyjson::is_mapping(&data) {
                return Err(errors::bad_payload(VENUE, "order answer"));
            }
            str_or_empty(get(&data, "orderId"))
        } else {
            String::new()
        };
        if !oid.is_empty() {
            session.state().order_ids.insert(oid.clone(), cid.clone());
        }
        let prefix = if path.ends_with("strategy-order") {
            "trigger:"
        } else {
            ""
        };
        Ok(VenueSubmitResult {
            accepted: true,
            state: VenueOrderState {
                client_order_id: cid,
                exchange_order_id: (!oid.is_empty()).then(|| format!("{prefix}{oid}")),
                status: OrderState::Acknowledged,
                filled_base: Decimal::ZERO,
                reason: None,
                ts_ms: self.ctx.now_ms(),
            },
            fills: Vec::new(),
        })
    }

    /// Cancels by clientOid (`cancel-order`/`cancel-strategy-order`) and
    /// re-reads the order; a still-working order is `CANCEL_PENDING`.
    async fn cancel(
        &self,
        session: &BitgetSession,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let venue_id = session.venue_id(client_order_id);
        if self.is_trigger(session, client_order_id) {
            let body = Json::obj([("clientOid", Json::str(venue_id))]);
            self.post(session, "/api/v3/trade/cancel-strategy-order", &body)
                .await?;
        } else {
            let body = Json::obj([
                ("category", Json::str(CATEGORY)),
                ("clientOid", Json::str(venue_id)),
            ]);
            self.post(session, "/api/v3/trade/cancel-order", &body)
                .await?;
        }
        match self.query(session, client_order_id).await? {
            None => Ok(VenueOrderState {
                client_order_id: client_order_id.to_owned(),
                exchange_order_id: None,
                status: OrderState::CancelPending,
                filled_base: Decimal::ZERO,
                reason: Some("cancel accepted by bitget".to_owned()),
                ts_ms: self.ctx.now_ms(),
            }),
            Some(mut state)
                if matches!(
                    state.status,
                    OrderState::Acknowledged | OrderState::PartiallyFilled
                ) =>
            {
                // Accepted but not processed yet: the stream reports the end.
                state.status = OrderState::CancelPending;
                state.reason = Some("cancel accepted".to_owned());
                Ok(state)
            }
            Some(state) => Ok(state),
        }
    }

    /// Modifies a limit order in place (`modify-order`) and re-reads it.
    async fn amend(
        &self,
        session: &BitgetSession,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        if trigger_price.is_some() || self.is_trigger(session, client_order_id) {
            return Err(errors::order_rejected(
                "trigger orders are cancelled and re-placed, not modified",
                VENUE,
                None,
                ErrorCode::Unsupported,
            ));
        }
        let mut body = Json::obj([
            ("category", Json::str(CATEGORY)),
            ("clientOid", Json::str(session.venue_id(client_order_id))),
            ("autoCancel", Json::str("no")),
        ]);
        if let Some(known) = self
            .ctx
            .directory()
            .find(&session.base.account_id, client_order_id)
        {
            body.set("symbol", Json::str(self.ctx.symbol(&known.instrument_id)?));
        }
        if let Some(price) = limit_price {
            body.set("price", Json::str(wire::text(price)));
        }
        if let Some(qty) = quantity_base {
            body.set("qty", Json::str(wire::text(qty)));
        }
        self.post(session, "/api/v3/trade/modify-order", &body)
            .await?;
        self.query(session, client_order_id).await?.ok_or_else(|| {
            errors::order_rejected("modified order not found", VENUE, None, ErrorCode::NotFound)
        })
    }

    /// Queries `order-info` or the trigger order lists by clientOid;
    /// `None` when Bitget has no such order.
    async fn query(
        &self,
        session: &BitgetSession,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let venue_id = session.venue_id(client_order_id);
        if self.is_trigger(session, client_order_id) {
            for path in [
                "/api/v3/trade/unfilled-strategy-orders",
                "/api/v3/trade/history-strategy-orders",
            ] {
                let data = self
                    .query_get(session, path, &[("category", CATEGORY.to_owned())])
                    .await?;
                for row in list_or_rows(&data)? {
                    if get(row, "clientOid").and_then(Value::as_str) == Some(venue_id.as_str()) {
                        return session.trigger_state(row).map(Some);
                    }
                }
            }
            return Ok(None);
        }
        let row = match self
            .query_get(
                session,
                "/api/v3/trade/order-info",
                &[("clientOid", venue_id)],
            )
            .await
        {
            Ok(row) => row,
            Err(err) if errors::is_order_rejected_with(&err, ErrorCode::NotFound) => {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        if !truthy(Some(&row)) {
            return Ok(None);
        }
        let oid = get(&row, "orderId");
        if oid.is_some_and(|v| !v.is_null() && v.as_str() != Some("")) {
            session
                .state()
                .order_ids
                .insert(py_str(oid), client_order_id.to_owned());
        }
        session.order_state(&row).map(Some)
    }

    /// Describes the v3 private stream: login, subscribe to
    /// order/fill/position/account, text `ping` every 25 s (the server
    /// drops silent clients after 2 minutes).
    fn stream_driver(protocol: Arc<Self>, session: Arc<BitgetSession>) -> Arc<dyn StreamDriver> {
        let mut settings = StreamSettings::new("bitget private stream");
        settings.ping_message = Some("ping".to_owned());
        settings.ping_interval_s = 25.0;
        settings.idle_timeout_s = 110.0;
        Arc::new(BitgetStream {
            protocol,
            session,
            settings,
        })
    }
}

/// Returns the refusal of a request lacking `what` (the OMS validates
/// intents first, so this is a broken invariant; nothing is sent).
fn missing(what: &str) -> ExecutionError {
    ExecutionError::adapter_unavailable(
        ErrorCode::ValidationFailed,
        format!("the order lacks {what}; nothing was sent"),
    )
}

/// The private stream of one Bitget session.
struct BitgetStream {
    /// Protocol.
    protocol: Arc<Bitget>,
    /// Session.
    session: Arc<BitgetSession>,
    /// Timing.
    settings: StreamSettings,
}

impl BitgetStream {
    /// Logs in on `connection` (waiting up to five frames for the answer)
    /// and subscribes the four topics.
    async fn login(&self, connection: &mut dyn WsConnection) -> PortResult<()> {
        let timestamp = self.protocol.ctx.now_ms().div_euclid(1_000).to_string();
        let creds = &self.session.base.credentials;
        let login = Json::obj([
            ("op", Json::str("login")),
            (
                "args",
                Json::Arr(vec![Json::obj([
                    ("apiKey", Json::str(creds.get("api_key"))),
                    ("passphrase", Json::str(creds.get("passphrase"))),
                    ("timestamp", Json::str(timestamp.clone())),
                    (
                        "sign",
                        Json::str(sign(
                            &creds.get("api_secret"),
                            &timestamp,
                            "GET",
                            "/user/verify",
                            "",
                        )),
                    ),
                ])]),
            ),
        ]);
        connection.send(login.spaced()).await?;
        let mut acknowledged = false;
        for _ in 0..5 {
            let Some(reply) = connection.recv(self.settings.idle_timeout_s).await? else {
                return Err(errors::unavailable("bitget login timed out"));
            };
            if reply == Frame::Text("pong".to_owned()) {
                continue;
            }
            let text = reply.into_text()?;
            let message =
                parse_json(&text).map_err(|_| errors::bad_payload(VENUE, "login answer"))?;
            if !pyjson::is_mapping(&message) {
                return Err(errors::bad_payload(VENUE, "login answer"));
            }
            match get(&message, "event").and_then(Value::as_str) {
                Some("login") => {
                    acknowledged = true;
                    break;
                }
                Some("error") => {
                    let code = py_str(get(&message, "code"));
                    return Err(errors::venue_permission(
                        &format!("permission missing: Bitget refused the stream login ({code})"),
                        VENUE,
                        Some(&code),
                    ));
                }
                _ => {}
            }
        }
        if !acknowledged {
            return Err(errors::unavailable("bitget login timed out"));
        }
        let subscribe = Json::obj([
            ("op", Json::str("subscribe")),
            (
                "args",
                Json::Arr(
                    TOPICS
                        .iter()
                        .map(|topic| {
                            Json::obj([
                                ("instType", Json::str("UTA")),
                                ("topic", Json::str(*topic)),
                            ])
                        })
                        .collect(),
                ),
            ),
        ]);
        connection.send(subscribe.spaced()).await
    }
}

impl StreamDriver for BitgetStream {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the live or demo stream URL.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        let url = self.protocol.ws_urls[usize::from(self.session.base.sandbox)].clone();
        Box::pin(std::future::ready(Ok(url)))
    }

    /// Logs in and subscribes, waiting for the login acknowledgement.
    fn on_open<'a>(
        &'a self,
        connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(self.login(connection))
    }

    /// Parses one frame.
    fn parse(&self, frame: Frame) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        Box::pin(std::future::ready(
            self.protocol.parse(&self.session, frame),
        ))
    }

    /// Returns the REST snapshot replayed as stream updates.
    fn resync(&self) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        Box::pin(resync(self.protocol.as_ref(), self.session.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Reproduces the public prehash vectors of the Python signing tests
    /// (digests computed independently with OpenSSL).
    #[test]
    fn signs_like_openssl() {
        let secret = "joseph-test-secret";
        let body = r#"{"productType":"usdt-futures","symbol":"BTCUSDT","size":"8","marginMode":"crossed","side":"buy","orderType":"limit","clientOid":"channel#123456"}"#;
        assert_eq!(
            sign(
                secret,
                "16273667805456",
                "POST",
                "/api/v2/mix/order/place-order",
                body
            ),
            "6cybFnCqZNa2vd2cIlnW3srpHvtv286r3rvixDg/AYs="
        );
        assert_eq!(
            sign(
                secret,
                "16273667805456",
                "GET",
                "/api/v3/account/fee-rate?category=SPOT&symbol=BTCUSDT",
                ""
            ),
            "cf/0ZzKciHwvChd+ubcjryRzk4r7BbLWGzCSzktJat8="
        );
        assert_eq!(
            sign(secret, "1538054050", "GET", "/user/verify", ""),
            "O/Z9rOsWC4dGc/Os4welQk0fAP0j9TgcUTyxV2IYfHQ="
        );
    }

    /// Maps each error family to its class and code.
    #[test]
    fn maps_errors() {
        let fail = |status: u16, code: &str| {
            map_error(status, &json!({"code": code, "msg": "m", "data": null}))
        };
        assert!(fail(200, "40010").is_timeout());
        assert!(fail(502, "x").is_timeout());
        assert_eq!(fail(400, "43012").code, ErrorCode::InsufficientMargin);
        let classic = fail(400, "25245");
        assert!(errors::is_permission(&classic) && classic.message.contains("Classic"));
        assert!(errors::is_permission(&fail(401, "1")));
        assert_eq!(fail(400, "30007").code, ErrorCode::RateLimited);
        assert_eq!(fail(400, "40008").code, ErrorCode::VenueUnavailable);
        assert!(errors::is_order_rejected_with(
            &fail(400, "43001"),
            ErrorCode::NotFound
        ));
        assert!(errors::is_order_rejected_with(
            &fail(400, "25212"),
            ErrorCode::Conflict
        ));
        assert!(errors::is_order_rejected_with(
            &fail(400, "99999"),
            ErrorCode::ValidationFailed
        ));
        let text = map_error(400, &json!("plain"));
        assert_eq!(text.message, "plain (400)");
        assert_eq!(errors::venue_code(&text), Some("400"));
    }
}
