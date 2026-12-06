// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Hyperliquid perpetuals trading adapter, API wallet (agent) signing
//! (port of `hyperliquid.py`).
//!
//! Protocol facts (Hyperliquid docs and the official SDK, read
//! 2026-11-23, sources cited in the Python module):
//!
//! * REST `https://api.hyperliquid.xyz` (`/info`, `/exchange`); testnet
//!   `https://api.hyperliquid-testnet.xyz`; WebSocket `…/ws`.
//! * L1 actions are signed by an approved API (agent) wallet over the
//!   EIP-712 phantom agent of the msgpack action hash
//!   ([`crate::hyperliquid_signing`]); each carries `expiresAfter` one
//!   minute past its nonce.
//! * Nonces are millisecond timestamps, strictly increasing per signer.
//!   Info queries use the master account address, never the agent's.
//! * Prices: at most 5 significant figures and `6 - szDecimals` decimals
//!   (integers always allowed); sizes use `szDecimals`. Market orders are
//!   IOC limits priced off the mid with a slippage band.
//! * `cloid` is 16 bytes hex; Joseph client ids encode reversibly
//!   (`wire::cloid_of`).
//! * Limits: 1200 weight per minute per IP; exchange actions weigh 1;
//!   `clearinghouseState`/`orderStatus`/`allMids` 2; `userRole` 60; other
//!   info 20.
//! * Heartbeat: `{"method": "ping"}`; the server closes connections
//!   silent for 60 s.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use joseph_execution_core::enums::{MarginMode, OrderSide, OrderState, OrderType, TimeInForce};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::{Map, Value};

use crate::catalog;
use crate::credentials::VenueCredentials;
use crate::errors;
use crate::http::{Request, VenueHttp, parse_json};
use crate::hyperliquid_signing::{AgentKey, price_wire, valid_price};
use crate::live::{SessionBase, VenueContext, VenueDeps, VenueProtocol, VenueSession, resync};
use crate::pyjson::{self, Json, get, py_str, truthy};
use crate::ratelimit::Budget;
use crate::wire;
use crate::ws::{Frame, StreamDriver, StreamSettings, StreamUpdate, WsConnection};

/// Venue code.
pub const VENUE: &str = "hyperliquid";
/// Mainnet REST host.
pub const REST_URL: &str = "https://api.hyperliquid.xyz";
/// Testnet REST host.
pub const TESTNET_REST_URL: &str = "https://api.hyperliquid-testnet.xyz";
/// Lifetime of the cached `meta` (asset ids and size decimals), seconds.
const META_TTL_S: f64 = 600.0;
/// Validity of a signed action past its nonce, milliseconds.
const EXPIRY_MS: i64 = 60_000;
/// User channels of the private stream.
const CHANNELS: [&str; 3] = ["orderUpdates", "userFills", "clearinghouseState"];

/// Maps a Hyperliquid error string to a domain error.
///
/// Hyperliquid answers with free-text errors, so the mapping matches
/// phrases from its documented error responses.
pub fn map_error(text: &str) -> ExecutionError {
    let message = pyjson::head(text, 200);
    let lowered = message.to_lowercase();
    let has = |phrase: &str| lowered.contains(phrase);
    if has("insufficient margin") || has("insufficient") {
        return errors::insufficient_margin(&message, VENUE, None);
    }
    if has("does not exist") || has("must deposit") || has("signature") {
        return errors::venue_permission(
            &format!(
                "permission missing: the API wallet is not approved for this account ({message})"
            ),
            VENUE,
            None,
        );
    }
    if has("never placed") || has("unknown oid") {
        return errors::order_rejected(&message, VENUE, None, ErrorCode::NotFound);
    }
    if has("tick size") {
        return errors::order_rejected(&message, VENUE, None, ErrorCode::InvalidTickSize);
    }
    if has("minimum value") {
        return errors::order_rejected(&message, VENUE, None, ErrorCode::MinNotional);
    }
    if has("rate limit") || has("too many") {
        return errors::rate_limited(format!("hyperliquid throttled: {message}"), None);
    }
    errors::order_rejected(&message, VENUE, None, ErrorCode::ValidationFailed)
}

/// Maps an `orderStatus`/`orderUpdates` status `name` of an order of
/// `orig` with `remaining` open.
fn status_of(name: &str, orig: Decimal, remaining: Decimal) -> OrderState {
    match name {
        "open" | "triggered" if remaining < orig => OrderState::PartiallyFilled,
        "open" | "triggered" => OrderState::Acknowledged,
        "filled" => OrderState::Filled,
        _ if name == "rejected" || name.ends_with("Rejected") => OrderState::Rejected,
        _ => OrderState::Canceled,
    }
}

/// Returns Hyperliquid's `tif` of `tif`, `None` for FOK and DAY.
fn tif_code(tif: TimeInForce) -> Option<&'static str> {
    match tif {
        TimeInForce::Gtc => Some("Gtc"),
        TimeInForce::Ioc => Some("Ioc"),
        TimeInForce::PostOnly => Some("Alo"),
        _ => None,
    }
}

/// Returns Python's `repr()` of an optional JSON value (strings quoted).
fn repr(value: Option<&Value>) -> String {
    match value {
        Some(Value::String(text)) => wire::py_repr_str(text),
        other => py_str(other),
    }
}

/// Returns `value or {}` of a value that must be an object when truthy.
///
/// # Errors
///
/// `INTERNAL` for a truthy non-object (Python raises on `.get`).
fn object_or_empty<'a>(value: Option<&'a Value>, empty: &'a Value) -> PortResult<&'a Value> {
    match value {
        Some(v) if truthy(Some(v)) => {
            if pyjson::is_mapping(v) {
                Ok(v)
            } else {
                Err(errors::bad_payload(VENUE, "expected an object"))
            }
        }
        _ => Ok(empty),
    }
}

/// Whether venue order id `oid` is present (not missing, null or empty).
fn has_oid(oid: Option<&Value>) -> bool {
    !matches!(oid, None | Some(Value::Null)) && oid.and_then(Value::as_str) != Some("")
}

/// Returns venue order id `oid` as text, `None` when it is missing.
fn oid_text(oid: Option<&Value>) -> Option<String> {
    has_oid(oid).then(|| py_str(oid))
}

