// SPDX-License-Identifier: MIT
//! Ports: the synchronous traits through which the execution core reaches
//! storage, time, ids, market data, venues, the vault and the audit sink.
//!
//! The Python ports (`joseph_execution.ports`) are async; this crate stays
//! free of an async runtime, so the traits are blocking and the
//! `execution-engine` binary adapts them (timeouts included: an adapter
//! reports a timed-out call as [`ExecutionError::adapter_timeout`]).

use std::collections::BTreeMap;
use std::sync::Arc;

use rust_decimal::Decimal;
use serde_json::Value;

use crate::domain::accounts::{Account, LiveArming, TradingCapabilities};
use crate::domain::audit::AuditEvent;
use crate::domain::deployments::Deployment;
use crate::domain::intents::OrderIntent;
use crate::domain::kill_switch::KillSwitch;
use crate::domain::market::{BookView, InstrumentMeta, MarketQuote, TradingSession};
use crate::domain::orders::{Fill, Order};
use crate::domain::positions::Position;
use crate::domain::risk::RiskDecision;
use crate::domain::simulation::{LedgerFill, OrderRecord, Settlement};
use crate::enums::{
    HealthState, MarginMode, OrderMode, OrderSide, OrderState, OrderType, PriceBasis, TimeInForce,
};
use crate::error::ExecutionError;

/// Result alias of the ports.
pub type PortResult<T> = Result<T, ExecutionError>;

/// Time source.
pub trait Clock: Send + Sync {
    /// Returns the current time in UTC epoch milliseconds.
    fn now_ms(&self) -> i64;
}

/// Id source.
pub trait IdGenerator: Send + Sync {
    /// Returns a new unique id (UUIDv7 in production).
    fn new_id(&self) -> String;
}

/// Publisher of user stream events.
pub trait EventPublisher: Send + Sync {
    /// Publishes `payload` as `event_type` on `channel` to `tenant_id`,
    /// scoped to `account_id` when given.
    fn publish(
        &self,
        tenant_id: &str,
        event_type: &str,
        channel: &str,
        payload: &Value,
        account_id: Option<&str>,
    );
}

/// Metrics sink.
pub trait Metrics: Send + Sync {
    /// Increments counter `name` with `labels`.
    fn increment(&self, name: &str, labels: &[(&str, &str)]);
    /// Sets gauge `name` to `value`.
    fn gauge(&self, name: &str, value: f64);
}

/// Step-up (MFA) verification for LIVE arming and AUTO_LIVE consent.
pub trait StepUpVerifier: Send + Sync {
    /// Checks the step-up `code` of `user_id`.
    fn verify(&self, user_id: &str, code: &str) -> bool;
}

