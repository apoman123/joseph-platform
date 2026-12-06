// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! MEXC futures (contract) trading adapter (port of `mexc.py`).
//!
//! Protocol facts (MEXC docs, read 2026-11-23, sources cited in the Python
//! module):
//!
//! * REST `https://api.mexc.com`; WebSocket `wss://contract.mexc.com/edge`
//!   (JSON pushes; binary Protobuf pushes are parsed too, see
//!   [`crate::mexc_protobuf`]). No sandbox: testnet accounts fail closed.
//! * Signature = lowercase hex HMAC-SHA256(secret, accessKey +
//!   Request-Time + parameterString); GET parameters sorted by key and
//!   `&`-joined (empty values dropped, not URL-encoded), POST signs the raw
//!   JSON body. Headers `ApiKey`, `Request-Time`, `Signature`,
//!   `Recv-Window` (seconds). WS login signs `apiKey + reqTime` and then
//!   pushes every personal channel by default.
//! * Order placement needs KYC and the "Order Placing" key permission.
//! * Sizes are contracts: base quantity = `vol * contractSize`;
//!   `externalOid` holds at most 32 characters.
//! * Limits: MEXC documents 20 per 2 s for each order, plan order, cancel
//!   and query endpoint and 1 per 5 s for contract detail (cached). Joseph
//!   keeps creates (orders and plan orders) to 4 per 2 s and gives cancels
//!   (orders and plan orders) and queries a 20 per 2 s budget each.
//! * `side`: 1 open long, 2 close short, 3 open short, 4 close long; `type`
//!   1 limit, 2 post-only, 3 IOC, 4 FOK, 5 market; `openType` 1 isolated,
//!   2 cross; `positionMode` 2 one-way (no amend in one-way mode).
//! * Stop orders are plan orders (`planorder/place/v2`) that expire after
//!   7 days.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use joseph_execution_core::decimals;
use joseph_execution_core::enums::{
    MarginMode, OrderSide, OrderState, OrderType, PriceBasis, TimeInForce,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::catalog;
use crate::errors;
use crate::http::{Request, VenueHttp};
use crate::live::{SessionBase, VenueContext, VenueDeps, VenueProtocol, VenueSession, resync};
use crate::log;
use crate::mexc_protobuf;
use crate::pyjson::{self, Json, get, py_str, truthy};
use crate::ratelimit::{Budget, WindowLimiter};
use crate::signing;
use crate::wire;
use crate::ws::{Frame, StreamDriver, StreamSettings, StreamUpdate, WsConnection};

/// Venue code.
pub const VENUE: &str = "mexc";
/// REST host.
pub const REST_URL: &str = "https://api.mexc.com";
/// Default stream endpoint (JSON pushes; binary pushes are parsed too).
pub const WS_URL: &str = "wss://contract.mexc.com/edge";
/// Protobuf endpoint (requests, acks and errors stay JSON text).
pub const WS_PROTOBUF_URL: &str = "wss://contract.mexc.com/edge?Trans-Protocol=Protobuf";
/// Lifetime of cached contract metadata in seconds (detail allows one
/// request per 5 s; sizes rarely change).
const DETAIL_TTL_S: f64 = 3_600.0;
/// Seconds without a frame before the private stream reconnects; the login
/// waits at most this long for each answer frame.
const IDLE_TIMEOUT_S: f64 = 60.0;
/// Seven days in milliseconds (plan order history).
const SEVEN_DAYS_MS: i64 = 7 * 86_400_000;
/// Margin errors.
const MARGIN: &[i64] = &[2005, 2008, 2044, 6002, 6009];
/// Permission, KYC and key errors.
const PERMISSION: &[i64] = &[
    401, 402, 406, 506, 511, 602, 604, 701, 702, 703, 704, 801, 1002, 6001, 9998, 11444, 200005,
];
/// Throttling errors.
const RATE: &[i64] = &[510, 2037];
/// Errors whose outcome is unknown.
const UNKNOWN: &[i64] = &[500, 501, 9999];
/// Unknown-order errors.
const NOT_FOUND: &[i64] = &[2009, 2040, 5002];
/// Quantity errors.
const LOT: &[i64] = &[2011, 2015];
/// Price errors.
const TICK: &[i64] = &[2007];

/// Returns the documented per-key budgets: `create` (4 per 2 s), `cancel`
/// (20 per 2 s) and `query` (20 per 2 s); the detail budget belongs to
/// the REST client.
pub fn budgets() -> Vec<Budget> {
    vec![
        Budget::new("create", 4, 2.0),
        Budget::new("cancel", 20, 2.0),
        Budget::new("query", 20, 2.0),
    ]
}

/// Whether venue order id `oid` is real: MEXC sends `0` or `"0"` for an
/// order id it has not assigned (a plan that has not triggered), so
/// neither (nor a missing or empty id) is ever mapped.
fn has_oid(oid: Option<&Value>) -> bool {
    !none_empty_or_zero(oid) && oid.and_then(Value::as_str) != Some("0")
}

/// Maps a MEXC error answer (`status`, `payload`) to a domain error.
///
/// Codes in `UNKNOWN` and HTTP 5xx mean the outcome is unknown.
pub fn map_error(status: u16, payload: &Value) -> ExecutionError {
    let mut code = i64::from(status);
    let mut message = pyjson::head(&py_str(Some(payload)), 200);
    if pyjson::is_mapping(payload) {
        let raw = match get(payload, "code") {
            None => Some(i64::from(status)),
            present => pyjson::py_int(present),
        };
        code = raw.unwrap_or(i64::from(status));
        message = pyjson::head(&pyjson::str_field(payload, "message", ""), 200);
    }
    let venue_code = code.to_string();
    let text = format!("{message} ({venue_code})");
    let vc = Some(venue_code.as_str());
    if UNKNOWN.contains(&code) || status >= 500 {
        return errors::timeout(format!(
            "mexc could not confirm the request ({venue_code}); outcome unknown"
        ));
    }
    if MARGIN.contains(&code) {
        return errors::insufficient_margin(&text, VENUE, vc);
    }
    if PERMISSION.contains(&code) || matches!(status, 401 | 403) {
        return errors::venue_permission(
            &format!(
                "permission missing: MEXC futures order placement needs KYC and an API key with \
                 the 'Order Placing' permission, and the futures API must be available in your \
                 region ({text})"
            ),
            VENUE,
            vc,
        );
    }
    if RATE.contains(&code) {
        return errors::rate_limited(format!("mexc throttled: {text}"), None);
    }
    let rejected = |contract: ErrorCode| errors::order_rejected(&text, VENUE, vc, contract);
    if NOT_FOUND.contains(&code) {
        return rejected(ErrorCode::NotFound);
    }
    if code == 2042 {
        return rejected(ErrorCode::Conflict);
    }
    if LOT.contains(&code) {
        return rejected(ErrorCode::InvalidLotSize);
    }
    if TICK.contains(&code) {
        return rejected(ErrorCode::InvalidTickSize);
    }
    if code == 7008 {
        return rejected(ErrorCode::MinNotional);
    }
    rejected(ErrorCode::ValidationFailed)
}

/// Maps a MEXC order `state` (1, 2 working; 3 filled; 4 canceled; other
/// values rejected).
fn order_status(state: i64) -> OrderState {
    match state {
        1 | 2 => OrderState::Acknowledged,
        3 => OrderState::Filled,
        4 => OrderState::Canceled,
        _ => OrderState::Rejected,
    }
}

/// Maps a MEXC plan order `state` (other values rejected).
fn plan_status(state: i64) -> OrderState {
    match state {
        1 | 3 => OrderState::Acknowledged,
        2 => OrderState::Canceled,
        4 => OrderState::Expired,
        _ => OrderState::Rejected,
    }
}

/// Returns MEXC's limit order `type` of `tif`, `None` when undocumented.
fn order_type_code(tif: TimeInForce) -> Option<i64> {
    match tif {
        TimeInForce::Gtc => Some(1),
        TimeInForce::PostOnly => Some(2),
        TimeInForce::Ioc => Some(3),
        TimeInForce::Fok => Some(4),
        _ => None,
    }
}

/// Formats `value` like Python's `str(Decimal)` (scientific notation for
/// adjusted exponents below -6).
fn py_decimal_str(value: Decimal) -> String {
    let scale = i64::from(value.scale());
    let digits = value.mantissa().unsigned_abs().to_string();
    let adjusted = -scale + i64::try_from(digits.len()).unwrap_or(0) - 1;
    if adjusted >= -6 {
        return value.to_string();
    }
    let sign = if value.is_sign_negative() { "-" } else { "" };
    let (first, rest) = digits.split_at(1);
    let fraction = if rest.is_empty() {
        String::new()
    } else {
        format!(".{rest}")
    };
    format!("{sign}{first}{fraction}E{adjusted}")
}

/// Whether `value` is missing, `null`, `""` or zero (Python `x in (None,
/// "", 0)`).
fn none_empty_or_zero(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => true,
        Some(Value::String(s)) => s.is_empty(),
        Some(Value::Number(_)) => !truthy(value),
        _ => false,
    }
}

