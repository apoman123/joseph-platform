// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Binance USDⓈ-M futures trading adapter (port of `binance.py`).
//!
//! Protocol facts (Binance developer docs, read 2026-11-23, sources cited
//! in the Python module):
//!
//! * REST `https://fapi.binance.com`; testnet `https://demo-fapi.binance.com`.
//! * SIGNED requests carry `X-MBX-APIKEY` and a lowercase hex HMAC-SHA256
//!   `signature` of the exact query string, which ends with `recvWindow`
//!   and `timestamp`; the clock offset is measured with `GET /fapi/v1/time`
//!   and resynced once on `-1021`.
//! * Limits: 2400 request weight per minute per IP; 300 orders per 10 s and
//!   1200 per minute per account (`X-MBX-USED-WEIGHT-1M` is observed).
//! * Conditional orders use `POST /fapi/v1/algoOrder` (`clientAlgoId`);
//!   `PUT /fapi/v1/order` modifies LIMIT orders only.
//! * User data: `POST /fapi/v1/listenKey` (kept alive with `PUT`), stream
//!   `wss://fstream.binance.com/private/ws/<listenKey>`; events
//!   `ORDER_TRADE_UPDATE`, `ALGO_UPDATE`, `ACCOUNT_UPDATE`,
//!   `listenKeyExpired`.
//!
//! Joseph trades one-way position mode only (`dualSidePosition=false`).

use std::collections::{BTreeSet, HashMap};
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
use crate::pyjson::{self, get, py_str, truthy};
use crate::ratelimit::{Budget, WindowLimiter};
use crate::signing;
use crate::wire;
use crate::ws::{Frame, StreamDriver, StreamSettings, StreamUpdate, WsConnection};

/// Venue code.
pub const VENUE: &str = "binance";
/// Mainnet REST host.
pub const REST_URL: &str = "https://fapi.binance.com";
/// Testnet REST host.
pub const TESTNET_REST_URL: &str = "https://demo-fapi.binance.com";
/// Mainnet private stream prefix.
pub const WS_URL: &str = "wss://fstream.binance.com/private/ws/";
/// Testnet private stream prefix.
pub const TESTNET_WS_URL: &str = "wss://demo-fstream.binance.com/private/ws/";
/// Spot-domain host of `apiRestrictions` (Rust adds the `sapi_url`
/// override key; Python hard-codes it).
pub const SAPI_URL: &str = "https://api.binance.com";
/// Seven days in milliseconds (`userTrades` window).
const SEVEN_DAYS_MS: i64 = 7 * 86_400_000;
/// Margin errors.
const MARGIN_NOT_ENOUGH: &[i64] = &[-2018, -2019, -2027, -2028];
/// Permission errors.
const PERMISSION: &[i64] = &[-1002, -1022, -2014, -2015, -4088, -4109];
/// Throttling errors.
const RATE: &[i64] = &[-1003, -1008, -1015];
/// Unknown-order errors.
const NOT_FOUND: &[i64] = &[-2011, -2013];
/// Quantity errors.
const LOT: &[i64] = &[-4003, -4004, -4005];
/// Price errors.
const TICK: &[i64] = &[-4014];
/// "No need to change margin type" / "position side": already set.
const IGNORABLE: &[&str] = &["-4046", "-4059"];

/// Returns the documented IP budget (2400 request weight per minute).
pub fn budgets() -> Vec<Budget> {
    vec![Budget::new("weight", 2_400, 60.0)]
}

/// Returns the documented per-account order budgets (300 per 10 s, 1200
/// per minute).
pub fn order_budgets() -> Vec<Budget> {
    vec![
        Budget::new("orders_10s", 300, 10.0),
        Budget::new("orders_1m", 1_200, 60.0),
    ]
}

/// Maps a Binance error answer (`status`, `payload`) to a domain error.
///
/// HTTP 5xx means the outcome is unknown; `-1021` (timestamp outside
/// `recvWindow`) means the request was not executed.
pub fn map_error(status: u16, payload: &Value) -> ExecutionError {
    let mut code: i64 = 0;
    let mut message = pyjson::head(&py_str(Some(payload)), 200);
    if pyjson::is_mapping(payload) {
        code = pyjson::py_int(Some(get(payload, "code").unwrap_or(&Value::from(0)))).unwrap_or(0);
        message = pyjson::head(&pyjson::str_field(payload, "msg", ""), 200);
    }
    let venue_code = if code != 0 {
        code.to_string()
    } else {
        status.to_string()
    };
    let text = format!("{message} ({venue_code})");
    let vc = Some(venue_code.as_str());
    if status >= 500 {
        return errors::timeout(format!("binance answered HTTP {status}; outcome unknown"));
    }
    if MARGIN_NOT_ENOUGH.contains(&code) {
        return errors::insufficient_margin(&text, VENUE, vc);
    }
    if PERMISSION.contains(&code) || matches!(status, 401 | 403) {
        return errors::venue_permission(
            &format!(
                "permission missing: the API key is invalid, IP-restricted or lacks USDⓈ-M \
                 futures trading ({text})"
            ),
            VENUE,
            vc,
        );
    }
    if RATE.contains(&code) {
        return errors::rate_limited(format!("binance throttled: {text}"), None);
    }
    if code == -1021 {
        return errors::unavailable(format!(
            "binance rejected the request timestamp ({text}); not executed"
        ));
    }
    let rejected = |contract: ErrorCode| errors::order_rejected(&text, VENUE, vc, contract);
    if NOT_FOUND.contains(&code) {
        return rejected(ErrorCode::NotFound);
    }
    if LOT.contains(&code) {
        return rejected(ErrorCode::InvalidLotSize);
    }
    if TICK.contains(&code) {
        return rejected(ErrorCode::InvalidTickSize);
    }
    match code {
        -4164 => rejected(ErrorCode::MinNotional),
        -4120 => rejected(ErrorCode::UnsupportedOrderType),
        -4116 => rejected(ErrorCode::Conflict),
        _ => rejected(ErrorCode::ValidationFailed),
    }
}