/// Returns the first member of `data.get("statuses") or [default]`.
///
/// # Errors
///
/// `INTERNAL` when `data` is not an object or `statuses` not a list.
fn first_status(data: &Value, default: Value) -> PortResult<Value> {
    if !pyjson::is_mapping(data) {
        return Err(errors::bad_payload(VENUE, "expected an object"));
    }
    let statuses = pyjson::items_or_empty(get(data, "statuses"), VENUE)?;
    Ok(statuses.first().cloned().unwrap_or(default))
}

/// Builds a balance from a `clearinghouseState` (available = account
/// value - margin used), at `ts_ms` unless the state carries `time`.
fn balance(state: &Value, ts_ms: i64) -> PortResult<VenueAccountSnapshot> {
    let empty = Value::Object(Map::new());
    let summary = object_or_empty(get(state, "marginSummary"), &empty)?;
    let equity = wire::dec(get(summary, "accountValue"))?;
    let used = wire::dec(get(summary, "totalMarginUsed"))?;
    let ts_ms = if truthy(get(state, "time")) {
        pyjson::int_value(get(state, "time"), VENUE)?
    } else {
        ts_ms
    };
    Ok(VenueAccountSnapshot {
        equity,
        available_margin: Decimal::ZERO.max(equity - used),
        currency: "USDC".to_owned(),
        ts_ms,
        settled_cash: None,
        unsettled_cash: None,
    })
}

/// Converts a `WsFill`/`userFills` `row` of client order `cid` (the fee
/// is positive when paid, negative for rebates).
fn fill(row: &Value, cid: &str) -> PortResult<VenueFill> {
    Ok(VenueFill {
        exchange_fill_id: py_str(get(row, "tid")),
        client_order_id: cid.to_owned(),
        price: wire::dec(get(row, "px"))?,
        quantity_base: wire::dec(get(row, "sz"))?,
        fee: wire::dec(get(row, "fee"))?,
        fee_asset: pyjson::first_truthy(&[get(row, "feeToken")])
            .map_or_else(|| "USDC".to_owned(), |v| py_str(Some(v))),
        liquidity: if truthy(get(row, "crossed")) {
            "taker"
        } else {
            "maker"
        }
        .to_owned(),
        ts_ms: pyjson::int_field(row, "time", 0, VENUE)?,
    })
}

/// Returns the refusal of a request lacking `what` (the OMS validates
/// intents first, so this is a broken invariant; nothing is sent).
fn missing(what: &str) -> ExecutionError {
    ExecutionError::adapter_unavailable(
        ErrorCode::ValidationFailed,
        format!("the order lacks {what}; nothing was sent"),
    )
}

/// Locks `mutex`, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Perpetual asset metadata from `meta`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    /// Asset id (position in `universe`).
    pub index: i64,
    /// Coin.
    pub name: String,
    /// Size decimals.
    pub sz_decimals: i64,
}

/// Perpetual assets by coin.
type Assets = Arc<HashMap<String, Asset>>;

/// Mutable per-account Hyperliquid state.
#[derive(Debug, Default)]
pub struct HyperliquidState {
    /// Venue order id to client id.
    pub oids: HashMap<String, String>,
    /// Last nonce used by this signer.
    pub last_nonce: i64,
    /// Leverage and cross flag applied per asset.
    pub leverage: HashMap<i64, (i64, bool)>,
}

/// Per-account Hyperliquid session.
#[derive(Debug)]
pub struct HyperliquidSession {
    /// Shared session part.
    base: SessionBase,
    /// Master account address (info queries), lower case.
    pub user: String,
    /// API wallet address (signer), lower case.
    pub agent: String,
    /// API wallet key (`None` only for keys the credential check refuses).
    key: Option<AgentKey>,
    /// Mutable state.
    state: Mutex<HyperliquidState>,
}

impl VenueSession for HyperliquidSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

impl HyperliquidSession {
    /// Locks the mutable state.
    pub fn state(&self) -> MutexGuard<'_, HyperliquidState> {
        lock(&self.state)
    }

    /// Maps a `cloid`/`oid` to a client id (`oid:<id>` for foreign
    /// orders), remembering the mapping; a missing `oid` is never
    /// remembered.
    fn cid_of(&self, cloid: Option<&Value>, oid: Option<&Value>) -> String {
        let key = py_str(oid);
        let present = has_oid(oid);
        let mut state = self.state();
        let mut cid = if present {
            state.oids.get(&key).cloned()
        } else {
            None
        };
        if cid.is_none()
            && let Some(Value::String(text)) = cloid
        {
            cid = wire::client_id_of_cloid(text);
        }
        let cid = cid
            .filter(|c| !c.is_empty())
            .unwrap_or_else(|| format!("oid:{key}"));
        if present {
            state.oids.insert(key, cid.clone());
        }
        cid
    }

    /// Converts an order object (`WsBasicOrder`/`orderStatus.order.order`)
    /// with its venue `status` at `ts_ms`.
    fn order(&self, order: &Value, status: &str, ts_ms: i64) -> PortResult<VenueOrderState> {
        let orig = wire::dec(pyjson::first_truthy(&[
            get(order, "origSz"),
            get(order, "sz"),
        ]))?;
        let remaining = wire::dec(get(order, "sz"))?;
        let mapped = status_of(status, orig, remaining);
        let filled = if mapped == OrderState::Filled {
            orig
        } else {
            orig - remaining
        };
        Ok(VenueOrderState {
            client_order_id: self.cid_of(get(order, "cloid"), get(order, "oid")),
            exchange_order_id: oid_text(get(order, "oid")),
            status: mapped,
            filled_base: filled,
            reason: (mapped == OrderState::Rejected).then(|| status.to_owned()),
            ts_ms,
        })
    }
}

/// Hyperliquid perpetuals via `/exchange` (agent-signed) and `/info`.
pub struct Hyperliquid {
    /// Adapter context.
    ctx: VenueContext,
    /// REST hosts: mainnet, testnet.
    rest_urls: [String; 2],
    /// Stream URLs: mainnet, testnet.
    ws_urls: [String; 2],
    /// REST clients by environment (testnet `true`).
    clients: Mutex<HashMap<bool, Arc<VenueHttp>>>,
    /// Cached `meta` by environment: `(monotonic time, assets by coin)`.
    meta: Mutex<HashMap<bool, (f64, Assets)>>,
}

