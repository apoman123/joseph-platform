// SPDX-License-Identifier: MIT
//! In-memory implementations of every port, for tests and simulations.
//!
//! [`MemoryStore`] gives real transaction semantics: a unit of work runs
//! on a copy of the state that replaces it only when the work succeeds,
//! so a failed transaction leaves no partial writes (like the SQL store).

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rust_decimal::Decimal;
use serde_json::Value;

use crate::domain::accounts::{Account, LiveArming};
use crate::domain::audit::{AuditEvent, GENESIS_HASH};
use crate::domain::deployments::Deployment;
use crate::domain::kill_switch::KillSwitch;
use crate::domain::market::{BookView, InstrumentMeta, MarketQuote, TradingSession};
use crate::domain::orders::{Fill, Order};
use crate::domain::positions::Position;
use crate::domain::simulation::{LedgerFill, OrderRecord, Settlement};
use crate::enums::OrderMode;
use crate::error::{ErrorCode, ExecutionError};
use crate::ports::{
    AccountRepository, AdapterResolver, AuditRepository, Clock, CredentialRepository,
    CredentialVault, DeploymentRepository, EventPublisher, FillRepository, IdGenerator,
    IntentRepository, KillSwitchRepository, LiveArmingRepository, MarketData, Metrics, OrderQuery,
    OrderRepository, OutboxItem, OutboxRepository, PortResult, PositionRepository, Reservation,
    ReservationRepository, RiskLimitRepository, SimulatorRepository, StepUpVerifier, Store,
    StoredIntent, TradingAdapter, UnitOfWork, outbox_status,
};

/// Locks `mutex`, recovering the data of a poisoned lock.
pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A clock whose time tests set and advance.
#[derive(Debug, Default)]
pub struct ManualClock {
    /// Current time, UTC epoch milliseconds.
    now: AtomicI64,
}

impl ManualClock {
    /// Returns a clock at `now_ms`.
    pub fn new(now_ms: i64) -> Self {
        Self {
            now: AtomicI64::new(now_ms),
        }
    }

    /// Sets the time to `now_ms`.
    pub fn set(&self, now_ms: i64) {
        self.now.store(now_ms, Ordering::SeqCst);
    }