/// Envelope encryption of venue credentials.
pub trait CredentialVault: Send + Sync {
    /// Seals the `secret` fields into an envelope.
    ///
    /// # Errors
    ///
    /// An `INTERNAL` error when sealing fails.
    fn seal(&self, secret: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>>;
    /// Opens an `envelope` back into the secret fields.
    ///
    /// # Errors
    ///
    /// An error when the envelope is corrupt or the key is unknown.
    fn open(&self, envelope: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>>;
}

/// Read-only market data from the market engine.
pub trait MarketData: Send + Sync {
    /// Returns metadata of `instrument_id`, `None` when unknown.
    ///
    /// # Errors
    ///
    /// When the gateway fails; callers treat it as unknown.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>>;
    /// Returns the latest quote of `instrument_id`.
    ///
    /// # Errors
    ///
    /// When the gateway fails; callers treat it as unknown.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>>;
    /// Returns the order book of `instrument_id` to `depth` levels.
    ///
    /// # Errors
    ///
    /// When the gateway fails; callers treat it as unknown.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>>;
    /// Returns the sessions of `calendar` within `[start_ms, end_ms)`.
    ///
    /// # Errors
    ///
    /// When the gateway fails; callers treat it as unknown.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>>;
    /// Returns the reference price (previous close) of `instrument_id`.
    ///
    /// # Errors
    ///
    /// When the gateway fails; callers treat it as unknown.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>>;
}

/// An order as sent to a venue adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueOrderRequest {
    /// Account.
    pub account_id: String,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Client order id, unique per account.
    pub client_order_id: String,
    /// Side.
    pub side: OrderSide,
    /// Order type.
    pub order_type: OrderType,
    /// Quantity.
    pub quantity_base: Decimal,
    /// Time in force.
    pub time_in_force: TimeInForce,
    /// Reduce-only flag.
    pub reduce_only: bool,
    /// Limit price, for limit and stop-limit orders.
    pub limit_price: Option<Decimal>,
    /// Trigger price, for stop orders.
    pub trigger_price: Option<Decimal>,
    /// Trigger basis, for stop orders.
    pub trigger_basis: Option<PriceBasis>,
    /// Leverage.
    pub leverage: Decimal,
    /// Margin mode.
    pub margin_mode: MarginMode,
    /// Allow execution outside regular trading hours.
    pub outside_rth: bool,
}

/// A fill reported by a venue (deduplicated by `exchange_fill_id`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueFill {
    /// Venue fill id, unique per account.
    pub exchange_fill_id: String,
    /// Client order id of the filled order.
    pub client_order_id: String,
    /// Fill price.
    pub price: Decimal,
    /// Filled quantity.
    pub quantity_base: Decimal,
    /// Fee (positive = paid).
    pub fee: Decimal,
    /// Fee currency.
    pub fee_asset: String,
    /// `maker` or `taker`.
    pub liquidity: String,
    /// Venue time.
    pub ts_ms: i64,
}

/// An order's state as reported by the venue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueOrderState {
    /// Client order id.
    pub client_order_id: String,
    /// Venue order id, if assigned.
    pub exchange_order_id: Option<String>,
    /// ACKNOWLEDGED, PARTIALLY_FILLED, FILLED, CANCELED, REJECTED or EXPIRED.
    pub status: OrderState,
    /// Cumulative filled quantity.
    pub filled_base: Decimal,
    /// Venue reason text, if any.
    pub reason: Option<String>,
    /// Venue time.
    pub ts_ms: i64,
}

/// The synchronous response to a submit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueSubmitResult {
    /// False means the venue rejected the order (`state` is REJECTED).
    pub accepted: bool,
    /// Order state at response time.
    pub state: VenueOrderState,
    /// Fills included in the response.
    pub fills: Vec<VenueFill>,
}

/// A position as reported by the venue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenuePosition {
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Signed base quantity.
    pub signed_qty: Decimal,
    /// Average entry price, if reported.
    pub entry_price: Option<Decimal>,
    /// Why Joseph does not manage this holding, if it does not.
    pub unmanaged_note: Option<String>,
}

impl VenuePosition {
    /// Whether the holding is on a venue Joseph routes.
    pub fn managed(&self) -> bool {
        self.unmanaged_note.is_none()
    }
}

/// Account balances as reported by the venue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueAccountSnapshot {
    /// Total equity in `currency`.
    pub equity: Decimal,
    /// Free margin (cash accounts: cash available for purchases).
    pub available_margin: Decimal,
    /// Currency.
    pub currency: String,
    /// Venue time.
    pub ts_ms: i64,
    /// Settled cash of a securities account, if known.
    pub settled_cash: Option<Decimal>,
    /// Net unsettled cash (negative = payable), if known.
    pub unsettled_cash: Option<Decimal>,
}

/// A private account stream event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VenueEvent {
    /// Account.
    pub account_id: String,
    /// Venue or adapter sequence number.
    pub sequence: u64,
    /// Order update, if any.
    pub order: Option<VenueOrderState>,
    /// Fill, if any.
    pub fill: Option<VenueFill>,
    /// Position update, if any.
    pub position: Option<VenuePosition>,
    /// Balance update, if any.
    pub balance: Option<VenueAccountSnapshot>,
    /// Replayed from a REST snapshot after a reconnect.
    pub resync: bool,
}