/// Maps a Binance order `status` to an OMS state.
fn order_status(status: &str) -> OrderState {
    match status {
        "PARTIALLY_FILLED" => OrderState::PartiallyFilled,
        "FILLED" => OrderState::Filled,
        "CANCELED" => OrderState::Canceled,
        "REJECTED" => OrderState::Rejected,
        "EXPIRED" | "EXPIRED_IN_MATCH" => OrderState::Expired,
        _ => OrderState::Acknowledged,
    }
}

/// Returns Binance's `timeInForce` of `tif`, `None` when undocumented.
fn tif_code(tif: TimeInForce) -> Option<&'static str> {
    match tif {
        TimeInForce::Gtc => Some("GTC"),
        TimeInForce::Ioc => Some("IOC"),
        TimeInForce::Fok => Some("FOK"),
        TimeInForce::PostOnly => Some("GTX"),
        _ => None,
    }
}

/// Mutable per-account Binance state.
#[derive(Debug, Default)]
pub struct BinanceState {
    /// Venue order id to client id (submits, streams, queries).
    pub order_ids: HashMap<String, String>,
    /// Client id to symbol for orders seen by this process.
    pub symbols: HashMap<String, String>,
    /// Symbols traded by this process (fills scan).
    pub traded: BTreeSet<String>,
    /// Leverage and margin mode applied per symbol.
    pub configured: HashMap<String, (i64, String)>,
    /// Current user-data listen key.
    pub listen_key: Option<String>,
}

/// Per-account Binance session.
#[derive(Debug)]
pub struct BinanceSession {
    /// Shared session part.
    base: SessionBase,
    /// Per-account order-count limiter.
    orders: Arc<WindowLimiter>,
    /// Mutable state.
    state: Mutex<BinanceState>,
}

impl VenueSession for BinanceSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

impl BinanceSession {
    /// Locks the mutable state.
    pub fn state(&self) -> MutexGuard<'_, BinanceState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records the `symbol` and venue order id `oid` (unless absent or
    /// empty) of client order `cid`.
    fn remember(&self, symbol: &str, cid: &str, oid: Option<&Value>) {
        let mut state = self.state();
        state.symbols.insert(cid.to_owned(), symbol.to_owned());
        state.traded.insert(symbol.to_owned());
        if let Some(oid) = oid
            && !matches!(oid, Value::Null)
            && oid.as_str() != Some("")
        {
            state.order_ids.insert(py_str(Some(oid)), cid.to_owned());
        }
    }
}

/// Converts the order object `row` to a venue state reported as
/// `client_order_id`.
fn order_state(row: &Value, client_order_id: &str) -> PortResult<VenueOrderState> {
    let status = order_status(&py_str(get(row, "status")));
    Ok(VenueOrderState {
        client_order_id: client_order_id.to_owned(),
        exchange_order_id: get(row, "orderId").map(|v| py_str(Some(v))),
        status,
        filled_base: wire::dec(get(row, "executedQty"))?,
        reason: (status == OrderState::Rejected).then(|| "rejected by binance".to_owned()),
        ts_ms: pyjson::int_or_zero_value(
            pyjson::first_truthy(&[get(row, "updateTime"), get(row, "time")]),
            VENUE,
        )?,
    })
}

/// Converts the algo (conditional) order `row` to a venue state, through
/// its triggered matching-engine order `actual` when given.
fn algo_state(row: &Value, actual: Option<&Value>) -> PortResult<VenueOrderState> {
    let cid = py_str(get(row, "clientAlgoId"));
    let exchange_order_id = format!("algo:{}", py_str(get(row, "algoId")));
    if let Some(actual) = actual {
        let mut state = order_state(actual, &cid)?;
        state.exchange_order_id = Some(exchange_order_id);
        return Ok(state);
    }
    let status = match py_str(get(row, "algoStatus")).as_str() {
        "CANCELED" | "FINISHED" => OrderState::Canceled,
        "REJECTED" => OrderState::Rejected,
        "EXPIRED" => OrderState::Expired,
        _ => OrderState::Acknowledged,
    };
    Ok(VenueOrderState {
        client_order_id: cid,
        exchange_order_id: Some(exchange_order_id),
        status,
        filled_base: Decimal::ZERO,
        reason: pyjson::text_or_none(get(row, "rm")),
        ts_ms: pyjson::int_or_zero_value(
            pyjson::first_truthy(&[get(row, "updateTime"), get(row, "createTime")]),
            VENUE,
        )?,
    })
}

/// Whether the parsed answer `payload` is an error (`code` < 0).
fn negative_code(payload: &Value) -> bool {
    get(payload, "code")
        .and_then(Value::as_i64)
        .is_some_and(|code| code < 0)
}

/// Binance USDⓈ-M futures over REST and the private user stream.
pub struct Binance {
    /// Adapter context.
    ctx: VenueContext,
    /// Mainnet REST, testnet REST, mainnet WS, testnet WS, spot REST.
    urls: [String; 5],
    /// REST clients by environment.
    clients: Mutex<HashMap<bool, Arc<VenueHttp>>>,
    /// Spot-domain client (key permissions).
    sapi: Mutex<Option<Arc<VenueHttp>>>,
    /// Measured clock offsets by environment (server minus local, ms).
    offsets: Mutex<HashMap<bool, i64>>,
}

impl std::fmt::Debug for Binance {
    /// Writes the venue only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Binance")
    }
}

