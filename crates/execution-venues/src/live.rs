// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Template for credentialed live venue adapters (port of `live.py`).
//!
//! Every venue adapter inherits the same guards, so a venue module only
//! implements its wire protocol ([`VenueProtocol`]):
//!
//! * **Global gate.** With `JOSEPH_LIVE_TRADING_ENABLED` off, capability
//!   negotiation reports `TRADING_UNAVAILABLE` and `health` reports
//!   `UNAVAILABLE` without touching the network, and submit/amend refuse
//!   before sending. Cancels and reads still work so resting orders can be
//!   managed after the gate is switched off.
//! * **Credentials.** Without stored (or with incomplete) credentials the
//!   adapter reports the reason and refuses every call before sending.
//! * **Negotiation.** `AVAILABLE` only when the venue is healthy and a
//!   signed permission probe passes; otherwise the reason is appended to
//!   the capability notes.
//! * **Errors.** Definitive venue rejections of a submit become a
//!   `REJECTED` result, never an unknown outcome, so the OMS never
//!   resubmits them. A permission rejection invalidates the cached probe.
//!
//! The OMS, Risk Gateway, kill switch, consent and audit run before any of
//! this; adapters are the last line, not the only one.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use futures_util::StreamExt;
use futures_util::future::BoxFuture;
use futures_util::stream::BoxStream;
use joseph_execution_core::domain::accounts::TradingCapabilities;
use joseph_execution_core::enums::{HealthState, OrderState, TradingStatus};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::ports::{
    Clock, PortResult, TradingAdapter, VenueAccountSnapshot, VenueEvent, VenueFill,
    VenueOrderRequest, VenueOrderState, VenuePosition, VenueSubmitResult,
};
use rust_decimal::Decimal;

use crate::credentials::{CredentialSource, VenueCredentials};
use crate::directory::{EmptyDirectory, OrderDirectory};
use crate::errors;
use crate::http::VenueHttp;
use crate::log;
use crate::ratelimit::{Budget, WindowLimiter};
use crate::runtime::VenueRuntime;
use crate::timer::{Jitter, SystemTimer, Timer, random_jitter};
use crate::wire;
use crate::ws::{
    Connector, RetryPolicy, StreamDeps, StreamDriver, StreamStats, StreamUpdate,
    TungsteniteConnector, run_private_stream,
};

/// Lifetime of a failed permission probe in seconds: far shorter than a
/// passing one, so a key whose permissions were just fixed is retried soon.
const FAILED_PROBE_TTL_S: f64 = 30.0;
/// Calls remembered for safety tests.
const CALLS_KEPT: usize = 1_000;
/// Capability note while the global gate is off (Python's wording).
pub const LIVE_OFF_NOTE: &str =
    "Live trading is switched off on this deployment (JOSEPH_LIVE_TRADING_ENABLED=false).";

/// Deployment options of one live venue adapter.
#[derive(Debug, Clone, PartialEq)]
pub struct VenueOptions {
    /// The global LIVE gate (defense in depth).
    pub live_trading_enabled: bool,
    /// Use the venue's test environment unless the account's credentials
    /// say otherwise.
    pub sandbox: bool,
    /// HTTP timeout in seconds.
    pub timeout_s: f64,
    /// Signed-request validity window in milliseconds (Binance, MEXC).
    pub recv_window_ms: i64,
    /// Worst-price band in basis points for venues whose market orders are
    /// aggressive limits (Hyperliquid, Lighter).
    pub market_slippage_bps: i64,
    /// Longest fill history scanned, in milliseconds; earlier `since_ms`
    /// values are clamped to it.
    pub fills_lookback_ms: i64,
    /// Lifetime of a cached public health probe, in seconds.
    pub health_ttl_s: f64,
    /// Lifetime of a cached passing permission probe, in seconds.
    pub permission_ttl_s: f64,
    /// Longest wait for rate budget before refusing, in seconds.
    pub max_rate_wait_s: f64,
}

impl Default for VenueOptions {
    /// Returns Python's defaults (gate off, mainnet, 10 s timeout ...).
    fn default() -> Self {
        Self {
            live_trading_enabled: false,
            sandbox: false,
            timeout_s: 10.0,
            recv_window_ms: 5_000,
            market_slippage_bps: 50,
            fills_lookback_ms: 86_400_000,
            health_ttl_s: 15.0,
            permission_ttl_s: 300.0,
            max_rate_wait_s: 2.0,
        }
    }
}