/// A venue execution adapter (one per venue or simulator).
///
/// A venue's rejection of a submit is a result with `accepted == false`,
/// never an error. Order methods report: [`ExecutionError::is_timeout`] —
/// outcome unknown, the OMS reconciles; [`ExecutionError::is_unavailable`]
/// — refused before sending; anything else on submit — outcome unknown.
pub trait TradingAdapter: Send + Sync {
    /// Returns the adapter name, e.g. `paper`.
    fn name(&self) -> String;
    /// Negotiates capabilities for `account_id`.
    ///
    /// # Errors
    ///
    /// When they cannot be determined (LIVE then fails closed).
    fn capabilities(&self, account_id: &str) -> PortResult<TradingCapabilities>;
    /// Returns the health of the adapter and its private stream.
    ///
    /// # Errors
    ///
    /// When health cannot be determined.
    fn health(&self) -> PortResult<HealthState>;
    /// Fetches the balances of `account_id`.
    ///
    /// # Errors
    ///
    /// When the venue cannot be read.
    fn account_snapshot(&self, account_id: &str) -> PortResult<VenueAccountSnapshot>;
    /// Lists the open orders of `account_id`.
    ///
    /// # Errors
    ///
    /// When the venue cannot be read.
    fn list_open_orders(&self, account_id: &str) -> PortResult<Vec<VenueOrderState>>;
    /// Lists the positions of `account_id`.
    ///
    /// # Errors
    ///
    /// When the venue cannot be read.
    fn list_positions(&self, account_id: &str) -> PortResult<Vec<VenuePosition>>;
    /// Lists fills of `account_id` at or after `since_ms` (0 for all).
    ///
    /// # Errors
    ///
    /// When the venue cannot be read.
    fn list_recent_fills(&self, account_id: &str, since_ms: i64) -> PortResult<Vec<VenueFill>>;
    /// Submits `request`.
    ///
    /// # Errors
    ///
    /// Timeout (unknown outcome), unavailable (not sent), or other errors
    /// (unknown outcome).
    fn submit_order(&self, request: &VenueOrderRequest) -> PortResult<VenueSubmitResult>;
    /// Requests cancellation of `client_order_id` on `account_id`; an order
    /// that finished first reports its final state.
    ///
    /// # Errors
    ///
    /// Timeout (unknown outcome) or a definite failure (order keeps
    /// working).
    fn cancel_order(&self, account_id: &str, client_order_id: &str) -> PortResult<VenueOrderState>;
    /// Amends `client_order_id` on `account_id` to `limit_price`,
    /// `trigger_price` and `quantity_base` where given.
    ///
    /// # Errors
    ///
    /// When the venue refuses the amendment.
    fn amend_order(
        &self,
        account_id: &str,
        client_order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> PortResult<VenueOrderState>;
    /// Queries `client_order_id` on `account_id`; `None` only when the
    /// venue confirms it has no such order.
    ///
    /// # Errors
    ///
    /// When the venue cannot be queried (the OMS retries later).
    fn get_order_by_client_id(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<VenueOrderState>>;
    /// Returns the simulator facts of `client_order_id` on `account_id`
    /// (acceptance time, stop trigger) that the OMS stores durably; `None`
    /// for adapters that are not simulators and orders a simulator does
    /// not hold.
    fn simulated_order(&self, _account_id: &str, _client_order_id: &str) -> Option<OrderRecord> {
        None
    }
    /// Returns the settlement of simulated securities fill
    /// `exchange_fill_id` on `account_id`; `None` for adapters that are not
    /// simulators and fills that settled at once.
    fn simulated_settlement(
        &self,
        _account_id: &str,
        _exchange_fill_id: &str,
    ) -> Option<Settlement> {
        None
    }
    /// Reads the positions of `account_id` and the ids of the fills behind
    /// them in one step, for reconciliation; `None` for adapters that are
    /// not simulators.
    fn reconcile_view(&self, _account_id: &str) -> Option<SimulatorView> {
        None
    }
}

/// A simulator's positions and the fills behind them, read at once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimulatorView {
    /// Non-flat positions.
    pub positions: Vec<VenuePosition>,
    /// Ids of the fills this process produced so far.
    pub fill_ids: std::collections::BTreeSet<String>,
    /// Number of the last fill restored from the database (this process's
    /// fills are numbered after it).
    pub restored_fill_seq: u64,
}

/// A working simulated order as the database holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoredOrder {
    /// The order as it was sent (amendments applied).
    pub request: VenueOrderRequest,
    /// Simulator order id, if the OMS recorded one.
    pub exchange_order_id: Option<String>,
    /// Filled quantity the OMS recorded.
    pub filled_base: Decimal,
    /// A cancel was requested and not answered; the restarted simulator
    /// completes it.
    pub cancel_pending: bool,
    /// Simulator facts; `None` for an order written before they were
    /// recorded (accepted at creation, not triggered).
    pub record: Option<OrderRecord>,
    /// OMS creation time.
    pub created_at_ms: i64,
    /// Last OMS change.
    pub updated_at_ms: i64,
}