/// Locks `mutex`, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Binance {
    /// Returns the protocol over `deps` (`urls` accepts `rest_url`,
    /// `testnet_rest_url`, `ws_url`, `testnet_ws_url` and `sapi_url`).
    pub fn new(deps: VenueDeps) -> Self {
        let documented =
            catalog::documented(VENUE).unwrap_or_else(|| unreachable!("binance is documented"));
        let ctx = VenueContext::new(documented, deps);
        let urls = [
            ctx.url("rest_url", REST_URL),
            ctx.url("testnet_rest_url", TESTNET_REST_URL),
            ctx.url("ws_url", WS_URL),
            ctx.url("testnet_ws_url", TESTNET_WS_URL),
            ctx.url("sapi_url", SAPI_URL),
        ];
        Self {
            ctx,
            urls,
            clients: Mutex::new(HashMap::new()),
            sapi: Mutex::new(None),
            offsets: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the REST client of the `sandbox` environment.
    fn client(&self, sandbox: bool) -> PortResult<Arc<VenueHttp>> {
        let mut clients = lock(&self.clients);
        if let Some(client) = clients.get(&sandbox) {
            return Ok(Arc::clone(client));
        }
        let limiter = self
            .ctx
            .limiter(budgets(), self.ctx.options().max_rate_wait_s);
        let url = &self.urls[usize::from(sandbox)];
        let client = Arc::new(self.ctx.http(url, limiter)?);
        clients.insert(sandbox, Arc::clone(&client));
        Ok(client)
    }

    /// Returns the spot-domain client (its own 600 weight per minute).
    fn sapi_client(&self) -> PortResult<Arc<VenueHttp>> {
        let mut sapi = lock(&self.sapi);
        if let Some(client) = sapi.as_ref() {
            return Ok(Arc::clone(client));
        }
        let limiter = self.ctx.limiter(
            vec![Budget::new("weight", 600, 60.0)],
            self.ctx.options().max_rate_wait_s,
        );
        let client = Arc::new(self.ctx.http(&self.urls[4], limiter)?);
        *sapi = Some(Arc::clone(&client));
        Ok(client)
    }

    /// Measures the server clock offset of the `sandbox` environment
    /// (`GET /fapi/v1/time`); returns server minus local milliseconds.
    async fn sync_time(&self, sandbox: bool) -> PortResult<i64> {
        let before = self.ctx.now_ms();
        let reply = self
            .client(sandbox)?
            .request(Request {
                method: "GET",
                path: "/fapi/v1/time",
                ..Request::default()
            })
            .await?;
        let after = self.ctx.now_ms();
        if reply.status != 200 || !pyjson::is_mapping(&reply.payload) {
            return Err(map_error(reply.status, &reply.payload));
        }
        let server = pyjson::int_value(
            Some(pyjson::require(&reply.payload, "serverTime", VENUE)?),
            VENUE,
        )?;
        let offset = server - (before + after).div_euclid(2);
        lock(&self.offsets).insert(sandbox, offset);
        Ok(offset)
    }

    /// Sends a SIGNED request with business `params` in order, resyncing
    /// the clock once on `-1021`.
    ///
    /// The query is the parameters, then `recvWindow` and `timestamp`
    /// (local time plus the measured offset), RFC 3986-encoded; its
    /// lowercase hex HMAC-SHA256 is appended as `signature` and the key
    /// goes in `X-MBX-APIKEY`. `weight` is the IP weight; `order` requests
    /// count against the order budgets instead. `spot` requests go to the
    /// spot domain, without measuring the offset first or retrying.
    #[allow(clippy::too_many_arguments)]
    async fn signed(
        &self,
        session: &BinanceSession,
        method: &str,
        path: &str,
        params: &[(&str, String)],
        weight: u64,
        order: bool,
        spot: bool,
    ) -> PortResult<Value> {
        let sandbox = session.base.sandbox;
        let target = if spot {
            self.sapi_client()?
        } else {
            self.client(sandbox)?
        };
        if !spot && !lock(&self.offsets).contains_key(&sandbox) {
            self.sync_time(sandbox).await?;
        }
        let key = session.base.credentials.get("api_key");
        let secret = session.base.credentials.get("api_secret");
        for attempt in 0..2 {
            let offset = lock(&self.offsets).get(&sandbox).copied().unwrap_or(0);
            let mut pairs: Vec<(&str, String)> = params.to_vec();
            pairs.push(("recvWindow", self.ctx.options().recv_window_ms.to_string()));
            pairs.push(("timestamp", (self.ctx.now_ms() + offset).to_string()));
            let mut query = signing::encode_query(&pairs);
            let signature = signing::hmac_sha256_hex(&secret, &query);
            query.push_str("&signature=");
            query.push_str(&signature);
            if order {
                session
                    .orders
                    .acquire(&[("orders_10s", 1), ("orders_1m", 1)])
                    .await?;
            }
            let headers = [("X-MBX-APIKEY", key.clone())];
            let costs = [("weight", if order { 0 } else { weight })];
            let reply = target
                .request(Request {
                    method,
                    path,
                    query: &query,
                    headers: &headers,
                    costs: &costs,
                    ..Request::default()
                })
                .await?;
            if let Some(used) = reply.headers.get("x-mbx-used-weight-1m")
                && !used.is_empty()
                && used.bytes().all(|b| b.is_ascii_digit())
                && let Ok(used) = used.parse::<u64>()
            {
                target.limiter.observe("weight", used);
            }
            let payload = reply.payload;
            let failed = reply.status >= 400 || negative_code(&payload);
            if !failed {
                return Ok(payload);
            }
            if attempt == 0 && !spot && get(&payload, "code").and_then(Value::as_i64) == Some(-1021)
            {
                self.sync_time(sandbox).await?;
                continue;
            }
            return Err(map_error(reply.status, &payload));
        }
        Err(errors::unavailable("binance clock resync failed"))
    }

    /// Sends a futures SIGNED request costing `weight`.
    async fn get(
        &self,
        session: &BinanceSession,
        path: &str,
        params: &[(&str, String)],
        weight: u64,
    ) -> PortResult<Value> {
        self.signed(session, "GET", path, params, weight, false, false)
            .await
    }

    /// Finds the symbol of client order `cid` (this process, then the OMS).
    fn symbol_for(&self, session: &BinanceSession, cid: &str) -> PortResult<String> {
        if let Some(symbol) = session.state().symbols.get(cid) {
            return Ok(symbol.clone());
        }
        let Some(known) = self.ctx.directory().find(&session.base.account_id, cid) else {
            return Err(errors::unavailable(format!(
                "binance needs the symbol of {cid}; the OMS has no record"
            )));
        };
        let symbol = self.ctx.symbol(&known.instrument_id)?;
        session
            .state()
            .symbols
            .insert(cid.to_owned(), symbol.clone());
        Ok(symbol)
    }

    /// Whether client order `cid` is a conditional order (OMS record, else
    /// a `-sl` protective leg).
    fn is_algo(&self, session: &BinanceSession, cid: &str) -> bool {
        match self.ctx.directory().find(&session.base.account_id, cid) {
            Some(known) => matches!(
                known.order_type,
                OrderType::StopMarket | OrderType::StopLimit
            ),
            None => cid.ends_with("-sl"),
        }
    }

    /// Learns venue order ids of `symbol` since `since_ms` (`allOrders`,
    /// `allAlgoOrders`).
    async fn map_symbol_orders(
        &self,
        session: &BinanceSession,
        symbol: &str,
        since_ms: i64,
    ) -> PortResult<()> {
        let params = [
            ("symbol", symbol.to_owned()),
            ("startTime", since_ms.to_string()),
            ("limit", "1000".to_owned()),
        ];
        let rows = self.get(session, "/fapi/v1/allOrders", &params, 5).await?;
        for row in pyjson::items(&rows, VENUE)? {
            let oid = pyjson::require(row, "orderId", VENUE)?;
            session.remember(symbol, &py_str(get(row, "clientOrderId")), Some(oid));
        }
        let algos = self
            .get(session, "/fapi/v1/allAlgoOrders", &params, 5)
            .await?;
        for row in pyjson::items(&algos, VENUE)? {
            let actual = get(row, "actualOrderId").filter(|v| truthy(Some(v)));
            session.remember(symbol, &py_str(get(row, "clientAlgoId")), actual);
        }
        Ok(())
    }

    /// Resolves the triggered conditional order `algo` of `symbol` through
    /// its real order.
    async fn algo_with_actual(
        &self,
        session: &BinanceSession,
        symbol: &str,
        algo: &Value,
    ) -> PortResult<VenueOrderState> {
        let cid = py_str(get(algo, "clientAlgoId"));
        let actual_id = get(algo, "actualOrderId");
        let Some(actual_id) = actual_id.filter(|v| truthy(Some(v))) else {
            return algo_state(algo, None);
        };
        session.remember(symbol, &cid, Some(actual_id));
        let actual = self
            .get(
                session,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.to_owned()),
                    ("orderId", py_str(Some(actual_id))),
                ],
                1,
            )
            .await?;
        algo_state(algo, Some(&actual))
    }

    /// Applies margin type and leverage of `request` on `symbol` before an
    /// opening order.
    async fn configure(
        &self,
        session: &BinanceSession,
        symbol: &str,
        request: &VenueOrderRequest,
    ) -> PortResult<()> {
        if request.reduce_only {
            return Ok(());
        }
        let leverage = request.leverage;
        if leverage != leverage.trunc() || leverage < Decimal::ONE {
            return Err(errors::order_rejected(
                "binance leverage must be a whole number",
                VENUE,
                None,
                ErrorCode::ValidationFailed,
            ));
        }
        let mode = if request.margin_mode == MarginMode::Isolated {
            "ISOLATED"
        } else {
            "CROSSED"
        };
        let whole = i64::try_from(leverage.trunc()).map_err(|_| {
            errors::order_rejected(
                "binance leverage must be a whole number",
                VENUE,
                None,
                ErrorCode::ValidationFailed,
            )
        })?;
        let wanted = (whole, mode.to_owned());
        if session.state().configured.get(symbol) == Some(&wanted) {
            return Ok(());
        }
        let margin = self
            .signed(
                session,
                "POST",
                "/fapi/v1/marginType",
                &[
                    ("symbol", symbol.to_owned()),
                    ("marginType", mode.to_owned()),
                ],
                1,
                false,
                false,
            )
            .await;
        if let Err(err) = margin
            && !(errors::is_order_rejected(&err)
                && errors::venue_code(&err).is_some_and(|c| IGNORABLE.contains(&c)))
        {
            return Err(err);
        }
        self.signed(
            session,
            "POST",
            "/fapi/v1/leverage",
            &[
                ("symbol", symbol.to_owned()),
                ("leverage", whole.to_string()),
            ],
            1,
            false,
            false,
        )
        .await?;
        session.state().configured.insert(symbol.to_owned(), wanted);
        Ok(())
    }

    /// Creates (`POST`) or extends (`PUT`) the listen key of `session`
    /// (USER_STREAM: API key header, not signed).
    async fn listen_key(&self, session: &BinanceSession, method: &str) -> PortResult<String> {
        let headers = [("X-MBX-APIKEY", session.base.credentials.get("api_key"))];
        let reply = self
            .client(session.base.sandbox)?
            .request(Request {
                method,
                path: "/fapi/v1/listenKey",
                headers: &headers,
                ..Request::default()
            })
            .await?;
        if reply.status >= 400 || !pyjson::is_mapping(&reply.payload) {
            return Err(map_error(reply.status, &reply.payload));
        }
        let key = py_str(Some(pyjson::require(&reply.payload, "listenKey", VENUE)?));
        session.state().listen_key = Some(key.clone());
        Ok(key)
    }

    /// Parses one user-data `frame` of `session`.
    ///
    /// # Errors
    ///
    /// Unparsable frames (counted and skipped by the stream).
    pub fn parse(&self, session: &BinanceSession, frame: Frame) -> PortResult<Vec<StreamUpdate>> {
        let text = frame.into_text()?;
        let message = parse_json(&text).map_err(|_| errors::bad_payload(VENUE, "frame"))?;
        if !pyjson::is_mapping(&message) {
            return Ok(Vec::new());
        }
        match get(&message, "e").and_then(Value::as_str) {
            Some("listenKeyExpired") => Ok(vec![StreamUpdate::reconnect()]),
            Some("ORDER_TRADE_UPDATE") => {
                self.order_update(session, pyjson::require(&message, "o", VENUE)?)
            }
            Some("ALGO_UPDATE") => algo_update(session, pyjson::require(&message, "o", VENUE)?),
            Some("ACCOUNT_UPDATE") => self.account_update(
                pyjson::require(&message, "a", VENUE)?,
                pyjson::int_field(&message, "E", 0, VENUE)?,
            ),
            _ => Ok(Vec::new()),
        }
    }

    /// Converts `ORDER_TRADE_UPDATE.o` into order (and fill) updates.
    fn order_update(&self, session: &BinanceSession, o: &Value) -> PortResult<Vec<StreamUpdate>> {
        let oid = py_str(get(o, "i"));
        let known = session.state().order_ids.get(&oid).cloned();
        let cid = known
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| py_str(get(o, "c")));
        session.remember(
            &py_str(get(o, "s")),
            &cid,
            Some(&Value::String(oid.clone())),
        );
        let status = order_status(&py_str(get(o, "X")));
        let ts = pyjson::int_field(o, "T", 0, VENUE)?;
        let mut updates = Vec::new();
        if get(o, "x").and_then(Value::as_str) == Some("TRADE")
            && wire::dec(get(o, "l"))? > Decimal::ZERO
        {
            updates.push(StreamUpdate::fill(VenueFill {
                exchange_fill_id: format!("{}:{}", py_str(get(o, "s")), py_str(get(o, "t"))),
                client_order_id: cid.clone(),
                price: wire::dec(get(o, "L"))?,
                quantity_base: wire::dec(get(o, "l"))?,
                fee: wire::dec(get(o, "n"))?,
                fee_asset: pyjson::first_truthy(&[get(o, "N")])
                    .map_or_else(|| "USDT".to_owned(), |v| py_str(Some(v))),
                liquidity: if truthy(get(o, "m")) {
                    "maker"
                } else {
                    "taker"
                }
                .to_owned(),
                ts_ms: ts,
            }));
        }
        updates.push(StreamUpdate::order(VenueOrderState {
            client_order_id: cid,
            exchange_order_id: Some(oid),
            status,
            filled_base: wire::dec(get(o, "z"))?,
            reason: (status == OrderState::Expired)
                .then(|| format!("expired (reason {})", pyjson::str_field(o, "er", "?"))),
            ts_ms: ts,
        }));
        Ok(updates)
    }

    /// Converts `ACCOUNT_UPDATE.a` (positions and the USDT wallet balance)
    /// at event time `ts_ms`.
    fn account_update(&self, a: &Value, ts_ms: i64) -> PortResult<Vec<StreamUpdate>> {
        let mut updates = Vec::new();
        for p in pyjson::items(get(a, "P").unwrap_or(&Value::Array(Vec::new())), VENUE)? {
            let side = match get(p, "ps") {
                None => "BOTH".to_owned(),
                present => py_str(present),
            };
            if side != "BOTH" {
                continue;
            }
            updates.push(StreamUpdate::position(VenuePosition {
                instrument_id: self
                    .ctx
                    .instrument(&py_str(Some(pyjson::require(p, "s", VENUE)?))),
                signed_qty: wire::dec(get(p, "pa"))?,
                entry_price: wire::opt_dec(get(p, "ep"))?,
                unmanaged_note: None,
            }));
        }
        for balance in pyjson::items(get(a, "B").unwrap_or(&Value::Array(Vec::new())), VENUE)? {
            if get(balance, "a").and_then(Value::as_str) == Some("USDT") {
                updates.push(StreamUpdate::balance(VenueAccountSnapshot {
                    equity: wire::dec(get(balance, "wb"))?,
                    available_margin: wire::dec(get(balance, "cw"))?,
                    currency: "USDT".to_owned(),
                    ts_ms,
                    settled_cash: None,
                    unsettled_cash: None,
                }));
            }
        }
        Ok(updates)
    }
}