/// Per-account state every venue session carries.
#[derive(Debug)]
pub struct SessionBase {
    /// Account the session trades for.
    pub account_id: String,
    /// Decrypted credentials (redacted in `Debug`).
    pub credentials: VenueCredentials,
    /// True when the session targets the test environment.
    pub sandbox: bool,
    /// Private stream counters.
    pub stream: Arc<Mutex<StreamStats>>,
}

/// A venue's per-account session.
pub trait VenueSession: Send + Sync + 'static {
    /// Returns the shared part of the session.
    fn base(&self) -> &SessionBase;
}

/// Collaborators of every adapter (Python's constructor arguments).
#[derive(Clone)]
pub struct VenueDeps {
    /// Credential source (the vault in production).
    pub credentials: Arc<dyn CredentialSource>,
    /// Wall clock (venue timestamps, nonces).
    pub clock: Arc<dyn Clock>,
    /// Deployment options.
    pub options: VenueOptions,
    /// OMS order lookups.
    pub directory: Arc<dyn OrderDirectory>,
    /// WebSocket connector.
    pub connector: Arc<dyn Connector>,
    /// Monotonic clock and sleep (rate limits, caches, backoff).
    pub timer: Arc<dyn Timer>,
    /// Backoff jitter.
    pub jitter: Jitter,
    /// Endpoint overrides such as `rest_url`, `testnet_rest_url`, `ws_url`.
    pub urls: BTreeMap<String, String>,
    /// Runtime of the venue I/O.
    pub runtime: VenueRuntime,
    /// Reconnect policy of private streams.
    pub retry: RetryPolicy,
}

impl VenueDeps {
    /// Returns production collaborators around `credentials`, `clock` and
    /// `runtime`: default options, no directory, `tokio-tungstenite`,
    /// the system timer and random jitter.
    pub fn new(
        credentials: Arc<dyn CredentialSource>,
        clock: Arc<dyn Clock>,
        runtime: VenueRuntime,
    ) -> Self {
        Self {
            credentials,
            clock,
            options: VenueOptions::default(),
            directory: Arc::new(EmptyDirectory),
            connector: Arc::new(TungsteniteConnector),
            timer: Arc::new(SystemTimer::default()),
            jitter: random_jitter(),
            urls: BTreeMap::new(),
            runtime,
            retry: RetryPolicy::default(),
        }
    }
}

impl std::fmt::Debug for VenueDeps {
    /// Writes the options without credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VenueDeps")
            .field("options", &self.options)
            .field("urls", &self.urls)
            .finish_non_exhaustive()
    }
}

/// What a venue protocol reads from its adapter.
#[derive(Debug)]
pub struct VenueContext {
    /// Capabilities documented by the venue.
    pub documented: TradingCapabilities,
    /// Collaborators.
    pub deps: VenueDeps,
}

impl VenueContext {
    /// Returns a context of `documented` capabilities over `deps`.
    pub fn new(documented: TradingCapabilities, deps: VenueDeps) -> Self {
        Self { documented, deps }
    }

    /// Returns the venue code.
    pub fn name(&self) -> &str {
        &self.documented.venue
    }

    /// Returns the deployment options.
    pub fn options(&self) -> &VenueOptions {
        &self.deps.options
    }

    /// Returns the endpoint override `key`, or `default`.
    pub fn url(&self, key: &str, default: &str) -> String {
        self.deps
            .urls
            .get(key)
            .filter(|u| !u.is_empty())
            .map_or_else(|| default.to_owned(), Clone::clone)
    }

    /// Returns the wall clock in UTC epoch milliseconds.
    pub fn now_ms(&self) -> i64 {
        self.deps.clock.now_ms()
    }

    /// Returns the monotonic clock reading in seconds.
    pub fn monotonic(&self) -> f64 {
        self.deps.timer.now_s()
    }

    /// Returns the OMS order directory.
    pub fn directory(&self) -> &dyn OrderDirectory {
        self.deps.directory.as_ref()
    }