/// What a simulator restores at start, read from the database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SimulatorSnapshot {
    /// Working orders, oldest first.
    pub orders: Vec<RestoredOrder>,
    /// Non-flat positions with their account.
    pub positions: Vec<(String, VenuePosition)>,
    /// Every stored fill of the simulator's mode, oldest first.
    pub fills: Vec<LedgerFill>,
    /// Highest order number among the stored simulator order ids.
    pub last_order_seq: u64,
    /// Highest number among the stored simulator fill ids.
    pub last_fill_seq: u64,
}

/// Resolver of the adapter for an account and order mode.
pub trait AdapterResolver: Send + Sync {
    /// Returns the adapter of `account` in `mode` (PAPER -> paper, SHADOW ->
    /// shadow, LIVE -> venue, fail-closed when none).
    fn resolve(&self, account: &Account, mode: OrderMode) -> Arc<dyn TradingAdapter>;
}

/// An intent with its risk decision, as persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredIntent {
    /// Immutable intent.
    pub intent: OrderIntent,
    /// Risk decision taken when it was created.
    pub decision: RiskDecision,
    /// Body hash compared when an idempotency key is reused.
    pub body_hash: String,
}

/// Outbox item kinds.
pub mod outbox_kind {
    /// Send a RESERVED order.
    pub const SUBMIT: &str = "SUBMIT";
    /// Reconcile an unknown or stuck order.
    pub const RECONCILE: &str = "RECONCILE";
}

/// Outbox item statuses.
pub mod outbox_status {
    /// Waiting to be dispatched.
    pub const PENDING: &str = "PENDING";
    /// Finished.
    pub const DONE: &str = "DONE";
    /// Automatic recovery stopped.
    pub const MANUAL: &str = "MANUAL";
    /// The side effect definitely failed.
    pub const FAILED: &str = "FAILED";
}

/// A side effect toward a venue, recorded with the change that needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboxItem {
    /// Row id; increases in insertion order.
    pub outbox_id: u64,
    /// Order id.
    pub aggregate_id: String,
    /// Unique key within the aggregate (e.g. `submit`).
    pub event_key: String,
    /// `SUBMIT` or `RECONCILE`.
    pub kind: String,
    /// `PENDING`, `DONE`, `MANUAL` or `FAILED`.
    pub status: String,
    /// Attempts so far.
    pub attempts: u32,
    /// Earliest time of the next attempt.
    pub next_attempt_ms: i64,
    /// Last error text, if any.
    pub last_error: Option<String>,
}

/// Filters of [`OrderRepository::list`]; `None` matches everything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderQuery {
    /// Tenant filter.
    pub tenant_id: Option<String>,
    /// Account filter.
    pub account_id: Option<String>,
    /// State filter; empty matches every state.
    pub states: Vec<OrderState>,
    /// Intent filter.
    pub intent_id: Option<String>,
    /// Parent filter.
    pub parent_order_id: Option<String>,
    /// Order mode filter.
    pub mode: Option<OrderMode>,
    /// Maximum rows.
    pub limit: usize,
}

impl Default for OrderQuery {
    /// Returns a query matching everything, up to 500 rows.
    fn default() -> Self {
        Self {
            tenant_id: None,
            account_id: None,
            states: Vec::new(),
            intent_id: None,
            parent_order_id: None,
            mode: None,
            limit: 500,
        }
    }
}

