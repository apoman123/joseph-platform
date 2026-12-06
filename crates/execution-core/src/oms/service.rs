// SPDX-License-Identifier: MIT
//! Order management service (OMS): the only owner of venue side effects.
//!
//! Pathway: `OrderIntent -> RiskGateway -> OMS (outbox) -> TradingAdapter`,
//! ported from Python `oms/service.py`:
//!
//! * Every intent and amendment is evaluated by the deny-by-default Risk
//!   Gateway; only ALLOW creates an order, and protective children come
//!   only from the bracket of an allowed intent. Manual LIVE orders must
//!   carry a valid preview token.
//! * Intent, decision, order, reservation and outbox row are written in one
//!   transaction; the outbox is processed at least once and an order is
//!   only sent from RESERVED, so a redelivery never sends twice.
//! * An unknown submit outcome moves the order to UNKNOWN_RECONCILING; it
//!   is resolved by querying the venue by client order id and resent only
//!   when the venue confirms the order does not exist.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::decimals::{self, fmt, fmt_optional};
use crate::domain::accounts::{Account, TradingCapabilities};
use crate::domain::deployments::Deployment;
use crate::domain::equities::{self, LotKind};
use crate::domain::identity::Principal;
use crate::domain::intents::{Bracket, OrderIntent, OrderIntentRequest};
use crate::domain::market::{InstrumentMeta, MarketQuote};
use crate::domain::orders::{self, Fill, NewOrder, Order};
use crate::domain::positions::Position;
use crate::domain::risk::{DEFAULT_TWD_LIMIT_FACTOR, RiskDecision};
use crate::domain::simulation::{RESTORED_STATES, SIMULATED_MODES};
use crate::enums::{
    CheckOutcome, IntentSource, OrderMode, OrderRole, OrderSide, OrderState, OrderType,
    PositionEffect, RiskDomain, TimeInForce, TradingStatus,
};
use crate::error::{ErrorCode, ExecutionError};
use crate::ids;
use crate::memory::lock;
use crate::oms::audit_log::{AuditEntry, AuditLog, payload};
use crate::oms::preview::{self, Estimates, FeeSchedule, PreviewSigner};
use crate::oms::valuation::{self, quote_or_none};
use crate::ports::{
    AdapterResolver, Clock, EventPublisher, IdGenerator, MarketData, Metrics, OrderQuery,
    OutboxItem, PortResult, Reservation, Store, StoredIntent, TradingAdapter, UnitOfWork,
    VenueAccountSnapshot, VenueEvent, VenueFill, VenueOrderRequest, VenueOrderState, outbox_kind,
    outbox_status,
};
use crate::risk::context::RiskContext;
use crate::risk::gateway::RiskGateway;
use crate::risk::limits;

use OrderState as St;

/// One UTC day in milliseconds.
const DAY_MS: i64 = 86_400_000;

/// States from RESERVED until terminal: the order holds a reservation and
/// may still trade.
pub const OPEN_STATES: &[OrderState] = &[
    St::Reserved,
    St::Submitting,
    St::Acknowledged,
    St::PartiallyFilled,
    St::CancelPending,
    St::UnknownReconciling,
];

/// OMS configuration.
///
/// Python's `submit_timeout_s` has no counterpart: the blocking adapters
/// of this crate report a timed-out call as an adapter timeout themselves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OmsSettings {
    /// Global LIVE gate (default off).
    pub live_trading_enabled: bool,
    /// Platform halt (blocks all new exposure).
    pub emergency_halt: bool,
    /// Fee assumptions of the cost estimates.
    pub fees: FeeSchedule,
    /// Resubmissions allowed after the venue confirms an order absent.
    pub max_resubmits: u32,
    /// Base delay of reconciliation retries; doubles per attempt up to 64x.
    pub retry_backoff_ms: i64,
    /// Failed venue queries before manual intervention.
    pub max_reconcile_attempts: u32,
    /// Send right after commit (else only the outbox worker sends).
    pub inline_dispatch: bool,
    /// Let DAY market orders for securities queue while closed.
    pub queue_closed_market_orders: bool,
    /// Multiplier of USD-sized money limits for TWD accounts.
    pub twd_limit_factor: Decimal,
}

impl Default for OmsSettings {
    /// Returns the Python defaults.
    fn default() -> Self {
        Self {
            live_trading_enabled: false,
            emergency_halt: false,
            fees: FeeSchedule::default(),
            max_resubmits: 2,
            retry_backoff_ms: 1_000,
            max_reconcile_attempts: 8,
            inline_dispatch: true,
            queue_closed_market_orders: false,
            twd_limit_factor: DEFAULT_TWD_LIMIT_FACTOR,
        }
    }
}

/// Outcome of an intent submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitResult {
    /// Stored intent.
    pub intent: OrderIntent,
    /// Risk decision recorded with the intent.
    pub decision: RiskDecision,
    /// Orders of the intent, oldest first; empty when risk denied it.
    pub orders: Vec<Order>,
    /// True when an idempotency key was replayed.
    pub replayed: bool,
}

impl SubmitResult {
    /// Serializes to the contract `SubmitIntentResponse`.
    pub fn to_contract(&self) -> Value {
        json!({
            "intent": self.intent.to_contract(),
            "risk": self.decision.to_contract(),
            "orders": self.orders.iter().map(Order::to_contract).collect::<Vec<_>>(),
            "replayed": self.replayed,
        })
    }
}

/// Order preview.
#[derive(Debug, Clone, PartialEq)]
pub struct PreviewResult {
    /// Whether the risk decision is ALLOW.
    pub allowed: bool,
    /// Normalized request the token binds.
    pub normalized: OrderIntentRequest,
    /// Cost estimates.
    pub estimates: Estimates,
    /// Quote used, if any.
    pub quote: Option<MarketQuote>,
    /// Risk decision.
    pub decision: RiskDecision,
    /// Normalization warnings, then the messages of WARN checks.
    pub warnings: Vec<String>,
    /// Preview token.
    pub token: String,
    /// Token expiry.
    pub expires_at_ms: i64,
    /// Contract `ProtectionInfo`.
    pub protection: Value,
}

impl PreviewResult {
    /// Serializes to the contract `OrderPreview` (unknown amounts as "0").
    pub fn to_contract(&self) -> Value {
        let est = &self.estimates;
        let quote = self.quote.as_ref();
        json!({
            "allowed": self.allowed,
            "normalized": self.normalized.to_contract(),
            "notional": fmt(est.notional.unwrap_or_default()),
            "estimated_fee": fmt(est.fee.unwrap_or_default()),
            "estimated_slippage_pct": fmt_optional(est.slippage_pct),
            "margin_required": fmt(est.margin_required.unwrap_or_default()),
            "mark_price": fmt_optional(quote.and_then(|q| q.mark)),
            "best_bid": fmt_optional(quote.and_then(|q| q.best_bid)),
            "best_ask": fmt_optional(quote.and_then(|q| q.best_ask)),
            "risk": self.decision.to_contract(),
            "warnings": self.warnings,
            "preview_token": self.token,
            "expires_at_ms": self.expires_at_ms,
            "protection": self.protection,
        })
    }
}

/// Collaborators of the OMS.
pub struct OmsDeps<S: Store> {
    /// Transactional storage.
    pub store: Arc<S>,
    /// Risk Gateway that authorizes every order.
    pub gateway: RiskGateway,
    /// Resolves the adapter of an account and order mode.
    pub resolver: Arc<dyn AdapterResolver>,
    /// Market data gateway.
    pub market: Arc<dyn MarketData>,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Id generator.
    pub ids: Arc<dyn IdGenerator>,
    /// Publisher of user stream events.
    pub publisher: Arc<dyn EventPublisher>,
    /// Metrics sink.
    pub metrics: Arc<dyn Metrics>,
    /// Preview token signer.
    pub signer: PreviewSigner,
    /// Configuration.
    pub settings: OmsSettings,
}

/// Application service for orders, fills and positions.
pub struct Oms<S: Store> {
    /// Transactional storage.
    store: Arc<S>,
    /// Risk Gateway.
    gateway: RiskGateway,
    /// Adapter resolver.
    resolver: Arc<dyn AdapterResolver>,
    /// Market data gateway.
    market: Arc<dyn MarketData>,
    /// Audit log.
    audit: AuditLog,
    /// Time source.
    clock: Arc<dyn Clock>,
    /// Id generator.
    ids: Arc<dyn IdGenerator>,
    /// Event publisher.
    publisher: Arc<dyn EventPublisher>,
    /// Metrics sink.
    metrics: Arc<dyn Metrics>,
    /// Preview signer.
    signer: PreviewSigner,
    /// Configuration.
    pub settings: OmsSettings,
    /// Orders this process is dispatching or reconciling.
    inflight: Mutex<HashSet<String>>,
    /// Lot size per instrument from fetched metadata.
    lots: Mutex<HashMap<String, Decimal>>,
}

impl<S: Store> std::fmt::Debug for Oms<S> {
    /// Writes the settings.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Oms")
            .field("settings", &self.settings)
            .finish_non_exhaustive()
    }
}

/// Removes an order id from the in-flight set when dropped.
struct Inflight<'a> {
    /// The in-flight set.
    set: &'a Mutex<HashSet<String>>,
    /// The order id.
    order_id: String,
}

impl Drop for Inflight<'_> {
    /// Releases the order id.
    fn drop(&mut self) {
        lock(self.set).remove(&self.order_id);
    }
}

/// Returns the `INTERNAL` error of a broken storage invariant `what`.
fn internal(what: &str) -> ExecutionError {
    ExecutionError::new(ErrorCode::Internal, what)
}