    /// Builds the canonical instrument id of the venue `symbol`.
    pub fn instrument(&self, symbol: &str) -> String {
        wire::instrument_of(self.name(), symbol)
    }

    /// Extracts the venue symbol of `instrument_id`.
    ///
    /// # Errors
    ///
    /// `UNSUPPORTED` for another venue or a non-perpetual market.
    pub fn symbol(&self, instrument_id: &str) -> PortResult<String> {
        wire::symbol_of(self.name(), instrument_id)
    }

    /// Returns a limiter of this venue over `budgets` refusing waits
    /// beyond `max_wait_s`.
    pub fn limiter(&self, budgets: Vec<Budget>, max_wait_s: f64) -> Arc<WindowLimiter> {
        Arc::new(WindowLimiter::new(
            self.name(),
            budgets,
            max_wait_s,
            Arc::clone(&self.deps.timer),
        ))
    }

    /// Returns an HTTP client of this venue at `base_url` over `limiter`.
    ///
    /// # Errors
    ///
    /// `VENUE_UNAVAILABLE` when the HTTP stack cannot start.
    pub fn http(&self, base_url: &str, limiter: Arc<WindowLimiter>) -> PortResult<VenueHttp> {
        VenueHttp::new(self.name(), base_url, limiter, self.options().timeout_s)
    }

    /// Returns the collaborators of a private stream counting into
    /// `stats`.
    pub fn stream_deps(&self, stats: Arc<Mutex<StreamStats>>) -> StreamDeps {
        StreamDeps {
            connector: Arc::clone(&self.deps.connector),
            timer: Arc::clone(&self.deps.timer),
            jitter: Arc::clone(&self.deps.jitter),
            stats,
            policy: self.deps.retry,
        }
    }
}

/// A venue's wire protocol (Python's abstract methods of
/// `LiveVenueAdapter`).
pub trait VenueProtocol: Send + Sync + Sized + 'static {
    /// Per-account state.
    type Session: VenueSession;
    /// Credential fields the venue needs.
    const REQUIRED_FIELDS: &'static [&'static str];
    /// Name of the venue's test environment, `None` when it has none
    /// (sandbox requests then fail closed).
    const SANDBOX_NAME: Option<&'static str>;

    /// Returns the adapter context.
    fn context(&self) -> &VenueContext;

    /// Builds per-account state from `base` (no network).
    fn new_session(&self, base: SessionBase) -> Self::Session;

    /// Checks `credentials` beyond the required fields (format checks);
    /// a problem makes the account fail closed.
    fn extra_credential_problem(&self, _credentials: &VenueCredentials) -> Option<String> {
        None
    }

    /// Checks public venue health of the `sandbox` environment.
    fn probe_health(&self, sandbox: bool) -> impl Future<Output = PortResult<()>> + Send;

    /// Runs a signed probe proving the key of `session` can trade; returns
    /// notes describing the negotiated account.
    fn probe_permissions(
        &self,
        session: &Self::Session,
    ) -> impl Future<Output = PortResult<Vec<String>>> + Send;

    /// Fetches balances and margin of `session`.
    fn snapshot(
        &self,
        session: &Self::Session,
    ) -> impl Future<Output = PortResult<VenueAccountSnapshot>> + Send;

    /// Fetches open orders of `session` (including untriggered stops).
    fn open_orders(
        &self,
        session: &Self::Session,
    ) -> impl Future<Output = PortResult<Vec<VenueOrderState>>> + Send;

    /// Fetches non-zero positions of `session`.
    fn positions(
        &self,
        session: &Self::Session,
    ) -> impl Future<Output = PortResult<Vec<VenuePosition>>> + Send;

    /// Fetches fills of `session` since `since_ms` (already clamped),
    /// oldest first.
    fn fills(
        &self,
        session: &Self::Session,
        since_ms: i64,
    ) -> impl Future<Output = PortResult<Vec<VenueFill>>> + Send;

    /// Places `request`; a venue refusal is a `VenueRejected` error.
    fn submit(
        &self,
        session: &Self::Session,
        request: &VenueOrderRequest,
    ) -> impl Future<Output = PortResult<VenueSubmitResult>> + Send;

    /// Cancels `client_order_id`; `NOT_FOUND` order rejection when the
    /// venue has no open order with that id.
    fn cancel(
        &self,
        session: &Self::Session,
        client_order_id: &str,
    ) -> impl Future<Output = PortResult<VenueOrderState>> + Send;

    /// Amends `client_order_id` natively to `limit_price`, `trigger_price`
    /// and `quantity_base` where given.
    fn amend(
        &self,
        session: &Self::Session,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> impl Future<Output = PortResult<VenueOrderState>> + Send;

    /// Queries `client_order_id`; `None` when the venue has no such order.
    fn query(
        &self,
        session: &Self::Session,
        client_order_id: &str,
    ) -> impl Future<Output = PortResult<Option<VenueOrderState>>> + Send;

    /// Describes the private stream of `session`.
    fn stream_driver(protocol: Arc<Self>, session: Arc<Self::Session>) -> Arc<dyn StreamDriver>;
}