/// Returns `data["resultList"]` of a page object, or `data` itself, as
/// rows (`rows or []`).
fn rows_of(data: &Value) -> PortResult<&[Value]> {
    if pyjson::is_mapping(data) {
        return match get(data, "resultList") {
            None => Ok(&[]),
            present => pyjson::items_or_empty(present, VENUE),
        };
    }
    pyjson::items_or_empty(Some(data), VENUE)
}

/// Contract metadata needed to convert sizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contract {
    /// Symbol.
    pub symbol: String,
    /// Base units per contract.
    pub contract_size: Decimal,
    /// Contract step.
    pub vol_unit: Decimal,
    /// API trading allowed for the contract.
    pub api_allowed: bool,
}

/// Mutable per-account MEXC state.
#[derive(Debug, Default)]
pub struct MexcState {
    /// Venue order id to client id.
    pub order_ids: HashMap<String, String>,
    /// Plan order id to client id.
    pub plans: HashMap<String, String>,
    /// Client id to plan order id.
    pub plan_of: HashMap<String, String>,
    /// Client id to symbol.
    pub symbols: HashMap<String, String>,
}

/// Per-account MEXC session.
#[derive(Debug)]
pub struct MexcSession {
    /// Shared session part.
    base: SessionBase,
    /// Per-key limiter.
    limiter: Arc<WindowLimiter>,
    /// Mutable state.
    state: Mutex<MexcState>,
}

impl VenueSession for MexcSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

impl MexcSession {
    /// Locks the mutable state.
    pub fn state(&self) -> MutexGuard<'_, MexcState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the `symbol` and venue order id `oid` (unless missing,
    /// empty or zero) of client order `cid`.
    fn remember(&self, symbol: &str, cid: &str, oid: Option<&Value>) {
        let mut state = self.state();
        state.symbols.insert(cid.to_owned(), symbol.to_owned());
        if has_oid(oid) {
            state.order_ids.insert(py_str(oid), cid.to_owned());
        }
    }

    /// Maps `externalOid` `external` and `orderId` `oid` to a client id,
    /// learning the venue id.
    fn cid(&self, external: Option<&Value>, oid: Option<&Value>) -> String {
        let key = py_str(oid);
        let mut state = self.state();
        if let Some(known) = state.order_ids.get(&key) {
            return known.clone();
        }
        let text = if truthy(external) {
            py_str(external)
        } else {
            String::new()
        };
        let cid = if text.is_empty() {
            key.clone()
        } else {
            wire::client_id_of_compact(&text)
                .filter(|c| !c.is_empty())
                .unwrap_or(text)
        };
        if has_oid(oid) {
            state.order_ids.insert(key, cid.clone());
        }
        cid
    }
}

/// Converts a deal `row` (REST `order_deals` or WS `order.deal`) of client
/// order `cid` at `ts` with `contract_size` base units per contract.
///
/// MEXC documents `isTaker` (`order_deals`; `taker` in its `deal_details`
/// example) as "is it taker order", so a fill is a taker fill only when the
/// venue says so; a row with neither flag is a maker fill.
fn fill_of(row: &Value, cid: &str, contract_size: Decimal, ts: i64) -> PortResult<VenueFill> {
    let taker = match get(row, "isTaker") {
        Some(value) if !value.is_null() => truthy(Some(value)),
        _ => truthy(get(row, "taker")),
    };
    Ok(VenueFill {
        exchange_fill_id: py_str(get(row, "id")),
        client_order_id: cid.to_owned(),
        price: wire::dec(get(row, "price"))?,
        quantity_base: wire::dec(get(row, "vol"))? * contract_size,
        fee: wire::dec(get(row, "fee"))?,
        fee_asset: pyjson::first_truthy(&[get(row, "feeCurrency")])
            .map_or_else(|| "USDT".to_owned(), |v| py_str(Some(v))),
        liquidity: if taker { "taker" } else { "maker" }.to_owned(),
        ts_ms: ts,
    })
}