/// Store of accounts.
pub trait AccountRepository {
    /// Loads `account_id`.
    fn get(&self, account_id: &str) -> Option<Account>;
    /// Lists the accounts of `tenant_id`.
    fn list_for_tenant(&self, tenant_id: &str) -> Vec<Account>;
    /// Inserts `account`.
    ///
    /// # Errors
    ///
    /// `CONFLICT` when the id exists.
    fn add(&mut self, account: Account) -> PortResult<()>;
    /// Updates `account`.
    fn save(&mut self, account: Account);
}

/// Store of encrypted credential envelopes.
pub trait CredentialRepository {
    /// Stores `envelope` as `credential_id` of `account_id`.
    fn add(&mut self, credential_id: &str, account_id: &str, envelope: BTreeMap<String, String>);
    /// Loads the envelope `credential_id`.
    fn get(&self, credential_id: &str) -> Option<BTreeMap<String, String>>;
    /// Deletes the envelopes of `account_id`; returns how many.
    fn delete_for_account(&mut self, account_id: &str) -> usize;
}

/// Store of intents (unique per tenant and idempotency key).
pub trait IntentRepository {
    /// Inserts `stored`.
    ///
    /// # Errors
    ///
    /// `IDEMPOTENCY_CONFLICT` when the tenant already used the key.
    fn add(&mut self, stored: StoredIntent) -> PortResult<()>;
    /// Loads `intent_id`.
    fn get(&self, intent_id: &str) -> Option<StoredIntent>;
    /// Finds the intent of `tenant_id` with idempotency `key`.
    fn find_by_idempotency(&self, tenant_id: &str, key: &str) -> Option<StoredIntent>;
    /// Counts intents of `tenant_id` for `signal_id` and `deployment_id`
    /// (`None` counts intents without a deployment).
    fn count_for_signal(
        &self,
        tenant_id: &str,
        signal_id: &str,
        deployment_id: Option<&str>,
    ) -> i64;
}

/// Store of orders (unique per account and client order id).
pub trait OrderRepository {
    /// Inserts `order`.
    ///
    /// # Errors
    ///
    /// `DUPLICATE_INTENT` when the account already has the client id.
    fn add(&mut self, order: Order) -> PortResult<()>;
    /// Updates `order` if the stored row still holds `expected_version`.
    ///
    /// # Errors
    ///
    /// `CONFLICT` when the stored row changed since it was loaded.
    fn save(&mut self, order: &Order, expected_version: u64) -> PortResult<()>;
    /// Loads `order_id`.
    fn get(&self, order_id: &str) -> Option<Order>;
    /// Loads the order of `account_id` with `client_order_id`.
    fn get_by_client_id(&self, account_id: &str, client_order_id: &str) -> Option<Order>;
    /// Lists orders matching `query`, newest first.
    fn list(&self, query: &OrderQuery) -> Vec<Order>;
}

/// Store of fills (unique per account and venue fill id).
pub trait FillRepository {
    /// Inserts `fill` of `tenant_id`; false when the venue fill id exists.
    fn add(&mut self, fill: Fill, tenant_id: &str) -> bool;
    /// Lists fills of `tenant_id`, optionally of `account_id` and
    /// `order_id`, newest first, up to `limit`.
    fn list(
        &self,
        tenant_id: &str,
        account_id: Option<&str>,
        order_id: Option<&str>,
        limit: usize,
    ) -> Vec<Fill>;
    /// Sums the realized PnL of `account_id` fills at or after `since_ms`.
    fn realized_since(&self, account_id: &str, since_ms: i64) -> Decimal;
}

/// Store of positions (one per account, instrument and mode).
pub trait PositionRepository {
    /// Loads the position of `account_id` in `instrument_id` for `mode`.
    fn get(&self, account_id: &str, instrument_id: &str, mode: OrderMode) -> Option<Position>;
    /// Loads `position_id`.
    fn get_by_id(&self, position_id: &str) -> Option<Position>;
    /// Upserts `position`.
    fn save(&mut self, position: Position);
    /// Lists positions of `tenant_id` and `account_id` (when given),
    /// flat ones only with `include_flat`.
    fn list(
        &self,
        tenant_id: Option<&str>,
        account_id: Option<&str>,
        include_flat: bool,
    ) -> Vec<Position>;
}