/// Builds the post-connect snapshot replay of `session`: fills from the
/// last hour (or the shorter lookback), open orders, positions, then the
/// balance.
///
/// # Errors
///
/// Any failure of the four reads.
pub async fn resync<P: VenueProtocol>(
    protocol: &P,
    session: &P::Session,
) -> PortResult<Vec<StreamUpdate>> {
    let ctx = protocol.context();
    let since = ctx.now_ms() - ctx.options().fills_lookback_ms.min(3_600_000);
    let mut updates: Vec<StreamUpdate> = protocol
        .fills(session, since)
        .await?
        .into_iter()
        .map(StreamUpdate::fill)
        .collect();
    updates.extend(
        protocol
            .open_orders(session)
            .await?
            .into_iter()
            .map(StreamUpdate::order),
    );
    updates.extend(
        protocol
            .positions(session)
            .await?
            .into_iter()
            .map(StreamUpdate::position),
    );
    updates.push(StreamUpdate::balance(protocol.snapshot(session).await?));
    Ok(updates)
}

/// A cached permission probe: `(monotonic time, fingerprint, outcome)`.
type Probe = (f64, u64, Result<Vec<String>, ExecutionError>);

/// Sessions by account: `(credential fingerprint, session)`.
type Sessions<S> = HashMap<String, (u64, Arc<S>)>;

/// State shared by the synchronous facade and the async tasks.
struct Shared<P: VenueProtocol> {
    /// The venue protocol.
    protocol: Arc<P>,
    /// Sessions by account: `(credential fingerprint, session)`.
    sessions: Mutex<Sessions<P::Session>>,
    /// Health by environment: `(time, state, reason)`.
    health: Mutex<HashMap<bool, (f64, HealthState, String)>>,
    /// Permission probes by account.
    probes: Mutex<HashMap<String, Probe>>,
    /// Latest observed health.
    last_health: Mutex<Option<(f64, HealthState)>>,
    /// Stream sequence numbers.
    seq: AtomicU64,
    /// Guarded operations invoked (bounded; safety tests).
    calls: Mutex<VecDeque<String>>,
}