/// Converts `push.personal.asset` `data` at `ts` (USDT only; equity =
/// available + position margin + frozen).
fn asset_update(data: &Value, ts: i64) -> PortResult<Vec<StreamUpdate>> {
    if get(data, "currency").and_then(Value::as_str) != Some("USDT") {
        return Ok(Vec::new());
    }
    let available = wire::dec(get(data, "availableBalance"))?;
    let equity = available
        + wire::dec(get(data, "positionMargin"))?
        + wire::dec(get(data, "frozenBalance"))?;
    Ok(vec![StreamUpdate::balance(VenueAccountSnapshot {
        equity,
        available_margin: available,
        currency: "USDT".to_owned(),
        ts_ms: ts,
        settled_cash: None,
        unsettled_cash: None,
    })])
}

/// Converts `push.personal.plan.order` `data` of `session` at `ts`:
/// terminal plan states (a triggered plan maps its real order id).
fn plan_update(session: &MexcSession, data: &Value, ts: i64) -> PortResult<Vec<StreamUpdate>> {
    let plan_id = py_str(get(data, "id"));
    let Some(cid) = session.state().plans.get(&plan_id).cloned() else {
        return Ok(Vec::new());
    };
    let oid = get(data, "orderId");
    if has_oid(oid) {
        session.state().order_ids.insert(py_str(oid), cid.clone());
    }
    let status = plan_status(pyjson::int_field(data, "state", 1, VENUE)?);
    if status == OrderState::Acknowledged {
        return Ok(Vec::new());
    }
    Ok(vec![StreamUpdate::order(VenueOrderState {
        client_order_id: cid,
        exchange_order_id: Some(format!("plan:{plan_id}")),
        status,
        filled_base: Decimal::ZERO,
        reason: None,
        ts_ms: ts,
    })])
}

/// Locks `mutex`, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Returns the refusal of a request lacking `what` (the OMS validates
/// intents first, so this is a broken invariant; nothing is sent).
fn missing(what: &str) -> ExecutionError {
    ExecutionError::adapter_unavailable(
        ErrorCode::ValidationFailed,
        format!("the order lacks {what}; nothing was sent"),
    )
}

/// MEXC USDT-M perpetual futures (mainnet only).
pub struct Mexc {
    /// Adapter context.
    ctx: VenueContext,
    /// REST host.
    rest_url: String,
    /// Stream endpoint.
    ws_url: String,
    /// REST client (public and detail budgets).
    client: Mutex<Option<Arc<VenueHttp>>>,
    /// Contract metadata by symbol with its monotonic fetch time.
    contracts: Mutex<HashMap<String, (f64, Contract)>>,
}

impl std::fmt::Debug for Mexc {
    /// Writes the venue only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Mexc")
    }
}