/// Converts `ALGO_UPDATE.o` (conditional orders) of `session`;
/// `TRIGGERING`/`TRIGGERED` only map the real order id.
fn algo_update(session: &BinanceSession, o: &Value) -> PortResult<Vec<StreamUpdate>> {
    let cid = py_str(get(o, "caid"));
    let actual = get(o, "ai").filter(|v| truthy(Some(v)));
    session.remember(&py_str(get(o, "s")), &cid, actual);
    let status = py_str(get(o, "X"));
    if matches!(status.as_str(), "TRIGGERING" | "TRIGGERED") {
        return Ok(Vec::new());
    }
    let filled = wire::dec(get(o, "aq"))?;
    let mapped = match status.as_str() {
        "NEW" => OrderState::Acknowledged,
        "CANCELED" => OrderState::Canceled,
        "REJECTED" => OrderState::Rejected,
        "EXPIRED" => OrderState::Expired,
        "FINISHED" if filled >= wire::dec(get(o, "q"))? => OrderState::Filled,
        "FINISHED" => OrderState::Canceled,
        _ => return Ok(Vec::new()),
    };
    Ok(vec![StreamUpdate::order(VenueOrderState {
        client_order_id: cid,
        exchange_order_id: Some(format!("algo:{}", py_str(get(o, "aid")))),
        status: mapped,
        filled_base: filled,
        reason: pyjson::text_or_none(get(o, "rm")),
        ts_ms: pyjson::int_or_zero_value(get(o, "tt"), VENUE)?,
    })])
}