/// Locks `mutex`, ignoring poisoning (the guarded data stay consistent).
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<P: VenueProtocol> Shared<P> {
    /// Returns the adapter context.
    fn ctx(&self) -> &VenueContext {
        self.protocol.context()
    }

    /// Resolves the environment of `credentials`.
    fn sandbox_for(&self, credentials: &VenueCredentials) -> bool {
        credentials.sandbox.unwrap_or(self.ctx().options().sandbox)
    }

    /// Returns `TRADING_UNAVAILABLE` capabilities with the reason `why`.
    fn unavailable(&self, why: &str) -> TradingCapabilities {
        let mut caps = self.ctx().documented.clone();
        caps.status = TradingStatus::TradingUnavailable;
        caps.notes.push(why.to_owned());
        caps
    }

    /// Checks `credentials` before any network use; returns a user-facing
    /// problem (never containing a secret).
    fn credential_problem(&self, credentials: &VenueCredentials) -> Option<String> {
        let name = self.ctx().name();
        let missing = credentials.missing(P::REQUIRED_FIELDS);
        if !missing.is_empty() {
            return Some(format!(
                "{name} credentials are incomplete; missing {}",
                missing.join(", ")
            ));
        }
        if self.sandbox_for(credentials) && P::SANDBOX_NAME.is_none() {
            return Some(format!("{name} has no test environment for this market"));
        }
        self.protocol.extra_credential_problem(credentials)
    }

    /// Returns the cached session of `account_id`, rebuilding it when the
    /// `credentials` changed.
    fn session(&self, account_id: &str, credentials: VenueCredentials) -> Arc<P::Session> {
        let fingerprint = credentials.fingerprint();
        let mut sessions = lock(&self.sessions);
        if let Some((cached, session)) = sessions.get(account_id)
            && *cached == fingerprint
        {
            return Arc::clone(session);
        }
        let sandbox = self.sandbox_for(&credentials);
        let session = Arc::new(self.protocol.new_session(SessionBase {
            account_id: account_id.to_owned(),
            credentials,
            sandbox,
            stream: Arc::new(Mutex::new(StreamStats::default())),
        }));
        sessions.insert(account_id.to_owned(), (fingerprint, Arc::clone(&session)));
        lock(&self.probes).remove(account_id);
        session
    }

    /// Records `method` and refuses it before sending when unsafe: the
    /// LIVE gate first (only for a `trading_call`), then stored, complete
    /// credentials.
    async fn guard(
        &self,
        account_id: &str,
        method: &str,
        trading_call: bool,
    ) -> PortResult<Arc<P::Session>> {
        {
            let mut calls = lock(&self.calls);
            if calls.len() >= CALLS_KEPT {
                calls.pop_front();
            }
            calls.push_back(method.to_owned());
        }
        let name = self.ctx().name();
        if trading_call && !self.ctx().options().live_trading_enabled {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::LiveTradingDisabled,
                format!(
                    "{name}: live trading is switched off on this deployment \
                     (JOSEPH_LIVE_TRADING_ENABLED); nothing was sent"
                ),
            ));
        }
        let Some(credentials) = self.ctx().deps.credentials.load(account_id)? else {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::LiveTradingDisabled,
                format!("{name}: no API credentials are stored for this account; nothing was sent"),
            ));
        };
        if let Some(problem) = self.credential_problem(&credentials) {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::AuthScopeMissing,
                format!("{problem}; nothing was sent"),
            ));
        }
        Ok(self.session(account_id, credentials))
    }

    /// Returns the cached public health of the `sandbox` environment.
    async fn health_of(&self, sandbox: bool) -> (HealthState, String) {
        let now = self.ctx().monotonic();
        let cached = lock(&self.health).get(&sandbox).cloned();
        if let Some((at, state, why)) = cached
            && now - at < self.ctx().options().health_ttl_s
        {
            *lock(&self.last_health) = Some((now, state));
            return (state, why);
        }
        let result = match self.protocol.probe_health(sandbox).await {
            Ok(()) => (HealthState::Healthy, String::new()),
            Err(err) => (HealthState::Unavailable, errors::reason(&err)),
        };
        lock(&self.health).insert(sandbox, (now, result.0, result.1.clone()));
        *lock(&self.last_health) = Some((now, result.0));
        result
    }

    /// Returns the cached permission probe of `session`: a passing probe
    /// lives `permission_ttl_s`, a failing one 30 s.
    async fn permissions(&self, session: &P::Session) -> PortResult<Vec<String>> {
        let base = session.base();
        let now = self.ctx().monotonic();
        let fingerprint = base.credentials.fingerprint();
        let cached = lock(&self.probes).get(&base.account_id).cloned();
        if let Some((at, print, outcome)) = cached
            && print == fingerprint
        {
            let ttl = if outcome.is_err() {
                FAILED_PROBE_TTL_S
            } else {
                self.ctx().options().permission_ttl_s
            };
            if now - at < ttl {
                return outcome;
            }
        }
        let outcome = self.protocol.probe_permissions(session).await;
        lock(&self.probes).insert(base.account_id.clone(), (now, fingerprint, outcome.clone()));
        outcome
    }

    /// Describes the environment of `session` for capability notes.
    fn environment_note(&self, session: &P::Session) -> String {
        if session.base().sandbox {
            format!(
                "SANDBOX: orders go to {}; no real funds.",
                P::SANDBOX_NAME.unwrap_or("None")
            )
        } else {
            format!(
                "MAINNET: orders go to the real {} market.",
                self.ctx().name()
            )
        }
    }

    /// Negotiates capabilities of `account_id` at runtime.
    async fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        if !self.ctx().options().live_trading_enabled {
            return Ok(self.unavailable(LIVE_OFF_NOTE));
        }
        let Some(credentials) = self.ctx().deps.credentials.load(account_id)? else {
            return Ok(self.unavailable("No API credentials are stored for this account."));
        };
        if let Some(problem) = self.credential_problem(&credentials) {
            return Ok(self.unavailable(&problem));
        }
        let session = self.session(account_id, credentials);
        let (health, why) = self.health_of(session.base().sandbox).await;
        if health != HealthState::Healthy {
            return Ok(self.unavailable(&format!("Venue health check failed: {why}")));
        }
        let notes = match self.permissions(&session).await {
            Ok(notes) => notes,
            Err(err) => return Ok(self.unavailable(&errors::reason(&err))),
        };
        let mut caps = self.ctx().documented.clone();
        caps.status = TradingStatus::Available;
        caps.position_modes = vec!["ONE_WAY".to_owned()];
        caps.notes.push(self.environment_note(&session));
        caps.notes.extend(notes);
        Ok(caps)
    }

    /// Returns the venue health observed by the latest negotiation (never
    /// touches the network).
    fn health(&self) -> HealthState {
        let last = *lock(&self.last_health);
        let ctx = self.ctx();
        match last {
            Some((at, state))
                if ctx.options().live_trading_enabled
                    && ctx.monotonic() - at <= 2.0 * ctx.options().health_ttl_s =>
            {
                state
            }
            _ => HealthState::Unavailable,
        }
    }

    /// Submits `request`; venue rejections become `REJECTED` results.
    async fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        let session = self
            .guard(&request.account_id, "submit_order", true)
            .await?;
        let documented = &self.ctx().documented;
        if !documented.order_types.contains(&request.order_type)
            || !documented.time_in_force.contains(&request.time_in_force)
        {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::UnsupportedOrderType,
                format!(
                    "{} does not support {} {} orders; nothing was sent",
                    self.ctx().name(),
                    request.order_type,
                    request.time_in_force
                ),
            ));
        }
        match self.protocol.submit(&session, request).await {
            Err(err) if errors::is_rejected(&err) => {
                if errors::is_permission(&err) {
                    lock(&self.probes).remove(&request.account_id);
                }
                log::info(&format!(
                    "{} rejected {}: {}",
                    self.ctx().name(),
                    request.client_order_id,
                    err.code
                ));
                Ok(VenueSubmitResult {
                    accepted: false,
                    state: VenueOrderState {
                        client_order_id: request.client_order_id.clone(),
                        exchange_order_id: None,
                        status: OrderState::Rejected,
                        filled_base: Decimal::ZERO,
                        reason: Some(errors::reason(&err)),
                        ts_ms: self.ctx().now_ms(),
                    },
                    fills: Vec::new(),
                })
            }
            other => other,
        }
    }

    /// Cancels `client_order_id`; an already-finished order reports its
    /// state.
    async fn cancel_order(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<VenueOrderState> {
        let session = self.guard(account_id, "cancel_order", false).await?;
        match self.protocol.cancel(&session, client_order_id).await {
            Err(err) if errors::is_order_rejected_with(&err, ErrorCode::NotFound) => {
                match self.protocol.query(&session, client_order_id).await? {
                    Some(state) => Ok(state),
                    None => Err(err),
                }
            }
            other => other,
        }
    }

    /// Amends `client_order_id` natively.
    async fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let session = self.guard(account_id, "amend_order", true).await?;
        if !self.ctx().documented.amend {
            return Err(ExecutionError::adapter_unavailable(
                ErrorCode::Unsupported,
                format!("{} has no native amend", self.ctx().name()),
            ));
        }
        self.protocol
            .amend(
                &session,
                client_order_id,
                limit_price,
                trigger_price,
                quantity_base,
            )
            .await
    }

    /// Returns the next stream sequence number.
    fn next_seq(&self) -> u64 {
        self.seq.fetch_add(1, Ordering::Relaxed) + 1
    }
}