    /// Advances the time by `delta_ms`.
    pub fn advance(&self, delta_ms: i64) {
        self.now.fetch_add(delta_ms, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    /// Returns the set time.
    fn now_ms(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
}

/// The system clock.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemClock;

impl Clock for SystemClock {
    /// Returns the system time.
    fn now_ms(&self) -> i64 {
        crate::ids::system_now_ms()
    }
}

/// Deterministic ids `<prefix>-000001`, `<prefix>-000002`, ... that sort in
/// creation order.
#[derive(Debug)]
pub struct SequentialIds {
    /// Id prefix.
    prefix: String,
    /// Last number handed out.
    next: AtomicU64,
}

impl SequentialIds {
    /// Returns a generator of ids starting with `prefix`.
    pub fn new(prefix: &str) -> Self {
        Self {
            prefix: prefix.to_owned(),
            next: AtomicU64::new(0),
        }
    }
}

impl IdGenerator for SequentialIds {
    /// Returns the next sequential id.
    fn new_id(&self) -> String {
        let n = self.next.fetch_add(1, Ordering::SeqCst) + 1;
        format!("{}-{n:06}", self.prefix)
    }
}

/// UUIDv7 ids, as in production.
#[derive(Debug, Default, Clone, Copy)]
pub struct Uuid7Ids;

impl IdGenerator for Uuid7Ids {
    /// Returns a new UUIDv7.
    fn new_id(&self) -> String {
        crate::ids::uuid7(None)
    }
}

/// One published stream event.
#[derive(Debug, Clone, PartialEq)]
pub struct PublishedEvent {
    /// Tenant.
    pub tenant_id: String,
    /// Event type, e.g. `order.updated`.
    pub event_type: String,
    /// Channel, e.g. `orders`.
    pub channel: String,
    /// Payload.
    pub payload: Value,
    /// Account scope, if any.
    pub account_id: Option<String>,
}

/// A publisher that records every event.
#[derive(Debug, Default)]
pub struct RecordingPublisher {
    /// Events in publish order.
    pub events: Mutex<Vec<PublishedEvent>>,
}

impl RecordingPublisher {
    /// Returns the recorded events of `event_type`.
    pub fn of_type(&self, event_type: &str) -> Vec<PublishedEvent> {
        lock(&self.events)
            .iter()
            .filter(|e| e.event_type == event_type)
            .cloned()
            .collect()
    }
}

impl EventPublisher for RecordingPublisher {
    /// Records the event.
    fn publish(
        &self,
        tenant_id: &str,
        event_type: &str,
        channel: &str,
        payload: &Value,
        account_id: Option<&str>,
    ) {
        lock(&self.events).push(PublishedEvent {
            tenant_id: tenant_id.to_owned(),
            event_type: event_type.to_owned(),
            channel: channel.to_owned(),
            payload: payload.clone(),
            account_id: account_id.map(str::to_owned),
        });
    }
}

/// A metrics sink that counts increments and keeps the last gauges.
#[derive(Debug, Default)]
pub struct RecordingMetrics {
    /// Counter totals by name.
    pub counters: Mutex<BTreeMap<String, u64>>,
    /// Last gauge values by name.
    pub gauges: Mutex<BTreeMap<String, f64>>,
}

impl RecordingMetrics {
    /// Returns the total of counter `name`.
    pub fn count(&self, name: &str) -> u64 {
        lock(&self.counters).get(name).copied().unwrap_or(0)
    }
}

impl Metrics for RecordingMetrics {
    /// Counts the increment (labels are ignored).
    fn increment(&self, name: &str, _labels: &[(&str, &str)]) {
        *lock(&self.counters).entry(name.to_owned()).or_insert(0) += 1;
    }

    /// Keeps the gauge value.
    fn gauge(&self, name: &str, value: f64) {
        lock(&self.gauges).insert(name.to_owned(), value);
    }
}

/// A step-up verifier accepting one fixed code for every user.
#[derive(Debug, Clone)]
pub struct FixedStepUp {
    /// The accepted code.
    pub code: String,
}

impl StepUpVerifier for FixedStepUp {
    /// Accepts the fixed code.
    fn verify(&self, _user_id: &str, code: &str) -> bool {
        !code.is_empty() && code == self.code
    }
}

/// A test vault that marks fields sealed without encrypting them.
///
/// Real envelope encryption (and reading the Python envelopes) belongs to
/// the `execution-engine` binary.
#[derive(Debug, Default, Clone, Copy)]
pub struct PlainVault;

impl CredentialVault for PlainVault {
    /// Prefixes every value with `sealed:`.
    fn seal(&self, secret: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>> {
        Ok(secret
            .iter()
            .map(|(k, v)| (k.clone(), format!("sealed:{v}")))
            .collect())
    }

    /// Strips the `sealed:` prefix.
    fn open(&self, envelope: &BTreeMap<String, String>) -> PortResult<BTreeMap<String, String>> {
        envelope
            .iter()
            .map(|(k, v)| {
                v.strip_prefix("sealed:")
                    .map(|plain| (k.clone(), plain.to_owned()))
                    .ok_or_else(|| ExecutionError::new(ErrorCode::Internal, "corrupt envelope"))
            })
            .collect()
    }
}

/// Market data held in memory; tests set quotes, books and sessions.
#[derive(Debug, Default)]
pub struct StaticMarketData {
    /// Instrument metadata by id.
    pub instruments: Mutex<HashMap<String, InstrumentMeta>>,
    /// Quotes by instrument.
    pub quotes: Mutex<HashMap<String, MarketQuote>>,
    /// Books by instrument.
    pub books: Mutex<HashMap<String, BookView>>,
    /// Sessions by calendar.
    pub sessions: Mutex<HashMap<String, Vec<TradingSession>>>,
    /// Previous closes by instrument.
    pub previous_closes: Mutex<HashMap<String, Decimal>>,
    /// When set, every call fails with `MARKET_STALE`.
    pub failing: Mutex<bool>,
}

impl StaticMarketData {
    /// Stores `meta`.
    pub fn set_instrument(&self, meta: InstrumentMeta) {
        lock(&self.instruments).insert(meta.instrument_id.clone(), meta);
    }

    /// Stores `quote`.
    pub fn set_quote(&self, quote: MarketQuote) {
        lock(&self.quotes).insert(quote.instrument_id.clone(), quote);
    }

    /// Stores `book`.
    pub fn set_book(&self, book: BookView) {
        lock(&self.books).insert(book.instrument_id.clone(), book);
    }

    /// Stores `sessions` of `calendar`.
    pub fn set_sessions(&self, calendar: &str, sessions: Vec<TradingSession>) {
        lock(&self.sessions).insert(calendar.to_owned(), sessions);
    }

    /// Stores the previous close `price` of `instrument_id`.
    pub fn set_previous_close(&self, instrument_id: &str, price: Decimal) {
        lock(&self.previous_closes).insert(instrument_id.to_owned(), price);
    }

    /// Fails every call when `failing` is set.
    fn guard(&self) -> PortResult<()> {
        if *lock(&self.failing) {
            return Err(ExecutionError::market_data_unavailable(
                "market data unavailable",
            ));
        }
        Ok(())
    }
}

impl MarketData for StaticMarketData {
    /// Returns the stored metadata.
    fn instrument(&self, instrument_id: &str) -> PortResult<Option<InstrumentMeta>> {
        self.guard()?;
        Ok(lock(&self.instruments).get(instrument_id).cloned())
    }

    /// Returns the stored quote.
    fn quote(&self, instrument_id: &str) -> PortResult<Option<MarketQuote>> {
        self.guard()?;
        Ok(lock(&self.quotes).get(instrument_id).cloned())
    }

    /// Returns the stored book truncated to `depth` levels.
    fn order_book(&self, instrument_id: &str, depth: usize) -> PortResult<Option<BookView>> {
        self.guard()?;
        Ok(lock(&self.books)
            .get(instrument_id)
            .cloned()
            .map(|mut book| {
                book.bids.truncate(depth);
                book.asks.truncate(depth);
                book
            }))
    }

    /// Returns the stored sessions overlapping `[start_ms, end_ms)`.
    fn sessions(
        &self,
        calendar: &str,
        start_ms: i64,
        end_ms: i64,
    ) -> PortResult<Option<Vec<TradingSession>>> {
        self.guard()?;
        Ok(lock(&self.sessions).get(calendar).map(|all| {
            all.iter()
                .filter(|s| s.close_ms > start_ms && s.open_ms < end_ms)
                .cloned()
                .collect()
        }))
    }

    /// Returns the stored previous close.
    fn previous_close(&self, instrument_id: &str) -> PortResult<Option<Decimal>> {
        self.guard()?;
        Ok(lock(&self.previous_closes).get(instrument_id).copied())
    }
}

/// A resolver mapping each order mode to one adapter.
#[derive(Clone)]
pub struct ModeResolver {
    /// Adapters by mode.
    adapters: HashMap<OrderMode, Arc<dyn TradingAdapter>>,
    /// Adapter of modes without an entry (fail-closed in production).
    fallback: Arc<dyn TradingAdapter>,
}

impl std::fmt::Debug for ModeResolver {
    /// Writes the configured modes.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModeResolver")
            .field("modes", &self.adapters.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl ModeResolver {
    /// Returns a resolver answering `fallback` for every mode.
    pub fn new(fallback: Arc<dyn TradingAdapter>) -> Self {
        Self {
            adapters: HashMap::new(),
            fallback,
        }
    }

    /// Returns the resolver with `adapter` serving `mode`.
    #[must_use]
    pub fn with(mut self, mode: OrderMode, adapter: Arc<dyn TradingAdapter>) -> Self {
        self.adapters.insert(mode, adapter);
        self
    }
}

impl AdapterResolver for ModeResolver {
    /// Returns the adapter of `mode`, else the fallback.
    fn resolve(&self, _account: &Account, mode: OrderMode) -> Arc<dyn TradingAdapter> {
        self.adapters
            .get(&mode)
            .cloned()
            .unwrap_or_else(|| Arc::clone(&self.fallback))
    }
}

/// One stored order with its insertion sequence.
#[derive(Debug, Clone)]
struct OrderRow {
    /// Insertion sequence (tie-breaker of "newest first").
    seq: u64,
    /// The order.
    order: Order,
}

/// The whole in-memory database; implements every repository.
#[derive(Debug, Clone, Default)]
pub struct MemoryState {
    /// Accounts by id.
    accounts: BTreeMap<String, Account>,
    /// Credential envelopes by id, with their account.
    credentials: BTreeMap<String, (String, BTreeMap<String, String>)>,
    /// Intents by id.
    intents: BTreeMap<String, StoredIntent>,
    /// Intent ids by (tenant, idempotency key).
    idempotency: BTreeMap<(String, String), String>,
    /// Orders by id.
    orders: BTreeMap<String, OrderRow>,
    /// Order insertion counter.
    order_seq: u64,
    /// Fills in insertion order, with their tenant.
    fills: Vec<(String, Fill)>,
    /// Positions by id.
    positions: BTreeMap<String, Position>,
    /// Reservations with their release time.
    reservations: Vec<(Reservation, Option<i64>)>,
    /// Outbox items in insertion order.
    outbox: Vec<OutboxItem>,
    /// Audit records by tenant, in append order.
    audit: BTreeMap<String, Vec<AuditEvent>>,
    /// Kill switches.
    kill_switches: Vec<KillSwitch>,
    /// Risk limits by (tenant, account).
    risk_limits: BTreeMap<(String, String), BTreeMap<String, String>>,
    /// Deployments by id.
    deployments: BTreeMap<String, Deployment>,
    /// Armings by (tenant, account).
    armings: BTreeMap<(String, String), LiveArming>,
    /// Simulator facts of working orders by (account, client order id).
    sim_orders: BTreeMap<(String, String), (OrderMode, OrderRecord)>,
    /// Settlements of simulated securities fills by (account, fill id).
    sim_settlements: BTreeMap<(String, String), (OrderMode, Settlement)>,
}

impl AccountRepository for MemoryState {
    /// Loads an account.
    fn get(&self, account_id: &str) -> Option<Account> {
        self.accounts.get(account_id).cloned()
    }

    /// Lists a tenant's accounts.
    fn list_for_tenant(&self, tenant_id: &str) -> Vec<Account> {
        self.accounts
            .values()
            .filter(|a| a.tenant_id == tenant_id)
            .cloned()
            .collect()
    }

    /// Inserts an account.
    fn add(&mut self, account: Account) -> PortResult<()> {
        if self.accounts.contains_key(&account.account_id) {
            return Err(ExecutionError::new(ErrorCode::Conflict, "account exists"));
        }
        self.accounts.insert(account.account_id.clone(), account);
        Ok(())
    }

    /// Updates an account.
    fn save(&mut self, account: Account) {
        self.accounts.insert(account.account_id.clone(), account);
    }
}

impl CredentialRepository for MemoryState {
    /// Stores an envelope.
    fn add(&mut self, credential_id: &str, account_id: &str, envelope: BTreeMap<String, String>) {
        self.credentials
            .insert(credential_id.to_owned(), (account_id.to_owned(), envelope));
    }

    /// Loads an envelope.
    fn get(&self, credential_id: &str) -> Option<BTreeMap<String, String>> {
        self.credentials.get(credential_id).map(|(_, e)| e.clone())
    }

    /// Deletes an account's envelopes.
    fn delete_for_account(&mut self, account_id: &str) -> usize {
        let before = self.credentials.len();
        self.credentials.retain(|_, (owner, _)| owner != account_id);
        before - self.credentials.len()
    }
}

impl IntentRepository for MemoryState {
    /// Inserts an intent unless its key is taken.
    fn add(&mut self, stored: StoredIntent) -> PortResult<()> {
        let key = (
            stored.intent.tenant_id().to_owned(),
            stored.intent.idempotency_key().to_owned(),
        );
        if self.idempotency.contains_key(&key) {
            return Err(ExecutionError::new(
                ErrorCode::IdempotencyConflict,
                "idempotency key already used",
            ));
        }
        self.idempotency
            .insert(key, stored.intent.intent_id().to_owned());
        self.intents
            .insert(stored.intent.intent_id().to_owned(), stored);
        Ok(())
    }

    /// Loads an intent.
    fn get(&self, intent_id: &str) -> Option<StoredIntent> {
        self.intents.get(intent_id).cloned()
    }

    /// Finds an intent by key.
    fn find_by_idempotency(&self, tenant_id: &str, key: &str) -> Option<StoredIntent> {
        self.idempotency
            .get(&(tenant_id.to_owned(), key.to_owned()))
            .and_then(|id| self.intents.get(id))
            .cloned()
    }

    /// Counts intents of a signal and deployment.
    fn count_for_signal(
        &self,
        tenant_id: &str,
        signal_id: &str,
        deployment_id: Option<&str>,
    ) -> i64 {
        let count = self
            .intents
            .values()
            .filter(|s| {
                s.intent.tenant_id() == tenant_id
                    && s.intent.request().signal_id.as_deref() == Some(signal_id)
                    && s.intent.deployment_id() == deployment_id
            })
            .count();
        i64::try_from(count).unwrap_or(i64::MAX)
    }
}

impl OrderRepository for MemoryState {
    /// Inserts an order unless its client id is taken on the account.
    fn add(&mut self, order: Order) -> PortResult<()> {
        if self.orders.values().any(|r| {
            r.order.account_id == order.account_id
                && r.order.client_order_id == order.client_order_id
        }) {
            return Err(ExecutionError::new(
                ErrorCode::DuplicateIntent,
                "client order id already used on the account",
            ));
        }
        self.order_seq += 1;
        self.orders.insert(
            order.order_id.clone(),
            OrderRow {
                seq: self.order_seq,
                order,
            },
        );
        Ok(())
    }

    /// Updates an order with optimistic concurrency.
    fn save(&mut self, order: &Order, expected_version: u64) -> PortResult<()> {
        let Some(row) = self.orders.get_mut(&order.order_id) else {
            return Err(ExecutionError::new(ErrorCode::NotFound, "order not found"));
        };
        if row.order.version != expected_version {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                format!(
                    "order {} changed concurrently (version {} != {expected_version})",
                    order.order_id, row.order.version
                ),
            ));
        }
        row.order = order.clone();
        Ok(())
    }

    /// Loads an order.
    fn get(&self, order_id: &str) -> Option<Order> {
        self.orders.get(order_id).map(|r| r.order.clone())
    }

    /// Loads an order by client id.
    fn get_by_client_id(&self, account_id: &str, client_order_id: &str) -> Option<Order> {
        self.orders
            .values()
            .find(|r| {
                r.order.account_id == account_id && r.order.client_order_id == client_order_id
            })
            .map(|r| r.order.clone())
    }

    /// Lists matching orders, newest first.
    fn list(&self, query: &OrderQuery) -> Vec<Order> {
        let mut rows: Vec<&OrderRow> = self
            .orders
            .values()
            .filter(|r| {
                let o = &r.order;
                query.tenant_id.as_ref().is_none_or(|t| &o.tenant_id == t)
                    && query.account_id.as_ref().is_none_or(|a| &o.account_id == a)
                    && (query.states.is_empty() || query.states.contains(&o.state))
                    && query.intent_id.as_ref().is_none_or(|i| &o.intent_id == i)
                    && query
                        .parent_order_id
                        .as_ref()
                        .is_none_or(|p| o.parent_order_id.as_ref() == Some(p))
                    && query.mode.is_none_or(|m| o.mode == m)
            })
            .collect();
        rows.sort_by(|a, b| {
            b.order
                .created_at_ms
                .cmp(&a.order.created_at_ms)
                .then(b.seq.cmp(&a.seq))
        });
        rows.into_iter()
            .take(query.limit)
            .map(|r| r.order.clone())
            .collect()
    }
}

impl FillRepository for MemoryState {
    /// Inserts a fill unless its venue id is known on the account.
    fn add(&mut self, fill: Fill, tenant_id: &str) -> bool {
        if self.fills.iter().any(|(_, f)| {
            f.account_id == fill.account_id && f.exchange_fill_id == fill.exchange_fill_id
        }) {
            return false;
        }
        self.fills.push((tenant_id.to_owned(), fill));
        true
    }

    /// Lists fills, newest first.
    fn list(
        &self,
        tenant_id: &str,
        account_id: Option<&str>,
        order_id: Option<&str>,
        limit: usize,
    ) -> Vec<Fill> {
        self.fills
            .iter()
            .rev()
            .filter(|(t, f)| {
                t == tenant_id
                    && account_id.is_none_or(|a| f.account_id == a)
                    && order_id.is_none_or(|o| f.order_id == o)
            })
            .take(limit)
            .map(|(_, f)| f.clone())
            .collect()
    }

    /// Sums realized PnL since a time.
    fn realized_since(&self, account_id: &str, since_ms: i64) -> Decimal {
        self.fills
            .iter()
            .filter(|(_, f)| f.account_id == account_id && f.ts_ms >= since_ms)
            .map(|(_, f)| f.realized_pnl)
            .sum()
    }
}

impl PositionRepository for MemoryState {
    /// Loads a position.
    fn get(&self, account_id: &str, instrument_id: &str, mode: OrderMode) -> Option<Position> {
        self.positions
            .values()
            .find(|p| {
                p.account_id == account_id && p.instrument_id == instrument_id && p.mode == mode
            })
            .cloned()
    }

    /// Loads a position by id.
    fn get_by_id(&self, position_id: &str) -> Option<Position> {
        self.positions.get(position_id).cloned()
    }

    /// Upserts a position.
    fn save(&mut self, position: Position) {
        self.positions
            .insert(position.position_id.clone(), position);
    }

    /// Lists positions.
    fn list(
        &self,
        tenant_id: Option<&str>,
        account_id: Option<&str>,
        include_flat: bool,
    ) -> Vec<Position> {
        self.positions
            .values()
            .filter(|p| {
                tenant_id.is_none_or(|t| p.tenant_id == t)
                    && account_id.is_none_or(|a| p.account_id == a)
                    && (include_flat || !p.signed_qty.is_zero())
            })
            .cloned()
            .collect()
    }
}

impl ReservationRepository for MemoryState {
    /// Creates an active reservation.
    fn add(&mut self, reservation: Reservation) -> PortResult<()> {
        if reservation.amount < Decimal::ZERO {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "reservation amount must not be negative",
            ));
        }
        self.reservations.push((reservation, None));
        Ok(())
    }

    /// Releases an order's active reservations.
    fn release_for_order(&mut self, order_id: &str, now_ms: i64) -> usize {
        let mut released = 0;
        for (row, released_at) in &mut self.reservations {
            if row.order_id == order_id && released_at.is_none() {
                *released_at = Some(now_ms);
                released += 1;
            }
        }
        released
    }

    /// Sums active reservations.
    fn active_total(&self, account_id: &str, mode: Option<OrderMode>) -> Decimal {
        self.reservations
            .iter()
            .filter(|(r, released)| {
                released.is_none() && r.account_id == account_id && mode.is_none_or(|m| r.mode == m)
            })
            .map(|(r, _)| r.amount)
            .sum()
    }

    /// Returns an order's active reservation.
    fn active_for_order(&self, order_id: &str) -> Option<Decimal> {
        self.reservations
            .iter()
            .find(|(r, released)| released.is_none() && r.order_id == order_id)
            .map(|(r, _)| r.amount)
    }
}

impl OutboxRepository for MemoryState {
    /// Adds a pending item unless its key exists.
    fn add(&mut self, aggregate_id: &str, event_key: &str, kind: &str, now_ms: i64) -> bool {
        if self
            .outbox
            .iter()
            .any(|i| i.aggregate_id == aggregate_id && i.event_key == event_key)
        {
            return false;
        }
        let outbox_id = self.outbox.last().map_or(1, |i| i.outbox_id + 1);
        self.outbox.push(OutboxItem {
            outbox_id,
            aggregate_id: aggregate_id.to_owned(),
            event_key: event_key.to_owned(),
            kind: kind.to_owned(),
            status: outbox_status::PENDING.to_owned(),
            attempts: 0,
            next_attempt_ms: now_ms,
            last_error: None,
        });
        true
    }

    /// Lists due pending items, oldest first.
    fn due(&self, now_ms: i64, limit: usize) -> Vec<OutboxItem> {
        self.outbox
            .iter()
            .filter(|i| i.status == outbox_status::PENDING && i.next_attempt_ms <= now_ms)
            .take(limit)
            .cloned()
            .collect()
    }

    /// Updates an item.
    fn update(
        &mut self,
        outbox_id: u64,
        status: &str,
        attempts: u32,
        next_attempt_ms: i64,
        last_error: Option<&str>,
        kind: Option<&str>,
    ) {
        if let Some(item) = self.outbox.iter_mut().find(|i| i.outbox_id == outbox_id) {
            status.clone_into(&mut item.status);
            item.attempts = attempts;
            item.next_attempt_ms = next_attempt_ms;
            item.last_error = last_error.map(str::to_owned);
            if let Some(kind) = kind {
                kind.clone_into(&mut item.kind);
            }
        }
    }

    /// Lists an aggregate's items, oldest first.
    fn for_aggregate(&self, aggregate_id: &str) -> Vec<OutboxItem> {
        self.outbox
            .iter()
            .filter(|i| i.aggregate_id == aggregate_id)
            .cloned()
            .collect()
    }
}

impl AuditRepository for MemoryState {
    /// Returns the last hash of a tenant's chain.
    fn last_hash(&self, tenant_id: &str) -> String {
        self.audit
            .get(tenant_id)
            .and_then(|chain| chain.last())
            .map_or_else(|| GENESIS_HASH.to_owned(), |e| e.hash.clone())
    }

    /// Appends a record.
    fn append(&mut self, event: AuditEvent) {
        self.audit
            .entry(event.tenant_id.clone())
            .or_default()
            .push(event);
    }

    /// Returns a tenant's chain.
    fn chain(&self, tenant_id: &str) -> Vec<AuditEvent> {
        self.audit.get(tenant_id).cloned().unwrap_or_default()
    }

    /// Lists a tenant's newest records.
    fn list(&self, tenant_id: &str, limit: usize) -> Vec<AuditEvent> {
        self.audit
            .get(tenant_id)
            .map(|chain| chain.iter().rev().take(limit).cloned().collect())
            .unwrap_or_default()
    }
}

impl KillSwitchRepository for MemoryState {
    /// Replaces the switch of the same scope and target.
    fn upsert(&mut self, switch: KillSwitch) {
        self.kill_switches.retain(|s| {
            !(s.tenant_id == switch.tenant_id
                && s.scope == switch.scope
                && s.target_id == switch.target_id)
        });
        self.kill_switches.push(switch);
    }

    /// Lists a tenant's switches.
    fn list(&self, tenant_id: &str) -> Vec<KillSwitch> {
        self.kill_switches
            .iter()
            .filter(|s| s.tenant_id == tenant_id)
            .cloned()
            .collect()
    }
}

impl RiskLimitRepository for MemoryState {
    /// Returns stored limits.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<BTreeMap<String, String>> {
        self.risk_limits
            .get(&(tenant_id.to_owned(), account_id.to_owned()))
            .cloned()
    }

    /// Stores limits.
    fn put(&mut self, tenant_id: &str, account_id: &str, values: BTreeMap<String, String>) {
        self.risk_limits
            .insert((tenant_id.to_owned(), account_id.to_owned()), values);
    }
}

impl DeploymentRepository for MemoryState {
    /// Inserts a deployment.
    fn add(&mut self, deployment: Deployment) {
        self.deployments
            .insert(deployment.deployment_id.clone(), deployment);
    }

