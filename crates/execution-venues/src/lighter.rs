// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Lighter (zkLighter) perpetuals trading adapter (port of `lighter.py`).
//!
//! Protocol facts (Lighter docs and the official `lighter-sdk` 1.1.9, read
//! 2026-11-23, sources cited in the Python module):
//!
//! * Mainnet REST `https://mainnet.zklighter.elliot.ai` (chain 304),
//!   testnet `https://api.testnet.lighter.xyz` (chain 300); the private
//!   stream is the REST host with `wss://` and `/stream`.
//! * Transactions are signed with an explicit `(nonce, api_key_index)`, so
//!   the adapter owns nonce management: the nonce comes from
//!   `GET /api/v1/nextNonce` and is incremented locally under a per-key
//!   lock; an API rejection keeps it, `21104`/`21105` (invalid nonce)
//!   refetch it and re-sign once, and an unknown outcome forces a refetch
//!   before the next transaction (never a blind resend).
//! * `POST /api/v1/sendTx` (form `tx_type`, `tx_info`) answering `code
//!   200` means accepted, not executed; the order appears in
//!   `accountOrders` once the sequencer runs it.
//! * Amounts are integers scaled by the market's `supported_size_decimals`
//!   and `supported_price_decimals`; market and stop-market orders carry a
//!   worst acceptable price.
//! * `client_order_index` is a uint48 derived from the client order id
//!   ([`wire::index_of`]); cancels and modifies address it.
//! * Limits: Standard accounts 60 requests per minute, `sendTx` 40 per
//!   minute. Private channels need an auth token (at most 8 hours).
//!
//! Signing is the pure-Rust port of the SDK's native signer in
//! [`crate::lighter_signer`]; see the crate README for why and how it is
//! checked against the native library.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::future::BoxFuture;
use joseph_execution_core::decimals;
use joseph_execution_core::enums::{OrderSide, OrderState, OrderType, TimeInForce};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    PortResult, VenueAccountSnapshot, VenueFill, VenueOrderRequest, VenueOrderState, VenuePosition,
    VenueSubmitResult,
};
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::{Decimal, RoundingStrategy};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::catalog;
use crate::errors;
use crate::http::{Request, VenueHttp};
use crate::lighter_signer::{
    CreateOrder, ModifyOrder, SignedTx, TxBody, TxSigner, c_longlong, order_type, time_in_force,
};
use crate::live::{SessionBase, VenueContext, VenueDeps, VenueProtocol, VenueSession, resync};
use crate::log;
use crate::pyjson::{self, Json, get, py_str, truthy};
use crate::ratelimit::Budget;
use crate::wire;
use crate::ws::{Frame, StreamDriver, StreamSettings, StreamUpdate, WsConnection};

/// Venue code.
pub const VENUE: &str = "lighter";
/// Mainnet REST host.
pub const REST_URL: &str = "https://mainnet.zklighter.elliot.ai";
/// Testnet REST host.
pub const TESTNET_REST_URL: &str = "https://api.testnet.lighter.xyz";
/// Chain id of mainnet transactions.
pub const MAINNET_CHAIN_ID: u32 = 304;
/// Chain id of testnet transactions.
pub const TESTNET_CHAIN_ID: u32 = 300;
/// Bits of `client_order_index`.
pub const INDEX_BITS: u32 = 48;
/// Order expiry of IOC orders (none).
const IOC_EXPIRY: i128 = 0;
/// Order expiry the signer turns into 28 days.
const DEFAULT_EXPIRY: i128 = -1;
/// Lifetime of cached market metadata in seconds.
const META_TTL_S: f64 = 600.0;
/// Auth token lifetime in seconds, below Lighter's 8-hour maximum.
const TOKEN_S: i64 = 7 * 3_600;
/// Cancel statuses that mean the venue refused the order rather than a
/// cancel.
const TERMINAL_REJECT: &[&str] = &[
    "canceled-post-only",
    "canceled-reduce-only",
    "canceled-position-not-allowed",
    "canceled-margin-not-allowed",
    "canceled-invalid-balance",
    "canceled-too-much-slippage",
];
/// Margin errors.
const MARGIN: &[i64] = &[21739, 21508, 21507, 21301, 21111, 21112];
/// Permission and key errors.
const PERMISSION: &[i64] = &[21120, 21108, 21109, 21110, 20013, 21136, 52002];
/// Throttling errors.
const RATE: &[i64] = &[23000, 21506, 30009, 30010];
/// Invalid-nonce errors (refetch and re-sign once).
const NONCE: &[i64] = &[21104, 21105];
/// `check_client` problems that are the venue's answer about the key (not
/// registered at the index, or a different key), not a failed lookup.
const KEY_ANSWERS: &[&str] = &["no api key returned for index", "does not match"];
/// Largest scaled price or trigger price: Python's SDK passes them to the
/// native signer as ctypes `c_int`, which would silently keep only the low
/// bits of a larger value, so both services refuse them.
pub const MAX_PRICE: i128 = (1 << 31) - 1;
/// Unknown-order errors.
const NOT_FOUND: &[i64] = &[21600, 21709, 21715, 21707];
/// Price errors.
const TICK: &[i64] = &[21702];
/// Size errors.
const LOT: &[i64] = &[21701, 21706];

/// Maps a Lighter error answer (`status`, `payload`) to a domain error;
/// HTTP 5xx means the outcome is unknown.
pub fn map_error(status: u16, payload: &Value) -> ExecutionError {
    let mut code = i64::from(status);
    let mut message = pyjson::head(&py_str(Some(payload)), 200);
    if pyjson::is_mapping(payload) {
        code = match get(payload, "code") {
            None => i64::from(status),
            present => pyjson::py_int(present).unwrap_or(i64::from(status)),
        };
        message = pyjson::head(&pyjson::str_field(payload, "message", ""), 200);
    }
    let venue_code = code.to_string();
    let text = format!("{message} ({venue_code})");
    let vc = Some(venue_code.as_str());
    if status >= 500 {
        return errors::timeout(format!("lighter answered HTTP {status}; outcome unknown"));
    }
    let permission = || {
        errors::venue_permission(
            &format!(
                "permission missing: the Lighter API key is not registered for this \
                 account/index or the account tier forbids it ({text})"
            ),
            VENUE,
            vc,
        )
    };
    let rejected = |contract: ErrorCode| errors::order_rejected(&text, VENUE, vc, contract);
    if MARGIN.contains(&code) {
        errors::insufficient_margin(&text, VENUE, vc)
    } else if PERMISSION.contains(&code) {
        permission()
    } else if RATE.contains(&code) {
        errors::rate_limited(format!("lighter throttled: {text}"), None)
    } else if NOT_FOUND.contains(&code) {
        rejected(ErrorCode::NotFound)
    } else if TICK.contains(&code) {
        rejected(ErrorCode::InvalidTickSize)
    } else if LOT.contains(&code) {
        rejected(ErrorCode::InvalidLotSize)
    } else if matches!(status, 401 | 403) {
        permission()
    } else {
        rejected(ErrorCode::ValidationFailed)
    }
}

/// Whether the JSON `value` equals the integer `n` like Python's `==`
/// (`200`, `200.0` and `True == 1` all compare by value).
fn number_is(value: Option<&Value>, n: i64) -> bool {
    match value {
        Some(Value::Bool(b)) => i64::from(*b) == n,
        Some(Value::Number(number)) => {
            decimals::parse(&number.to_string()).is_ok_and(|d| d == Decimal::from(n))
        }
        _ => false,
    }
}

/// Whether the JSON `value` equals one of `codes`.
fn number_in(value: Option<&Value>, codes: &[i64]) -> bool {
    codes.iter().any(|code| number_is(value, *code))
}

/// Maps a Lighter order status (`ACKNOWLEDGED` for open, pending and
/// in-progress orders).
fn status_of(name: &str) -> OrderState {
    if name == "filled" {
        OrderState::Filled
    } else if name == "canceled-expired" {
        OrderState::Expired
    } else if TERMINAL_REJECT.contains(&name) {
        OrderState::Rejected
    } else if name.starts_with("canceled") {
        OrderState::Canceled
    } else {
        OrderState::Acknowledged
    }
}