/// A live venue adapter: the guards of [`VenueProtocol`] `P` behind the
/// synchronous trading port.
pub struct LiveVenueAdapter<P: VenueProtocol> {
    /// State shared with running tasks.
    shared: Arc<Shared<P>>,
}

impl<P: VenueProtocol> std::fmt::Debug for LiveVenueAdapter<P> {
    /// Writes the venue and options, never credentials.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ctx = self.shared.ctx();
        write!(
            f,
            "LiveVenueAdapter(venue={:?}, sandbox_default={}, live_gate={})",
            ctx.name(),
            ctx.options().sandbox,
            ctx.options().live_trading_enabled
        )
    }
}

impl<P: VenueProtocol> LiveVenueAdapter<P> {
    /// Returns an adapter around `protocol`.
    pub fn new(protocol: P) -> Self {
        Self {
            shared: Arc::new(Shared {
                protocol: Arc::new(protocol),
                sessions: Mutex::new(HashMap::new()),
                health: Mutex::new(HashMap::new()),
                probes: Mutex::new(HashMap::new()),
                last_health: Mutex::new(None),
                seq: AtomicU64::new(0),
                calls: Mutex::new(VecDeque::new()),
            }),
        }
    }

    /// Returns the venue protocol.
    pub fn protocol(&self) -> &Arc<P> {
        &self.shared.protocol
    }