impl VenueProtocol for Binance {
    type Session = BinanceSession;
    const REQUIRED_FIELDS: &'static [&'static str] = &["api_key", "api_secret"];
    const SANDBOX_NAME: Option<&'static str> = Some("the Binance USDⓈ-M futures testnet");

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds a session with its own order-count limiter.
    fn new_session(&self, base: SessionBase) -> BinanceSession {
        BinanceSession {
            base,
            orders: self
                .ctx
                .limiter(order_budgets(), self.ctx.options().max_rate_wait_s),
            state: Mutex::new(BinanceState::default()),
        }
    }

    /// Checks `GET /fapi/v1/time` and records the clock offset.
    async fn probe_health(&self, sandbox: bool) -> PortResult<()> {
        let offset = self.sync_time(sandbox).await?;
        if offset.abs() > 60_000 {
            log::warn(&format!("binance clock offset is {offset} ms"));
        }
        Ok(())
    }

    /// Checks `GET /fapi/v1/accountConfig` (trading allowed, one-way mode)
    /// and, on mainnet, `GET /sapi/v1/account/apiRestrictions` (futures
    /// enabled, withdrawals disabled).
    async fn probe_permissions(&self, session: &BinanceSession) -> PortResult<Vec<String>> {
        let config = self.get(session, "/fapi/v1/accountConfig", &[], 5).await?;
        if !truthy(get(&config, "canTrade")) {
            return Err(errors::venue_permission(
                "permission missing: this futures account cannot trade (canTrade=false)",
                VENUE,
                None,
            ));
        }
        if truthy(get(&config, "dualSidePosition")) {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "the account uses Hedge position mode; switch Binance USDⓈ-M to One-way mode \
                 to trade with Joseph",
            ));
        }
        let mut notes = vec!["Position mode: One-way (verified).".to_owned()];
        if truthy(get(&config, "multiAssetsMargin")) {
            notes.push("Multi-assets margin is on: balances are in USD.".to_owned());
        }
        if !session.base.sandbox {
            let rules = self
                .signed(
                    session,
                    "GET",
                    "/sapi/v1/account/apiRestrictions",
                    &[],
                    1,
                    false,
                    true,
                )
                .await?;
            if !truthy(get(&rules, "enableFutures")) {
                return Err(errors::venue_permission(
                    "permission missing: enable Futures on this API key",
                    VENUE,
                    None,
                ));
            }
            if truthy(get(&rules, "enableWithdrawals")) {
                return Err(errors::venue_permission(
                    "the API key can withdraw funds; create a key without withdrawal permission",
                    VENUE,
                    None,
                ));
            }
            notes.push("API key: futures enabled, withdrawals disabled.".to_owned());
        }
        notes.push(
            "Stop orders use the Algo Order API (conditional orders cannot be modified until \
             triggered)."
                .to_owned(),
        );
        Ok(notes)
    }

    /// Reads `GET /fapi/v3/account` (margin and available balance).
    async fn snapshot(&self, session: &BinanceSession) -> PortResult<VenueAccountSnapshot> {
        let payload = self.get(session, "/fapi/v3/account", &[], 5).await?;
        Ok(VenueAccountSnapshot {
            equity: wire::dec(get(&payload, "totalMarginBalance"))?,
            available_margin: wire::dec(get(&payload, "availableBalance"))?,
            currency: "USDT".to_owned(),
            ts_ms: self.ctx.now_ms(),
            settled_cash: None,
            unsettled_cash: None,
        })
    }

    /// Reads open orders and open conditional orders (weight 40 each).
    async fn open_orders(&self, session: &BinanceSession) -> PortResult<Vec<VenueOrderState>> {
        let rows = self.get(session, "/fapi/v1/openOrders", &[], 40).await?;
        let mut result = Vec::new();
        for row in pyjson::items(&rows, VENUE)? {
            let cid = py_str(get(row, "clientOrderId"));
            let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
            session.remember(&symbol, &cid, get(row, "orderId"));
            result.push(order_state(row, &cid)?);
        }
        let algos = self
            .get(session, "/fapi/v1/openAlgoOrders", &[], 40)
            .await?;
        for row in pyjson::items(&algos, VENUE)? {
            let cid = py_str(get(row, "clientAlgoId"));
            let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
            session.remember(&symbol, &cid, None);
            result.push(algo_state(row, None)?);
        }
        Ok(result)
    }

    /// Reads `GET /fapi/v3/positionRisk` (one-way: `positionAmt` is
    /// signed).
    async fn positions(&self, session: &BinanceSession) -> PortResult<Vec<VenuePosition>> {
        let rows = self.get(session, "/fapi/v3/positionRisk", &[], 5).await?;
        let mut result = Vec::new();
        for row in pyjson::items(&rows, VENUE)? {
            let qty = wire::dec(get(row, "positionAmt"))?;
            if qty.is_zero() {
                continue;
            }
            let symbol = py_str(Some(pyjson::require(row, "symbol", VENUE)?));
            session.state().traded.insert(symbol.clone());
            result.push(VenuePosition {
                instrument_id: self.ctx.instrument(&symbol),
                signed_qty: qty,
                entry_price: wire::opt_dec(get(row, "entryPrice"))?,
                unmanaged_note: None,
            });
        }
        Ok(result)
    }

    /// Reads `GET /fapi/v1/userTrades` per traded symbol (this process and
    /// the OMS directory), learning unknown order ids once per symbol.
    async fn fills(&self, session: &BinanceSession, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        // userTrades refuses a startTime more than seven days back; one
        // minute of margin keeps the request valid when it arrives.
        let start = since_ms.max(self.ctx.now_ms() - SEVEN_DAYS_MS + 60_000);
        let mut symbols: BTreeSet<String> = session.state().traded.clone();
        let prefix = format!("{VENUE}:perp:");
        for known in self.ctx.directory().recent(&session.base.account_id, start) {
            if known.instrument_id.starts_with(&prefix) {
                symbols.insert(self.ctx.symbol(&known.instrument_id)?);
            }
        }
        let mut fills = Vec::new();
        for symbol in symbols {
            let rows = self
                .get(
                    session,
                    "/fapi/v1/userTrades",
                    &[
                        ("symbol", symbol.clone()),
                        ("startTime", start.to_string()),
                        ("limit", "1000".to_owned()),
                    ],
                    5,
                )
                .await?;
            let rows = pyjson::items(&rows, VENUE)?;
            let unknown = {
                let state = session.state();
                rows.iter()
                    .any(|r| !state.order_ids.contains_key(&py_str(get(r, "orderId"))))
            };
            if unknown {
                self.map_symbol_orders(session, &symbol, start).await?;
            }
            for row in rows {
                let cid = session
                    .state()
                    .order_ids
                    .get(&py_str(get(row, "orderId")))
                    .cloned();
                let Some(cid) = cid else {
                    continue;
                };
                fills.push(VenueFill {
                    exchange_fill_id: format!(
                        "{symbol}:{}",
                        py_str(Some(pyjson::require(row, "id", VENUE)?))
                    ),
                    client_order_id: cid,
                    price: wire::dec(get(row, "price"))?,
                    quantity_base: wire::dec(get(row, "qty"))?,
                    fee: wire::dec(get(row, "commission"))?,
                    fee_asset: pyjson::str_field(row, "commissionAsset", "USDT"),
                    liquidity: if truthy(get(row, "maker")) {
                        "maker"
                    } else {
                        "taker"
                    }
                    .to_owned(),
                    ts_ms: pyjson::int_field(row, "time", 0, VENUE)?,
                });
            }
        }
        fills.sort_by_key(|f| f.ts_ms);
        Ok(fills)
    }

    /// Places `POST /fapi/v1/order` or, for stops, `POST
    /// /fapi/v1/algoOrder`; a duplicate client id resolves to the
    /// existing order.
    async fn submit(
        &self,
        session: &BinanceSession,
        request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        let symbol = self.ctx.symbol(&request.instrument_id)?;
        let kind = request.order_type;
        let tif = tif_code(request.time_in_force).ok_or_else(|| {
            ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "binance has no such time in force",
            )
        })?;
        if kind == OrderType::Market && tif == "GTX" {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "post-only market orders are not possible",
            ));
        }
        self.configure(session, &symbol, request).await?;
        let cid = request.client_order_id.clone();
        let side = if request.side == OrderSide::Buy {
            "BUY"
        } else {
            "SELL"
        };
        let conditional = matches!(kind, OrderType::StopMarket | OrderType::StopLimit);
        let mut params: Vec<(&str, String)>;
        let path;
        if conditional {
            let trigger = request
                .trigger_price
                .ok_or_else(|| missing("a trigger price"))?;
            params = vec![
                ("algoType", "CONDITIONAL".to_owned()),
                ("symbol", symbol.clone()),
                ("side", side.to_owned()),
                (
                    "type",
                    if kind == OrderType::StopMarket {
                        "STOP_MARKET"
                    } else {
                        "STOP"
                    }
                    .to_owned(),
                ),
                ("quantity", wire::text(request.quantity_base)),
                ("triggerPrice", wire::text(trigger)),
                (
                    "workingType",
                    if request.trigger_basis == Some(PriceBasis::Last) {
                        "CONTRACT_PRICE"
                    } else {
                        "MARK_PRICE"
                    }
                    .to_owned(),
                ),
                ("clientAlgoId", cid.clone()),
            ];
            if kind == OrderType::StopLimit {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                params.push(("price", wire::text(price)));
                params.push(("timeInForce", tif.to_owned()));
            }
            path = "/fapi/v1/algoOrder";
        } else {
            params = vec![
                ("symbol", symbol.clone()),
                ("side", side.to_owned()),
                (
                    "type",
                    if kind == OrderType::Market {
                        "MARKET"
                    } else {
                        "LIMIT"
                    }
                    .to_owned(),
                ),
                ("quantity", wire::text(request.quantity_base)),
                ("newClientOrderId", cid.clone()),
                ("newOrderRespType", "RESULT".to_owned()),
            ];
            if kind == OrderType::Limit {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                params.push(("price", wire::text(price)));
                params.push(("timeInForce", tif.to_owned()));
            }
            path = "/fapi/v1/order";
        }
        if request.reduce_only {
            params.push(("reduceOnly", "true".to_owned()));
        }
        {
            let mut state = session.state();
            state.symbols.insert(cid.clone(), symbol.clone());
            state.traded.insert(symbol.clone());
        }
        let row = match self
            .signed(session, "POST", path, &params, 1, true, false)
            .await
        {
            Ok(row) => row,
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
        let state = if conditional {
            algo_state(&row, None)?
        } else {
            session.remember(&symbol, &cid, get(&row, "orderId"));
            order_state(&row, &cid)?
        };
        Ok(VenueSubmitResult {
            accepted: state.status != OrderState::Rejected,
            state,
            fills: Vec::new(),
        })
    }

    /// Cancels `DELETE /fapi/v1/order` or `DELETE /fapi/v1/algoOrder`.
    async fn cancel(
        &self,
        session: &BinanceSession,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let symbol = self.symbol_for(session, client_order_id)?;
        if self.is_algo(session, client_order_id) {
            self.signed(
                session,
                "DELETE",
                "/fapi/v1/algoOrder",
                &[("clientAlgoId", client_order_id.to_owned())],
                1,
                false,
                false,
            )
            .await?;
            return self.query(session, client_order_id).await?.ok_or_else(|| {
                errors::order_rejected(
                    "conditional order vanished",
                    VENUE,
                    None,
                    ErrorCode::NotFound,
                )
            });
        }
        let row = self
            .signed(
                session,
                "DELETE",
                "/fapi/v1/order",
                &[
                    ("symbol", symbol),
                    ("origClientOrderId", client_order_id.to_owned()),
                ],
                1,
                false,
                false,
            )
            .await?;
        order_state(&row, client_order_id)
    }

    /// Modifies a LIMIT order (`PUT /fapi/v1/order`); unchanged side,
    /// quantity and price come from the order itself.
    async fn amend(
        &self,
        session: &BinanceSession,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        if trigger_price.is_some() || self.is_algo(session, client_order_id) {
            return Err(errors::order_rejected(
                "binance cannot modify conditional orders",
                VENUE,
                None,
                ErrorCode::Unsupported,
            ));
        }
        let symbol = self.symbol_for(session, client_order_id)?;
        let current = self
            .get(
                session,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.clone()),
                    ("origClientOrderId", client_order_id.to_owned()),
                ],
                1,
            )
            .await?;
        let side = py_str(Some(pyjson::require(&current, "side", VENUE)?));
        let quantity = match quantity_base {
            Some(q) => wire::text(q),
            None => py_str(Some(pyjson::require(&current, "origQty", VENUE)?)),
        };
        let price = match limit_price {
            Some(p) => wire::text(p),
            None => py_str(Some(pyjson::require(&current, "price", VENUE)?)),
        };
        let row = self
            .signed(
                session,
                "PUT",
                "/fapi/v1/order",
                &[
                    ("symbol", symbol),
                    ("origClientOrderId", client_order_id.to_owned()),
                    ("side", side),
                    ("quantity", quantity),
                    ("price", price),
                ],
                1,
                true,
                false,
            )
            .await?;
        order_state(&row, client_order_id)
    }

    /// Queries `GET /fapi/v1/order` or `GET /fapi/v1/algoOrder`; `None`
    /// when Binance has no such order.
    async fn query(
        &self,
        session: &BinanceSession,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let symbol = self.symbol_for(session, client_order_id)?;
        if self.is_algo(session, client_order_id) {
            let algo = match self
                .get(
                    session,
                    "/fapi/v1/algoOrder",
                    &[("clientAlgoId", client_order_id.to_owned())],
                    1,
                )
                .await
            {
                Ok(algo) => algo,
                Err(err) if errors::is_order_rejected_with(&err, ErrorCode::NotFound) => {
                    return Ok(None);
                }
                Err(err) => return Err(err),
            };
            return self
                .algo_with_actual(session, &symbol, &algo)
                .await
                .map(Some);
        }
        let row = match self
            .get(
                session,
                "/fapi/v1/order",
                &[
                    ("symbol", symbol.clone()),
                    ("origClientOrderId", client_order_id.to_owned()),
                ],
                1,
            )
            .await
        {
            Ok(row) => row,
            Err(err) if errors::is_order_rejected_with(&err, ErrorCode::NotFound) => {
                return Ok(None);
            }
            Err(err) => return Err(err),
        };
        session.remember(&symbol, client_order_id, get(&row, "orderId"));
        order_state(&row, client_order_id).map(Some)
    }

    /// Describes the user-data stream: a fresh listen key per connection,
    /// `PUT` keepalive every 30 min, reconnect before the 24 h limit.
    fn stream_driver(protocol: Arc<Self>, session: Arc<BinanceSession>) -> Arc<dyn StreamDriver> {
        let mut settings = StreamSettings::new("binance user stream");
        settings.idle_timeout_s = 600.0;
        settings.keepalive = true;
        settings.keepalive_interval_s = 1_800.0;
        settings.max_session_s = Some(23.0 * 3_600.0);
        Arc::new(BinanceStream {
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

/// The private stream of one Binance session.
struct BinanceStream {
    /// Protocol.
    protocol: Arc<Binance>,
    /// Session.
    session: Arc<BinanceSession>,
    /// Timing.
    settings: StreamSettings,
}

impl StreamDriver for BinanceStream {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the stream URL with a fresh listen key.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        Box::pin(async move {
            let base = &self.protocol.urls[2 + usize::from(self.session.base.sandbox)];
            let key = self.protocol.listen_key(&self.session, "POST").await?;
            Ok(format!("{base}{key}"))
        })
    }

    /// Sends nothing: the listen key in the URL selects the account.
    fn on_open<'a>(
        &'a self,
        _connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(std::future::ready(Ok(())))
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

    /// Extends the listen key.
    fn keepalive(&self) -> BoxFuture<'_, PortResult<()>> {
        Box::pin(async move {
            self.protocol.listen_key(&self.session, "PUT").await?;
            Ok(())
        })
    }
}