impl Mexc {
    /// Returns the protocol over `deps` (`urls` accepts `rest_url` and
    /// `ws_url`).
    pub fn new(deps: VenueDeps) -> Self {
        let documented =
            catalog::documented(VENUE).unwrap_or_else(|| unreachable!("mexc is documented"));
        let ctx = VenueContext::new(documented, deps);
        let rest_url = ctx.url("rest_url", REST_URL);
        let ws_url = ctx.url("ws_url", WS_URL);
        Self {
            ctx,
            rest_url,
            ws_url,
            client: Mutex::new(None),
            contracts: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the REST client (20 public requests per 2 s, one contract
    /// detail per 5 s; waits up to max(`max_rate_wait_s`, 5 s)).
    fn client(&self) -> PortResult<Arc<VenueHttp>> {
        let mut client = lock(&self.client);
        if let Some(existing) = client.as_ref() {
            return Ok(Arc::clone(existing));
        }
        let limiter = self.ctx.limiter(
            vec![
                Budget::new("public", 20, 2.0),
                Budget::new("detail", 1, 5.0),
            ],
            self.ctx.options().max_rate_wait_s.max(5.0),
        );
        let made = Arc::new(self.ctx.http(&self.rest_url, limiter)?);
        *client = Some(Arc::clone(&made));
        Ok(made)
    }

    /// Unwraps `data` of a successful answer or maps the error.
    fn unwrap(status: u16, payload: Value) -> PortResult<Value> {
        if status == 200 && pyjson::is_mapping(&payload) && truthy(get(&payload, "success")) {
            return Ok(get(&payload, "data").cloned().unwrap_or(Value::Null));
        }
        Err(map_error(status, &payload))
    }

    /// Sends a public GET of `path` with the raw `query`, costing one unit
    /// of budget `cost`; returns `data`.
    async fn public(&self, path: &str, query: &str, cost: &str) -> PortResult<Value> {
        let costs = [(cost, 1)];
        let reply = self
            .client()?
            .request(Request {
                method: "GET",
                path,
                query,
                costs: &costs,
                ..Request::default()
            })
            .await?;
        Self::unwrap(reply.status, reply.payload)
    }

    /// Sends a signed request and unwraps `data`.
    ///
    /// The signature is the lowercase hex HMAC-SHA256 of the API key, the
    /// `Request-Time` milliseconds and the parameter string: the compact
    /// JSON `body` for POST, else the `params` sorted by name with empty
    /// values dropped, not URL-encoded (a parameter that would need
    /// encoding is refused before signing). `budget` is `create` or
    /// `query`.
    async fn private(
        &self,
        session: &MexcSession,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        body: Option<&Json>,
        budget: &str,
    ) -> PortResult<Value> {
        let mut sorted: Vec<(&str, String)> = params.to_vec();
        sorted.sort();
        sorted.retain(|(_, v)| !v.is_empty());
        let query = signing::plain_query(self.ctx.name(), &sorted)?;
        let key = session.base.credentials.get("api_key");
        let timestamp = self.ctx.now_ms().to_string();
        let raw = body.map_or_else(String::new, Json::compact);
        let signed = if method == "POST" { &raw } else { &query };
        let window = (self.ctx.options().recv_window_ms.div_euclid(1_000)).clamp(5, 30);
        let signature = signing::hmac_sha256_hex(
            &session.base.credentials.get("api_secret"),
            &format!("{key}{timestamp}{signed}"),
        );
        let headers = [
            ("ApiKey", key),
            ("Request-Time", timestamp),
            ("Signature", signature),
            ("Recv-Window", window.to_string()),
            ("Content-Type", "application/json".to_owned()),
            ("Language", "en-US".to_owned()),
        ];
        session.limiter.acquire(&[(budget, 1)]).await?;
        let costs = [("public", 0)];
        let reply = self
            .client()?
            .request(Request {
                method,
                path,
                query: &query,
                body: (method == "POST").then_some(raw.as_str()),
                headers: &headers,
                costs: &costs,
                ..Request::default()
            })
            .await?;
        Self::unwrap(reply.status, reply.payload)
    }

    /// Sends a signed GET of `path` with `params` on the query budget.
    async fn get(
        &self,
        session: &MexcSession,
        path: &str,
        params: &[(&str, String)],
    ) -> PortResult<Value> {
        self.private(session, "GET", path, params, None, "query")
            .await
    }

    /// Sends a signed POST of `path` with `body` on `budget`.
    async fn post(
        &self,
        session: &MexcSession,
        path: &str,
        body: &Json,
        budget: &str,
    ) -> PortResult<Value> {
        self.private(session, "POST", path, &[], Some(body), budget)
            .await
    }

    /// Returns the cached contract metadata of `symbol` (`GET
    /// /api/v1/contract/detail`, kept one hour).
    pub async fn contract(&self, symbol: &str) -> PortResult<Contract> {
        let now = self.ctx.monotonic();
        if let Some((at, contract)) = lock(&self.contracts).get(symbol)
            && now - at < DETAIL_TTL_S
        {
            return Ok(contract.clone());
        }
        let data = self
            .public(
                "/api/v1/contract/detail",
                &format!("symbol={symbol}"),
                "detail",
            )
            .await?;
        let row = match &data {
            Value::Array(rows) => rows
                .first()
                .ok_or_else(|| errors::bad_payload(VENUE, "empty contract detail"))?,
            other => other,
        };
        let vol_unit = pyjson::first_truthy(&[get(row, "volUnit")]).cloned();
        let contract = Contract {
            symbol: symbol.to_owned(),
            contract_size: wire::dec(get(row, "contractSize"))?,
            vol_unit: match vol_unit {
                Some(value) => wire::dec(Some(&value))?,
                None => Decimal::ONE,
            },
            api_allowed: get(row, "apiAllowed").is_none_or(|v| truthy(Some(v))),
        };
        lock(&self.contracts).insert(symbol.to_owned(), (now, contract.clone()));
        Ok(contract)
    }

    /// Converts an order object `row` (REST or `push.personal.order`) of
    /// `session`; `dealVol` becomes base units.
    async fn order_state(&self, session: &MexcSession, row: &Value) -> PortResult<VenueOrderState> {
        let symbol = py_str(get(row, "symbol"));
        let contract = self.contract(&symbol).await?;
        let filled = wire::dec(get(row, "dealVol"))? * contract.contract_size;
        let mut status = order_status(pyjson::int_field(row, "state", 2, VENUE)?);
        if status == OrderState::Acknowledged && filled > Decimal::ZERO {
            status = OrderState::PartiallyFilled;
        }
        let cid = session.cid(get(row, "externalOid"), get(row, "orderId"));
        session.state().symbols.insert(cid.clone(), symbol);
        let error_code = get(row, "errorCode");
        Ok(VenueOrderState {
            client_order_id: cid,
            exchange_order_id: Some(py_str(get(row, "orderId"))),
            status,
            filled_base: filled,
            reason: truthy(error_code).then(|| format!("mexc errorCode {}", py_str(error_code))),
            ts_ms: pyjson::int_or_zero_value(
                pyjson::first_truthy(&[get(row, "updateTime"), get(row, "createTime")]),
                VENUE,
            )?,
        })
    }

    /// Collects symbols `session` traded recently (this process and OMS
    /// orders updated since `since_ms`), learning their venue ids.
    fn symbols(&self, session: &MexcSession, since_ms: i64) -> PortResult<BTreeSet<String>> {
        let mut symbols: BTreeSet<String> = session.state().symbols.values().cloned().collect();
        let prefix = format!("{VENUE}:perp:");
        for known in self
            .ctx
            .directory()
            .recent(&session.base.account_id, since_ms)
        {
            if !known.instrument_id.starts_with(&prefix) {
                continue;
            }
            let symbol = self.ctx.symbol(&known.instrument_id)?;
            symbols.insert(symbol.clone());
            let mut state = session.state();
            state.symbols.insert(known.client_order_id.clone(), symbol);
            match known.exchange_order_id.as_deref() {
                Some(oid) if !oid.is_empty() && !oid.starts_with("plan:") => {
                    state
                        .order_ids
                        .entry(oid.to_owned())
                        .or_insert_with(|| known.client_order_id.clone());
                }
                Some(oid) if !oid.is_empty() => {
                    state
                        .plans
                        .entry(oid[5..].to_owned())
                        .or_insert_with(|| known.client_order_id.clone());
                }
                _ => {}
            }
        }
        Ok(symbols)
    }

    /// Finds the symbol of client order `cid` (this process, then the OMS,
    /// which also tells a plan order's id).
    fn symbol_for(&self, session: &MexcSession, cid: &str) -> PortResult<String> {
        if let Some(symbol) = session.state().symbols.get(cid) {
            return Ok(symbol.clone());
        }
        let Some(known) = self.ctx.directory().find(&session.base.account_id, cid) else {
            return Err(errors::unavailable(format!(
                "mexc needs the symbol of {cid}; the OMS has no record"
            )));
        };
        let symbol = self.ctx.symbol(&known.instrument_id)?;
        let mut state = session.state();
        state.symbols.insert(cid.to_owned(), symbol.clone());
        if let Some(plan) = known
            .exchange_order_id
            .as_deref()
            .and_then(|oid| oid.strip_prefix("plan:"))
        {
            state.plan_of.insert(cid.to_owned(), plan.to_owned());
        }
        Ok(symbol)
    }

    /// Whether client order `cid` was placed as a plan (stop) order.
    fn is_plan(&self, session: &MexcSession, cid: &str) -> bool {
        if session.state().plan_of.contains_key(cid) {
            return true;
        }
        self.ctx
            .directory()
            .find(&session.base.account_id, cid)
            .is_some_and(|k| matches!(k.order_type, OrderType::StopMarket | OrderType::StopLimit))
    }

    /// Finds plan order `cid` of `symbol` in `planorder/list/orders` (last
    /// 7 days); a triggered plan reports its real order.
    async fn plan_state(
        &self,
        session: &MexcSession,
        cid: &str,
        symbol: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let Some(plan_id) = session.state().plan_of.get(cid).cloned() else {
            return Ok(None);
        };
        let now = self.ctx.now_ms();
        let data = self
            .get(
                session,
                "/api/v1/private/planorder/list/orders",
                &[
                    ("symbol", symbol.to_owned()),
                    ("start_time", (now - SEVEN_DAYS_MS).to_string()),
                    ("end_time", now.to_string()),
                    ("page_num", "1".to_owned()),
                    ("page_size", "100".to_owned()),
                ],
            )
            .await?;
        for row in rows_of(&data)? {
            if py_str(get(row, "id")) != plan_id {
                continue;
            }
            let triggered = get(row, "orderId").filter(|v| truthy(Some(v)));
            if let Some(triggered) = triggered {
                let oid = py_str(Some(triggered));
                session
                    .state()
                    .order_ids
                    .insert(oid.clone(), cid.to_owned());
                if pyjson::int_field(row, "state", 1, VENUE)? == 3 {
                    let order = self
                        .get(session, &format!("/api/v1/private/order/get/{oid}"), &[])
                        .await?;
                    let mut state = self.order_state(session, &order).await?;
                    state.client_order_id = cid.to_owned();
                    state.exchange_order_id = Some(format!("plan:{plan_id}"));
                    return Ok(Some(state));
                }
            }
            return Ok(Some(VenueOrderState {
                client_order_id: cid.to_owned(),
                exchange_order_id: Some(format!("plan:{plan_id}")),
                status: plan_status(pyjson::int_field(row, "state", 1, VENUE)?),
                filled_base: Decimal::ZERO,
                reason: None,
                ts_ms: pyjson::int_or_zero_value(get(row, "updateTime"), VENUE)?,
            }));
        }
        Ok(None)
    }

    /// Places the stop `request` as a plan order with the common order
    /// fields `body` (buy stops trigger at or above, sell stops at or
    /// below; `trend` 1 last, 2 fair price; kept 7 days).
    async fn place_plan(
        &self,
        session: &MexcSession,
        request: &VenueOrderRequest,
        mut body: Json,
    ) -> PortResult<VenueSubmitResult> {
        let trigger = request
            .trigger_price
            .ok_or_else(|| missing("a trigger price"))?;
        let stop_market = request.order_type == OrderType::StopMarket;
        body.set("triggerPrice", Json::str(wire::text(trigger)));
        body.set(
            "triggerType",
            Json::Int(if request.side == OrderSide::Buy { 1 } else { 2 }),
        );
        body.set(
            "trend",
            Json::Int(if request.trigger_basis == Some(PriceBasis::Last) {
                1
            } else {
                2
            }),
        );
        body.set("executeCycle", Json::Int(2));
        body.set("orderType", Json::Int(if stop_market { 5 } else { 1 }));
        if !stop_market {
            let price = request
                .limit_price
                .ok_or_else(|| missing("a limit price"))?;
            body.set("price", Json::str(wire::text(price)));
        }
        let data = self
            .post(
                session,
                "/api/v1/private/planorder/place/v2",
                &body,
                "create",
            )
            .await?;
        let cid = request.client_order_id.clone();
        let plan_id = py_str(Some(&data));
        {
            let mut state = session.state();
            state.plans.insert(plan_id.clone(), cid.clone());
            state.plan_of.insert(cid.clone(), plan_id.clone());
        }
        Ok(VenueSubmitResult {
            accepted: true,
            state: VenueOrderState {
                client_order_id: cid,
                exchange_order_id: Some(format!("plan:{plan_id}")),
                status: OrderState::Acknowledged,
                filled_base: Decimal::ZERO,
                reason: None,
                ts_ms: self.ctx.now_ms(),
            },
            fills: Vec::new(),
        })
    }

    /// Parses one private `frame` (JSON text or Protobuf bytes) of
    /// `session`.
    ///
    /// # Errors
    ///
    /// Unparsable frames (counted and skipped by the stream).
    pub async fn parse(
        &self,
        session: &MexcSession,
        frame: Frame,
    ) -> PortResult<Vec<StreamUpdate>> {
        let message = mexc_protobuf::loads(&frame)?;
        if !pyjson::is_mapping(&message) {
            return Ok(Vec::new());
        }
        let channel = py_str(get(&message, "channel"));
        let data = get(&message, "data");
        let ts = pyjson::int_field(&message, "ts", 0, VENUE)?;
        if channel == "rs.error" {
            log::warn(&format!(
                "mexc stream error: {}",
                pyjson::head(&py_str(data), 120)
            ));
        }
        let Some(data) = data.filter(|d| pyjson::is_mapping(d)) else {
            return Ok(Vec::new());
        };
        match channel.as_str() {
            "push.personal.order" => Ok(vec![StreamUpdate::order(
                self.order_state(session, data).await?,
            )]),
            "push.personal.order.deal" => {
                let contract = self.contract(&py_str(get(data, "symbol"))).await?;
                let cid = session.cid(get(data, "externalOid"), get(data, "orderId"));
                let ts = pyjson::int_field(data, "timestamp", 0, VENUE)?;
                Ok(vec![StreamUpdate::fill(fill_of(
                    data,
                    &cid,
                    contract.contract_size,
                    ts,
                )?)])
            }
            "push.personal.position" => Ok(vec![self.position_update(data).await?]),
            "push.personal.asset" => asset_update(data, ts),
            "push.personal.plan.order" => plan_update(session, data, ts),
            _ => Ok(Vec::new()),
        }
    }

    /// Converts `push.personal.position` `data` (closed positions are
    /// flat).
    async fn position_update(&self, data: &Value) -> PortResult<StreamUpdate> {
        let symbol = py_str(get(data, "symbol"));
        let contract = self.contract(&symbol).await?;
        let mut qty = wire::dec(get(data, "holdVol"))? * contract.contract_size;
        if pyjson::int_field(data, "positionType", 1, VENUE)? == 2 {
            qty = -qty;
        }
        if pyjson::int_field(data, "state", 1, VENUE)? == 3 {
            qty = Decimal::ZERO;
        }
        Ok(StreamUpdate::position(VenuePosition {
            instrument_id: self.ctx.instrument(&symbol),
            signed_qty: qty,
            entry_price: wire::opt_dec(get(data, "holdAvgPrice"))?,
            unmanaged_note: None,
        }))
    }
}

impl VenueProtocol for Mexc {
    type Session = MexcSession;
    const REQUIRED_FIELDS: &'static [&'static str] = &["api_key", "api_secret"];
    const SANDBOX_NAME: Option<&'static str> = None;

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds a session with its own per-key limiter.
    fn new_session(&self, base: SessionBase) -> MexcSession {
        MexcSession {
            base,
            limiter: self
                .ctx
                .limiter(budgets(), self.ctx.options().max_rate_wait_s),
            state: Mutex::new(MexcState::default()),
        }
    }

    /// Checks `GET /api/v1/contract/ping`.
    async fn probe_health(&self, _sandbox: bool) -> PortResult<()> {
        self.public("/api/v1/contract/ping", "", "public").await?;
        Ok(())
    }

    /// Checks one-way position mode (`position_mode` 2) and the order
    /// permission (cancelling order id 0, which has no effect).
    async fn probe_permissions(&self, session: &MexcSession) -> PortResult<Vec<String>> {
        let mode = self
            .get(session, "/api/v1/private/position/position_mode", &[])
            .await?;
        if pyjson::int_value(Some(&mode), VENUE)? != 2 {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "the MEXC futures account uses hedge mode; switch to one-way mode to trade with \
                 Joseph",
            ));
        }
        self.post(
            session,
            "/api/v1/private/order/cancel",
            &Json::Arr(vec![Json::Int(0)]),
            "cancel",
        )
        .await?;
        Ok(vec![
            "One-way position mode (verified); API order permission granted.".to_owned(),
            "MEXC has no sandbox: every order is real.".to_owned(),
            "Stop orders are plan orders that expire after 7 days.".to_owned(),
            "Amend is unavailable in one-way mode (cancel and re-place).".to_owned(),
        ])
    }