    /// Updates a deployment.
    fn save(&mut self, deployment: Deployment) {
        self.deployments
            .insert(deployment.deployment_id.clone(), deployment);
    }

    /// Loads a deployment.
    fn get(&self, deployment_id: &str) -> Option<Deployment> {
        self.deployments.get(deployment_id).cloned()
    }

    /// Lists a tenant's deployments.
    fn list(&self, tenant_id: &str) -> Vec<Deployment> {
        self.deployments
            .values()
            .filter(|d| d.tenant_id == tenant_id)
            .cloned()
            .collect()
    }
}

impl LiveArmingRepository for MemoryState {
    /// Loads an arming.
    fn get(&self, tenant_id: &str, account_id: &str) -> Option<LiveArming> {
        self.armings
            .get(&(tenant_id.to_owned(), account_id.to_owned()))
            .cloned()
    }

    /// Stores an arming.
    fn put(&mut self, arming: LiveArming) {
        self.armings.insert(
            (arming.tenant_id.clone(), arming.account_id.clone()),
            arming,
        );
    }
}

impl SimulatorRepository for MemoryState {
    /// Stores the facts of a working order.
    fn save_order(
        &mut self,
        account_id: &str,
        client_order_id: &str,
        mode: OrderMode,
        record: OrderRecord,
    ) {
        self.sim_orders.insert(
            (account_id.to_owned(), client_order_id.to_owned()),
            (mode, record),
        );
    }