/// One row of [`ReservationRepository`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reservation {
    /// Id.
    pub reservation_id: String,
    /// Tenant.
    pub tenant_id: String,
    /// Account.
    pub account_id: String,
    /// Intent.
    pub intent_id: String,
    /// Order.
    pub order_id: String,
    /// Reserved margin (>= 0).
    pub amount: Decimal,
    /// Creation time.
    pub created_at_ms: i64,
    /// Order mode the margin belongs to.
    pub mode: OrderMode,
}

/// Store of margin reservations for working orders.
pub trait ReservationRepository {
    /// Creates an active `reservation`.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for a negative amount.
    fn add(&mut self, reservation: Reservation) -> PortResult<()>;
    /// Releases the reservation of `order_id` at `now_ms`; returns rows.
    fn release_for_order(&mut self, order_id: &str, now_ms: i64) -> usize;
    /// Sums active reservations of `account_id` in `mode` (all when
    /// `None`).
    fn active_total(&self, account_id: &str, mode: Option<OrderMode>) -> Decimal;
    /// Returns the active reservation of `order_id`.
    fn active_for_order(&self, order_id: &str) -> Option<Decimal>;
}

/// Transactional outbox of venue side effects.
pub trait OutboxRepository {
    /// Adds a pending item for `aggregate_id` keyed `event_key` of `kind`,
    /// due at `now_ms`; false (no change) when the key already exists.
    fn add(&mut self, aggregate_id: &str, event_key: &str, kind: &str, now_ms: i64) -> bool;
    /// Lists up to `limit` pending items due at `now_ms`, oldest first.
    fn due(&self, now_ms: i64, limit: usize) -> Vec<OutboxItem>;
    /// Updates item `outbox_id` to `status`, `attempts`, `next_attempt_ms`,
    /// `last_error` and `kind` (kept when `None`).
    fn update(
        &mut self,
        outbox_id: u64,
        status: &str,
        attempts: u32,
        next_attempt_ms: i64,
        last_error: Option<&str>,
        kind: Option<&str>,
    );
    /// Lists the items of `aggregate_id`, oldest first.
    fn for_aggregate(&self, aggregate_id: &str) -> Vec<OutboxItem>;
}

/// The audit sink: per-tenant hash chains.
pub trait AuditRepository {
    /// Returns the hash of the last record of `tenant_id`, or genesis.
    fn last_hash(&self, tenant_id: &str) -> String;
    /// Appends `event`.
    fn append(&mut self, event: AuditEvent);
    /// Returns the whole chain of `tenant_id` in append order.
    fn chain(&self, tenant_id: &str) -> Vec<AuditEvent>;
    /// Lists up to `limit` records of `tenant_id`, newest first.
    fn list(&self, tenant_id: &str, limit: usize) -> Vec<AuditEvent>;
}

/// Store of kill switches.
pub trait KillSwitchRepository {
    /// Replaces the switch of the same tenant, scope and target.
    fn upsert(&mut self, switch: KillSwitch);
    /// Lists the switches of `tenant_id`.
    fn list(&self, tenant_id: &str) -> Vec<KillSwitch>;
}

/// Store of per-account risk limit overrides.
pub trait RiskLimitRepository {
    /// Returns the stored limits of `account_id` in `tenant_id`.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<BTreeMap<String, String>>;
    /// Stores `values` for `account_id` in `tenant_id`.
    fn put(&mut self, tenant_id: &str, account_id: &str, values: BTreeMap<String, String>);
}

/// Store of strategy deployments.
pub trait DeploymentRepository {
    /// Inserts `deployment`.
    fn add(&mut self, deployment: Deployment);
    /// Updates `deployment`.
    fn save(&mut self, deployment: Deployment);
    /// Loads `deployment_id`.
    fn get(&self, deployment_id: &str) -> Option<Deployment>;
    /// Lists the deployments of `tenant_id`.
    fn list(&self, tenant_id: &str) -> Vec<Deployment>;
}