    /// Reads `GET /api/v1/private/account/assets` (USDT row).
    async fn snapshot(&self, session: &MexcSession) -> PortResult<VenueAccountSnapshot> {
        let rows = self
            .get(session, "/api/v1/private/account/assets", &[])
            .await?;
        let empty = json!({});
        let row = pyjson::items_or_empty(Some(&rows), VENUE)?
            .iter()
            .find(|r| get(r, "currency").and_then(Value::as_str) == Some("USDT"))
            .unwrap_or(&empty);
        Ok(VenueAccountSnapshot {
            equity: wire::dec(get(row, "equity"))?,
            // `availableOpen`, a real 0 included; `availableBalance` only
            // when it is missing.
            available_margin: wire::dec(
                match get(row, "availableOpen") {
                    None | Some(Value::Null) => get(row, "availableBalance"),
                    Some(Value::String(s)) if s.is_empty() => get(row, "availableBalance"),
                    open => open,
                },
            )?,
            currency: "USDT".to_owned(),
            ts_ms: self.ctx.now_ms(),
            settled_cash: None,
            unsettled_cash: None,
        })
    }

    /// Reads open orders (`order/list/open_orders`, first 100).
    async fn open_orders(&self, session: &MexcSession) -> PortResult<Vec<VenueOrderState>> {
        let data = self
            .get(
                session,
                "/api/v1/private/order/list/open_orders",
                &[
                    ("page_num", "1".to_owned()),
                    ("page_size", "100".to_owned()),
                ],
            )
            .await?;
        let mut result = Vec::new();
        for row in rows_of(&data)? {
            result.push(self.order_state(session, row).await?);
        }
        Ok(result)
    }