    /// Forgets an order.
    fn delete_order(&mut self, account_id: &str, client_order_id: &str) {
        self.sim_orders
            .remove(&(account_id.to_owned(), client_order_id.to_owned()));
    }

    /// Loads the facts of a mode's working orders.
    fn orders(&self, mode: OrderMode) -> BTreeMap<(String, String), OrderRecord> {
        self.sim_orders
            .iter()
            .filter(|(_, (m, _))| *m == mode)
            .map(|(key, (_, record))| (key.clone(), *record))
            .collect()
    }

    /// Stores a settlement.
    fn add_settlement(
        &mut self,
        account_id: &str,
        exchange_fill_id: &str,
        mode: OrderMode,
        settlement: Settlement,
    ) {
        self.sim_settlements.insert(
            (account_id.to_owned(), exchange_fill_id.to_owned()),
            (mode, settlement),
        );
    }

    /// Loads a mode's fills with their settlements.
    fn ledger(&self, mode: OrderMode) -> Vec<LedgerFill> {
        let mut fills: Vec<&Fill> = self
            .fills
            .iter()
            .map(|(_, f)| f)
            .filter(|f| f.mode == mode)
            .collect();
        fills.sort_by(|a, b| (a.ts_ms, &a.fill_id).cmp(&(b.ts_ms, &b.fill_id)));
        fills
            .into_iter()
            .map(|f| LedgerFill {
                account_id: f.account_id.clone(),
                exchange_fill_id: f.exchange_fill_id.clone(),
                realized_pnl: f.realized_pnl,
                settlement: self
                    .sim_settlements
                    .get(&(f.account_id.clone(), f.exchange_fill_id.clone()))
                    .map(|(_, s)| *s),
            })
            .collect()
    }