impl<S: Store> Oms<S> {
    /// Builds the OMS from `deps`.
    pub fn new(deps: OmsDeps<S>) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&deps.clock), Arc::clone(&deps.ids)),
            store: deps.store,
            gateway: deps.gateway,
            resolver: deps.resolver,
            market: deps.market,
            clock: deps.clock,
            ids: deps.ids,
            publisher: deps.publisher,
            metrics: deps.metrics,
            signer: deps.signer,
            settings: deps.settings,
            inflight: Mutex::new(HashSet::new()),
            lots: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the storage.
    pub fn store(&self) -> &Arc<S> {
        &self.store
    }

    /// Returns the audit log.
    pub fn audit_log(&self) -> &AuditLog {
        &self.audit
    }

    /// Marks `order_id` in flight; `None` when it already is.
    fn claim(&self, order_id: &str) -> Option<Inflight<'_>> {
        if !lock(&self.inflight).insert(order_id.to_owned()) {
            return None;
        }
        Some(Inflight {
            set: &self.inflight,
            order_id: order_id.to_owned(),
        })
    }

    // ------------------------------------------------------------------
    // Queries
    // ------------------------------------------------------------------

    /// Loads `order_id` owned by the tenant of `principal`.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for missing or foreign orders.
    pub fn get_order(&self, principal: &Principal, order_id: &str) -> PortResult<Order> {
        self.store
            .read(|uow| uow.orders().get(order_id))?
            .filter(|o| o.tenant_id == principal.tenant_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "order not found"))
    }

    /// Lists the orders of the tenant of `principal`, optionally of
    /// `account_id` and in `states`, newest first (at most 500).
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list_orders(
        &self,
        principal: &Principal,
        account_id: Option<&str>,
        states: &[OrderState],
    ) -> PortResult<Vec<Order>> {
        let query = OrderQuery {
            tenant_id: Some(principal.tenant_id.clone()),
            account_id: account_id.map(str::to_owned),
            states: states.to_vec(),
            ..OrderQuery::default()
        };
        self.store.read(|uow| uow.orders().list(&query))
    }

    /// Lists the fills of the tenant of `principal`, optionally of
    /// `account_id`, newest first (at most 500).
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list_fills(
        &self,
        principal: &Principal,
        account_id: Option<&str>,
    ) -> PortResult<Vec<Fill>> {
        self.store.read(|uow| {
            uow.fills()
                .list(&principal.tenant_id, account_id, None, 500)
        })
    }

    /// Lists open positions of the tenant of `principal` (optionally of
    /// `account_id`) as contract objects with marks; marks older than 15
    /// seconds are flagged stale.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn list_positions(
        &self,
        principal: &Principal,
        account_id: Option<&str>,
    ) -> PortResult<Vec<Value>> {
        let items = self.store.read(|uow| {
            uow.positions()
                .list(Some(&principal.tenant_id), account_id, false)
        })?;
        let now = self.clock.now_ms();
        Ok(items
            .iter()
            .map(|pos| {
                let quote = quote_or_none(self.market.as_ref(), &pos.instrument_id);
                let mark = quote.as_ref().and_then(MarketQuote::reference_price);
                let stale = quote.as_ref().is_none_or(|q| q.age_ms(now) > 15_000);
                pos.to_contract(mark, now, stale)
            })
            .collect())
    }

    // ------------------------------------------------------------------
    // Preview and submission
    // ------------------------------------------------------------------

    /// Normalizes, estimates and risk-checks the draft `request` of
    /// `principal` (with `deployment` for strategy drafts) without side
    /// effects; returns a preview with a token binding the normalized
    /// request.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for a missing or foreign account, `INVALID_LOT_SIZE`
    /// when the quantity rounds to zero.
    pub fn preview(
        &self,
        principal: &Principal,
        request: &OrderIntentRequest,
        deployment: Option<&Deployment>,
    ) -> PortResult<PreviewResult> {
        let account = self.owned_account(principal, &request.account_id)?;
        let instrument = self.instrument(&request.instrument_id);
        let (normalized, mut warnings) = match &instrument {
            Some(meta) => preview::normalize(request, meta)?,
            None => (request.without_token(), Vec::new()),
        };
        let (ctx, est) = self.build_context(
            principal,
            &account,
            &normalized,
            instrument.as_ref(),
            deployment,
            None,
        )?;
        let decision = self.gateway.evaluate(&ctx);
        warnings.extend(
            decision
                .checks
                .iter()
                .filter(|c| c.outcome == CheckOutcome::Warn)
                .map(|c| c.message.clone()),
        );
        let (token, expires_at_ms) =
            self.signer
                .sign(&principal.tenant_id, &normalized, ctx.now_ms);
        Ok(PreviewResult {
            allowed: decision.allowed(),
            protection: protection_info(ctx.capabilities.as_ref(), &normalized),
            normalized,
            estimates: est,
            quote: ctx.quote,
            decision,
            warnings,
            token,
            expires_at_ms,
        })
    }

    /// Submits `request` of `principal` under `idempotency_key` through the
    /// Risk Gateway (`deployment_id` and `signal_age_ms` for strategy
    /// intents).
    ///
    /// Steps: validate the key (a reused key replays or conflicts); load
    /// the tenant's account and deployment; verify a preview token (manual
    /// LIVE orders need one); evaluate risk; store intent, decision and
    /// audit in one transaction, plus order (RESERVED), reservation and
    /// SUBMIT outbox item when allowed; publish and dispatch inline. A
    /// denied intent is returned, not raised.
    ///
    /// # Errors
    ///
    /// `IDEMPOTENCY_CONFLICT`, `PREVIEW_REQUIRED`, `PREVIEW_EXPIRED`,
    /// `NOT_FOUND` or `VALIDATION_FAILED`.
    pub fn submit_intent(
        &self,
        principal: &Principal,
        request: &OrderIntentRequest,
        idempotency_key: &str,
        deployment_id: Option<&str>,
        signal_age_ms: Option<i64>,
    ) -> PortResult<SubmitResult> {
        let key = idempotency_key.trim();
        if key.is_empty() || key.chars().count() > 200 {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "Idempotency-Key must be 1-200 chars",
            ));
        }
        request.validate()?;
        let body_hash = request.body_hash();
        if let Some(replay) = self.replay(principal, key, &body_hash)? {
            return Ok(replay);
        }
        let account = self.owned_account(principal, &request.account_id)?;
        let now = self.clock.now_ms();
        if let Some(token) = request.preview_token.as_deref().filter(|t| !t.is_empty()) {
            self.signer
                .verify(&principal.tenant_id, &request.without_token(), token, now)?;
        } else if request.mode == OrderMode::Live && request.source.is_manual() {
            return Err(ExecutionError::new(
                ErrorCode::PreviewRequired,
                "live manual orders must be previewed",
            ));
        }
        let deployment = match deployment_id {
            None => None,
            Some(id) => Some(
                self.store
                    .read(|uow| uow.deployments().get(id))?
                    .filter(|d| d.tenant_id == principal.tenant_id)
                    .ok_or_else(|| {
                        ExecutionError::new(ErrorCode::NotFound, "deployment unknown")
                    })?,
            ),
        };
        let instrument = self.instrument(&request.instrument_id);
        let (ctx, est) = self.build_context(
            principal,
            &account,
            request,
            instrument.as_ref(),
            deployment.as_ref(),
            signal_age_ms,
        )?;
        let mut decision = self.gateway.evaluate(&ctx);
        let intent_id = self.ids.new_id();
        let intent = OrderIntent::new(
            &intent_id,
            &principal.tenant_id,
            &principal.user_id,
            key,
            now,
            request.clone(),
            deployment_id.map(str::to_owned),
        )?;
        if decision.allowed() {
            decision = decision.with_reservation(&self.ids.new_id());
        }
        let order = decision
            .allowed()
            .then(|| self.new_order(&intent, now))
            .transpose()?;
        let actor = principal.actor();
        let written = self.store.transact(|uow| {
            uow.intents().add(StoredIntent {
                intent: intent.clone(),
                decision: decision.clone(),
                body_hash: body_hash.clone(),
            })?;
            let failed: Vec<Value> = decision.failures().iter().map(|c| json!(c.check)).collect();
            self.audit.record(
                uow,
                AuditEntry {
                    tenant_id: &principal.tenant_id,
                    actor: &actor,
                    action: "intent.created",
                    entity_type: "intent",
                    entity_id: &intent_id,
                    account_id: Some(&request.account_id),
                },
                payload([
                    ("request", request.to_contract()),
                    ("decision", json!(decision.decision.as_str())),
                    ("failed_checks", Value::Array(failed)),
                    ("policy_version", json!(decision.policy_version)),
                ]),
            );
            if let Some(order) = &order {
                uow.orders().add(order.clone())?;
                let reservation_id = decision
                    .reservation_id
                    .clone()
                    .ok_or_else(|| internal("an allowed decision is reserved"))?;
                uow.reservations().add(Reservation {
                    reservation_id,
                    tenant_id: principal.tenant_id.clone(),
                    account_id: request.account_id.clone(),
                    intent_id: intent_id.clone(),
                    order_id: order.order_id.clone(),
                    amount: est.margin_required.unwrap_or(Decimal::ZERO),
                    created_at_ms: now,
                    mode: request.mode,
                })?;
                uow.outbox()
                    .add(&order.order_id, "submit", outbox_kind::SUBMIT, now);
            } else {
                self.audit.record(
                    uow,
                    AuditEntry {
                        tenant_id: &principal.tenant_id,
                        actor: &actor,
                        action: "risk.blocked",
                        entity_type: "intent",
                        entity_id: &intent_id,
                        account_id: Some(&request.account_id),
                    },
                    payload([("decision", decision.to_contract())]),
                );
            }
            Ok(())
        });
        if let Err(err) = written {
            // The intent store rejects a key a concurrent request committed
            // first; same body -> replay it, different body -> conflict.
            if err.code == ErrorCode::IdempotencyConflict
                && let Some(replay) = self.replay(principal, key, &body_hash)?
            {
                return Ok(replay);
            }
            return Err(err);
        }
        if !decision.allowed() {
            self.metrics.increment(
                "risk_block_total",
                &[("decision", decision.decision.as_str())],
            );
        }
        if let Some(order) = &order {
            self.publish_order(order);
            if self.settings.inline_dispatch {
                self.dispatch_order(&order.order_id)?;
            }
        }
        self.load_result(principal, &intent_id, false)
    }

    /// Returns the result already recorded for `idempotency_key` of
    /// `principal` (the first intent wins), or `None` when unused.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub fn lookup(
        &self,
        principal: &Principal,
        idempotency_key: &str,
    ) -> PortResult<Option<SubmitResult>> {
        let existing = self.store.read(|uow| {
            uow.intents()
                .find_by_idempotency(&principal.tenant_id, idempotency_key)
        })?;
        existing
            .map(|stored| self.load_result(principal, stored.intent.intent_id(), true))
            .transpose()
    }

    /// Returns the original result for a repeated `key` with `body_hash`.
    ///
    /// # Errors
    ///
    /// `IDEMPOTENCY_CONFLICT` when the body differs.
    fn replay(
        &self,
        principal: &Principal,
        key: &str,
        body_hash: &str,
    ) -> PortResult<Option<SubmitResult>> {
        let Some(existing) = self
            .store
            .read(|uow| uow.intents().find_by_idempotency(&principal.tenant_id, key))?
        else {
            return Ok(None);
        };
        if existing.body_hash != body_hash {
            return Err(ExecutionError::new(
                ErrorCode::IdempotencyConflict,
                "Idempotency-Key was already used with a different order",
            ));
        }
        self.load_result(principal, existing.intent.intent_id(), true)
            .map(Some)
    }

    /// Loads intent `intent_id` with its orders, oldest first.
    ///
    /// # Errors
    ///
    /// `INTERNAL` when the intent is missing.
    fn load_result(
        &self,
        principal: &Principal,
        intent_id: &str,
        replayed: bool,
    ) -> PortResult<SubmitResult> {
        let query = OrderQuery {
            tenant_id: Some(principal.tenant_id.clone()),
            intent_id: Some(intent_id.to_owned()),
            ..OrderQuery::default()
        };
        let (stored, mut related) = self
            .store
            .read(|uow| (uow.intents().get(intent_id), uow.orders().list(&query)))?;
        let stored = stored.ok_or_else(|| internal("the intent was stored before loading"))?;
        related.sort_by(|a, b| {
            a.created_at_ms
                .cmp(&b.created_at_ms)
                .then_with(|| a.order_id.cmp(&b.order_id))
        });
        Ok(SubmitResult {
            intent: stored.intent,
            decision: stored.decision,
            orders: related,
            replayed,
        })
    }

    /// Creates the order of `intent` at `now_ms` and walks it to RESERVED
    /// (role CLOSE for closing and reducing intents, else PRIMARY).
    ///
    /// # Errors
    ///
    /// Never in practice (the transitions are legal).
    fn new_order(&self, intent: &OrderIntent, now_ms: i64) -> PortResult<Order> {
        let req = intent.request();
        let role = if req.position_effect == PositionEffect::Open {
            OrderRole::Primary
        } else {
            OrderRole::Close
        };
        let mut order = Order::draft(
            NewOrder {
                order_id: self.ids.new_id(),
                intent_id: intent.intent_id().to_owned(),
                tenant_id: intent.tenant_id().to_owned(),
                account_id: req.account_id.clone(),
                instrument_id: req.instrument_id.clone(),
                client_order_id: intent.client_order_id().to_owned(),
                mode: req.mode,
                role,
                side: req.side,
                order_type: req.order_type,
                time_in_force: req.time_in_force,
                quantity_base: req.quantity_base,
                reduce_only: req.reduce_only,
                limit_price: req.limit_price,
                trigger_price: req.trigger_price,
                trigger_basis: req.trigger_basis,
                parent_order_id: None,
                strategy_version_id: req.strategy_version_id.clone(),
                signal_id: req.signal_id.clone(),
            },
            now_ms,
        );
        order.transition(St::Validated, now_ms, None)?;
        order.transition(St::Reserved, now_ms, Some("risk approved; margin reserved"))?;
        Ok(order)
    }

    // ------------------------------------------------------------------
    // Risk context
    // ------------------------------------------------------------------

    /// Loads `account_id` owned by the tenant of `principal`.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND` for missing or foreign accounts.
    fn owned_account(&self, principal: &Principal, account_id: &str) -> PortResult<Account> {
        self.store
            .read(|uow| uow.accounts().get(account_id))?
            .filter(|a| a.tenant_id == principal.tenant_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "account not found"))
    }

    /// Fetches metadata of `instrument_id` (failures are `None`) and
    /// remembers its lot size for protective orders.
    fn instrument(&self, instrument_id: &str) -> Option<InstrumentMeta> {
        let meta = self.market.instrument(instrument_id).ok().flatten()?;
        lock(&self.lots).insert(instrument_id.to_owned(), meta.lot_size);
        Some(meta)
    }

    /// Gathers every risk input for `request` of `principal` on `account`
    /// with `instrument`, `deployment` and `signal_age_ms`; unknown values
    /// stay `None` so the checks that need them fail closed.
    ///
    /// # Errors
    ///
    /// A storage failure or invalid stored limits.
    fn build_context(
        &self,
        principal: &Principal,
        account: &Account,
        request: &OrderIntentRequest,
        instrument: Option<&InstrumentMeta>,
        deployment: Option<&Deployment>,
        signal_age_ms: Option<i64>,
    ) -> PortResult<(RiskContext, Estimates)> {
        let now = self.clock.now_ms();
        // The daily loss limit counts realized PnL from 00:00 UTC.
        let day_start = now - now.rem_euclid(DAY_MS);
        let account_id = account.account_id.clone();
        let stored_limits = self
            .store
            .read(|uow| uow.risk_limits().get(&principal.tenant_id, &account_id))?;
        let lim = limits::from_mapping(
            stored_limits.as_ref(),
            &account.currency,
            self.settings.twd_limit_factor,
        )?;
        let reject_limit = usize::try_from(lim.reject_spike_threshold + 1).unwrap_or(usize::MAX);
        let window_start = now - lim.reject_window_ms;
        let gathered = self.store.read(|uow| {
            let position = uow
                .positions()
                .get(&account_id, &request.instrument_id, request.mode);
            let daily = uow.fills().realized_since(&account_id, day_start);
            let unknown_orders = !uow
                .orders()
                .list(&OrderQuery {
                    account_id: Some(account_id.clone()),
                    states: vec![St::UnknownReconciling],
                    ..OrderQuery::default()
                })
                .is_empty();
            let unknown_positions = uow
                .positions()
                .list(None, Some(&account_id), true)
                .iter()
                .any(|p| p.unknown);
            let switches = uow.kill_switches().list(&principal.tenant_id);
            let arming = uow.live_arming().get(&principal.tenant_id, &account_id);
            let signal_intents = request.signal_id.as_deref().map_or(0, |signal| {
                uow.intents().count_for_signal(
                    &principal.tenant_id,
                    signal,
                    deployment.map(|d| d.deployment_id.as_str()),
                )
            });
            let strategy_open = request.strategy_version_id.as_ref().map_or(0, |version| {
                uow.orders()
                    .list(&OrderQuery {
                        account_id: Some(account_id.clone()),
                        states: OPEN_STATES.to_vec(),
                        ..OrderQuery::default()
                    })
                    .iter()
                    .filter(|o| {
                        o.strategy_version_id.as_ref() == Some(version)
                            && o.instrument_id == request.instrument_id
                            && !o.reduce_only
                    })
                    .count()
            });
            // Reading threshold + 1 of the newest rejects is enough to tell
            // whether the spike threshold is exceeded.
            let rejects = uow
                .orders()
                .list(&OrderQuery {
                    account_id: Some(account_id.clone()),
                    states: vec![St::Rejected],
                    limit: reject_limit,
                    ..OrderQuery::default()
                })
                .iter()
                .filter(|o| o.updated_at_ms >= window_start)
                .count();
            (
                position,
                daily,
                unknown_orders || unknown_positions,
                switches,
                arming,
                signal_intents,
                strategy_open,
                rejects,
            )
        })?;
        let (
            position,
            daily,
            state_unknown,
            switches,
            arming,
            signal_intents,
            strategy_open,
            rejects,
        ) = gathered;
        let adapter = self.resolver.resolve(account, request.mode);
        let (caps, health) = match (adapter.capabilities(&account_id), adapter.health()) {
            (Ok(caps), Ok(health)) => (Some(caps), Some(health)),
            _ => (None, None),
        };
        let quote = quote_or_none(self.market.as_ref(), &request.instrument_id);
        let book = self
            .market
            .order_book(&request.instrument_id, 50)
            .ok()
            .flatten();
        let balances = venue_balances(adapter.as_ref(), account, request.mode, caps.as_ref());
        let val = valuation::value_account(
            self.store.as_ref(),
            self.market.as_ref(),
            account,
            request.mode,
            now,
            lim.max_quote_age_ms,
            balances.as_ref(),
        )?;
        let est = preview::estimate(
            request,
            instrument,
            quote.as_ref(),
            book.as_ref(),
            &self.settings.fees,
            now,
        );
        let open_count = val
            .positions
            .iter()
            .filter(|p| !p.signed_qty.is_zero())
            .count();
        let mut ctx = RiskContext::new(request.clone(), principal.clone(), now, lim);
        ctx.live_trading_enabled = self.settings.live_trading_enabled;
        ctx.emergency_halt = self.settings.emergency_halt;
        ctx.account = Some(account.clone());
        ctx.capabilities = caps;
        ctx.adapter_health = health;
        ctx.instrument = instrument.cloned();
        ctx.quote = quote;
        ctx.book = book;
        ctx.position = position;
        ctx.open_position_count = i64::try_from(open_count).unwrap_or(i64::MAX);
        ctx.gross_notional = val.gross_notional;
        ctx.equity = val.equity;
        ctx.available_margin = val.available_margin;
        ctx.daily_realized_pnl = Some(daily);
        ctx.account_state_unknown = state_unknown;
        ctx.kill_switches = switches;
        ctx.deployment = deployment.cloned();
        ctx.signal_age_ms = signal_age_ms;
        ctx.signal_intents = signal_intents;
        ctx.strategy_open_orders = i64::try_from(strategy_open).unwrap_or(i64::MAX);
        ctx.recent_rejects = i64::try_from(rejects).unwrap_or(i64::MAX);
        ctx.notional = est.notional;
        ctx.margin_required = est.margin_required;
        ctx.slippage_pct = est.slippage_pct;
        ctx.estimated_fee = est.fee;
        ctx.queue_closed_market_orders = self.settings.queue_closed_market_orders;
        ctx.live_arming = arming;
        // Securities are bought with cash: sessions, price limits and the
        // broker's cash view replace the margin valuation.
        if ctx.security() {
            let inputs = valuation::gather_equity_inputs(
                self.market.as_ref(),
                self.store.as_ref(),
                adapter.as_ref(),
                account,
                request.mode,
                instrument,
                &val,
                now,
            )?;
            ctx.sessions = inputs.sessions;
            ctx.previous_close = inputs.previous_close;
            ctx.cash = inputs.cash;
            ctx.equity = inputs.equity;
            ctx.available_margin = inputs.available_margin;
            ctx.gross_notional = inputs.gross_notional;
        }
        Ok((ctx, est))
    }

    // ------------------------------------------------------------------
    // Dispatch (outbox worker)
    // ------------------------------------------------------------------

    /// Processes up to `limit` due outbox items (submits and
    /// reconciliations); items of in-flight orders are skipped and a
    /// failing item does not stop the others. Returns the items fetched.
    ///
    /// # Errors
    ///
    /// A storage failure while fetching the items.
    pub fn dispatch_pending(&self, limit: usize) -> PortResult<usize> {
        let now = self.clock.now_ms();
        let items = self.store.read(|uow| uow.outbox().due(now, limit))?;
        for item in &items {
            if lock(&self.inflight).contains(&item.aggregate_id) {
                continue;
            }
            // Isolation point: one failing item must not stop the batch.
            let _ = if item.kind == outbox_kind::SUBMIT {
                self.dispatch_order(&item.aggregate_id)
            } else {
                self.reconcile_order(&item.aggregate_id)
            };
        }
        Ok(items.len())
    }

    /// Sets every PENDING outbox item of `order_id` in `uow` to `status`
    /// with `error`, counting one more attempt.
    fn finish_outbox(uow: &mut dyn UnitOfWork, order_id: &str, status: &str, error: Option<&str>) {
        for item in uow.outbox().for_aggregate(order_id) {
            if item.status == outbox_status::PENDING {
                uow.outbox().update(
                    item.outbox_id,
                    status,
                    item.attempts + 1,
                    item.next_attempt_ms,
                    error,
                    None,
                );
            }
        }
    }

    /// Returns the latest outbox item of `order_id` in `uow`.
    fn outbox_item(uow: &mut dyn UnitOfWork, order_id: &str) -> Option<OutboxItem> {
        uow.outbox().for_aggregate(order_id).pop()
    }

    /// Sends RESERVED order `order_id` to its venue adapter exactly once;
    /// returns at once when it is already in flight.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    pub fn dispatch_order(&self, order_id: &str) -> PortResult<()> {
        let Some(_guard) = self.claim(order_id) else {
            return Ok(());
        };
        self.dispatch(order_id)
    }

    /// Implements [`Self::dispatch_order`] for `order_id`.
    ///
    /// A SUBMITTING order (interrupted send) moves to UNKNOWN_RECONCILING,
    /// an UNKNOWN_RECONCILING one is left to reconciliation, any other
    /// non-RESERVED order finishes its outbox items.
    fn dispatch(&self, order_id: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let prepared = self.store.transact(|uow| {
            let Some(mut order) = uow.orders().get(order_id) else {
                return Ok(None);
            };
            if order.state != St::Reserved {
                if order.state == St::Submitting {
                    self.to_unknown(
                        uow,
                        &mut order,
                        now,
                        "worker found order SUBMITTING without a venue result",
                    )?;
                } else if order.state != St::UnknownReconciling {
                    Self::finish_outbox(uow, order_id, outbox_status::DONE, None);
                }
                return Ok(None);
            }
            let account = uow.accounts().get(&order.account_id);
            let stored = uow.intents().get(&order.intent_id);
            let (Some(account), Some(stored)) = (account, stored) else {
                return Err(internal("an order has its account and intent"));
            };
            let version = order.version;
            order.transition(St::Submitting, now, None)?;
            order.submit_attempts += 1;
            uow.orders().save(&order, version)?;
            self.audit_order(
                uow,
                &order,
                "order.submitted",
                payload([
                    ("attempt", json!(order.submit_attempts)),
                    ("adapter_mode", json!(order.mode.as_str())),
                ]),
            );
            Ok(Some((order, account, stored.intent)))
        })?;
        match prepared {
            Some((order, account, intent)) => self.send(&order, &account, &intent),
            None => Ok(()),
        }
    }

    /// Calls the adapter for `order` (already SUBMITTING) of `account` and
    /// `intent`: unavailable fails it, any other error leaves the outcome
    /// unknown, a result is applied after pulling missing fills.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    fn send(&self, order: &Order, account: &Account, intent: &OrderIntent) -> PortResult<()> {
        let adapter = self.resolver.resolve(account, order.mode);
        let request = VenueOrderRequest {
            account_id: order.account_id.clone(),
            instrument_id: order.instrument_id.clone(),
            client_order_id: order.client_order_id.clone(),
            side: order.side,
            order_type: order.order_type,
            quantity_base: order.quantity_base,
            time_in_force: order.time_in_force,
            reduce_only: order.reduce_only,
            limit_price: order.limit_price,
            trigger_price: order.trigger_price,
            trigger_basis: order.trigger_basis,
            leverage: intent.request().leverage,
            margin_mode: intent.request().margin_mode,
            outside_rth: intent.request().outside_rth,
        };
        let result = match adapter.submit_order(&request) {
            Ok(result) => result,
            Err(err) if err.is_unavailable() => return self.fail(&order.order_id, &err.message),
            Err(err) if err.is_timeout() => {
                return self
                    .mark_unknown(&order.order_id, &format!("submit outcome unknown: {err}"));
            }
            Err(err) => {
                return self.mark_unknown(
                    &order.order_id,
                    &format!("submit raised {}", err.class_name()),
                );
            }
        };
        let mut fills = result.fills.clone();
        let included: Decimal = fills.iter().map(|f| f.quantity_base).sum();
        if result.accepted && result.state.filled_base > included {
            fills.extend(Self::fetch_fills(adapter.as_ref(), order));
        }
        self.apply_state(&order.order_id, &result.state, &fills, !result.accepted)
            .map(|_| ())
    }

    /// Marks `order_id` FAILED with `reason` (definitely not sent),
    /// releases its margin, fails its pending outbox items and audits it;
    /// missing and terminal orders are left alone.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn fail(&self, order_id: &str, reason: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let changed = self.store.transact(|uow| {
            let Some(mut order) = uow
                .orders()
                .get(order_id)
                .filter(|o| !o.state.is_terminal())
            else {
                return Ok(None);
            };
            let version = order.version;
            order.transition(St::Failed, now, Some(reason))?;
            uow.orders().save(&order, version)?;
            uow.reservations().release_for_order(order_id, now);
            Self::finish_outbox(uow, order_id, outbox_status::FAILED, Some(reason));
            self.audit_order(
                uow,
                &order,
                "order.failed",
                payload([("reason", json!(reason))]),
            );
            Ok(Some(order))
        })?;
        if let Some(order) = changed {
            self.publish_order(&order);
        }
        Ok(())
    }

    /// Moves `order` to UNKNOWN_RECONCILING at `now_ms` with `reason` in
    /// `uow`; its latest outbox item becomes a RECONCILE item due after the
    /// backoff, else a RECONCILE item due now is added.
    ///
    /// # Errors
    ///
    /// Storage failures and illegal transitions.
    fn to_unknown(
        &self,
        uow: &mut dyn UnitOfWork,
        order: &mut Order,
        now_ms: i64,
        reason: &str,
    ) -> PortResult<()> {
        let version = order.version;
        order.transition(St::UnknownReconciling, now_ms, Some(reason))?;
        uow.orders().save(order, version)?;
        match Self::outbox_item(uow, &order.order_id) {
            Some(item) => uow.outbox().update(
                item.outbox_id,
                outbox_status::PENDING,
                item.attempts,
                now_ms + self.settings.retry_backoff_ms,
                Some(reason),
                Some(outbox_kind::RECONCILE),
            ),
            None => {
                uow.outbox().add(
                    &order.order_id,
                    &format!("reconcile-{}", order.version),
                    outbox_kind::RECONCILE,
                    now_ms,
                );
            }
        }
        self.audit_order(
            uow,
            order,
            "order.unknown",
            payload([("reason", json!(reason))]),
        );
        self.metrics
            .increment("order_unknown_total", &[("mode", order.mode.as_str())]);
        Ok(())
    }

    /// Records an unknown submit outcome of `order_id` with `reason`; only
    /// an order still SUBMITTING moves, and it is never resubmitted blindly.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn mark_unknown(&self, order_id: &str, reason: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let changed = self.store.transact(|uow| {
            let Some(mut order) = uow
                .orders()
                .get(order_id)
                .filter(|o| o.state == St::Submitting)
            else {
                return Ok(None);
            };
            self.to_unknown(uow, &mut order, now, reason)?;
            Ok(Some(order))
        })?;
        if let Some(order) = changed {
            self.publish_order(&order);
        }
        Ok(())
    }

    /// Pulls the venue fills of `order` from `adapter` since its creation;
    /// empty when the venue cannot be read.
    fn fetch_fills(adapter: &dyn TradingAdapter, order: &Order) -> Vec<VenueFill> {
        adapter
            .list_recent_fills(&order.account_id, order.created_at_ms)
            .map(|fills| {
                fills
                    .into_iter()
                    .filter(|f| f.client_order_id == order.client_order_id)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Resolves an UNKNOWN_RECONCILING (or stuck CANCEL_PENDING) order
    /// `order_id`; returns at once when it is in flight.
    ///
    /// Terminal or other orders only finish their outbox items. A venue
    /// that cannot be queried by client id flags manual intervention; a
    /// failed query retries with backoff. Without a venue record an unknown
    /// order is resubmitted within the budget and a cancel-pending one
    /// fails; otherwise venue state and fills are applied.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    pub fn reconcile_order(&self, order_id: &str) -> PortResult<()> {
        let Some(_guard) = self.claim(order_id) else {
            return Ok(());
        };
        self.reconcile(order_id)
    }

    /// Implements [`Self::reconcile_order`] for `order_id`.
    fn reconcile(&self, order_id: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let loaded = self.store.transact(|uow| {
            let Some(order) = uow.orders().get(order_id) else {
                return Ok(None);
            };
            let item = Self::outbox_item(uow, order_id);
            if order.state.is_terminal()
                || !matches!(order.state, St::UnknownReconciling | St::CancelPending)
            {
                Self::finish_outbox(uow, order_id, outbox_status::DONE, None);
                return Ok(None);
            }
            let account = uow.accounts().get(&order.account_id);
            let stored = uow.intents().get(&order.intent_id);
            Ok(Some((order, item, account, stored)))
        })?;
        let Some((order, item, account, stored)) = loaded else {
            return Ok(());
        };
        let (Some(account), Some(stored)) = (account, stored) else {
            return Err(internal("an order has its account and intent"));
        };
        let adapter = self.resolver.resolve(&account, order.mode);
        let queryable = adapter
            .capabilities(&order.account_id)
            .is_ok_and(|caps| caps.query_by_client_id);
        if !queryable {
            return self.manual(
                order_id,
                "venue cannot be queried by client id; manual reconciliation required",
            );
        }
        let state = match adapter.get_order_by_client_id(&order.account_id, &order.client_order_id)
        {
            Ok(state) => state,
            Err(err) => {
                return self.retry_later(
                    order_id,
                    item.as_ref(),
                    now,
                    &format!("query failed: {err}"),
                );
            }
        };
        let Some(state) = state else {
            if order.state == St::CancelPending {
                return self.fail(order_id, "venue has no record of the order");
            }
            return self.resubmit_if_allowed(&order, &account, &stored.intent);
        };
        let fills = Self::fetch_fills(adapter.as_ref(), &order);
        self.apply_state(order_id, &state, &fills, false)
            .map(|_| ())
    }

    /// Stops automatic recovery of `order_id` and flags manual
    /// intervention with `reason`; the order keeps its state and its
    /// pending outbox items become MANUAL.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn manual(&self, order_id: &str, reason: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let changed = self.store.transact(|uow| {
            let Some(mut order) = uow.orders().get(order_id) else {
                return Ok(None);
            };
            let version = order.version;
            order.manual_intervention = true;
            order.state_reason = Some(reason.to_owned());
            order.updated_at_ms = now;
            // No transition bumps the version here, so do it by hand for
            // the optimistic-concurrency save.
            order.version += 1;
            uow.orders().save(&order, version)?;
            Self::finish_outbox(uow, order_id, outbox_status::MANUAL, Some(reason));
            self.audit_order(
                uow,
                &order,
                "order.manual_intervention",
                payload([("reason", json!(reason))]),
            );
            Ok(Some(order))
        })?;
        if let Some(order) = changed {
            self.metrics
                .increment("order_manual_intervention_total", &[]);
            self.publish_order(&order);
        }
        Ok(())
    }

    /// Schedules another reconciliation of `order_id` via its latest outbox
    /// `item` after `retry_backoff_ms * 2^min(attempts, 6)` from `now_ms`
    /// with `reason`; at `max_reconcile_attempts` it flags manual
    /// intervention instead. Without an item nothing is scheduled.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn retry_later(
        &self,
        order_id: &str,
        item: Option<&OutboxItem>,
        now_ms: i64,
        reason: &str,
    ) -> PortResult<()> {
        let Some(item) = item else {
            return Ok(());
        };
        let attempts = item.attempts + 1;
        if attempts >= self.settings.max_reconcile_attempts {
            return self.manual(order_id, &format!("reconciliation exhausted: {reason}"));
        }
        let delay = self.settings.retry_backoff_ms * (1_i64 << attempts.min(6));
        self.store.transact(|uow| {
            uow.outbox().update(
                item.outbox_id,
                outbox_status::PENDING,
                attempts,
                now_ms + delay,
                Some(reason),
                None,
            );
            Ok(())
        })
    }

    /// Resubmits `order` (UNKNOWN_RECONCILING) of `account` and `intent`
    /// that the venue confirmed it never received; fails it once
    /// `submit_attempts` exceeds `max_resubmits`.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    fn resubmit_if_allowed(
        &self,
        order: &Order,
        account: &Account,
        intent: &OrderIntent,
    ) -> PortResult<()> {
        let now = self.clock.now_ms();
        if order.submit_attempts > self.settings.max_resubmits {
            return self.fail(
                &order.order_id,
                "venue confirmed absent; resubmit budget exhausted",
            );
        }
        let fresh = self.store.transact(|uow| {
            let Some(mut fresh) = uow
                .orders()
                .get(&order.order_id)
                .filter(|o| o.state == St::UnknownReconciling)
            else {
                return Ok(None);
            };
            let version = fresh.version;
            fresh.transition(
                St::Submitting,
                now,
                Some("venue confirmed absent; resubmitting"),
            )?;
            fresh.submit_attempts += 1;
            uow.orders().save(&fresh, version)?;
            self.audit_order(
                uow,
                &fresh,
                "order.resubmitted",
                payload([("attempt", json!(fresh.submit_attempts))]),
            );
            Ok(Some(fresh))
        })?;
        match fresh {
            Some(fresh) => self.send(&fresh, account, intent),
            None => Ok(()),
        }
    }

    // ------------------------------------------------------------------
    // Applying venue truth
    // ------------------------------------------------------------------

    /// Applies private-stream `events` of `account_id` idempotently, in
    /// delivery order; a status report showing more filled than recorded
    /// first pulls the missing fills. Events of unknown client orders are
    /// skipped. Returns the fill and order events that changed state.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants (e.g. an overfill).
    pub fn apply_venue_events(&self, account_id: &str, events: &[VenueEvent]) -> PortResult<usize> {
        let mut changed = 0;
        for event in events {
            if let Some(fill) = &event.fill {
                // A fill of an unknown client order skips the whole event.
                let Some(order) = self.order_by_client(account_id, &fill.client_order_id)? else {
                    continue;
                };
                if self.apply_fills(&order.order_id, std::slice::from_ref(fill))? {
                    changed += 1;
                }
            }
            if let Some(state) = &event.order {
                let Some(order) = self.order_by_client(account_id, &state.client_order_id)? else {
                    continue;
                };
                let mut fills = Vec::new();
                if state.filled_base > order.filled_base {
                    let account = self
                        .store
                        .read(|uow| uow.accounts().get(account_id))?
                        .ok_or_else(|| internal("an order has its account"))?;
                    let adapter = self.resolver.resolve(&account, order.mode);
                    fills = Self::fetch_fills(adapter.as_ref(), &order);
                }
                if self.apply_state(&order.order_id, state, &fills, false)? {
                    changed += 1;
                }
            }
        }
        Ok(changed)
    }

    /// Applies `fills` of `account_id` pulled during reconciliation;
    /// returns the fills that were new.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    pub fn apply_venue_fills(&self, account_id: &str, fills: &[VenueFill]) -> PortResult<usize> {
        let mut applied = 0;
        for fill in fills {
            if let Some(order) = self.order_by_client(account_id, &fill.client_order_id)?
                && self.apply_fills(&order.order_id, std::slice::from_ref(fill))?
            {
                applied += 1;
            }
        }
        Ok(applied)
    }

    /// Loads the order of `account_id` with `client_order_id`.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn order_by_client(
        &self,
        account_id: &str,
        client_order_id: &str,
    ) -> PortResult<Option<Order>> {
        self.store
            .read(|uow| uow.orders().get_by_client_id(account_id, client_order_id))
    }

    /// Applies `fills` to `order_id` without a status report; true when any
    /// was new.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    fn apply_fills(&self, order_id: &str, fills: &[VenueFill]) -> PortResult<bool> {
        let (changed, followups) = self.apply_in_tx(order_id, None, fills, false)?;
        self.after_change(&followups)?;
        Ok(changed)
    }

    /// Applies `fills` then the venue `state` (`rejected` when the venue
    /// refused the submit) to `order_id`; true when the order changed.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    fn apply_state(
        &self,
        order_id: &str,
        state: &VenueOrderState,
        fills: &[VenueFill],
        rejected: bool,
    ) -> PortResult<bool> {
        let (changed, followups) = self.apply_in_tx(order_id, Some(state), fills, rejected)?;
        self.after_change(&followups)?;
        Ok(changed)
    }

    /// Applies venue truth to `order_id` in one transaction: new `fills`
    /// first, then the status report `state` (`rejected` on a refused
    /// submit). On a change the order is saved, a terminal order releases
    /// its reservation and finishes its outbox items (a working one only
    /// finishes them), protective children are spawned and the change is
    /// audited; fills, order and position are published after commit. For
    /// a simulated order (PAPER or SHADOW) the simulator facts the change
    /// carries are stored in the same transaction (`record_simulation`).
    /// Returns whether it changed and the orders to act on.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants (the transaction rolls back).
    fn apply_in_tx(
        &self,
        order_id: &str,
        state: Option<&VenueOrderState>,
        fills: &[VenueFill],
        rejected: bool,
    ) -> PortResult<(bool, Vec<Order>)> {
        let now = self.clock.now_ms();
        let outcome = self.store.transact(|uow| {
            let Some(mut order) = uow.orders().get(order_id) else {
                return Ok(None);
            };
            let version = order.version;
            let before = (order.state, order.filled_base);
            if let Some(id) = state
                .and_then(|s| s.exchange_order_id.as_ref())
                .filter(|id| !id.is_empty())
                && order.exchange_order_id.is_none()
            {
                order.exchange_order_id = Some(id.clone());
            }
            let mut new_fills = Vec::new();
            for venue_fill in fills {
                if let Some(fill) = self.record_fill(uow, &mut order, venue_fill, now)? {
                    new_fills.push(fill);
                }
            }
            if let Some(state) = state {
                self.apply_status(&mut order, state, now, rejected)?;
            }
            let changed = (order.state, order.filled_base) != before || !new_fills.is_empty();
            if changed || state.is_some() {
                self.record_simulation(uow, &order, &new_fills);
            }
            if !changed {
                return Ok(None);
            }
            uow.orders().save(&order, version)?;
            if order.state.is_terminal() {
                uow.reservations().release_for_order(&order.order_id, now);
                Self::finish_outbox(uow, &order.order_id, outbox_status::DONE, None);
            } else if matches!(order.state, St::Acknowledged | St::PartiallyFilled) {
                Self::finish_outbox(uow, &order.order_id, outbox_status::DONE, None);
            }
            let children = self.spawn_protection(uow, &order, now)?;
            let fill_ids: Vec<Value> = new_fills
                .iter()
                .map(|f| json!(f.exchange_fill_id))
                .collect();
            self.audit_order(
                uow,
                &order,
                "order.updated",
                payload([
                    ("state", json!(order.state.as_str())),
                    ("filled_base", json!(fmt(order.filled_base))),
                    ("new_fills", Value::Array(fill_ids)),
                ]),
            );
            Ok(Some((order, children, new_fills)))
        })?;
        let Some((order, children, new_fills)) = outcome else {
            return Ok((false, Vec::new()));
        };
        for fill in &new_fills {
            self.publisher.publish(
                &order.tenant_id,
                "fill.created",
                "fills",
                &fill.to_contract(),
                Some(&order.account_id),
            );
        }
        self.publish_order(&order);
        if !new_fills.is_empty() {
            self.publish_position(&order)?;
        }
        let mut followups = vec![order];
        followups.extend(children);
        Ok((true, followups))
    }

    /// Stores in `uow` the simulator facts of a change of simulated `order`
    /// that recorded `new_fills` (Python `_record_simulation`): each new
    /// securities fill stores its settlement; a working order stores its
    /// acceptance time and trigger flag, and an order that ended is
    /// forgotten. Other modes and adapters store nothing.
    fn record_simulation(&self, uow: &mut dyn UnitOfWork, order: &Order, new_fills: &[Fill]) {
        if !SIMULATED_MODES.contains(&order.mode) {
            return;
        }
        let Some(account) = uow.accounts().get(&order.account_id) else {
            return;
        };
        let adapter = self.resolver.resolve(&account, order.mode);
        for fill in new_fills {
            if let Some(settlement) =
                adapter.simulated_settlement(&order.account_id, &fill.exchange_fill_id)
            {
                uow.simulator().add_settlement(
                    &order.account_id,
                    &fill.exchange_fill_id,
                    order.mode,
                    settlement,
                );
            }
        }
        if RESTORED_STATES.contains(&order.state) {
            if let Some(record) = adapter.simulated_order(&order.account_id, &order.client_order_id)
            {
                uow.simulator().save_order(
                    &order.account_id,
                    &order.client_order_id,
                    order.mode,
                    record,
                );
            }
        } else if order.state.is_terminal() {
            uow.simulator()
                .delete_order(&order.account_id, &order.client_order_id);
        }
    }

    /// Records `venue_fill` of `order` at `now_ms` in `uow` and nets it into
    /// the position; `None` for a duplicate (known to the order or the
    /// fill store).
    ///
    /// # Errors
    ///
    /// Overfills and fills on never-submitted orders.
    fn record_fill(
        &self,
        uow: &mut dyn UnitOfWork,
        order: &mut Order,
        venue_fill: &VenueFill,
        now_ms: i64,
    ) -> PortResult<Option<Fill>> {
        if order.fill_ids.contains(&venue_fill.exchange_fill_id) {
            return Ok(None);
        }
        let mut position = uow
            .positions()
            .get(&order.account_id, &order.instrument_id, order.mode)
            .unwrap_or_else(|| {
                Position::flat(
                    &order.tenant_id,
                    &order.account_id,
                    &order.instrument_id,
                    order.mode,
                )
            });
        let leverage = uow
            .intents()
            .get(&order.intent_id)
            .map(|s| s.intent.request().leverage);
        let realized = position.apply_fill(
            order.side,
            venue_fill.quantity_base,
            venue_fill.price,
            venue_fill.fee,
            venue_fill.ts_ms,
            leverage,
        );
        let fill = Fill {
            fill_id: self.ids.new_id(),
            order_id: order.order_id.clone(),
            account_id: order.account_id.clone(),
            instrument_id: order.instrument_id.clone(),
            exchange_fill_id: venue_fill.exchange_fill_id.clone(),
            side: order.side,
            price: venue_fill.price,
            quantity_base: venue_fill.quantity_base,
            fee: venue_fill.fee,
            fee_asset: venue_fill.fee_asset.clone(),
            liquidity: venue_fill.liquidity.clone(),
            ts_ms: venue_fill.ts_ms,
            mode: order.mode,
            realized_pnl: realized,
        };
        if !uow.fills().add(fill.clone(), &order.tenant_id) {
            order.fill_ids.insert(venue_fill.exchange_fill_id.clone());
            return Ok(None);
        }
        order.apply_fill(&fill, now_ms)?;
        uow.positions().save(position);
        Ok(Some(fill))
    }

    /// Applies the venue status report `state` to `order` at `now_ms`
    /// (fills already applied; `rejected` on a refused submit).
    ///
    /// Terminal orders do not change. A rejection moves to REJECTED where
    /// allowed. An acknowledgement, or a fill report on a pre-ack order,
    /// acknowledges it; an acknowledgement of a CANCEL_PENDING order means
    /// the cancel failed, so it returns to its working state. CANCELED and
    /// EXPIRED apply only to an order that is not fully filled.
    ///
    /// # Errors
    ///
    /// Never in practice (transitions are checked first).
    fn apply_status(
        &self,
        order: &mut Order,
        state: &VenueOrderState,
        now_ms: i64,
        rejected: bool,
    ) -> PortResult<()> {
        if order.state.is_terminal() {
            return Ok(());
        }
        if let Some(id) = state.exchange_order_id.as_ref().filter(|id| !id.is_empty()) {
            order.exchange_order_id = Some(id.clone());
        }
        let target = state.status;
        if rejected || target == St::Rejected {
            if orders::can_transition(order.state, St::Rejected) {
                order.transition(
                    St::Rejected,
                    now_ms,
                    Some(state.reason.as_deref().unwrap_or("rejected")),
                )?;
                self.metrics.increment("order_rejected_total", &[]);
            }
            return Ok(());
        }
        let pre_ack = matches!(order.state, St::Submitting | St::UnknownReconciling);
        if target == St::Acknowledged
            || (matches!(target, St::PartiallyFilled | St::Filled) && pre_ack)
        {
            if pre_ack {
                order.acknowledge(state.exchange_order_id.as_deref(), now_ms)?;
            } else if order.state == St::CancelPending && target == St::Acknowledged {
                let back = if order.filled_base.is_zero() {
                    St::Acknowledged
                } else {
                    St::PartiallyFilled
                };
                order.transition(
                    back,
                    now_ms,
                    Some(state.reason.as_deref().unwrap_or("cancel rejected")),
                )?;
            }
            return Ok(());
        }
        if matches!(target, St::Canceled | St::Expired) {
            if order.filled_base >= order.quantity_base {
                return Ok(());
            }
            if orders::can_transition(order.state, target) {
                order.transition(target, now_ms, state.reason.as_deref())?;
            }
        }
        Ok(())
    }

    /// Creates reduce-only SL/TP children of `order` at `now_ms` in `uow`
    /// once a primary order is terminal with fills and its intent has a
    /// bracket (once per primary): a stop-market for the filled quantity
    /// and one limit per take-profit leg floored to the lot, all capped at
    /// the filled quantity. Children are GTC with a zero reservation.
    ///
    /// # Errors
    ///
    /// Storage failures.
    fn spawn_protection(
        &self,
        uow: &mut dyn UnitOfWork,
        order: &Order,
        now_ms: i64,
    ) -> PortResult<Vec<Order>> {
        if order.role != OrderRole::Primary
            || !(order.state.is_terminal() && order.filled_base > Decimal::ZERO)
        {
            return Ok(Vec::new());
        }
        let Some(stored) = uow
            .intents()
            .get(&order.intent_id)
            .filter(|s| !s.intent.request().bracket.is_empty())
        else {
            return Ok(Vec::new());
        };
        let existing = uow.orders().list(&OrderQuery {
            parent_order_id: Some(order.order_id.clone()),
            ..OrderQuery::default()
        });
        if !existing.is_empty() {
            return Ok(Vec::new());
        }
        let bracket = &stored.intent.request().bracket;
        let exit_side = order.side.opposite();
        let child = |role: OrderRole,
                     suffix: &str,
                     qty: Decimal,
                     order_type: OrderType,
                     limit: Option<Decimal>,
                     trigger: Option<Decimal>,
                     basis|
         -> PortResult<Order> {
            let mut item = Order::draft(
                NewOrder {
                    order_id: self.ids.new_id(),
                    intent_id: order.intent_id.clone(),
                    tenant_id: order.tenant_id.clone(),
                    account_id: order.account_id.clone(),
                    instrument_id: order.instrument_id.clone(),
                    client_order_id: format!("{}-{suffix}", order.client_order_id),
                    mode: order.mode,
                    role,
                    side: exit_side,
                    order_type,
                    time_in_force: TimeInForce::Gtc,
                    quantity_base: qty,
                    reduce_only: true,
                    limit_price: limit,
                    trigger_price: trigger,
                    trigger_basis: basis,
                    parent_order_id: Some(order.order_id.clone()),
                    strategy_version_id: order.strategy_version_id.clone(),
                    signal_id: order.signal_id.clone(),
                },
                now_ms,
            );
            item.transition(St::Validated, now_ms, None)?;
            item.transition(St::Reserved, now_ms, Some("protective order"))?;
            Ok(item)
        };
        let mut children = Vec::new();
        if let Some(stop) = &bracket.stop_loss {
            children.push(child(
                OrderRole::StopLoss,
                "sl",
                order.filled_base,
                OrderType::StopMarket,
                None,
                Some(stop.trigger),
                Some(stop.basis),
            )?);
        }
        let mut remaining = order.filled_base;
        // Without cached metadata, the precision of the order quantity
        // stands in for the lot.
        let lot_step = lock(&self.lots)
            .get(&order.instrument_id)
            .copied()
            .filter(|lot| !lot.is_zero())
            .unwrap_or_else(|| decimals::quantum(order.quantity_base));
        for (index, leg) in bracket.take_profit.iter().enumerate() {
            let qty =
                decimals::floor_to_step(order.filled_base * leg.fraction, lot_step)?.min(remaining);
            if qty <= Decimal::ZERO {
                continue;
            }
            remaining -= qty;
            children.push(child(
                OrderRole::TakeProfit,
                &format!("tp{}", index + 1),
                qty,
                OrderType::Limit,
                Some(leg.trigger),
                None,
                None,
            )?);
        }
        for item in &children {
            uow.orders().add(item.clone())?;
            uow.reservations().add(Reservation {
                reservation_id: self.ids.new_id(),
                tenant_id: item.tenant_id.clone(),
                account_id: item.account_id.clone(),
                intent_id: item.intent_id.clone(),
                order_id: item.order_id.clone(),
                amount: Decimal::ZERO,
                created_at_ms: now_ms,
                mode: item.mode,
            })?;
            uow.outbox()
                .add(&item.order_id, "submit", outbox_kind::SUBMIT, now_ms);
            self.audit_order(
                uow,
                item,
                "order.protection_created",
                payload([("parent_order_id", json!(order.order_id))]),
            );
        }
        Ok(children)
    }

    /// Runs follow-ups after a committed change of `changed`: dispatches
    /// new protective children (with inline dispatch) and, when a
    /// protective order fills, cancels its one-cancels-other siblings.
    ///
    /// # Errors
    ///
    /// Storage failures and broken invariants.
    fn after_change(&self, changed: &[Order]) -> PortResult<()> {
        for order in changed {
            if order.state == St::Reserved && self.settings.inline_dispatch {
                self.dispatch_order(&order.order_id)?;
            } else if matches!(order.role, OrderRole::StopLoss | OrderRole::TakeProfit)
                && order.state == St::Filled
                && let Some(parent) = &order.parent_order_id
            {
                let siblings = self.store.read(|uow| {
                    uow.orders()
                        .list(&OrderQuery {
                            parent_order_id: Some(parent.clone()),
                            ..OrderQuery::default()
                        })
                        .into_iter()
                        .filter(|s| s.order_id != order.order_id && !s.state.is_terminal())
                        .collect::<Vec<_>>()
                })?;
                for sibling in siblings {
                    self.cancel(&sibling.order_id, "system:oco")?;
                }
            }
        }
        Ok(())
    }

    // ------------------------------------------------------------------
    // Cancel and amend
    // ------------------------------------------------------------------

    /// Requests cancellation of `order_id` for `principal`; terminal and
    /// CANCEL_PENDING orders are left as they are. Returns the order after
    /// the venue response.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND`, or `ORDER_UNKNOWN` (retryable) while the submit outcome
    /// is being reconciled.
    pub fn cancel_order(&self, principal: &Principal, order_id: &str) -> PortResult<Order> {
        self.get_order(principal, order_id)?;
        self.cancel(order_id, &principal.actor())?;
        self.get_order(principal, order_id)
    }

    /// Cancels `order_id` on behalf of `actor`.
    ///
    /// A RESERVED order was never sent: it is canceled locally. A working
    /// order moves to CANCEL_PENDING before the venue call; a timeout
    /// queues a RECONCILE item, another venue error restores its working
    /// state, and a venue answer is applied with any missing fills.
    ///
    /// # Errors
    ///
    /// `ORDER_UNKNOWN` (retryable) while SUBMITTING or UNKNOWN_RECONCILING.
    fn cancel(&self, order_id: &str, actor: &str) -> PortResult<()> {
        let now = self.clock.now_ms();
        let pending = self.store.transact(|uow| {
            let Some(mut order) = uow
                .orders()
                .get(order_id)
                .filter(|o| !o.state.is_terminal() && o.state != St::CancelPending)
            else {
                return Ok(None);
            };
            if matches!(order.state, St::Submitting | St::UnknownReconciling) {
                return Err(ExecutionError::new(
                    ErrorCode::OrderUnknown,
                    "order outcome is being reconciled; cancel is not safe yet",
                )
                .retryable(true));
            }
            let version = order.version;
            if order.state == St::Reserved {
                order.transition(St::Canceled, now, Some("canceled before submit"))?;
                uow.orders().save(&order, version)?;
                uow.reservations().release_for_order(order_id, now);
                Self::finish_outbox(uow, order_id, outbox_status::DONE, None);
                self.audit_order(
                    uow,
                    &order,
                    "order.canceled",
                    payload([("actor", json!(actor)), ("sent", json!(false))]),
                );
                return Ok(Some((order, None, None)));
            }
            let previous = order.state;
            order.transition(St::CancelPending, now, Some(&format!("cancel by {actor}")))?;
            uow.orders().save(&order, version)?;
            let account = uow.accounts().get(&order.account_id);
            self.audit_order(
                uow,
                &order,
                "order.cancel_requested",
                payload([("actor", json!(actor))]),
            );
            Ok(Some((order, Some(previous), account)))
        })?;
        let Some((order, previous, account)) = pending else {
            return Ok(());
        };
        let Some(previous) = previous else {
            self.publish_order(&order);
            return Ok(());
        };
        let account = account.ok_or_else(|| internal("an order has its account"))?;
        self.publish_order(&order);
        let adapter = self.resolver.resolve(&account, order.mode);
        let state = match adapter.cancel_order(&order.account_id, &order.client_order_id) {
            Ok(state) => state,
            Err(err) if err.is_timeout() => {
                return self.store.transact(|uow| {
                    uow.outbox().add(
                        order_id,
                        &format!("cancel-{}", order.version),
                        outbox_kind::RECONCILE,
                        now,
                    );
                    Ok(())
                });
            }
            Err(err) => {
                return self.store.transact(|uow| {
                    if let Some(mut fresh) = uow
                        .orders()
                        .get(order_id)
                        .filter(|o| o.state == St::CancelPending)
                    {
                        let version = fresh.version;
                        let restored = if matches!(previous, St::Acknowledged | St::PartiallyFilled)
                        {
                            previous
                        } else {
                            St::Acknowledged
                        };
                        fresh.transition(
                            restored,
                            now,
                            Some(&format!("cancel failed: {}", err.message)),
                        )?;
                        uow.orders().save(&fresh, version)?;
                    }
                    Ok(())
                });
            }
        };
        let fills = if state.filled_base > order.filled_base {
            Self::fetch_fills(adapter.as_ref(), &order)
        } else {
            Vec::new()
        };
        self.apply_state(order_id, &state, &fills, false)
            .map(|_| ())
    }

    /// Amends working order `order_id` of `principal` to `limit_price`,
    /// `trigger_price` and `quantity_base` (each kept when `None`) after
    /// re-validation and risk; `expected_version` guards concurrent edits.
    ///
    /// Only ACKNOWLEDGED and PARTIALLY_FILLED orders on a venue that
    /// supports amend qualify; values are not rounded. The amended order is
    /// re-checked as a fresh draft, ignoring DUPLICATE-domain failures.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND`, `CONFLICT`, `UNSUPPORTED`, `MARKET_STALE`,
    /// `INVALID_TICK_SIZE`, `INVALID_LOT_SIZE` or the primary code of a
    /// failing risk check.
    pub fn amend_order(
        &self,
        principal: &Principal,
        order_id: &str,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
        expected_version: Option<u64>,
    ) -> PortResult<Order> {
        let order = self.get_order(principal, order_id)?;
        if expected_version.is_some_and(|v| v != order.version) {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                "order changed since it was displayed",
            )
            .with_detail("current_version", json!(order.version)));
        }
        if !matches!(order.state, St::Acknowledged | St::PartiallyFilled) {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                format!("cannot amend an order in {}", order.state),
            ));
        }
        let account = self.owned_account(principal, &order.account_id)?;
        let adapter = self.resolver.resolve(&account, order.mode);
        if !adapter.capabilities(&order.account_id)?.amend {
            return Err(ExecutionError::new(
                ErrorCode::Unsupported,
                "venue does not support amend",
            ));
        }
        let instrument = self.instrument(&order.instrument_id).ok_or_else(|| {
            ExecutionError::new(ErrorCode::MarketStale, "instrument metadata unavailable")
        })?;
        for price in [limit_price, trigger_price].into_iter().flatten() {
            if !equities::on_tick(price, &instrument) {
                return Err(ExecutionError::new(
                    ErrorCode::InvalidTickSize,
                    "price is not on the tick grid",
                ));
            }
        }
        if quantity_base.is_some_and(|q| !decimals::is_multiple(q, instrument.lot_size)) {
            return Err(ExecutionError::new(
                ErrorCode::InvalidLotSize,
                "quantity is not a multiple of the lot",
            ));
        }
        let stored = self
            .store
            .read(|uow| uow.intents().get(&order.intent_id))?
            .ok_or_else(|| internal("an order has its intent"))?;
        let mut draft = OrderIntentRequest {
            quantity_base: quantity_base
                .filter(|q| !q.is_zero())
                .unwrap_or(order.quantity_base),
            limit_price: limit_price.or(order.limit_price),
            trigger_price: trigger_price.or(order.trigger_price),
            reduce_only: order.reduce_only,
            preview_token: None,
            signal_id: None,
            bracket: Bracket::default(),
            ..stored.intent.request().clone()
        };
        if order.role != OrderRole::Primary {
            draft.side = order.side;
            draft.order_type = order.order_type;
            draft.position_effect = PositionEffect::Reduce;
            draft.time_in_force = order.time_in_force;
            draft.trigger_basis = None;
        }
        draft.validate()?;
        let (ctx, _) =
            self.build_context(principal, &account, &draft, Some(&instrument), None, None)?;
        let decision = self.gateway.evaluate(&ctx);
        let blocking = decision
            .failures()
            .iter()
            .any(|c| c.domain != RiskDomain::Duplicate);
        if blocking {
            return Err(
                ExecutionError::new(decision.primary_code(), "amendment rejected by risk")
                    .with_detail("risk", decision.to_contract()),
            );
        }
        let state = adapter.amend_order(
            &order.account_id,
            &order.client_order_id,
            limit_price,
            trigger_price,
            quantity_base,
        )?;
        let now = self.clock.now_ms();
        let actor = principal.actor();
        let fresh = self.store.transact(|uow| {
            let mut fresh = uow
                .orders()
                .get(order_id)
                .ok_or_else(|| internal("orders are never deleted"))?;
            let version = fresh.version;
            fresh.amend(now, limit_price, trigger_price, quantity_base)?;
            if let Some(id) = state.exchange_order_id.as_ref().filter(|id| !id.is_empty()) {
                fresh.exchange_order_id = Some(id.clone());
            }
            uow.orders().save(&fresh, version)?;
            self.audit_order(
                uow,
                &fresh,
                "order.amended",
                payload([
                    ("limit_price", json!(fmt_optional(limit_price))),
                    ("trigger_price", json!(fmt_optional(trigger_price))),
                    ("quantity_base", json!(fmt_optional(quantity_base))),
                    ("actor", json!(actor)),
                ]),
            );
            Ok(fresh)
        })?;
        self.publish_order(&fresh);
        Ok(fresh)
    }

    // ------------------------------------------------------------------
    // Close
    // ------------------------------------------------------------------

    /// Builds a reduce-only close of `fraction` of position `position_id`
    /// of `principal` as `order_type` (`limit_price` for limits) from
    /// `source`; it can never flip the position and nothing is submitted.
    ///
    /// Board-lot securities close whole lots first; a partial fraction is
    /// floored to the lot. Market closes are IOC; limit closes are DAY for
    /// securities and GTC otherwise.
    ///
    /// # Errors
    ///
    /// `NOT_FOUND`, `CONFLICT` (flat), `VALIDATION_FAILED`, `MARKET_STALE`
    /// (partial close without metadata) or `INVALID_LOT_SIZE`.
    pub fn close_request(
        &self,
        principal: &Principal,
        position_id: &str,
        fraction: Decimal,
        order_type: OrderType,
        limit_price: Option<Decimal>,
        source: IntentSource,
    ) -> PortResult<OrderIntentRequest> {
        if !(fraction > Decimal::ZERO && fraction <= Decimal::ONE) {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "fraction must be in (0, 1]",
            ));
        }
        if !matches!(order_type, OrderType::Market | OrderType::Limit) {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "close uses market or limit orders",
            ));
        }
        let pos = self
            .store
            .read(|uow| uow.positions().get_by_id(position_id))?
            .filter(|p| p.tenant_id == principal.tenant_id)
            .ok_or_else(|| ExecutionError::new(ErrorCode::NotFound, "position not found"))?;
        if pos.signed_qty.is_zero() {
            return Err(ExecutionError::new(ErrorCode::Conflict, "position is flat"));
        }
        let instrument = self.instrument(&pos.instrument_id);
        let security = equities::is_security(&pos.instrument_id);
        let mut qty = pos.quantity();
        if security {
            qty = security_close_qty(pos.quantity(), instrument.as_ref(), order_type)?;
        }
        if fraction < Decimal::ONE {
            let instrument = instrument.as_ref().ok_or_else(|| {
                ExecutionError::new(ErrorCode::MarketStale, "instrument metadata unavailable")
            })?;
            qty = decimals::floor_to_step(qty * fraction, instrument.lot_size)?;
            if qty <= Decimal::ZERO {
                return Err(ExecutionError::new(
                    ErrorCode::InvalidLotSize,
                    "fraction rounds to zero",
                ));
            }
        }
        let side = if pos.signed_qty > Decimal::ZERO {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        };
        let limit_tif = if security {
            TimeInForce::Day
        } else {
            TimeInForce::Gtc
        };
        let mut request = OrderIntentRequest::draft(
            &pos.account_id,
            &pos.instrument_id,
            side,
            order_type,
            qty,
            pos.mode,
            source,
        );
        request.position_effect = if qty == pos.quantity() {
            PositionEffect::Close
        } else {
            PositionEffect::Reduce
        };
        request.time_in_force = if order_type == OrderType::Limit {
            limit_tif
        } else {
            TimeInForce::Ioc
        };
        request.reduce_only = true;
        request.limit_price = limit_price;
        request.leverage = pos.leverage;
        request.checked()
    }

    // ------------------------------------------------------------------
    // Publishing and audit helpers
    // ------------------------------------------------------------------

    /// Audits `action` on `order` in `uow` as `system:oms` with `details`
    /// (the client order id and mode are added).
    fn audit_order(
        &self,
        uow: &mut dyn UnitOfWork,
        order: &Order,
        action: &str,
        details: serde_json::Map<String, Value>,
    ) {
        let mut body = payload([
            ("client_order_id", json!(order.client_order_id)),
            ("mode", json!(order.mode.as_str())),
        ]);
        body.extend(details);
        self.audit.record(
            uow,
            AuditEntry {
                tenant_id: &order.tenant_id,
                actor: "system:oms",
                action,
                entity_type: "order",
                entity_id: &order.order_id,
                account_id: Some(&order.account_id),
            },
            body,
        );
    }

    /// Publishes `order.updated` for `order`.
    fn publish_order(&self, order: &Order) {
        self.publisher.publish(
            &order.tenant_id,
            "order.updated",
            "orders",
            &order.to_contract(),
            Some(&order.account_id),
        );
    }

    /// Publishes `position.updated` (no mark, flagged stale) for the
    /// position of `order`.
    ///
    /// # Errors
    ///
    /// A storage failure.
    fn publish_position(&self, order: &Order) -> PortResult<()> {
        let pos = self.store.read(|uow| {
            uow.positions()
                .get(&order.account_id, &order.instrument_id, order.mode)
        })?;
        if let Some(pos) = pos {
            self.publisher.publish(
                &order.tenant_id,
                "position.updated",
                "positions",
                &pos.to_contract(None, self.clock.now_ms(), true),
                Some(&order.account_id),
            );
        }
        Ok(())
    }
}