    /// Reads `GET /api/v1/private/position/open_positions` in base units
    /// (short negative); flat rows are skipped before their contract detail
    /// is fetched.
    async fn positions(&self, session: &MexcSession) -> PortResult<Vec<VenuePosition>> {
        let rows = self
            .get(session, "/api/v1/private/position/open_positions", &[])
            .await?;
        let mut result = Vec::new();
        for row in pyjson::items_or_empty(Some(&rows), VENUE)? {
            let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
            let hold = wire::dec(get(row, "holdVol"))?;
            if hold.is_zero() {
                continue;
            }
            let contract = self.contract(&symbol).await?;
            let mut qty = hold * contract.contract_size;
            if qty.is_zero() {
                continue;
            }
            if pyjson::int_field(row, "positionType", 1, VENUE)? == 2 {
                qty = -qty;
            }
            result.push(VenuePosition {
                instrument_id: self.ctx.instrument(&symbol),
                signed_qty: qty,
                entry_price: wire::opt_dec(get(row, "holdAvgPrice"))?,
                unmanaged_note: None,
            });
        }
        Ok(result)
    }

    /// Reads `order_deals/v3` per recently traded symbol (newest 100),
    /// keeping fills of known orders at or after `since_ms`.
    async fn fills(&self, session: &MexcSession, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        let mut fills = Vec::new();
        for symbol in self.symbols(session, since_ms)? {
            let contract = self.contract(&symbol).await?;
            let data = self
                .get(
                    session,
                    "/api/v1/private/order/list/order_deals/v3",
                    &[
                        ("symbol", symbol.clone()),
                        ("page_num", "1".to_owned()),
                        ("page_size", "100".to_owned()),
                    ],
                )
                .await?;
            for row in rows_of(&data)? {
                let ts = pyjson::int_field(row, "timestamp", 0, VENUE)?;
                let cid = session
                    .state()
                    .order_ids
                    .get(&py_str(get(row, "orderId")))
                    .cloned();
                let Some(cid) = cid.filter(|_| ts >= since_ms) else {
                    continue;
                };
                fills.push(fill_of(row, &cid, contract.contract_size, ts)?);
            }
        }
        fills.sort_by_key(|f| f.ts_ms);
        Ok(fills)
    }