/// Scales `value` by `10^places` to the venue integer; `None` when `value`
/// has more decimals (Python `_scaled`).
pub fn scaled(value: Decimal, places: i64) -> Option<i128> {
    let factor = Decimal::from_i128_with_scale(
        10i128.checked_pow(u32::try_from(places.unsigned_abs()).ok()?)?,
        0,
    );
    let scaled = if places >= 0 {
        value.checked_mul(factor)?
    } else {
        value.checked_div(factor)?
    };
    if !scaled.fract().is_zero() {
        return None;
    }
    scaled.to_i128()
}

/// Perpetual market metadata from `orderBooks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Market {
    /// Market index.
    pub market_id: i64,
    /// Symbol.
    pub symbol: String,
    /// Base amount decimals.
    pub size_decimals: i64,
    /// Price decimals.
    pub price_decimals: i64,
}

/// Markets of one environment in Python dict order (a repeated symbol
/// keeps its first position and takes the last value).
type Markets = Vec<Market>;

/// Mutable per-account Lighter state (the nonce has its own lock).
#[derive(Debug, Default)]
pub struct LighterState {
    /// Native signer, created on first use.
    pub signer: Option<Arc<TxSigner>>,
    /// Auth token and its expiry in epoch seconds.
    pub token: Option<(String, i64)>,
    /// Client order index to client id.
    pub indexes: HashMap<i64, String>,
    /// Client id to the tx hash of its create order (this process).
    pub sent: HashMap<String, String>,
}

/// Per-account Lighter session.
#[derive(Debug)]
pub struct LighterSession {
    /// Shared session part.
    base: SessionBase,
    /// Account index.
    account_index: i64,
    /// API key index (4-254).
    api_key_index: u8,
    /// Next nonce (`None`: refetch); the lock serializes sign-and-send.
    nonce: tokio::sync::Mutex<Option<i64>>,
    /// Mutable state.
    state: Mutex<LighterState>,
}

impl VenueSession for LighterSession {
    /// Returns the shared part.
    fn base(&self) -> &SessionBase {
        &self.base
    }
}

impl LighterSession {
    /// Locks the mutable state.
    pub fn state(&self) -> MutexGuard<'_, LighterState> {
        lock(&self.state)
    }
}

/// Locks `mutex`, ignoring poisoning.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Parses the credential integer `text` like Python's `int(str)`.
fn credential_int(text: &str) -> Option<i64> {
    pyjson::py_int(Some(&Value::String(text.to_owned())))
}

/// Returns the refusal of a request lacking `what` (the OMS validates
/// intents first, so this is a broken invariant; nothing is sent).
fn missing(what: &str) -> ExecutionError {
    ExecutionError::adapter_unavailable(
        ErrorCode::ValidationFailed,
        format!("the order lacks {what}; nothing was sent"),
    )
}

/// Lighter perpetuals with the pure-Rust port of the official signer.
pub struct Lighter {
    /// Adapter context.
    ctx: VenueContext,
    /// REST hosts: mainnet, testnet.
    rest_urls: [String; 2],
    /// Stream URLs: mainnet, testnet.
    ws_urls: [String; 2],
    /// REST clients by environment (`true`: testnet).
    clients: Mutex<HashMap<bool, Arc<VenueHttp>>>,
    /// Markets by environment with their monotonic fetch time.
    markets: Mutex<HashMap<bool, (f64, Arc<Markets>)>>,
    /// Registered public keys by `(account, key index)`: the native
    /// signer's cache of `/api/v1/apikeys` answers.
    api_keys: Mutex<HashMap<(i64, u8), String>>,
    /// The Joseph account and key digest signing for each `(account, key
    /// index)`, like Python's native signer registry (one key per pair).
    signer_keys: Mutex<HashMap<(i64, u8), (String, String)>>,
}

impl std::fmt::Debug for Lighter {
    /// Writes the venue only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Lighter")
    }
}

/// Returns the stream URL of the REST host `rest` (Python's `replace` of
/// every `https://` and `/stream`).
fn stream_url_of(rest: &str) -> String {
    format!("{}/stream", rest.replace("https://", "wss://"))
}