impl std::fmt::Debug for Hyperliquid {
    /// Writes the venue only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Hyperliquid")
    }
}

impl Hyperliquid {
    /// Returns the protocol over `deps` (`urls` accepts `rest_url`,
    /// `testnet_rest_url`, `ws_url` and `testnet_ws_url`; a stream URL
    /// defaults to its REST host with `wss://` and `/ws`, like Python).
    pub fn new(deps: VenueDeps) -> Self {
        let documented =
            catalog::documented(VENUE).unwrap_or_else(|| unreachable!("hyperliquid is documented"));
        let ctx = VenueContext::new(documented, deps);
        let rest_urls = [
            ctx.url("rest_url", REST_URL),
            ctx.url("testnet_rest_url", TESTNET_REST_URL),
        ];
        let stream_of = |rest: &str| format!("{}/ws", rest.replace("https://", "wss://"));
        let ws_urls = [
            ctx.url("ws_url", &stream_of(&rest_urls[0])),
            ctx.url("testnet_ws_url", &stream_of(&rest_urls[1])),
        ];
        Self {
            ctx,
            rest_urls,
            ws_urls,
            clients: Mutex::new(HashMap::new()),
            meta: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the REST client of the `sandbox` environment (1200 weight
    /// per minute).
    fn client(&self, sandbox: bool) -> PortResult<Arc<VenueHttp>> {
        let mut clients = lock(&self.clients);
        if let Some(http) = clients.get(&sandbox) {
            return Ok(Arc::clone(http));
        }
        let limiter = self.ctx.limiter(
            vec![Budget::new("weight", 1_200, 60.0)],
            self.ctx.options().max_rate_wait_s,
        );
        let http = Arc::new(
            self.ctx
                .http(&self.rest_urls[usize::from(sandbox)], limiter)?,
        );
        clients.insert(sandbox, Arc::clone(&http));
        Ok(http)
    }

    /// Posts an `/info` request `body` of documented `weight`.
    async fn info(&self, sandbox: bool, body: &Json, weight: u64) -> PortResult<Value> {
        let text = body.spaced();
        let headers = [("Content-Type", "application/json".to_owned())];
        let reply = self
            .client(sandbox)?
            .request(Request {
                method: "POST",
                path: "/info",
                body: Some(&text),
                headers: &headers,
                costs: &[("weight", weight)],
                ..Request::default()
            })
            .await?;
        if reply.status != 200 {
            return Err(map_error(&py_str(Some(&reply.payload))));
        }
        Ok(reply.payload)
    }

    /// Posts an `/info` request of type `kind` for `user` (weight 20
    /// unless given).
    async fn info_of(
        &self,
        session: &HyperliquidSession,
        kind: &str,
        extra: Vec<(&str, Json)>,
        weight: u64,
    ) -> PortResult<Value> {
        let mut body = Json::obj([
            ("type", Json::str(kind)),
            ("user", Json::str(session.user.clone())),
        ]);
        for (key, value) in extra {
            body.set(key, value);
        }
        self.info(session.base.sandbox, &body, weight).await
    }

    /// Returns the cached `meta` (asset ids and size decimals) of the
    /// `sandbox` environment.
    async fn assets(&self, sandbox: bool) -> PortResult<Assets> {
        let now = self.ctx.monotonic();
        if let Some((at, assets)) = lock(&self.meta).get(&sandbox)
            && now - at < META_TTL_S
        {
            return Ok(Arc::clone(assets));
        }
        let meta = self
            .info(sandbox, &Json::obj([("type", Json::str("meta"))]), 20)
            .await?;
        if !pyjson::is_mapping(&meta) {
            return Err(errors::bad_payload(VENUE, "meta"));
        }
        let mut assets = HashMap::new();
        if let Some(universe) = get(&meta, "universe") {
            for (index, row) in pyjson::items(universe, VENUE)?.iter().enumerate() {
                let name = py_str(Some(pyjson::require(row, "name", VENUE)?));
                let sz_decimals =
                    pyjson::int_value(Some(pyjson::require(row, "szDecimals", VENUE)?), VENUE)?;
                assets.insert(
                    name.clone(),
                    Asset {
                        index: i64::try_from(index).unwrap_or(i64::MAX),
                        name,
                        sz_decimals,
                    },
                );
            }
        }
        let assets = Arc::new(assets);
        lock(&self.meta).insert(sandbox, (now, Arc::clone(&assets)));
        Ok(assets)
    }

    /// Looks up the perpetual `coin`.
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED` for an unknown coin (not sent).
    async fn asset(&self, session: &HyperliquidSession, coin: &str) -> PortResult<Asset> {
        self.assets(session.base.sandbox)
            .await?
            .get(coin)
            .cloned()
            .ok_or_else(|| {
                ExecutionError::adapter_unavailable(
                    ErrorCode::Unsupported,
                    format!("hyperliquid has no perpetual {}", wire::py_repr_str(coin)),
                )
            })
    }

    /// Returns a strictly increasing millisecond nonce of `session`'s
    /// signer (two actions in one millisecond get consecutive nonces).
    fn nonce(&self, session: &HyperliquidSession) -> i64 {
        let mut state = session.state();
        let nonce = self.ctx.now_ms().max(state.last_nonce + 1);
        state.last_nonce = nonce;
        nonce
    }

    /// Signs `action` with a fresh nonce, no vault and an expiry one
    /// minute after the nonce (testnet when the session is sandboxed),
    /// posts it to `/exchange` and returns `response.data` of an `ok`
    /// answer (`{}` when absent).
    async fn exchange(&self, session: &HyperliquidSession, action: Json) -> PortResult<Value> {
        let key = session
            .key
            .as_ref()
            .ok_or_else(|| errors::unavailable("hyperliquid agent key is unreadable"))?;
        let nonce = self.nonce(session);
        let expires = nonce + EXPIRY_MS;
        let as_u64 = |ms: i64| u64::try_from(ms).unwrap_or(0);
        let signature = key.sign_l1_action(
            &action,
            None,
            as_u64(nonce),
            Some(as_u64(expires)),
            !session.base.sandbox,
        );
        let body = Json::obj([
            ("action", action),
            ("nonce", Json::Int(nonce)),
            ("signature", signature.to_json()),
            ("vaultAddress", Json::Null),
            ("expiresAfter", Json::Int(expires)),
        ])
        .spaced();
        let headers = [("Content-Type", "application/json".to_owned())];
        let reply = self
            .client(session.base.sandbox)?
            .request(Request {
                method: "POST",
                path: "/exchange",
                body: Some(&body),
                headers: &headers,
                costs: &[("weight", 1)],
                ..Request::default()
            })
            .await?;
        if reply.status >= 500 {
            return Err(errors::timeout(format!(
                "hyperliquid answered HTTP {}; outcome unknown",
                reply.status
            )));
        }
        let payload = reply.payload;
        if !pyjson::is_mapping(&payload)
            || get(&payload, "status").and_then(Value::as_str) != Some("ok")
        {
            let detail = if pyjson::is_mapping(&payload) {
                py_str(get(&payload, "response"))
            } else {
                py_str(Some(&payload))
            };
            return Err(map_error(&detail));
        }
        let empty = Value::Object(Map::new());
        let response = object_or_empty(get(&payload, "response"), &empty)?;
        Ok(match get(response, "data") {
            Some(data) if truthy(Some(data)) => data.clone(),
            _ => empty,
        })
    }

    /// Reads `clearinghouseState` (weight 2); `{}` for a non-object.
    async fn clearinghouse(&self, session: &HyperliquidSession) -> PortResult<Value> {
        let state = self
            .info_of(session, "clearinghouseState", Vec::new(), 2)
            .await?;
        Ok(if pyjson::is_mapping(&state) {
            state
        } else {
            Value::Object(Map::new())
        })
    }

    /// Extracts non-zero positions (`szi` is signed) of `state`.
    fn positions_of(&self, state: &Value) -> PortResult<Vec<VenuePosition>> {
        let empty = Value::Object(Map::new());
        let rows = match get(state, "assetPositions") {
            None => &[][..],
            Some(rows) => pyjson::items(rows, VENUE)?,
        };
        let mut result = Vec::new();
        for row in rows {
            let position = object_or_empty(get(row, "position"), &empty)?;
            let qty = wire::dec(get(position, "szi"))?;
            if qty.is_zero() {
                continue;
            }
            let coin = py_str(Some(pyjson::require(position, "coin", VENUE)?));
            result.push(VenuePosition {
                instrument_id: self.ctx.instrument(&coin),
                signed_qty: qty,
                entry_price: wire::opt_dec(get(position, "entryPx"))?,
                unmanaged_note: None,
            });
        }
        Ok(result)
    }

    /// Reads `orderStatus` of `client_order_id` by cloid (weight 2);
    /// `None` for `unknownOid` or another non-order answer.
    async fn status(
        &self,
        session: &HyperliquidSession,
        client_order_id: &str,
    ) -> PortResult<Option<Value>> {
        let reply = self
            .info_of(
                session,
                "orderStatus",
                vec![("oid", Json::str(wire::cloid_of(client_order_id)))],
                2,
            )
            .await?;
        if !pyjson::is_mapping(&reply)
            || get(&reply, "status").and_then(Value::as_str) != Some("order")
        {
            return Ok(None);
        }
        Ok(get(&reply, "order")
            .filter(|found| pyjson::is_mapping(found))
            .cloned())
    }

    /// Maps venue order ids of recent OMS orders since `since` through
    /// `orderStatus`.
    async fn learn_oids(&self, session: &HyperliquidSession, since: i64) -> PortResult<()> {
        let known: HashSet<String> = session.state().oids.values().cloned().collect();
        let prefix = format!("{VENUE}:perp:");
        for order in self.ctx.directory().recent(&session.base.account_id, since) {
            if known.contains(&order.client_order_id) || !order.instrument_id.starts_with(&prefix) {
                continue;
            }
            self.query(session, &order.client_order_id).await?;
        }
        Ok(())
    }

    /// Reads the mid of `coin` (`allMids`, weight 2).
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` without a positive mid (not sent).
    async fn mid(&self, session: &HyperliquidSession, coin: &str) -> PortResult<Decimal> {
        let mids = self
            .info(
                session.base.sandbox,
                &Json::obj([("type", Json::str("allMids"))]),
                2,
            )
            .await?;
        let empty = Value::Object(Map::new());
        let mids = object_or_empty(Some(&mids), &empty)?;
        match wire::opt_dec(get(mids, coin))? {
            Some(mid) if mid > Decimal::ZERO => Ok(mid),
            _ => Err(errors::unavailable(format!(
                "no hyperliquid mid for {coin}"
            ))),
        }
    }

    /// Applies the slippage band to `price` in the aggressive direction.
    fn band(&self, price: Decimal, buy: bool) -> Decimal {
        let band = Decimal::from(self.ctx.options().market_slippage_bps) / Decimal::from(10_000);
        price
            * if buy {
                Decimal::ONE + band
            } else {
                Decimal::ONE - band
            }
    }

    /// Builds the order wire of `request` (field order `a b p s r t c`).
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED`/`UNSUPPORTED_ORDER_TYPE` (not sent); order rejections
    /// for precision violations (not sent).
    async fn wire_order(
        &self,
        session: &HyperliquidSession,
        request: &VenueOrderRequest,
    ) -> PortResult<(Asset, Json)> {
        let coin = self.ctx.symbol(&request.instrument_id)?;
        let asset = self.asset(session, &coin).await?;
        let buy = request.side == OrderSide::Buy;
        let size = request.quantity_base;
        let places = u32::try_from(asset.sz_decimals.max(0)).unwrap_or(u32::MAX);
        if size <= Decimal::ZERO {
            return Err(errors::order_rejected(
                "quantity must be positive",
                VENUE,
                None,
                ErrorCode::InvalidLotSize,
            ));
        }
        if size != size.round_dp(places) {
            return Err(errors::order_rejected(
                &format!("size must have at most {} decimals", asset.sz_decimals),
                VENUE,
                None,
                ErrorCode::InvalidLotSize,
            ));
        }
        let aggressive = if buy {
            RoundingStrategy::AwayFromZero
        } else {
            RoundingStrategy::ToZero
        };
        let (price, order_type) = match request.order_type {
            OrderType::Market => {
                let mid = self.mid(session, &coin).await?;
                (
                    price_wire(self.band(mid, buy), asset.sz_decimals, aggressive),
                    Json::obj([("limit", Json::obj([("tif", Json::str("Ioc"))]))]),
                )
            }
            OrderType::Limit => {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                let tif = tif_code(request.time_in_force).ok_or_else(|| {
                    ExecutionError::adapter_unavailable(
                        ErrorCode::UnsupportedOrderType,
                        "hyperliquid has no FOK",
                    )
                })?;
                (
                    price,
                    Json::obj([("limit", Json::obj([("tif", Json::str(tif))]))]),
                )
            }
            kind => {
                let trigger = request
                    .trigger_price
                    .ok_or_else(|| missing("a trigger price"))?;
                if trigger <= Decimal::ZERO {
                    return Err(errors::order_rejected(
                        "trigger price must be positive",
                        VENUE,
                        None,
                        ErrorCode::InvalidTickSize,
                    ));
                }
                if !valid_price(trigger, asset.sz_decimals) {
                    return Err(errors::order_rejected(
                        "trigger price breaks the 5-significant-figure rule",
                        VENUE,
                        None,
                        ErrorCode::InvalidTickSize,
                    ));
                }
                let market = kind == OrderType::StopMarket;
                let price = if market {
                    price_wire(self.band(trigger, buy), asset.sz_decimals, aggressive)
                } else {
                    request
                        .limit_price
                        .ok_or_else(|| missing("a limit price"))?
                };
                let spec = Json::obj([
                    ("isMarket", Json::Bool(market)),
                    ("triggerPx", Json::str(wire::text(trigger))),
                    ("tpsl", Json::str("sl")),
                ]);
                (price, Json::obj([("trigger", spec)]))
            }
        };
        if price <= Decimal::ZERO {
            return Err(errors::order_rejected(
                "price must be positive",
                VENUE,
                None,
                ErrorCode::InvalidTickSize,
            ));
        }
        if !valid_price(price, asset.sz_decimals) {
            return Err(errors::order_rejected(
                "price breaks the 5-significant-figure rule",
                VENUE,
                None,
                ErrorCode::InvalidTickSize,
            ));
        }
        let order = Json::obj([
            ("a", Json::Int(asset.index)),
            ("b", Json::Bool(buy)),
            ("p", Json::str(wire::text(price))),
            ("s", Json::str(wire::text(size))),
            ("r", Json::Bool(request.reduce_only)),
            ("t", order_type),
            ("c", Json::str(wire::cloid_of(&request.client_order_id))),
        ]);
        Ok((asset, order))
    }

    /// Sets leverage and margin mode of `asset` before an opening
    /// `request` (`updateLeverage`), once per setting.
    ///
    /// # Errors
    ///
    /// An order rejection for fractional leverage.
    async fn leverage(
        &self,
        session: &HyperliquidSession,
        asset: &Asset,
        request: &VenueOrderRequest,
    ) -> PortResult<()> {
        if request.reduce_only {
            return Ok(());
        }
        let leverage = request.leverage;
        let whole = leverage.to_i64().filter(|_| leverage == leverage.trunc());
        let Some(whole) = whole.filter(|_| leverage >= Decimal::ONE) else {
            return Err(errors::order_rejected(
                "hyperliquid leverage must be a whole number",
                VENUE,
                None,
                ErrorCode::ValidationFailed,
            ));
        };
        let wanted = (whole, request.margin_mode == MarginMode::Cross);
        if session.state().leverage.get(&asset.index) == Some(&wanted) {
            return Ok(());
        }
        self.exchange(
            session,
            Json::obj([
                ("type", Json::str("updateLeverage")),
                ("asset", Json::Int(asset.index)),
                ("isCross", Json::Bool(wanted.1)),
                ("leverage", Json::Int(wanted.0)),
            ]),
        )
        .await?;
        session.state().leverage.insert(asset.index, wanted);
        Ok(())
    }

    /// Converts the first order `status` of an `order` answer to a result.
    ///
    /// Only the documented shapes are accepted; anything else (no status, a
    /// plain string, an object without `resting`/`filled`/`error`, a
    /// `filled` without `totalSz`) is unreadable, which the OMS treats as an
    /// unknown outcome and resolves by cloid. A missing `oid` leaves the
    /// exchange order id unset.
    ///
    /// # Errors
    ///
    /// The mapped venue error of an `error` status; `INTERNAL` for an
    /// unreadable status.
    fn result(
        &self,
        session: &HyperliquidSession,
        request: &VenueOrderRequest,
        status: &Value,
    ) -> PortResult<VenueSubmitResult> {
        let cid = request.client_order_id.clone();
        let now = self.ctx.now_ms();
        if !pyjson::is_mapping(status) {
            return Err(errors::bad_payload(VENUE, "order status"));
        }
        if let Some(error) = get(status, "error") {
            return Err(map_error(&py_str(Some(error))));
        }
        let (status, filled, oid) = if let Some(filled) = get(status, "filled") {
            if !pyjson::is_mapping(filled) {
                return Err(errors::bad_payload(VENUE, "filled status"));
            }
            let total = get(filled, "totalSz");
            if matches!(total, None | Some(Value::Null))
                || total.and_then(Value::as_str) == Some("")
            {
                return Err(errors::bad_payload(VENUE, "filled status without totalSz"));
            }
            let oid = oid_text(get(filled, "oid"));
            if let Some(oid) = &oid {
                session.state().oids.insert(oid.clone(), cid.clone());
            }
            let total = wire::dec(total)?;
            let status = if total >= request.quantity_base {
                OrderState::Filled
            } else {
                OrderState::PartiallyFilled
            };
            (status, total, oid)
        } else {
            let Some(resting) = get(status, "resting").filter(|r| pyjson::is_mapping(r)) else {
                return Err(errors::bad_payload(VENUE, "order status"));
            };
            let oid = oid_text(get(resting, "oid"));
            if let Some(oid) = &oid {
                session.state().oids.insert(oid.clone(), cid.clone());
            }
            (OrderState::Acknowledged, Decimal::ZERO, oid)
        };
        Ok(VenueSubmitResult {
            accepted: true,
            state: VenueOrderState {
                client_order_id: cid,
                exchange_order_id: oid,
                status,
                filled_base: filled,
                reason: None,
                ts_ms: now,
            },
            fills: Vec::new(),
        })
    }

    /// Parses one private stream `frame` of `session` (acks, pongs and
    /// plain-text greetings give nothing).
    ///
    /// # Errors
    ///
    /// Unparsable frames (counted and skipped by the stream).
    pub fn parse(
        &self,
        session: &HyperliquidSession,
        frame: Frame,
    ) -> PortResult<Vec<StreamUpdate>> {
        let text = frame.into_text()?;
        if !text.starts_with('{') {
            return Ok(Vec::new());
        }
        let message = parse_json(&text).map_err(|_| errors::bad_payload(VENUE, "frame"))?;
        let data = get(&message, "data");
        let empty = Value::Object(Map::new());
        let mut updates = Vec::new();
        match get(&message, "channel").and_then(Value::as_str) {
            Some("orderUpdates") => {
                for row in pyjson::items_or_empty(data, VENUE)? {
                    let order = object_or_empty(get(row, "order"), &empty)?;
                    let ts = pyjson::int_or_zero_value(get(row, "statusTimestamp"), VENUE)?;
                    updates.push(StreamUpdate::order(session.order(
                        order,
                        &py_str(get(row, "status")),
                        ts,
                    )?));
                }
            }
            Some("userFills") if data.is_some_and(pyjson::is_mapping) => {
                let rows = match data.and_then(|d| get(d, "fills")) {
                    None => &[][..],
                    Some(rows) => pyjson::items(rows, VENUE)?,
                };
                for row in rows {
                    let cid = session.state().oids.get(&py_str(get(row, "oid"))).cloned();
                    if let Some(cid) = cid {
                        updates.push(StreamUpdate::fill(fill(row, &cid)?));
                    }
                }
            }
            Some("clearinghouseState") if data.is_some_and(pyjson::is_mapping) => {
                let state =
                    object_or_empty(data.and_then(|d| get(d, "clearinghouseState")), &empty)?;
                updates.extend(
                    self.positions_of(state)?
                        .into_iter()
                        .map(StreamUpdate::position),
                );
                updates.push(StreamUpdate::balance(balance(state, self.ctx.now_ms())?));
            }
            _ => {}
        }
        Ok(updates)
    }
}

impl VenueProtocol for Hyperliquid {
    type Session = HyperliquidSession;
    const REQUIRED_FIELDS: &'static [&'static str] = &["agent_private_key", "account_address"];
    const SANDBOX_NAME: Option<&'static str> = Some("the Hyperliquid testnet");

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds per-account state: the master address and the agent key.
    fn new_session(&self, base: SessionBase) -> HyperliquidSession {
        let key = AgentKey::parse(&base.credentials.get("agent_private_key")).ok();
        HyperliquidSession {
            user: base.credentials.get("account_address").to_lowercase(),
            agent: key.as_ref().map(AgentKey::address).unwrap_or_default(),
            key,
            base,
            state: Mutex::new(HyperliquidState::default()),
        }
    }

    /// Checks the master address and the agent key; the account's own key
    /// is refused, so the adapter never signs with the master key.
    fn extra_credential_problem(&self, credentials: &VenueCredentials) -> Option<String> {
        let address = credentials.get("account_address").to_lowercase();
        let hex = address
            .strip_prefix("0x")
            .is_some_and(|digits| digits.chars().all(|c| c.is_ascii_hexdigit()));
        if !(hex && address.chars().count() == 42) {
            return Some("account_address must be a 0x-prefixed 20-byte address".to_owned());
        }
        let Ok(agent) = AgentKey::parse(&credentials.get("agent_private_key")) else {
            return Some("agent_private_key is not a valid secp256k1 key".to_owned());
        };
        if agent.address() == address {
            return Some(
                "agent_private_key is the account's own key; approve a separate API wallet on \
                 Hyperliquid and use its key"
                    .to_owned(),
            );
        }
        None
    }

    /// Checks `allMids` (weight 2).
    async fn probe_health(&self, sandbox: bool) -> PortResult<()> {
        let mids = self
            .info(sandbox, &Json::obj([("type", Json::str("allMids"))]), 2)
            .await?;
        if !pyjson::is_mapping(&mids) || !truthy(Some(&mids)) {
            return Err(errors::unavailable("hyperliquid returned no mids"));
        }
        Ok(())
    }

    /// Checks that the API wallet is an approved agent of the account
    /// (`userRole` of the agent, weight 60) and reads the balance.
    async fn probe_permissions(&self, session: &HyperliquidSession) -> PortResult<Vec<String>> {
        let body = Json::obj([
            ("type", Json::str("userRole")),
            ("user", Json::str(session.agent.clone())),
        ]);
        let role = self.info(session.base.sandbox, &body, 60).await?;
        let empty = Value::Object(Map::new());
        let role = object_or_empty(Some(&role), &empty)?;
        let data = object_or_empty(get(role, "data"), &empty)?;
        let owner = pyjson::str_field(data, "user", "").to_lowercase();
        if get(role, "role").and_then(Value::as_str) != Some("agent") || owner != session.user {
            return Err(errors::venue_permission(
                &format!(
                    "permission missing: approve this API wallet for the account on Hyperliquid \
                     (role={})",
                    repr(get(role, "role"))
                ),
                VENUE,
                None,
            ));
        }
        self.snapshot(session).await?;
        let band = self.ctx.options().market_slippage_bps;
        Ok(vec![
            format!(
                "API wallet {} is approved for {}.",
                session.agent, session.user
            ),
            format!("Market orders are IOC limits within {band} bps of the mid."),
            "Hyperliquid has no FOK time in force.".to_owned(),
        ])
    }

    /// Reads balances from `clearinghouseState`.
    async fn snapshot(&self, session: &HyperliquidSession) -> PortResult<VenueAccountSnapshot> {
        let state = self.clearinghouse(session).await?;
        balance(&state, self.ctx.now_ms())
    }

    /// Reads `frontendOpenOrders` (weight 20, including untriggered
    /// stops).
    async fn open_orders(&self, session: &HyperliquidSession) -> PortResult<Vec<VenueOrderState>> {
        let rows = self
            .info_of(session, "frontendOpenOrders", Vec::new(), 20)
            .await?;
        let mut result = Vec::new();
        for row in pyjson::items_or_empty(Some(&rows), VENUE)? {
            let ts = pyjson::int_or_zero_value(get(row, "timestamp"), VENUE)?;
            result.push(session.order(row, "open", ts)?);
        }
        Ok(result)
    }

    /// Reads positions from `clearinghouseState`.
    async fn positions(&self, session: &HyperliquidSession) -> PortResult<Vec<VenuePosition>> {
        let state = self.clearinghouse(session).await?;
        self.positions_of(&state)
    }

    /// Reads `userFillsByTime` (at most 2000 per answer); fills of unknown
    /// orders first teach the venue ids of recent OMS orders.
    async fn fills(
        &self,
        session: &HyperliquidSession,
        since_ms: i64,
    ) -> PortResult<Vec<VenueFill>> {
        let rows = self
            .info_of(
                session,
                "userFillsByTime",
                vec![("startTime", Json::Int(since_ms))],
                20,
            )
            .await?;
        let rows = pyjson::items_or_empty(Some(&rows), VENUE)?;
        let unknown = {
            let state = session.state();
            rows.iter()
                .any(|r| !state.oids.contains_key(&py_str(get(r, "oid"))))
        };
        if unknown {
            self.learn_oids(session, since_ms).await?;
        }
        let mut fills = Vec::new();
        for row in rows {
            let cid = session.state().oids.get(&py_str(get(row, "oid"))).cloned();
            if let Some(cid) = cid {
                fills.push(fill(row, &cid)?);
            }
        }
        fills.sort_by_key(|f| f.ts_ms);
        Ok(fills)
    }

    /// Places an `order` action (`grouping` `na`) after the leverage; a
    /// market order's unfilled IOC remainder is reported canceled.
    async fn submit(
        &self,
        session: &HyperliquidSession,
        request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        let (asset, order) = self.wire_order(session, request).await?;
        self.leverage(session, &asset, request).await?;
        let data = self
            .exchange(
                session,
                Json::obj([
                    ("type", Json::str("order")),
                    ("orders", Json::Arr(vec![order])),
                    ("grouping", Json::str("na")),
                ]),
            )
            .await?;
        let status = first_status(&data, Value::Null)?;
        let mut result = self.result(session, request, &status)?;
        if request.order_type == OrderType::Market
            && result.state.status == OrderState::PartiallyFilled
        {
            result.state.status = OrderState::Canceled;
            result.state.reason = Some("IOC remainder canceled".to_owned());
        }
        Ok(result)
    }

    /// Cancels by cloid (`cancelByCloid`) and re-reads the order.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` order rejections when the venue has no such order,
    /// before or after the cancel.
    async fn cancel(
        &self,
        session: &HyperliquidSession,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let known = self
            .ctx
            .directory()
            .find(&session.base.account_id, client_order_id);
        let coin = match known {
            Some(known) => self.ctx.symbol(&known.instrument_id)?,
            None => {
                let Some(found) = self.status(session, client_order_id).await? else {
                    return Err(errors::order_rejected(
                        "order not found",
                        VENUE,
                        None,
                        ErrorCode::NotFound,
                    ));
                };
                let empty = Value::Object(Map::new());
                py_str(get(object_or_empty(get(&found, "order"), &empty)?, "coin"))
            }
        };
        let asset = self.asset(session, &coin).await?;
        let data = self
            .exchange(
                session,
                Json::obj([
                    ("type", Json::str("cancelByCloid")),
                    (
                        "cancels",
                        Json::Arr(vec![Json::obj([
                            ("asset", Json::Int(asset.index)),
                            ("cloid", Json::str(wire::cloid_of(client_order_id))),
                        ])]),
                    ),
                ]),
            )
            .await?;
        let outcome = first_status(&data, Value::String("success".to_owned()))?;
        if let Some(error) = get(&outcome, "error") {
            return Err(map_error(&py_str(Some(error))));
        }
        self.query(session, client_order_id).await?.ok_or_else(|| {
            errors::order_rejected("canceled order vanished", VENUE, None, ErrorCode::NotFound)
        })
    }

    /// Modifies an open order in place (`batchModify`, same cloid) and
    /// re-reads it; unchanged fields keep the venue's values.
    ///
    /// # Errors
    ///
    /// `CONFLICT` when the order is not open; `NOT_FOUND` when it cannot
    /// be read back.
    async fn amend(
        &self,
        session: &HyperliquidSession,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let found = self.status(session, client_order_id).await?;
        let Some(found) =
            found.filter(|f| get(f, "status").and_then(Value::as_str) == Some("open"))
        else {
            return Err(errors::order_rejected(
                "order is not open",
                VENUE,
                None,
                ErrorCode::Conflict,
            ));
        };
        let empty = Value::Object(Map::new());
        let current = object_or_empty(get(&found, "order"), &empty)?;
        let coin = py_str(get(current, "coin"));
        self.asset(session, &coin).await?;
        let kind = self
            .ctx
            .directory()
            .find(&session.base.account_id, client_order_id)
            .map_or(OrderType::Limit, |k| k.order_type);
        let time_in_force = match get(current, "tif") {
            None | Some(Value::Null) => TimeInForce::Gtc,
            Some(Value::String(t)) if t == "Gtc" => TimeInForce::Gtc,
            Some(Value::String(t)) if t == "Alo" => TimeInForce::PostOnly,
            Some(_) => TimeInForce::Ioc,
        };
        // A value not given keeps the venue's; a given zero is sent (and
        // refused by the order checks).
        let quantity = match quantity_base {
            Some(q) => q,
            None => wire::dec(get(current, "sz"))?,
        };
        let limit = match limit_price {
            Some(p) => Some(p),
            None => wire::opt_dec(get(current, "limitPx"))?,
        };
        let trigger = match trigger_price {
            Some(p) => Some(p),
            None => wire::opt_dec(get(current, "triggerPx"))?,
        };
        let request = VenueOrderRequest {
            account_id: session.base.account_id.clone(),
            instrument_id: self.ctx.instrument(&coin),
            client_order_id: client_order_id.to_owned(),
            side: if get(current, "side").and_then(Value::as_str) == Some("B") {
                OrderSide::Buy
            } else {
                OrderSide::Sell
            },
            order_type: kind,
            quantity_base: quantity,
            time_in_force,
            reduce_only: truthy(get(current, "reduceOnly")),
            limit_price: limit,
            trigger_price: trigger,
            trigger_basis: None,
            leverage: Decimal::ONE,
            margin_mode: MarginMode::Isolated,
            outside_rth: false,
        };
        let (_, order) = self.wire_order(session, &request).await?;
        let data = self
            .exchange(
                session,
                Json::obj([
                    ("type", Json::str("batchModify")),
                    (
                        "modifies",
                        Json::Arr(vec![Json::obj([
                            ("oid", Json::str(wire::cloid_of(client_order_id))),
                            ("order", order),
                        ])]),
                    ),
                ]),
            )
            .await?;
        let outcome = first_status(&data, Value::Object(Map::new()))?;
        if let Some(error) = get(&outcome, "error") {
            return Err(map_error(&py_str(Some(error))));
        }
        self.query(session, client_order_id).await?.ok_or_else(|| {
            errors::order_rejected("modified order not found", VENUE, None, ErrorCode::NotFound)
        })
    }

    /// Queries an order by cloid (`orderStatus`), remembering its venue id.
    async fn query(
        &self,
        session: &HyperliquidSession,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let Some(found) = self.status(session, client_order_id).await? else {
            return Ok(None);
        };
        let empty = Value::Object(Map::new());
        let order = object_or_empty(get(&found, "order"), &empty)?;
        if let Some(oid) = oid_text(get(order, "oid")) {
            session.state().oids.insert(oid, client_order_id.to_owned());
        }
        let ts = pyjson::int_or_zero_value(get(&found, "statusTimestamp"), VENUE)?;
        session
            .order(order, &py_str(get(&found, "status")), ts)
            .map(Some)
    }

    /// Describes the user stream: `orderUpdates`, `userFills` and
    /// `clearinghouseState` of the master account, a ping every 50 s.
    fn stream_driver(
        protocol: Arc<Self>,
        session: Arc<HyperliquidSession>,
    ) -> Arc<dyn StreamDriver> {
        let mut settings = StreamSettings::new("hyperliquid user stream");
        settings.ping_message = Some(Json::obj([("method", Json::str("ping"))]).spaced());
        settings.ping_interval_s = 50.0;
        settings.idle_timeout_s = 90.0;
        Arc::new(HyperliquidStream {
            protocol,
            session,
            settings,
        })
    }
}

/// The private stream of one Hyperliquid session.
struct HyperliquidStream {
    /// Protocol.
    protocol: Arc<Hyperliquid>,
    /// Session.
    session: Arc<HyperliquidSession>,
    /// Timing.
    settings: StreamSettings,
}

impl HyperliquidStream {
    /// Subscribes the user channels of the master account on
    /// `connection` (no acknowledgement is awaited).
    async fn subscribe(&self, connection: &mut dyn WsConnection) -> PortResult<()> {
        for kind in CHANNELS {
            let mut subscription = Json::obj([
                ("type", Json::str(kind)),
                ("user", Json::str(self.session.user.clone())),
            ]);
            if kind == "clearinghouseState" {
                subscription.set("dex", Json::str(""));
            }
            let message = Json::obj([
                ("method", Json::str("subscribe")),
                ("subscription", subscription),
            ]);
            connection.send(message.spaced()).await?;
        }
        Ok(())
    }
}

impl StreamDriver for HyperliquidStream {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the mainnet or testnet stream URL.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        let url = self.protocol.ws_urls[usize::from(self.session.base.sandbox)].clone();
        Box::pin(std::future::ready(Ok(url)))
    }

    /// Subscribes the user channels.
    fn on_open<'a>(
        &'a self,
        connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(self.subscribe(connection))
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

    /// Maps each documented error family to its class and code.
    #[test]
    fn maps_error_families() {
        assert_eq!(
            map_error("Insufficient margin to place order.").code,
            ErrorCode::InsufficientMargin
        );
        let denied = map_error("L1 error: User or API Wallet 0x1 does not exist.");
        assert!(errors::is_permission(&denied));
        assert!(denied.message.starts_with("permission missing"));
        assert!(errors::is_order_rejected_with(
            &map_error("Order was never placed, already canceled, or filled."),
            ErrorCode::NotFound
        ));
        assert!(errors::is_order_rejected_with(
            &map_error("Price must be divisible by tick size."),
            ErrorCode::InvalidTickSize
        ));
        assert!(errors::is_order_rejected_with(
            &map_error("Order must have minimum value of $10."),
            ErrorCode::MinNotional
        ));
        assert_eq!(map_error("Too many requests").code, ErrorCode::RateLimited);
        assert!(errors::is_order_rejected_with(
            &map_error("Post only order would have immediately matched"),
            ErrorCode::ValidationFailed
        ));
        assert_eq!(map_error(&"x".repeat(300)).message.len(), 200);
    }

    /// Maps venue statuses like Python's `_status_of`.
    #[test]
    fn maps_statuses() {
        let (one, half) = (Decimal::ONE, Decimal::new(5, 1));
        assert_eq!(status_of("open", one, one), OrderState::Acknowledged);
        assert_eq!(
            status_of("triggered", one, half),
            OrderState::PartiallyFilled
        );
        assert_eq!(status_of("filled", one, Decimal::ZERO), OrderState::Filled);
        assert_eq!(
            status_of("perpMarginRejected", one, one),
            OrderState::Rejected
        );
        assert_eq!(status_of("rejected", one, one), OrderState::Rejected);
        assert_eq!(status_of("marginCanceled", one, one), OrderState::Canceled);
    }
}