    /// Places `order/create` (limit types, or market at the ticker's last
    /// price) or a plan order for stops; refusals for disallowed contracts,
    /// off-grid sizes and post-only market orders happen before sending.
    async fn submit(
        &self,
        session: &MexcSession,
        request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        let symbol = self.ctx.symbol(&request.instrument_id)?;
        let contract = self.contract(&symbol).await?;
        if !contract.api_allowed {
            return Err(errors::venue_permission(
                &format!("permission missing: MEXC disallows API trading on {symbol}"),
                VENUE,
                None,
            ));
        }
        let lot_error = || {
            errors::order_rejected(
                &format!(
                    "{} is not a whole number of {} contracts",
                    py_decimal_str(request.quantity_base),
                    py_decimal_str(contract.contract_size)
                ),
                VENUE,
                None,
                ErrorCode::InvalidLotSize,
            )
        };
        let vol = request
            .quantity_base
            .checked_div(contract.contract_size)
            .ok_or_else(lot_error)?;
        if vol <= Decimal::ZERO || !decimals::is_multiple(vol, contract.vol_unit) {
            return Err(lot_error());
        }
        let buy = request.side == OrderSide::Buy;
        let side = match (request.reduce_only, buy) {
            (true, true) => 2,
            (true, false) => 4,
            (false, true) => 1,
            (false, false) => 3,
        };
        let open_type = if request.margin_mode == MarginMode::Isolated {
            1
        } else {
            2
        };
        let leverage = i64::try_from(request.leverage.trunc())
            .map_err(|_| missing("a leverage that fits an integer"))?;
        let cid = request.client_order_id.clone();
        session.state().symbols.insert(cid.clone(), symbol.clone());
        let mut body = Json::obj([
            ("symbol", Json::str(symbol.clone())),
            ("vol", Json::str(wire::text(vol))),
            ("side", Json::Int(side)),
            ("openType", Json::Int(open_type)),
            ("positionMode", Json::Int(2)),
            ("leverage", Json::Int(leverage)),
        ]);
        if request.reduce_only {
            body.set("reduceOnly", Json::Bool(true));
        }
        let kind = request.order_type;
        if matches!(kind, OrderType::StopMarket | OrderType::StopLimit) {
            return self.place_plan(session, request, body).await;
        }
        if kind == OrderType::Market {
            if request.time_in_force == TimeInForce::PostOnly {
                return Err(ExecutionError::adapter_unavailable(
                    ErrorCode::UnsupportedOrderType,
                    "post-only market orders are not possible",
                ));
            }
            body.set("type", Json::Int(5));
            let ticker = self
                .public(
                    "/api/v1/contract/ticker",
                    &format!("symbol={symbol}"),
                    "public",
                )
                .await?;
            body.set(
                "price",
                Json::str(wire::text(wire::dec(get(&ticker, "lastPrice"))?)),
            );
        } else {
            let price = request
                .limit_price
                .ok_or_else(|| missing("a limit price"))?;
            let code = order_type_code(request.time_in_force).ok_or_else(|| {
                ExecutionError::adapter_unavailable(
                    ErrorCode::UnsupportedOrderType,
                    "mexc has no such time in force",
                )
            })?;
            body.set("type", Json::Int(code));
            body.set("price", Json::str(wire::text(price)));
        }
        body.set("externalOid", Json::str(wire::compact_id_of(&cid)));
        let data = match self
            .post(session, "/api/v1/private/order/create", &body, "create")
            .await
        {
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
        let oid = if pyjson::is_mapping(&data) {
            get(&data, "orderId").cloned().unwrap_or(Value::Null)
        } else {
            data
        };
        session.remember(&symbol, &cid, Some(&oid));
        Ok(VenueSubmitResult {
            accepted: true,
            state: VenueOrderState {
                client_order_id: cid,
                exchange_order_id: Some(py_str(Some(&oid))),
                status: OrderState::Acknowledged,
                filled_base: Decimal::ZERO,
                reason: None,
                ts_ms: self.ctx.now_ms(),
            },
            fills: Vec::new(),
        })
    }

    /// Cancels by venue id (`order/cancel` after a query, or
    /// `planorder/cancel`); a finished order reports its state.
    async fn cancel(
        &self,
        session: &MexcSession,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let symbol = self.symbol_for(session, client_order_id)?;
        let not_found = |what: &str| errors::order_rejected(what, VENUE, None, ErrorCode::NotFound);
        if self.is_plan(session, client_order_id) {
            let plan_id = session.state().plan_of.get(client_order_id).cloned();
            let Some(plan_id) = plan_id else {
                return Err(not_found("plan order id unknown"));
            };
            let numeric = pyjson::int_value(Some(&Value::String(plan_id.clone())), VENUE)?;
            self.post(
                session,
                "/api/v1/private/planorder/cancel",
                &Json::Arr(vec![Json::obj([
                    ("symbol", Json::str(symbol)),
                    ("orderId", Json::Int(numeric)),
                ])]),
                "cancel",
            )
            .await?;
            return Ok(VenueOrderState {
                client_order_id: client_order_id.to_owned(),
                exchange_order_id: Some(format!("plan:{plan_id}")),
                status: OrderState::Canceled,
                filled_base: Decimal::ZERO,
                reason: Some("canceled".to_owned()),
                ts_ms: self.ctx.now_ms(),
            });
        }
        let current = self.query(session, client_order_id).await?;
        let Some(current) = current else {
            return Err(not_found("order not found"));
        };
        let Some(oid) = current.exchange_order_id.clone() else {
            return Err(not_found("order not found"));
        };
        if current.status.is_terminal() {
            return Ok(current);
        }
        let numeric = pyjson::int_value(Some(&Value::String(oid)), VENUE)?;
        let results = self
            .post(
                session,
                "/api/v1/private/order/cancel",
                &Json::Arr(vec![Json::Int(numeric)]),
                "cancel",
            )
            .await?;
        for row in pyjson::items_or_empty(Some(&results), VENUE)? {
            let code = pyjson::int_field(row, "errorCode", 0, VENUE)?;
            if code != 0 && code != 2041 {
                let message = get(row, "errorMsg").cloned().unwrap_or(Value::Null);
                return Err(map_error(200, &json!({"code": code, "message": message})));
            }
        }
        let Some(mut last) = self.query(session, client_order_id).await? else {
            return Err(not_found("order vanished"));
        };
        if matches!(
            last.status,
            OrderState::Acknowledged | OrderState::PartiallyFilled
        ) {
            last.status = OrderState::CancelPending;
            last.reason = Some("cancel accepted".to_owned());
        }
        Ok(last)
    }

    /// Refuses: one-way mode cannot edit limit orders (`2053`).
    ///
    /// `LiveVenueAdapter::amend_order` refuses before calling this, because
    /// the catalog documents no MEXC amend; the trait requires the method,
    /// and it refuses again should the catalog entry ever change without an
    /// implementation.
    async fn amend(
        &self,
        _session: &MexcSession,
        _client_order_id: &str,
        _limit_price: Option<Decimal>,
        _trigger_price: Option<Decimal>,
        _quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        Err(errors::order_rejected(
            "MEXC one-way mode does not support order editing",
            VENUE,
            None,
            ErrorCode::Unsupported,
        ))
    }

    /// Queries `order/external/{symbol}/{externalOid}` or the plan order
    /// list; `None` when MEXC has no such order.
    async fn query(
        &self,
        session: &MexcSession,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let symbol = self.symbol_for(session, client_order_id)?;
        if self.is_plan(session, client_order_id) {
            return self.plan_state(session, client_order_id, &symbol).await;
        }
        let external = wire::compact_id_of(client_order_id);
        let row = match self
            .get(
                session,
                &format!("/api/v1/private/order/external/{symbol}/{external}"),
                &[],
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
        session.remember(&symbol, client_order_id, get(&row, "orderId"));
        self.order_state(session, &row).await.map(Some)
    }

    /// Describes the private stream: login, default personal pushes, ping
    /// every 15 s (MEXC closes connections without a ping for a minute).
    fn stream_driver(protocol: Arc<Self>, session: Arc<MexcSession>) -> Arc<dyn StreamDriver> {
        let mut settings = StreamSettings::new("mexc private stream");
        settings.ping_message = Some(Json::obj([("method", Json::str("ping"))]).spaced());
        settings.ping_interval_s = 15.0;
        settings.idle_timeout_s = IDLE_TIMEOUT_S;
        Arc::new(MexcStream {
            protocol,
            session,
            settings,
        })
    }
}

/// The private stream of one MEXC session.
struct MexcStream {
    /// Protocol.
    protocol: Arc<Mexc>,
    /// Session.
    session: Arc<MexcSession>,
    /// Timing.
    settings: StreamSettings,
}

impl StreamDriver for MexcStream {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the stream URL.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        Box::pin(std::future::ready(Ok(self.protocol.ws_url.clone())))
    }

    /// Logs in (`apiKey + reqTime` signed with the API secret) and waits up
    /// to five frames for `rs.login`.
    fn on_open<'a>(
        &'a self,
        connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(async move {
            let credentials = &self.session.base.credentials;
            let key = credentials.get("api_key");
            let now = self.protocol.ctx.now_ms().to_string();
            let signature =
                signing::hmac_sha256_hex(&credentials.get("api_secret"), &format!("{key}{now}"));
            let login = Json::obj([
                ("method", Json::str("login")),
                (
                    "param",
                    Json::obj([
                        ("apiKey", Json::str(key)),
                        ("reqTime", Json::str(now)),
                        ("signature", Json::str(signature)),
                    ]),
                ),
            ]);
            connection.send(login.spaced()).await?;
            for _ in 0..5 {
                let Some(frame) = connection.recv(self.settings.idle_timeout_s).await? else {
                    return Err(errors::unavailable("mexc login timed out"));
                };
                let reply = mexc_protobuf::loads(&frame)?;
                if !pyjson::is_mapping(&reply) {
                    continue;
                }
                match get(&reply, "channel").and_then(Value::as_str) {
                    Some("rs.login") => return Ok(()),
                    Some("rs.error") => {
                        return Err(errors::venue_permission(
                            "permission missing: MEXC refused the stream login",
                            VENUE,
                            None,
                        ));
                    }
                    _ => {}
                }
            }
            Err(errors::unavailable("mexc login timed out"))
        })
    }