    /// Returns the guarded operations invoked so far (bounded).
    pub fn calls(&self) -> Vec<String> {
        lock(&self.shared.calls).iter().cloned().collect()
    }

    /// Returns the private stream counters of `account_id`'s session.
    pub fn stream_stats(&self, account_id: &str) -> Option<StreamStats> {
        lock(&self.shared.sessions)
            .get(account_id)
            .map(|(_, s)| lock(&s.base().stream).clone())
    }

    /// Runs `work` over the shared state on the venue runtime and waits.
    fn run<T, F>(&self, work: impl FnOnce(Arc<Shared<P>>) -> F) -> PortResult<T>
    where
        F: Future<Output = PortResult<T>> + Send + 'static,
        T: Send + 'static,
    {
        let shared = Arc::clone(&self.shared);
        let runtime = shared.ctx().deps.runtime.clone();
        runtime.block(work(shared))
    }

    /// Streams orders, fills, positions and balances of `account_id` with
    /// resync; after every (re)connect the REST snapshot is replayed with
    /// `resync` set. The stream ends after yielding an error.
    pub fn stream_account_events(
        &self,
        account_id: &str,
    ) -> BoxStream<'static, PortResult<VenueEvent>> {
        let shared = Arc::clone(&self.shared);
        let account = account_id.to_owned();
        // Demand-driven like Python's async generator: the venue task only
        // advances the stream when the consumer asks for the next event,
        // and stops (closing the connection) when the consumer drops it.
        let (demand, mut demands) = tokio::sync::mpsc::channel::<Reply>(1);
        let runtime = shared.ctx().deps.runtime.clone();
        runtime.handle().spawn(async move {
            let Some(mut reply) = demands.recv().await else {
                return;
            };
            let session = match shared.guard(&account, "stream_account_events", false).await {
                Ok(session) => session,
                Err(err) => {
                    let _ = reply.send(Some(Err(err)));
                    return;
                }
            };
            let driver = P::stream_driver(Arc::clone(&shared.protocol), Arc::clone(&session));
            let deps = shared.ctx().stream_deps(Arc::clone(&session.base().stream));
            let mut updates = run_private_stream(driver, deps);
            loop {
                let item = updates.next().await.map(|item| {
                    item.map(|(update, replayed)| VenueEvent {
                        account_id: account.clone(),
                        sequence: shared.next_seq(),
                        order: update.order,
                        fill: update.fill,
                        position: update.position,
                        balance: update.balance,
                        resync: replayed,
                    })
                });
                let last = !matches!(item, Some(Ok(_)));
                if reply.send(item).is_err() || last {
                    return;
                }
                match demands.recv().await {
                    Some(next) => reply = next,
                    None => return,
                }
            }
        });
        Box::pin(async_stream::stream! {
            loop {
                let (sender, receiver) = tokio::sync::oneshot::channel();
                if demand.send(sender).await.is_err() {
                    break;
                }
                match receiver.await {
                    Ok(Some(item)) => {
                        let last = item.is_err();
                        yield item;
                        if last {
                            break;
                        }
                    }
                    _ => break,
                }
            }
        })
    }
}