/// Store of LIVE armings (one per account).
pub trait LiveArmingRepository {
    /// Loads the arming of `account_id` in `tenant_id`.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<LiveArming>;
    /// Stores `arming`, replacing the account's previous one.
    fn put(&mut self, arming: LiveArming);
}

/// The durable state of the PAPER and SHADOW simulators (written by the
/// OMS in the transaction of each venue change, read at start).
pub trait SimulatorRepository {
    /// Stores the facts of a working order, replacing any.
    fn save_order(
        &mut self,
        account_id: &str,
        client_order_id: &str,
        mode: OrderMode,
        record: OrderRecord,
    );
    /// Forgets an order that ended.
    fn delete_order(&mut self, account_id: &str, client_order_id: &str);
    /// Loads the facts of every working order of `mode` by
    /// `(account_id, client_order_id)`.
    fn orders(&self, mode: OrderMode) -> BTreeMap<(String, String), OrderRecord>;
    /// Stores the settlement of a securities fill (idempotent).
    fn add_settlement(
        &mut self,
        account_id: &str,
        exchange_fill_id: &str,
        mode: OrderMode,
        settlement: Settlement,
    );
    /// Loads every fill of `mode` with its settlement, by time then fill id.
    fn ledger(&self, mode: OrderMode) -> Vec<LedgerFill>;
    /// Lists the venue order ids of every order of `mode`.
    fn exchange_order_ids(&self, mode: OrderMode) -> Vec<String>;
    /// Lists the venue fill ids of the fills of `account_id` in `mode`.
    fn fill_ids(&self, account_id: &str, mode: OrderMode) -> Vec<String>;
}

/// One transaction over every repository.
pub trait UnitOfWork {
    /// Returns the account store.
    fn accounts(&mut self) -> &mut dyn AccountRepository;
    /// Returns the credential store.
    fn credentials(&mut self) -> &mut dyn CredentialRepository;
    /// Returns the intent store.
    fn intents(&mut self) -> &mut dyn IntentRepository;
    /// Returns the order store.
    fn orders(&mut self) -> &mut dyn OrderRepository;
    /// Returns the fill store.
    fn fills(&mut self) -> &mut dyn FillRepository;
    /// Returns the position store.
    fn positions(&mut self) -> &mut dyn PositionRepository;
    /// Returns the reservation store.
    fn reservations(&mut self) -> &mut dyn ReservationRepository;
    /// Returns the outbox.
    fn outbox(&mut self) -> &mut dyn OutboxRepository;
    /// Returns the audit sink.
    fn audit(&mut self) -> &mut dyn AuditRepository;
    /// Returns the kill switch store.
    fn kill_switches(&mut self) -> &mut dyn KillSwitchRepository;
    /// Returns the risk limit store.
    fn risk_limits(&mut self) -> &mut dyn RiskLimitRepository;
    /// Returns the deployment store.
    fn deployments(&mut self) -> &mut dyn DeploymentRepository;
    /// Returns the LIVE arming store.
    fn live_arming(&mut self) -> &mut dyn LiveArmingRepository;
    /// Returns the simulator state store.
    fn simulator(&mut self) -> &mut dyn SimulatorRepository;
}

/// Transactional storage: runs closures in one unit of work.
pub trait Store: Send + Sync {
    /// Runs `work` in a transaction that commits when it returns `Ok` and
    /// rolls back every write when it returns `Err`.
    ///
    /// # Errors
    ///
    /// The error of `work`, or a storage failure.
    fn transact<R>(&self, work: impl FnOnce(&mut dyn UnitOfWork) -> PortResult<R>)
    -> PortResult<R>;

    /// Runs read-only `work` in a transaction.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn read<R>(&self, work: impl FnOnce(&mut dyn UnitOfWork) -> R) -> PortResult<R> {
        self.transact(|uow| Ok(work(uow)))
    }
}