    /// Lists an account's venue fill ids of a mode.
    fn fill_ids(&self, account_id: &str, mode: OrderMode) -> Vec<String> {
        self.fills
            .iter()
            .map(|(_, f)| f)
            .filter(|f| f.account_id == account_id && f.mode == mode)
            .map(|f| f.exchange_fill_id.clone())
            .collect()
    }

    /// Lists a mode's venue order ids.
    fn exchange_order_ids(&self, mode: OrderMode) -> Vec<String> {
        self.orders
            .values()
            .filter(|row| row.order.mode == mode)
            .filter_map(|row| row.order.exchange_order_id.clone())
            .collect()
    }
}

impl UnitOfWork for MemoryState {
    /// Returns the account store.
    fn accounts(&mut self) -> &mut dyn AccountRepository {
        self
    }
    /// Returns the credential store.
    fn credentials(&mut self) -> &mut dyn CredentialRepository {
        self
    }
    /// Returns the intent store.
    fn intents(&mut self) -> &mut dyn IntentRepository {
        self
    }
    /// Returns the order store.
    fn orders(&mut self) -> &mut dyn OrderRepository {
        self
    }
    /// Returns the fill store.
    fn fills(&mut self) -> &mut dyn FillRepository {
        self
    }
    /// Returns the position store.
    fn positions(&mut self) -> &mut dyn PositionRepository {
        self
    }
    /// Returns the reservation store.
    fn reservations(&mut self) -> &mut dyn ReservationRepository {
        self
    }
    /// Returns the outbox.
    fn outbox(&mut self) -> &mut dyn OutboxRepository {
        self
    }
    /// Returns the audit sink.
    fn audit(&mut self) -> &mut dyn AuditRepository {
        self
    }
    /// Returns the kill switch store.
    fn kill_switches(&mut self) -> &mut dyn KillSwitchRepository {
        self
    }
    /// Returns the risk limit store.
    fn risk_limits(&mut self) -> &mut dyn RiskLimitRepository {
        self
    }
    /// Returns the deployment store.
    fn deployments(&mut self) -> &mut dyn DeploymentRepository {
        self
    }
    /// Returns the LIVE arming store.
    fn live_arming(&mut self) -> &mut dyn LiveArmingRepository {
        self
    }
    /// Returns the simulator state store.
    fn simulator(&mut self) -> &mut dyn SimulatorRepository {
        self
    }
}

/// A transactional in-memory store.
#[derive(Debug, Default)]
pub struct MemoryStore {
    /// Committed state.
    state: Mutex<MemoryState>,
}

impl MemoryStore {
    /// Returns an empty store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns a copy of the committed state.
    pub fn snapshot(&self) -> MemoryState {
        lock(&self.state).clone()
    }
}

impl Store for MemoryStore {
    /// Runs `work` on a copy that replaces the state only on success.
    fn transact<R>(
        &self,
        work: impl FnOnce(&mut dyn UnitOfWork) -> PortResult<R>,
    ) -> PortResult<R> {
        let mut guard = lock(&self.state);
        let mut working = guard.clone();
        let result = work(&mut working)?;
        *guard = working;
        Ok(result)
    }
}