/// The answer channel of one demanded stream event (`None`: the stream
/// ended).
type Reply = tokio::sync::oneshot::Sender<Option<PortResult<VenueEvent>>>;

impl<P: VenueProtocol> TradingAdapter for LiveVenueAdapter<P> {
    /// Returns the venue code.
    fn name(&self) -> String {
        self.shared.ctx().name().to_owned()
    }

    /// Negotiates capabilities: `AVAILABLE` only with credentials, a
    /// healthy venue and a passing permission probe.
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities> {
        let account = account_id.to_owned();
        self.run(|s| async move { s.capabilities(&account).await })
    }

    /// Returns the venue health observed by the latest negotiation.
    fn health(&self) -> PortResult<HealthState> {
        Ok(self.shared.health())
    }

    /// Fetches balances and margin.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot> {
        let account = account_id.to_owned();
        self.run(|s| async move {
            let session = s.guard(&account, "account_snapshot", false).await?;
            s.protocol.snapshot(&session).await
        })
    }

    /// Lists open orders.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>> {
        let account = account_id.to_owned();
        self.run(|s| async move {
            let session = s.guard(&account, "list_open_orders", false).await?;
            s.protocol.open_orders(&session).await
        })
    }

    /// Lists non-zero positions.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>> {
        let account = account_id.to_owned();
        self.run(|s| async move {
            let session = s.guard(&account, "list_positions", false).await?;
            s.protocol.positions(&session).await
        })
    }

    /// Lists fills since `since_ms`, clamped to the lookback window.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>> {
        let account = account_id.to_owned();
        self.run(move |s| async move {
            let session = s.guard(&account, "list_recent_fills", false).await?;
            let floor = s.ctx().now_ms() - s.ctx().options().fills_lookback_ms;
            s.protocol.fills(&session, since_ms.max(floor)).await
        })
    }

    /// Submits an order; venue rejections become `REJECTED` results.
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult> {
        let request = request.clone();
        self.run(|s| async move { s.submit_order(&request).await })
    }

    /// Cancels an order (works with the gate off).
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState> {
        let (account, cid) = (account_id.to_owned(), client_order_id.to_owned());
        self.run(|s| async move { s.cancel_order(&account, &cid).await })
    }

    /// Amends a working order natively.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState> {
        let (account, cid) = (account_id.to_owned(), client_order_id.to_owned());
        self.run(move |s| async move {
            s.amend_order(&account, &cid, limit_price, trigger_price, quantity_base)
                .await
        })
    }

    /// Queries an order by client id.
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>> {
        let (account, cid) = (account_id.to_owned(), client_order_id.to_owned());
        self.run(|s| async move {
            let session = s.guard(&account, "get_order_by_client_id", false).await?;
            s.protocol.query(&session, &cid).await
        })
    }
}

/// A venue adapter that can also stream an account's private events.
pub trait StreamingAdapter: TradingAdapter {
    /// Streams the private events of `account_id` (see
    /// [`LiveVenueAdapter::stream_account_events`]).
    fn stream_account_events(&self, account_id: &str)
    -> BoxStream<'static, PortResult<VenueEvent>>;
    /// Returns the guarded operations invoked so far.
    fn calls(&self) -> Vec<String>;
}

impl<P: VenueProtocol> StreamingAdapter for LiveVenueAdapter<P> {
    /// Delegates to [`LiveVenueAdapter::stream_account_events`].
    fn stream_account_events(
        &self,
        account_id: &str,
    ) -> BoxStream<'static, PortResult<VenueEvent>> {
        LiveVenueAdapter::stream_account_events(self, account_id)
    }

    /// Delegates to [`LiveVenueAdapter::calls`].
    fn calls(&self) -> Vec<String> {
        LiveVenueAdapter::calls(self)
    }
}

/// Boxes `fut` for a [`StreamDriver`] method.
pub fn boxed<'a, T>(fut: impl Future<Output = T> + Send + 'a) -> BoxFuture<'a, T> {
    Box::pin(fut)
}