/// Sizes a securities close of `held` shares with `instrument` as
/// `order_type`: board-lot markets close the whole lots of a mixed holding,
/// and an odd-lot holding closes only with a limit order.
///
/// # Errors
///
/// `VALIDATION_FAILED` for an odd-lot market close.
fn security_close_qty(
    held: Decimal,
    instrument: Option<&InstrumentMeta>,
    order_type: OrderType,
) -> PortResult<Decimal> {
    let lot = instrument.and_then(|i| i.board_lot);
    match (equities::lot_kind(held, lot), lot) {
        (LotKind::Mixed, Some(lot)) => decimals::floor_to_step(held, lot),
        (LotKind::Odd, _) if order_type == OrderType::Market => Err(ExecutionError::new(
            ErrorCode::ValidationFailed,
            "odd-lot positions close with a limit order (DAY)",
        )),
        _ => Ok(held),
    }
}

/// Describes how protective orders of `request` would be held with `caps`
/// (unknown counts as not native), as contract `ProtectionInfo`.
pub fn protection_info(caps: Option<&TradingCapabilities>, request: &OrderIntentRequest) -> Value {
    let native_sl = caps.is_some_and(|c| c.native_stop_loss);
    let native_tp = caps.is_some_and(|c| c.native_take_profit);
    let note = if request.bracket.is_empty() {
        "No protective orders requested."
    } else if native_sl && native_tp {
        "Stop-loss and take-profit are placed at the venue as reduce-only trigger orders after the entry fills."
    } else {
        "Protective orders are software-managed by Joseph and are not guaranteed; Auto-Live refuses this path."
    };
    json!({
        "native_stop_loss": native_sl,
        "native_take_profit": native_tp,
        "note": note,
    })
}

/// Fetches venue balances from `adapter` for LIVE risk checks on a venue
/// `account` in `mode` whose `caps` are AVAILABLE; `None` otherwise or on
/// failure (which keeps the margin check UNKNOWN).
fn venue_balances(
    adapter: &dyn TradingAdapter,
    account: &Account,
    mode: OrderMode,
    caps: Option<&TradingCapabilities>,
) -> Option<VenueAccountSnapshot> {
    if mode != OrderMode::Live
        || account.starting_equity.is_some()
        || caps.is_none_or(|c| c.status != TradingStatus::Available)
    {
        return None;
    }
    adapter.account_snapshot(&account.account_id).ok()
}

/// Returns a fresh idempotency key for server-generated intents.
pub fn server_key(prefix: &str) -> String {
    format!("{prefix}:{}", ids::uuid7(None))
}