    /// Parses one frame.
    fn parse(&self, frame: Frame) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        Box::pin(self.protocol.parse(&self.session, frame))
    }

    /// Returns the REST snapshot replayed as stream updates.
    fn resync(&self) -> BoxFuture<'_, PortResult<Vec<StreamUpdate>>> {
        Box::pin(resync(self.protocol.as_ref(), self.session.as_ref()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maps every error family like Python.
    #[test]
    fn error_families() {
        assert!(map_error(200, &json!({"code": 9999})).is_timeout());
        assert!(map_error(503, &json!("x")).is_timeout());
        assert_eq!(
            map_error(200, &json!({"code": 510})).code,
            ErrorCode::RateLimited
        );
        assert_eq!(
            map_error(200, &json!({"code": 2040})).code,
            ErrorCode::NotFound
        );
        assert_eq!(
            map_error(200, &json!({"code": 2042})).code,
            ErrorCode::Conflict
        );
        assert_eq!(
            map_error(200, &json!({"code": 2007})).code,
            ErrorCode::InvalidTickSize
        );
        assert_eq!(
            map_error(200, &json!({"code": 2005})).code,
            ErrorCode::InsufficientMargin
        );
        assert_eq!(
            map_error(200, &json!({"code": 702})).code,
            ErrorCode::AuthScopeMissing
        );
        let odd = map_error(200, &json!({"code": "x", "message": "m"}));
        assert_eq!(odd.code, ErrorCode::ValidationFailed);
        assert_eq!(odd.message, "m (200)");
    }

    /// Formats decimals like Python's `str(Decimal)`.
    #[test]
    fn python_decimal_text() {
        let d = |t: &str| t.parse::<Decimal>().unwrap();
        assert_eq!(py_decimal_str(d("0.00015")), "0.00015");
        assert_eq!(py_decimal_str(d("0.0000001")), "1E-7");
        assert_eq!(py_decimal_str(d("0.00000120")), "0.00000120");
        assert_eq!(py_decimal_str(d("0.000000120")), "1.20E-7");
        assert_eq!(py_decimal_str(d("12.50")), "12.50");
    }
}