impl Lighter {
    /// Returns the protocol over `deps` (`urls` accepts `rest_url`,
    /// `testnet_rest_url` and, in Rust only, `ws_url` and
    /// `testnet_ws_url`).
    pub fn new(deps: VenueDeps) -> Self {
        let documented =
            catalog::documented(VENUE).unwrap_or_else(|| unreachable!("lighter is documented"));
        let ctx = VenueContext::new(documented, deps);
        let rest = ctx.url("rest_url", REST_URL);
        let testnet = ctx.url("testnet_rest_url", TESTNET_REST_URL);
        let ws_urls = [
            ctx.url("ws_url", &stream_url_of(&rest)),
            ctx.url("testnet_ws_url", &stream_url_of(&testnet)),
        ];
        Self {
            ctx,
            rest_urls: [rest, testnet],
            ws_urls,
            clients: Mutex::new(HashMap::new()),
            markets: Mutex::new(HashMap::new()),
            api_keys: Mutex::new(HashMap::new()),
            signer_keys: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the REST client of the `sandbox` environment (Standard
    /// tier: 60 requests and 40 transactions per minute).
    fn client(&self, sandbox: bool) -> PortResult<Arc<VenueHttp>> {
        let mut clients = lock(&self.clients);
        if let Some(existing) = clients.get(&sandbox) {
            return Ok(Arc::clone(existing));
        }
        let limiter = self.ctx.limiter(
            vec![
                Budget::new("requests", 60, 60.0),
                Budget::new("tx", 40, 60.0),
            ],
            self.ctx.options().max_rate_wait_s,
        );
        let made = Arc::new(
            self.ctx
                .http(&self.rest_urls[usize::from(sandbox)], limiter)?,
        );
        clients.insert(sandbox, Arc::clone(&made));
        Ok(made)
    }

    /// Returns the native signer of `session`, creating it on first use.
    ///
    /// Python's native library keeps one signer per `(account index, API
    /// key index)` for the whole process, so a second Joseph account with a
    /// different key for the same pair is refused (the same account may
    /// replace its own key); Rust refuses it the same way.
    ///
    /// # Errors
    ///
    /// `AUTH_SCOPE_MISSING` when the signer refuses the key or account
    /// index (Python reports the SDK's exception class only), or when
    /// another Joseph account holds a different key for the pair.
    fn signer(&self, session: &LighterSession) -> PortResult<Arc<TxSigner>> {
        if let Some(signer) = session.state().signer.as_ref() {
            return Ok(Arc::clone(signer));
        }
        let pair = (session.account_index, session.api_key_index);
        let key = session.base.credentials.get("api_private_key");
        let normalized = key.trim().to_lowercase();
        let digest = data_encoding::HEXLOWER.encode(&Sha256::digest(
            normalized
                .strip_prefix("0x")
                .unwrap_or(&normalized)
                .as_bytes(),
        ));
        {
            let mut keys = lock(&self.signer_keys);
            if let Some((owner, held)) = keys.get(&pair)
                && *owner != session.base.account_id
                && *held != digest
            {
                return Err(ExecutionError::adapter_unavailable(
                    ErrorCode::AuthScopeMissing,
                    format!(
                        "Lighter account {} API key index {} is already used with a different \
                         key by account {owner}; the signer keeps one key per account and key \
                         index",
                        pair.0, pair.1
                    ),
                ));
            }
            keys.retain(|other, (owner, _)| *owner != session.base.account_id || *other == pair);
            keys.insert(pair, (session.base.account_id.clone(), digest));
        }
        let chain = if session.base.sandbox {
            TESTNET_CHAIN_ID
        } else {
            MAINNET_CHAIN_ID
        };
        let signer = TxSigner::new(
            &session.base.credentials.get("api_private_key"),
            chain,
            session.account_index,
            session.api_key_index,
        )
        .map_err(|_| {
            ExecutionError::adapter_unavailable(
                ErrorCode::AuthScopeMissing,
                "the Lighter signer could not load the key (Exception)",
            )
        })?;
        let signer = Arc::new(signer);
        session.state().signer = Some(Arc::clone(&signer));
        Ok(signer)
    }

    /// Returns the cached auth token of `session` (7 h, refreshed 5 min
    /// early); it goes in the `Authorization` header and the stream
    /// subscriptions, never in logs.
    fn token(&self, session: &LighterSession) -> PortResult<String> {
        let now = self.ctx.now_ms().div_euclid(1_000);
        if let Some((token, expiry)) = session.state().token.as_ref()
            && expiry - 300 > now
        {
            return Ok(token.clone());
        }
        let token = self
            .signer(session)?
            .auth_token(now + TOKEN_S)
            .map_err(|_| {
                errors::venue_permission(
                    "permission missing: Lighter auth token refused",
                    VENUE,
                    None,
                )
            })?;
        session.state().token = Some((token.clone(), now + TOKEN_S));
        Ok(token)
    }

    /// Sends a GET of `path` with `params` to the `sandbox` environment,
    /// with the auth token of `auth` when given; returns the payload when
    /// `code` is 0 or 200.
    async fn get(
        &self,
        sandbox: bool,
        auth: Option<&LighterSession>,
        path: &str,
        params: &[(&str, String)],
    ) -> PortResult<Value> {
        let mut headers = Vec::new();
        if let Some(session) = auth {
            headers.push(("Authorization", self.token(session)?));
        }
        let query = params
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("&");
        let costs = [("requests", 1)];
        let reply = self
            .client(sandbox)?
            .request(Request {
                method: "GET",
                path,
                query: &query,
                headers: &headers,
                costs: &costs,
                ..Request::default()
            })
            .await?;
        if reply.status == 200 && pyjson::is_mapping(&reply.payload) {
            let code = get(&reply.payload, "code");
            if code.is_none() || number_in(code, &[0, 200]) {
                return Ok(reply.payload);
            }
        }
        Err(map_error(reply.status, &reply.payload))
    }

    /// Sends a session GET (the session's environment).
    async fn session_get(
        &self,
        session: &LighterSession,
        path: &str,
        params: &[(&str, String)],
        auth: bool,
    ) -> PortResult<Value> {
        self.get(session.base.sandbox, auth.then_some(session), path, params)
            .await
    }

    /// Returns the cached perp markets of `sandbox` (`GET
    /// /api/v1/orderBooks`, kept ten minutes).
    async fn markets_of(&self, sandbox: bool) -> PortResult<Arc<Markets>> {
        let now = self.ctx.monotonic();
        if let Some((at, markets)) = lock(&self.markets).get(&sandbox)
            && now - at < META_TTL_S
        {
            return Ok(Arc::clone(markets));
        }
        let payload = self.get(sandbox, None, "/api/v1/orderBooks", &[]).await?;
        let books = match get(&payload, "order_books") {
            None => &[][..],
            Some(value) => pyjson::items(value, VENUE)?,
        };
        let mut markets: Markets = Vec::new();
        for book in books {
            if !pyjson::is_mapping(book) {
                return Err(errors::bad_payload(VENUE, "order book is not an object"));
            }
            let perp = get(book, "market_type").is_none_or(|t| t.as_str() == Some("perp"));
            if !perp {
                continue;
            }
            let int =
                |key: &str| pyjson::int_value(Some(pyjson::require(book, key, VENUE)?), VENUE);
            let market = Market {
                symbol: py_str(Some(pyjson::require(book, "symbol", VENUE)?)),
                market_id: int("market_id")?,
                size_decimals: int("supported_size_decimals")?,
                price_decimals: int("supported_price_decimals")?,
            };
            match markets.iter_mut().find(|m| m.symbol == market.symbol) {
                Some(slot) => *slot = market,
                None => markets.push(market),
            }
        }
        let markets = Arc::new(markets);
        lock(&self.markets).insert(sandbox, (now, Arc::clone(&markets)));
        Ok(markets)
    }

    /// Looks up the market `symbol` of `session`.
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED` for an unknown market (nothing sent).
    async fn market(&self, session: &LighterSession, symbol: &str) -> PortResult<Market> {
        self.markets_of(session.base.sandbox)
            .await?
            .iter()
            .find(|m| m.symbol == symbol)
            .cloned()
            .ok_or_else(|| {
                ExecutionError::adapter_unavailable(
                    ErrorCode::Unsupported,
                    format!("lighter has no perpetual {}", wire::py_repr_str(symbol)),
                )
            })
    }

    /// Finds the symbol of `market_id` in the cached markets, without I/O
    /// (the id itself when unknown). The stream's login loads the markets,
    /// so the parser never fetches them; a stale cache still names old
    /// markets.
    fn cached_symbol(&self, session: &LighterSession, market_id: i64) -> String {
        lock(&self.markets)
            .get(&session.base.sandbox)
            .and_then(|(_, markets)| markets.iter().find(|m| m.market_id == market_id))
            .map_or_else(|| market_id.to_string(), |m| m.symbol.clone())
    }

    /// Signs with the next nonce and posts `/api/v1/sendTx`; returns the
    /// tx hash (accepted, not executed).
    ///
    /// The key's lock is held from reading the nonce to recording the next
    /// one. A rejection that consumes no nonce keeps it; an invalid nonce
    /// is fetched again and the transaction re-signed once; an unknown
    /// outcome clears it, so the next transaction fetches a fresh one.
    async fn send(
        &self,
        session: &LighterSession,
        sign: impl Fn(i64) -> Result<SignedTx, String> + Send + Sync,
    ) -> PortResult<String> {
        let mut nonce_slot = session.nonce.lock().await;
        for attempt in 0..2 {
            let nonce = match *nonce_slot {
                Some(nonce) => nonce,
                None => {
                    let payload = self
                        .session_get(
                            session,
                            "/api/v1/nextNonce",
                            &[
                                ("account_index", session.account_index.to_string()),
                                ("api_key_index", session.api_key_index.to_string()),
                            ],
                            false,
                        )
                        .await?;
                    let fresh =
                        pyjson::int_value(Some(pyjson::require(&payload, "nonce", VENUE)?), VENUE)?;
                    *nonce_slot = Some(fresh);
                    fresh
                }
            };
            let signed = sign(nonce).map_err(|err| {
                errors::order_rejected(
                    &format!("lighter signer refused the transaction: {err}"),
                    VENUE,
                    None,
                    ErrorCode::ValidationFailed,
                )
            })?;
            let form = [
                ("tx_type".to_owned(), signed.tx_type.to_string()),
                ("tx_info".to_owned(), signed.tx_info),
            ];
            let costs = [("requests", 1), ("tx", 1)];
            let reply = match self
                .client(session.base.sandbox)?
                .request(Request {
                    method: "POST",
                    path: "/api/v1/sendTx",
                    form: Some(&form),
                    costs: &costs,
                    ..Request::default()
                })
                .await
            {
                Ok(reply) => reply,
                Err(err) => {
                    if err.is_timeout() {
                        *nonce_slot = None;
                    }
                    return Err(err);
                }
            };
            let payload = &reply.payload;
            let code = if pyjson::is_mapping(payload) {
                get(payload, "code")
            } else {
                None
            };
            if reply.status == 200 && number_is(code, 200) {
                *nonce_slot = Some(nonce + 1);
                let hash = get(payload, "tx_hash").filter(|h| truthy(Some(h)));
                return Ok(match hash {
                    Some(value) => py_str(Some(value)),
                    None => signed.tx_hash,
                });
            }
            let error = map_error(reply.status, payload);
            if error.is_timeout() {
                *nonce_slot = None;
                return Err(error);
            }
            if number_in(code, NONCE) {
                // Refetch: a rejected nonce is never used again.
                *nonce_slot = None;
                if attempt == 0 {
                    continue;
                }
            }
            return Err(error);
        }
        Err(errors::unavailable("lighter nonce resync failed"))
    }

    /// Returns the public key registered for `(account, index)` of
    /// `session`: the cached one unless `fresh`, else `GET
    /// /api/v1/apikeys` (Go's `GetApiKey`, whose error texts it returns).
    async fn registered_key(
        &self,
        session: &LighterSession,
        fresh: bool,
    ) -> Result<String, String> {
        let account = session.account_index;
        let index = session.api_key_index;
        if !fresh && let Some(key) = lock(&self.api_keys).get(&(account, index)) {
            return Ok(key.clone());
        }
        let query = format!("account_index={account}");
        let costs = [("requests", 0)];
        let reply = self
            .client(session.base.sandbox)
            .map_err(|err| err.message.clone())?
            .request(Request {
                method: "GET",
                path: "/api/v1/apikeys",
                query: &query,
                costs: &costs,
                ..Request::default()
            })
            .await
            .map_err(|err| err.message.clone())?;
        let payload = reply.payload;
        if reply.status != 200 {
            return Err(match &payload {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            });
        }
        if !pyjson::is_mapping(&payload) {
            return Err("invalid character looking for beginning of value".to_owned());
        }
        if !number_is(get(&payload, "code"), 200) {
            return Err(match get(&payload, "message") {
                None | Some(Value::Null) => String::new(),
                Some(Value::String(text)) => text.clone(),
                Some(_) => "json: cannot unmarshal message of type string".to_owned(),
            });
        }
        let rows = match get(&payload, "api_keys") {
            None | Some(Value::Null) => &[][..],
            Some(Value::Array(rows)) => rows.as_slice(),
            Some(_) => return Err("json: cannot unmarshal api_keys".to_owned()),
        };
        let mut keys = lock(&self.api_keys);
        keys.retain(|(a, _), _| *a != account);
        for row in rows {
            let Some(slot) = get(row, "api_key_index")
                .and_then(Value::as_u64)
                .and_then(|i| u8::try_from(i).ok())
            else {
                return Err("json: cannot unmarshal api_key_index of type uint8".to_owned());
            };
            let key = get(row, "public_key")
                .and_then(Value::as_str)
                .unwrap_or_default();
            keys.insert((account, slot), key.to_owned());
        }
        keys.get(&(account, index))
            .cloned()
            .ok_or_else(|| format!("no api key returned for index {index}"))
    }

    /// Compares the key of `signer` with the one registered on Lighter
    /// (Go's `Check`, via `SignerClient.check_client`); returns the
    /// problem or `None`.
    async fn check_client(&self, session: &LighterSession, signer: &TxSigner) -> Option<String> {
        let own = signer.key().public_key_hex();
        let index = session.api_key_index;
        let failed = |err: String| {
            Some(format!(
                "failed to get Api Keys. err: {err} on api key {index}"
            ))
        };
        match self.registered_key(session, false).await {
            Err(err) => return failed(err),
            Ok(key) if key == own => return None,
            Ok(_) => {}
        }
        lock(&self.api_keys).retain(|(a, _), _| *a != session.account_index);
        match self.registered_key(session, true).await {
            Err(err) => failed(err),
            Ok(key) if key == own => None,
            Ok(key) => Some(format!(
                "private key does not match the one on Lighter. ownPubKey: {own} response: {key} \
                 on api key {index}"
            )),
        }
    }

    /// Tells a failed key lookup from a refused key: the signer reports
    /// every `/api/v1/apikeys` failure the same way, so the request is
    /// repeated through the adapter's client.
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` when the request fails on the network or over
    /// HTTP (a non-200 answer).
    async fn check_reachable(&self, session: &LighterSession, problem: &str) -> PortResult<()> {
        let unavailable = || {
            errors::unavailable(format!(
                "lighter could not check the API key: the venue did not answer ({})",
                pyjson::head(problem, 120)
            ))
        };
        let query = format!("account_index={}", session.account_index);
        let costs = [("requests", 1)];
        let reply = self
            .client(session.base.sandbox)?
            .request(Request {
                method: "GET",
                path: "/api/v1/apikeys",
                query: &query,
                costs: &costs,
                ..Request::default()
            })
            .await
            .map_err(|_| unavailable())?;
        if reply.status != 200 {
            return Err(unavailable());
        }
        Ok(())
    }

    /// Reads `GET /api/v1/account?by=index` of `session`.
    ///
    /// # Errors
    ///
    /// `AUTH_SCOPE_MISSING` when Lighter has no account with that index.
    async fn account(&self, session: &LighterSession) -> PortResult<Value> {
        let payload = self
            .session_get(
                session,
                "/api/v1/account",
                &[
                    ("by", "index".to_owned()),
                    ("value", session.account_index.to_string()),
                ],
                false,
            )
            .await?;
        pyjson::items_or_empty(get(&payload, "accounts"), VENUE)?
            .first()
            .cloned()
            .ok_or_else(|| {
                errors::venue_permission(
                    "permission missing: Lighter account not found",
                    VENUE,
                    None,
                )
            })
    }

    /// Converts a position `row` (`position` unsigned, `sign` ±1).
    fn position(&self, row: &Value) -> PortResult<VenuePosition> {
        let mut qty = wire::dec(get(row, "position"))?;
        if pyjson::int_field(row, "sign", 1, VENUE)? < 0 {
            qty = -qty;
        }
        Ok(VenuePosition {
            instrument_id: self.ctx.instrument(&py_str(get(row, "symbol"))),
            signed_qty: qty,
            entry_price: wire::opt_dec(get(row, "avg_entry_price"))?,
            unmanaged_note: None,
        })
    }

    /// Maps the `client_order_index` `index` back to a client id of
    /// `session` (`cidx:<n>` when unknown).
    fn cid(&self, session: &LighterSession, index: Option<&Value>) -> String {
        let text = py_str(index);
        let Some(value) = credential_int(&text) else {
            return format!("cidx:{text}");
        };
        if let Some(cid) = session.state().indexes.get(&value) {
            return cid.clone();
        }
        let known = self.ctx.directory().recent(&session.base.account_id, 0);
        let mut state = session.state();
        for order in known {
            let key =
                i64::try_from(wire::index_of(&order.client_order_id, INDEX_BITS)).unwrap_or(-1);
            state.indexes.entry(key).or_insert(order.client_order_id);
        }
        state
            .indexes
            .get(&value)
            .cloned()
            .unwrap_or_else(|| format!("cidx:{value}"))
    }

    /// Converts an order object `row` of `session`.
    fn order(&self, session: &LighterSession, row: &Value) -> PortResult<VenueOrderState> {
        if !pyjson::is_mapping(row) {
            return Err(errors::bad_payload(VENUE, "order is not an object"));
        }
        let status = py_str(get(row, "status"));
        let mut mapped = status_of(&status);
        let filled = wire::dec(get(row, "filled_base_amount"))?;
        if mapped == OrderState::Acknowledged && filled > Decimal::ZERO {
            mapped = OrderState::PartiallyFilled;
        }
        let mut ts = pyjson::int_or_zero_value(
            pyjson::first_truthy(&[get(row, "updated_at"), get(row, "timestamp")]),
            VENUE,
        )?;
        // Some Lighter timestamps are in seconds; a value below 1e10 cannot
        // be milliseconds of a current date.
        if ts != 0 && ts < 10_000_000_000 {
            ts *= 1_000;
        }
        Ok(VenueOrderState {
            client_order_id: self.cid(session, get(row, "client_order_index")),
            exchange_order_id: Some(py_str(get(row, "order_index"))),
            status: mapped,
            filled_base: filled,
            reason: matches!(mapped, OrderState::Rejected | OrderState::Canceled).then_some(status),
            ts_ms: ts,
        })
    }

    /// Converts the trade `row` to a fill of `session`; `None` for trades
    /// of other accounts or of orders it cannot map. Fees are rates in
    /// millionths of the notional.
    fn fill(&self, session: &LighterSession, row: &Value) -> PortResult<Option<VenueFill>> {
        let mine = session.account_index.to_string();
        let is_ask = py_str(get(row, "ask_account_id")) == mine;
        if !is_ask && py_str(get(row, "bid_account_id")) != mine {
            return Ok(None);
        }
        let side = if is_ask {
            "ask_client_id"
        } else {
            "bid_client_id"
        };
        let cid = self.cid(session, get(row, side));
        if cid.starts_with("cidx:") {
            return Ok(None);
        }
        let maker = truthy(get(row, "is_maker_ask")) == is_ask;
        let rate = wire::dec(get(row, if maker { "maker_fee" } else { "taker_fee" }))?;
        let price = wire::dec(get(row, "price"))?;
        let size = wire::dec(get(row, "size"))?;
        let notional = match wire::opt_dec(get(row, "usd_amount"))? {
            Some(amount) if !amount.is_zero() => amount,
            _ => price * size,
        };
        let ts = pyjson::int_field(row, "timestamp", 0, VENUE)?;
        Ok(Some(VenueFill {
            exchange_fill_id: py_str(get(row, "trade_id")),
            client_order_id: cid,
            price,
            quantity_base: size,
            fee: notional * rate / Decimal::from(1_000_000),
            fee_asset: "USDC".to_owned(),
            liquidity: if maker { "maker" } else { "taker" }.to_owned(),
            ts_ms: if ts > 10_000_000_000 { ts } else { ts * 1_000 },
        }))
    }

    /// Fetches the orders of `client_order_id` from `accountOrders`.
    async fn account_orders(
        &self,
        session: &LighterSession,
        client_order_id: &str,
    ) -> PortResult<Vec<Value>> {
        let index = wire::index_of(client_order_id, INDEX_BITS);
        let payload = self
            .session_get(
                session,
                "/api/v1/accountOrders",
                &[
                    ("account_index", session.account_index.to_string()),
                    ("client_order_indexes", index.to_string()),
                ],
                true,
            )
            .await?;
        Ok(pyjson::items_or_empty(get(&payload, "orders"), VENUE)?.to_vec())
    }

    /// Derives a market order's worst price for `market` from the last
    /// trade and the slippage band (`buy` raises it).
    async fn worst_price(
        &self,
        session: &LighterSession,
        market: &Market,
        buy: bool,
    ) -> PortResult<Decimal> {
        let payload = self
            .session_get(
                session,
                "/api/v1/orderBookDetails",
                &[("market_id", market.market_id.to_string())],
                false,
            )
            .await?;
        let rows = pyjson::items_or_empty(get(&payload, "order_book_details"), VENUE)?;
        let empty = Value::Object(serde_json::Map::new());
        let details = rows.first().unwrap_or(&empty);
        if !pyjson::is_mapping(details) {
            return Err(errors::bad_payload(
                VENUE,
                "order book details are not an object",
            ));
        }
        let last = wire::opt_dec(get(details, "last_trade_price"))?;
        let Some(last) = last.filter(|l| *l > Decimal::ZERO) else {
            return Err(errors::unavailable(format!(
                "no lighter reference price for {}",
                market.symbol
            )));
        };
        Ok(last * band(self.ctx.options().market_slippage_bps, buy))
    }

    /// Maps `request` on `market` to Lighter's `(price, order type, time
    /// in force, trigger price, expiry)`.
    async fn fields(
        &self,
        session: &LighterSession,
        market: &Market,
        request: &VenueOrderRequest,
    ) -> PortResult<(i128, i128, i128, i128, i128)> {
        let buy = request.side == OrderSide::Buy;
        if request.time_in_force == TimeInForce::Fok {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                "lighter has no FOK",
            ));
        }
        let rounding = if buy {
            RoundingStrategy::AwayFromZero
        } else {
            RoundingStrategy::ToZero
        };
        let quantize = |value: Decimal| quantize(value, market.price_decimals, rounding);
        let off_grid = |what: &str| {
            errors::order_rejected(
                &format!("{what} is off the price grid"),
                VENUE,
                None,
                ErrorCode::InvalidTickSize,
            )
        };
        let mut trigger = 0;
        let (price, kind, tif, expiry) = match request.order_type {
            OrderType::Market => {
                let worst = self.worst_price(session, market, buy).await?;
                (
                    quantize(worst),
                    order_type::MARKET,
                    time_in_force::IOC,
                    IOC_EXPIRY,
                )
            }
            OrderType::Limit => {
                let price = request
                    .limit_price
                    .ok_or_else(|| missing("a limit price"))?;
                let tif = match request.time_in_force {
                    TimeInForce::Ioc => time_in_force::IOC,
                    TimeInForce::PostOnly => time_in_force::POST_ONLY,
                    _ => time_in_force::GTT,
                };
                let expiry = if tif == time_in_force::IOC {
                    IOC_EXPIRY
                } else {
                    DEFAULT_EXPIRY
                };
                (Some(price), order_type::LIMIT, tif, expiry)
            }
            stop => {
                let trigger_price = request
                    .trigger_price
                    .ok_or_else(|| missing("a trigger price"))?;
                trigger = scaled(trigger_price, market.price_decimals)
                    .filter(|t| *t <= MAX_PRICE)
                    .ok_or_else(|| off_grid("trigger price"))?;
                if stop == OrderType::StopMarket {
                    let worst = trigger_price * band(self.ctx.options().market_slippage_bps, buy);
                    (
                        quantize(worst),
                        order_type::STOP_LOSS,
                        time_in_force::IOC,
                        DEFAULT_EXPIRY,
                    )
                } else {
                    let price = request
                        .limit_price
                        .ok_or_else(|| missing("a limit price"))?;
                    (
                        Some(price),
                        order_type::STOP_LOSS_LIMIT,
                        time_in_force::GTT,
                        DEFAULT_EXPIRY,
                    )
                }
            }
        };
        let scaled_price = price
            .and_then(|p| scaled(p, market.price_decimals))
            .filter(|p| *p > 0 && *p <= MAX_PRICE)
            .ok_or_else(|| off_grid("price"))?;
        Ok((
            scaled_price,
            i128::from(kind),
            i128::from(tif),
            trigger,
            expiry,
        ))
    }

    /// Finds the market of `client_order_id` of `session` (OMS directory).
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` when the OMS does not know the order.
    async fn market_of_order(
        &self,
        session: &LighterSession,
        client_order_id: &str,
    ) -> PortResult<Market> {
        let Some(known) = self
            .ctx
            .directory()
            .find(&session.base.account_id, client_order_id)
        else {
            return Err(errors::unavailable(format!(
                "lighter needs the market of {client_order_id}"
            )));
        };
        let symbol = self.ctx.symbol(&known.instrument_id)?;
        self.market(session, &symbol).await
    }

    /// Parses one private stream `frame` of `session`.
    ///
    /// # Errors
    ///
    /// Unparsable frames (counted and skipped by the stream) and permission
    /// errors from the venue (which end the stream).
    pub async fn parse(
        &self,
        session: &LighterSession,
        frame: Frame,
    ) -> PortResult<Vec<StreamUpdate>> {
        let text = frame.into_text()?;
        let message = crate::http::parse_json(&text)
            .map_err(|_| errors::bad_payload(VENUE, "stream frame is not JSON"))?;
        if !pyjson::is_mapping(&message) {
            return Ok(Vec::new());
        }
        if let Some(raw) = get(&message, "error") {
            let error = map_error(200, raw);
            if errors::is_permission(&error) {
                return Err(error);
            }
            log::warn(&format!("lighter stream error: {}", error.message));
            return Ok(Vec::new());
        }
        let kind = match get(&message, "type") {
            None => String::new(),
            present => py_str(present),
        };
        let mut updates = Vec::new();
        if kind.ends_with("account_all_orders") {
            for rows in values_or_empty(get(&message, "orders"), &key_order(&text, "orders"))? {
                for row in pyjson::items(rows, VENUE)? {
                    updates.push(StreamUpdate::order(self.order(session, row)?));
                }
            }
        } else if kind.ends_with("account_all_trades") {
            let trades = get(&message, "trades");
            let groups: Vec<&Value> = match trades {
                Some(value) if pyjson::is_mapping(value) => {
                    values_or_empty(trades, &key_order(&text, "trades"))?
                }
                Some(value) if truthy(Some(value)) => vec![value],
                _ => Vec::new(),
            };
            for rows in groups {
                for row in pyjson::items(rows, VENUE)? {
                    if let Some(fill) = self.fill(session, row)? {
                        updates.push(StreamUpdate::fill(fill));
                    }
                }
            }
        } else if kind.ends_with("account_all_positions") {
            let positions = get(&message, "positions");
            let rows: Vec<&Value> = match positions {
                Some(value) if pyjson::is_mapping(value) => {
                    values_or_empty(positions, &key_order(&text, "positions"))?
                }
                Some(value) if truthy(Some(value)) => pyjson::items(value, VENUE)?.iter().collect(),
                _ => Vec::new(),
            };
            for row in rows {
                let Some(fields) = row.as_object() else {
                    return Err(errors::bad_payload(VENUE, "position is not an object"));
                };
                let mut named = fields.clone();
                if !named.contains_key("symbol") {
                    let market = pyjson::int_field(row, "market_id", -1, VENUE)?;
                    let symbol = self.cached_symbol(session, market);
                    named.insert("symbol".to_owned(), Value::String(symbol));
                }
                updates.push(StreamUpdate::position(
                    self.position(&Value::Object(named))?,
                ));
            }
        }
        Ok(updates)
    }
}

/// Returns the values of the mapping `value or {}`.
///
/// # Errors
///
/// `INTERNAL` for a truthy value that is not a mapping.
fn values_or_empty<'a>(value: Option<&'a Value>, order: &[String]) -> PortResult<Vec<&'a Value>> {
    match value {
        Some(Value::Object(map)) => {
            let mut seen: Vec<&str> = Vec::new();
            let mut values = Vec::new();
            for key in order {
                if !seen.contains(&key.as_str())
                    && let Some(value) = map.get(key)
                {
                    seen.push(key);
                    values.push(value);
                }
            }
            Ok(values)
        }
        Some(other) if truthy(Some(other)) => Err(errors::bad_payload(VENUE, "expected an object")),
        _ => Ok(Vec::new()),
    }
}

/// Returns the keys of the object at `field` of the JSON object `text` in
/// document order (`serde_json` maps sort their keys; Python iterates
/// stream groups in the order Lighter sent them).
fn key_order(text: &str, field: &str) -> Vec<String> {
    use serde::de::{DeserializeSeed, IgnoredAny, MapAccess, Visitor};

    /// Collects the keys of a map, ignoring every other value.
    struct Keys;
    impl<'de> Visitor<'de> for Keys {
        type Value = Vec<String>;
        /// Describes what the visitor reads.
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("any JSON value")
        }
        /// Returns the keys of the map.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut keys = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                map.next_value::<IgnoredAny>()?;
                keys.push(key);
            }
            Ok(keys)
        }
        /// Ignores a sequence.
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(Vec::new())
        }
        /// Ignores a boolean.
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        /// Ignores an integer.
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        /// Ignores an integer.
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        /// Ignores a float.
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        /// Ignores a string.
        fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
        /// Ignores `null`.
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Vec::new())
        }
    }
    impl<'de> DeserializeSeed<'de> for Keys {
        type Value = Vec<String>;
        /// Reads any value with [`Keys`].
        fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }

    /// Finds `field` in the top-level object and returns its keys.
    struct Top<'f>(&'f str);
    impl<'de> Visitor<'de> for Top<'_> {
        type Value = Vec<String>;
        /// Describes what the visitor reads.
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a JSON object")
        }
        /// Returns the keys of the last `field` member.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut keys = Vec::new();
            while let Some(key) = map.next_key::<String>()? {
                if key == self.0 {
                    keys = map.next_value_seed(Keys)?;
                } else {
                    map.next_value::<IgnoredAny>()?;
                }
            }
            Ok(keys)
        }
    }

    let mut deserializer = serde_json::Deserializer::from_str(text);
    serde::Deserializer::deserialize_map(&mut deserializer, Top(field)).unwrap_or_default()
}

/// Returns `1 ± bps / 10000` (`+` for a buy).
fn band(bps: i64, buy: bool) -> Decimal {
    let band = Decimal::from(bps) / decimals::BPS;
    if buy {
        Decimal::ONE + band
    } else {
        Decimal::ONE - band
    }
}

/// Quantizes `value` to `places` decimals with `rounding` (Python
/// `Decimal.quantize`).
fn quantize(value: Decimal, places: i64, rounding: RoundingStrategy) -> Option<Decimal> {
    let places = u32::try_from(places).ok()?;
    Some(value.round_dp_with_strategy(places, rounding))
}

impl VenueProtocol for Lighter {
    type Session = LighterSession;
    const REQUIRED_FIELDS: &'static [&'static str] =
        &["api_private_key", "account_index", "api_key_index"];
    const SANDBOX_NAME: Option<&'static str> = Some("the Lighter testnet");

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext {
        &self.ctx
    }

    /// Builds per-account state (indexes already validated).
    fn new_session(&self, base: SessionBase) -> LighterSession {
        let account_index = credential_int(&base.credentials.get("account_index")).unwrap_or(0);
        let api_key_index = credential_int(&base.credentials.get("api_key_index"))
            .and_then(|i| u8::try_from(i).ok())
            .unwrap_or(0);
        LighterSession {
            base,
            account_index,
            api_key_index,
            nonce: tokio::sync::Mutex::new(None),
            state: Mutex::new(LighterState::default()),
        }
    }

    /// Validates the account and API key indexes before any network use.
    fn extra_credential_problem(
        &self,
        credentials: &crate::credentials::VenueCredentials,
    ) -> Option<String> {
        let (Some(account), Some(key_index)) = (
            credential_int(&credentials.get("account_index")),
            credential_int(&credentials.get("api_key_index")),
        ) else {
            return Some("account_index and api_key_index must be integers".to_owned());
        };
        if account <= 0 {
            return Some(
                "account_index must be a positive integer (Lighter's signer refuses 0 and below)"
                    .to_owned(),
            );
        }
        if !(4..=254).contains(&key_index) {
            return Some(
                "api_key_index must be 4-254 (0-3 are reserved for Lighter's own apps)".to_owned(),
            );
        }
        None
    }

    /// Checks `GET /` (status and network id).
    async fn probe_health(&self, sandbox: bool) -> PortResult<()> {
        let costs = [("requests", 1)];
        let reply = self
            .client(sandbox)?
            .request(Request {
                method: "GET",
                path: "/",
                costs: &costs,
                ..Request::default()
            })
            .await?;
        if reply.status != 200 {
            return Err(map_error(reply.status, &reply.payload));
        }
        Ok(())
    }

    /// Verifies the API key against the registered one and reads the
    /// account.
    async fn probe_permissions(&self, session: &LighterSession) -> PortResult<Vec<String>> {
        let signer = self.signer(session)?;
        if let Some(problem) = self.check_client(session, &signer).await {
            if !KEY_ANSWERS.iter().any(|answer| problem.contains(answer)) {
                self.check_reachable(session, &problem).await?;
            }
            return Err(errors::venue_permission(
                &format!(
                    "permission missing: this API key is not registered for account {} at index \
                     {} ({})",
                    session.account_index,
                    session.api_key_index,
                    pyjson::head(&problem, 120)
                ),
                VENUE,
                None,
            ));
        }
        self.snapshot(session).await?;
        Ok(vec![
            format!(
                "API key index {} verified for account {}.",
                session.api_key_index, session.account_index
            ),
            "Standard tier limits apply (60 requests per minute).".to_owned(),
            "Leverage and margin mode are the account's market settings.".to_owned(),
            "Orders are accepted asynchronously; the stream confirms them.".to_owned(),
        ])
    }

    /// Reads balances (`total_asset_value`, `available_balance`) in USDC.
    async fn snapshot(&self, session: &LighterSession) -> PortResult<VenueAccountSnapshot> {
        let account = self.account(session).await?;
        Ok(VenueAccountSnapshot {
            equity: wire::dec(get(&account, "total_asset_value"))?,
            available_margin: wire::dec(get(&account, "available_balance"))?,
            currency: "USDC".to_owned(),
            ts_ms: self.ctx.now_ms(),
            settled_cash: None,
            unsettled_cash: None,
        })
    }

    /// Reads `accountActiveOrders` of every market (auth).
    async fn open_orders(&self, session: &LighterSession) -> PortResult<Vec<VenueOrderState>> {
        let payload = self
            .session_get(
                session,
                "/api/v1/accountActiveOrders",
                &[
                    ("account_index", session.account_index.to_string()),
                    // 255 selects every market.
                    ("market_id", "255".to_owned()),
                ],
                true,
            )
            .await?;
        let rows = match get(&payload, "orders") {
            None => &[][..],
            Some(value) => pyjson::items(value, VENUE)?,
        };
        rows.iter().map(|row| self.order(session, row)).collect()
    }

    /// Reads the non-zero positions of the account.
    async fn positions(&self, session: &LighterSession) -> PortResult<Vec<VenuePosition>> {
        let account = self.account(session).await?;
        let rows = match get(&account, "positions") {
            None => &[][..],
            Some(value) => pyjson::items(value, VENUE)?,
        };
        let mut out = Vec::new();
        for row in rows {
            if !wire::dec(get(row, "position"))?.is_zero() {
                out.push(self.position(row)?);
            }
        }
        Ok(out)
    }

    /// Reads `GET /api/v1/trades` of the account (auth, newest 100): fills
    /// of known client orders since `since_ms`, oldest first.
    async fn fills(&self, session: &LighterSession, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        let payload = self
            .session_get(
                session,
                "/api/v1/trades",
                &[
                    ("sort_by", "timestamp".to_owned()),
                    ("limit", "100".to_owned()),
                    ("account_index", session.account_index.to_string()),
                ],
                true,
            )
            .await?;
        let rows = match get(&payload, "trades") {
            None => &[][..],
            Some(value) => pyjson::items(value, VENUE)?,
        };
        let mut fills = Vec::new();
        for row in rows {
            if let Some(fill) = self.fill(session, row)?
                && fill.ts_ms >= since_ms
            {
                fills.push(fill);
            }
        }
        fills.sort_by_key(|f| f.ts_ms);
        Ok(fills)
    }

    /// Signs and sends a create order; `ACKNOWLEDGED` once accepted (the
    /// sequencer confirms later).
    async fn submit(
        &self,
        session: &LighterSession,
        request: &VenueOrderRequest,
    ) -> PortResult<VenueSubmitResult> {
        let symbol = self.ctx.symbol(&request.instrument_id)?;
        let market = self.market(session, &symbol).await?;
        let buy = request.side == OrderSide::Buy;
        let base = scaled(request.quantity_base, market.size_decimals)
            .filter(|b| *b > 0)
            .ok_or_else(|| {
                errors::order_rejected(
                    &format!("size must have at most {} decimals", market.size_decimals),
                    VENUE,
                    None,
                    ErrorCode::InvalidLotSize,
                )
            })?;
        let (price, kind, tif, trigger, expiry) = self.fields(session, &market, request).await?;
        let cid = request.client_order_id.clone();
        let index = wire::index_of(&cid, INDEX_BITS);
        session
            .state()
            .indexes
            .insert(i64::try_from(index).unwrap_or(-1), cid.clone());
        let signer = self.signer(session)?;
        let order = CreateOrder::from_sdk_args(
            i128::from(market.market_id),
            i128::from(index),
            base,
            price,
            !buy,
            kind,
            tif,
            request.reduce_only,
            trigger,
            expiry,
        );
        let tx_hash = self
            .send(session, |nonce| {
                signer.sign(&signer.transaction(TxBody::Create(order), nonce, self.ctx.now_ms()))
            })
            .await?;
        session.state().sent.insert(cid.clone(), tx_hash);
        Ok(VenueSubmitResult {
            accepted: true,
            state: VenueOrderState {
                client_order_id: cid,
                exchange_order_id: None,
                status: OrderState::Acknowledged,
                filled_base: Decimal::ZERO,
                reason: Some("accepted by lighter".to_owned()),
                ts_ms: self.ctx.now_ms(),
            },
            fills: Vec::new(),
        })
    }

    /// Signs a cancel by client order index: `CANCEL_PENDING` (the stream
    /// confirms), or the venue state when the order already finished.
    async fn cancel(
        &self,
        session: &LighterSession,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let Some(current) = self.query(session, client_order_id).await? else {
            return Err(errors::order_rejected(
                "order not found",
                VENUE,
                None,
                ErrorCode::NotFound,
            ));
        };
        if current.status.is_terminal() {
            return Ok(current);
        }
        let market = self.market_of_order(session, client_order_id).await?;
        let index = wire::index_of(client_order_id, INDEX_BITS);
        let signer = self.signer(session)?;
        let body = TxBody::Cancel {
            market_index: market.market_id,
            index: c_longlong(i128::from(index)),
        };
        self.send(session, |nonce| {
            signer.sign(&signer.transaction(body, nonce, self.ctx.now_ms()))
        })
        .await?;
        Ok(VenueOrderState {
            status: OrderState::CancelPending,
            reason: Some("cancel accepted".to_owned()),
            ..current
        })
    }

    /// Signs a modify by client order index; returns the current state
    /// (the change lands asynchronously).
    async fn amend(
        &self,
        session: &LighterSession,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        for (value, what) in [
            (quantity_base, "quantity"),
            (limit_price, "price"),
            (trigger_price, "trigger price"),
        ] {
            if value.is_some_and(|v| v <= Decimal::ZERO) {
                return Err(errors::order_rejected(
                    &format!("{what} must be positive"),
                    VENUE,
                    None,
                    ErrorCode::ValidationFailed,
                ));
            }
        }
        let rows = self.account_orders(session, client_order_id).await?;
        let Some(row) = rows.first() else {
            return Err(errors::order_rejected(
                "order not found",
                VENUE,
                None,
                ErrorCode::NotFound,
            ));
        };
        let market = self.market_of_order(session, client_order_id).await?;
        // A value not given keeps the order's.
        let or_row = |given: Option<Decimal>, key: &str| match given {
            Some(value) => Ok(value),
            None => wire::dec(get(row, key)),
        };
        let size = or_row(quantity_base, "remaining_base_amount")?;
        let price = or_row(limit_price, "price")?;
        let trigger = or_row(trigger_price, "trigger_price")?;
        let (Some(base), Some(scaled_price), Some(scaled_trigger)) = (
            scaled(size, market.size_decimals),
            scaled(price, market.price_decimals).filter(|p| *p <= MAX_PRICE),
            scaled(trigger, market.price_decimals).filter(|t| *t <= MAX_PRICE),
        ) else {
            return Err(errors::order_rejected(
                "amendment is off the market grid",
                VENUE,
                None,
                ErrorCode::ValidationFailed,
            ));
        };
        let signer = self.signer(session)?;
        let modify = ModifyOrder::from_sdk_args(
            i128::from(market.market_id),
            i128::from(wire::index_of(client_order_id, INDEX_BITS)),
            base,
            scaled_price,
            scaled_trigger,
        );
        self.send(session, |nonce| {
            signer.sign(&signer.transaction(TxBody::Modify(modify), nonce, self.ctx.now_ms()))
        })
        .await?;
        self.order(session, row)
    }

    /// Queries `accountOrders?client_order_indexes=` (auth); a create this
    /// process sent that is still pending is unknown (an error), never
    /// absent.
    async fn query(
        &self,
        session: &LighterSession,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let index = wire::index_of(client_order_id, INDEX_BITS);
        session.state().indexes.insert(
            i64::try_from(index).unwrap_or(-1),
            client_order_id.to_owned(),
        );
        let rows = self.account_orders(session, client_order_id).await?;
        if let Some(row) = rows.first() {
            return self.order(session, row).map(Some);
        }
        let sent = session.state().sent.get(client_order_id).cloned();
        if let Some(tx_hash) = sent.filter(|h| !h.is_empty()) {
            let tx = self
                .session_get(
                    session,
                    "/api/v1/tx",
                    &[("by", "hash".to_owned()), ("value", tx_hash)],
                    false,
                )
                .await?;
            let inner = get(&tx, "tx").filter(|t| truthy(Some(t)));
            if inner.is_some_and(|t| !pyjson::is_mapping(t)) {
                return Err(errors::bad_payload(VENUE, "tx is not an object"));
            }
            let status = match get(&tx, "status") {
                Some(value) => Some(value),
                None => inner.and_then(|t| get(t, "status")),
            };
            let status = match status {
                None => 0,
                present => pyjson::int_value(present, VENUE)?,
            };
            if status != 0 {
                return Err(errors::timeout(
                    "lighter create transaction not executed yet",
                ));
            }
        }
        Ok(None)
    }

    /// Describes the account stream: authenticated `account_all_orders`,
    /// `account_all_trades` and `account_all_positions`; a `{"type":
    /// "ping"}` every 60 s; a reconnect after 6.5 h, before the 7 h token
    /// used to subscribe expires.
    fn stream_driver(protocol: Arc<Self>, session: Arc<LighterSession>) -> Arc<dyn StreamDriver> {
        let mut settings = StreamSettings::new("lighter account stream");
        settings.ping_message = Some(Json::obj([("type", Json::str("ping"))]).spaced());
        settings.ping_interval_s = 60.0;
        settings.idle_timeout_s = 150.0;
        settings.max_session_s = Some(6.5 * 3_600.0);
        Arc::new(LighterStream {
            protocol,
            session,
            settings,
        })
    }
}

/// The private stream of one Lighter session.
struct LighterStream {
    /// Protocol.
    protocol: Arc<Lighter>,
    /// Session.
    session: Arc<LighterSession>,
    /// Timing.
    settings: StreamSettings,
}

impl StreamDriver for LighterStream {
    /// Returns the stream's timing.
    fn settings(&self) -> &StreamSettings {
        &self.settings
    }

    /// Returns the stream URL of the session's environment.
    fn url(&self) -> BoxFuture<'_, PortResult<String>> {
        let url = self.protocol.ws_urls[usize::from(self.session.base.sandbox)].clone();
        Box::pin(std::future::ready(Ok(url)))
    }

    /// Loads the markets (position pushes may carry only a market id, and
    /// the parser does no I/O), then subscribes the account channels with
    /// the auth token.
    fn on_open<'a>(
        &'a self,
        connection: &'a mut dyn WsConnection,
    ) -> BoxFuture<'a, PortResult<()>> {
        Box::pin(async move {
            self.protocol.markets_of(self.session.base.sandbox).await?;
            let account = self.session.account_index;
            let token = self.protocol.token(&self.session)?;
            for channel in [
                "account_all_orders",
                "account_all_trades",
                "account_all_positions",
            ] {
                let message = Json::obj([
                    ("type", Json::str("subscribe")),
                    ("channel", Json::str(format!("{channel}/{account}"))),
                    ("auth", Json::str(token.clone())),
                ]);
                connection.send(message.spaced()).await?;
            }
            Ok(())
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
    use serde_json::json;

    /// Like Python's native signer registry, a second Joseph account with
    /// a different key for the same `(account index, key index)` is
    /// refused; the same key, the holder's own new key and another pair
    /// are accepted.
    #[test]
    fn one_key_per_signer_pair() {
        let lighter = Lighter::new(VenueDeps::new(
            Arc::new(crate::credentials::StaticCredentials::single("acct", &[])),
            Arc::new(joseph_execution_core::memory::ManualClock::new(
                1_795_000_000_000,
            )),
            crate::runtime::VenueRuntime::new().unwrap(),
        ));
        let session = |account: &str, key: &str, index: &str| {
            let fields = [
                ("api_private_key", key),
                ("account_index", index),
                ("api_key_index", "4"),
            ]
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
            lighter.new_session(SessionBase {
                account_id: account.to_owned(),
                credentials: crate::credentials::VenueCredentials::new(fields, None),
                sandbox: false,
                stream: Arc::default(),
            })
        };
        let first = "11".repeat(40);
        let other = "22".repeat(40);
        assert!(lighter.signer(&session("acct", &first, "21")).is_ok());
        assert!(
            lighter
                .signer(&session("same", &format!("0x{first}"), "21"))
                .is_ok()
        );
        let refused = lighter.signer(&session("other", &other, "21")).unwrap_err();
        assert_eq!(refused.code, ErrorCode::AuthScopeMissing);
        assert!(
            refused
                .message
                .contains("already used with a different key")
        );
        assert!(lighter.signer(&session("same", &other, "21")).is_ok());
        assert!(lighter.signer(&session("third", &first, "22")).is_ok());
    }

    /// Maps every error family like Python.
    #[test]
    fn error_families() {
        assert_eq!(
            map_error(400, &json!({"code": 21120})).code,
            ErrorCode::AuthScopeMissing
        );
        assert_eq!(
            map_error(429, &json!({"code": 23000})).code,
            ErrorCode::RateLimited
        );
        assert_eq!(
            map_error(400, &json!({"code": 21715})).code,
            ErrorCode::NotFound
        );
        assert_eq!(
            map_error(400, &json!({"code": 21702})).code,
            ErrorCode::InvalidTickSize
        );
        assert_eq!(
            map_error(400, &json!({"code": 21701})).code,
            ErrorCode::InvalidLotSize
        );
        assert_eq!(
            map_error(400, &json!({"code": 21739})).code,
            ErrorCode::InsufficientMargin
        );
        assert!(map_error(502, &json!("x")).is_timeout());
        assert_eq!(
            map_error(401, &json!({"code": "x"})).code,
            ErrorCode::AuthScopeMissing
        );
        let other = map_error(400, &json!({"code": 1}));
        assert_eq!(other.code, ErrorCode::ValidationFailed);
        assert_eq!(other.message, " (1)");
        assert_eq!(map_error(400, &json!("busy")).message, "busy (400)");
    }

    /// Scales decimals to integers and refuses inexact values.
    #[test]
    fn scaling() {
        let d = |t: &str| t.parse::<Decimal>().expect("decimal");
        assert_eq!(scaled(d("0.001"), 5), Some(100));
        assert_eq!(scaled(d("150000.5"), 1), Some(1_500_005));
        assert_eq!(scaled(d("0.0000001"), 5), None);
        assert_eq!(scaled(d("1200"), -2), Some(12));
        assert_eq!(scaled(d("-1.5"), 1), Some(-15));
        assert_eq!(
            quantize(d("95475.04"), 1, RoundingStrategy::AwayFromZero),
            Some(d("95475.1"))
        );
        assert_eq!(
            quantize(d("-1.25"), 1, RoundingStrategy::ToZero),
            Some(d("-1.2"))
        );
    }

    /// Maps statuses and compares codes by value.
    #[test]
    fn statuses_and_codes() {
        assert_eq!(status_of("canceled-expired"), OrderState::Expired);
        assert_eq!(status_of("canceled-post-only"), OrderState::Rejected);
        assert_eq!(status_of("canceled"), OrderState::Canceled);
        assert_eq!(status_of("filled"), OrderState::Filled);
        assert_eq!(status_of("in-progress"), OrderState::Acknowledged);
        assert!(number_is(Some(&json!(200)), 200));
        assert!(number_is(Some(&json!(200.0)), 200));
        assert!(number_is(Some(&json!(false)), 0));
        assert!(!number_is(Some(&json!("200")), 200));
        assert!(number_in(Some(&json!(21105)), NONCE));
        assert_eq!(
            stream_url_of(REST_URL),
            "wss://mainnet.zklighter.elliot.ai/stream"
        );
        assert_eq!(credential_int(" 21 "), Some(21));
        assert_eq!(credential_int("x"), None);
    }

    /// Iterates stream groups in document order, like Python's dicts.
    #[test]
    fn stream_groups_keep_document_order() {
        let text = r#"{"positions": {"9": {"a": 1}, "1": 2.5, "9": 3}, "type": "x"}"#;
        assert_eq!(key_order(text, "positions"), ["9", "1", "9"]);
        let message: Value = serde_json::from_str(text).expect("JSON");
        let values = values_or_empty(get(&message, "positions"), &key_order(text, "positions"))
            .expect("an object");
        assert_eq!(values, [&json!(3), &json!(2.5)]);
        assert!(key_order(r#"{"positions": [1, {"a": 2}]}"#, "positions").is_empty());
        assert!(key_order("not json", "positions").is_empty());
        assert!(values_or_empty(Some(&json!([1])), &[]).is_err());
    }
}
