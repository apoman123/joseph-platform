// SPDX-License-Identifier: AGPL-3.0-only
//! Strategy signal intake: `ENTRY_CONFIRMED` signals from the Market service
//! become intents of every enabled deployment of the strategy version
//! (port of `oms/signal_intake.py`).
//!
//! Each (signal, deployment) pair uses the idempotency key
//! `signal:<signal_id>:<deployment_id>`, so redelivered signals replay the
//! recorded result and never create a second order.

use std::sync::Arc;

use joseph_execution_core::decimals::{floor_to_step, round_to_step};
use joseph_execution_core::domain::deployments::Deployment;
use joseph_execution_core::domain::identity::{Principal, SignalView};
use joseph_execution_core::domain::intents::{
    Bracket, OrderIntentRequest, StopLossSpec, TakeProfitSpec,
};
use joseph_execution_core::domain::market::InstrumentMeta;
use joseph_execution_core::enums::{
    DeploymentMode, DeploymentState, IntentSource, OrderSide, OrderType, PositionEffect,
    PriceBasis, TimeInForce,
};
use joseph_execution_core::error::{ErrorCode, ExecutionError};
use joseph_execution_core::oms::audit_log::{AuditEntry, AuditLog, payload};
use joseph_execution_core::oms::service::{Oms, SubmitResult};
use joseph_execution_core::oms::valuation::{quote_or_none, value_account};
use joseph_execution_core::ports::{Clock, IdGenerator, MarketData, PortResult, Store};
use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::storage::SqlStore;

/// User id of strategy intents.
pub const STRATEGY_USER: &str = "strategy-engine";

/// Summarizes `outcome` of `deployment` for the intake response.
fn summarize(deployment: &Deployment, outcome: &SubmitResult) -> Value {
    json!({
        "deployment_id": deployment.deployment_id,
        "intent_id": outcome.intent.intent_id(),
        "decision": outcome.decision.decision.as_str(),
        "order_ids": outcome.orders.iter().map(|o| o.order_id.clone()).collect::<Vec<_>>(),
        "replayed": outcome.replayed,
    })
}

/// Signal intake service.
pub struct SignalIntake {
    /// Storage.
    store: Arc<SqlStore>,
    /// OMS that receives the intents.
    oms: Arc<Oms<SqlStore>>,
    /// Market data for entry references and sizing.
    market: Arc<dyn MarketData>,
    /// Audit writer.
    audit: AuditLog,
    /// Time source.
    clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for SignalIntake {
    /// Writes the type name only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SignalIntake").finish_non_exhaustive()
    }
}

impl SignalIntake {
    /// Builds the service over `store` and `oms`, reading `market`, and
    /// auditing with `clock` and `ids`.
    pub fn new(
        store: Arc<SqlStore>,
        oms: Arc<Oms<SqlStore>>,
        market: Arc<dyn MarketData>,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
    ) -> Self {
        Self {
            audit: AuditLog::new(Arc::clone(&clock), ids),
            store,
            oms,
            market,
            clock,
        }
    }

    /// Ingests the contract `Signal` `body`; returns the per-deployment
    /// results. Failures of one deployment are audited as
    /// `signal.rejected` and reported, not raised.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for an invalid signal; storage failures.
    pub fn ingest(&self, body: &Value) -> PortResult<Value> {
        let signal = SignalView::from_contract(body)?;
        if signal.kind != "ENTRY_CONFIRMED" {
            return Ok(json!({
                "signal_id": signal.signal_id,
                "accepted": true,
                "results": [],
                "note": "non-entry signals create no orders",
            }));
        }
        let candidates: Vec<Deployment> = self
            .store
            .deployments_for_strategy(&signal.tenant_id, &signal.strategy_version_id)?
            .into_iter()
            .filter(|d| {
                d.state == DeploymentState::Enabled
                    || (d.mode == DeploymentMode::AutoLive
                        && d.state == DeploymentState::PendingConsent)
            })
            .collect();
        let principal = Principal::new(&signal.tenant_id, STRATEGY_USER);
        let mut results = Vec::new();
        for deployment in &candidates {
            let key = format!("signal:{}:{}", signal.signal_id, deployment.deployment_id);
            match self.submit(&principal, &signal, deployment, &key) {
                Ok(outcome) => results.push(summarize(deployment, &outcome)),
                Err(err) => {
                    self.store.transact(|uow| {
                        self.audit.record(
                            uow,
                            AuditEntry {
                                tenant_id: &signal.tenant_id,
                                actor: &format!("service:{STRATEGY_USER}"),
                                action: "signal.rejected",
                                entity_type: "signal",
                                entity_id: &signal.signal_id,
                                account_id: Some(&deployment.account_id),
                            },
                            payload([
                                ("deployment_id", json!(deployment.deployment_id)),
                                ("code", json!(err.code.as_str())),
                                ("reason", json!(err.message)),
                            ]),
                        );
                        Ok(())
                    })?;
                    results.push(json!({
                        "deployment_id": deployment.deployment_id,
                        "error": {"code": err.code.as_str(), "message": err.message},
                    }));
                }
            }
        }
        Ok(json!({
            "signal_id": signal.signal_id,
            "accepted": true,
            "results": results,
        }))
    }

    /// Replays or submits the intent of `signal` for `deployment` under
    /// `key`.
    ///
    /// # Errors
    ///
    /// Sizing and submission errors.
    fn submit(
        &self,
        principal: &Principal,
        signal: &SignalView,
        deployment: &Deployment,
        key: &str,
    ) -> PortResult<SubmitResult> {
        if let Some(existing) = self.oms.lookup(principal, key)? {
            return Ok(existing);
        }
        let request = self.build_request(signal, deployment)?;
        let age = (self.clock.now_ms() - signal.bar_close_ms).max(0);
        self.oms.submit_intent(
            principal,
            &request,
            key,
            Some(&deployment.deployment_id),
            Some(age),
        )
    }

    /// Builds the market IOC entry of `signal` for `deployment`, with the
    /// signal's stop and target as bracket legs.
    ///
    /// # Errors
    ///
    /// `MARKET_STALE` without metadata or an entry reference,
    /// `VALIDATION_FAILED` for a stop on the wrong side or a size below the
    /// minimum.
    fn build_request(
        &self,
        signal: &SignalView,
        deployment: &Deployment,
    ) -> PortResult<OrderIntentRequest> {
        let instrument = self
            .market
            .instrument(&signal.instrument_id)
            .ok()
            .flatten()
            .ok_or_else(|| {
                ExecutionError::new(ErrorCode::MarketStale, "instrument metadata unavailable")
            })?;
        let quote = quote_or_none(self.market.as_ref(), &signal.instrument_id);
        let entry = signal
            .entry_price
            .or_else(|| quote.as_ref().and_then(|q| q.reference_price()))
            .ok_or_else(|| ExecutionError::new(ErrorCode::MarketStale, "no entry reference"))?;
        let long = signal.direction == "LONG";
        if let Some(stop) = signal.stop_price
            && ((long && stop >= entry) || (!long && stop <= entry))
        {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "stop is on the wrong side of entry",
            ));
        }
        let quantity = self.size(deployment, &instrument, entry, signal.stop_price)?;
        let stop_loss = signal
            .stop_price
            .map(|stop| {
                round_to_step(stop, instrument.tick_size).map(|trigger| StopLossSpec {
                    trigger,
                    basis: PriceBasis::Mark,
                })
            })
            .transpose()?;
        let take_profit = signal
            .target_price
            .map(|target| {
                round_to_step(target, instrument.tick_size).map(|trigger| TakeProfitSpec {
                    trigger,
                    fraction: Decimal::ONE,
                })
            })
            .transpose()?
            .into_iter()
            .collect();
        let mut request = OrderIntentRequest::draft(
            &deployment.account_id,
            &signal.instrument_id,
            if long {
                OrderSide::Buy
            } else {
                OrderSide::Sell
            },
            OrderType::Market,
            quantity,
            deployment.mode.order_mode(),
            IntentSource::Strategy,
        );
        request.position_effect = PositionEffect::Open;
        request.time_in_force = TimeInForce::Ioc;
        request.leverage = Decimal::ONE;
        request.bracket = Bracket {
            stop_loss,
            take_profit,
        };
        request.strategy_version_id = Some(signal.strategy_version_id.clone());
        request.signal_id = Some(signal.signal_id.clone());
        request.checked()
    }

    /// Sizes the entry of `deployment` at `entry` (with `stop`) on
    /// `instrument`: a fixed quantity, or the configured percent of equity
    /// at risk; capped by `max_notional` and floored to the lot.
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` when the size cannot be computed or is below the
    /// minimum.
    fn size(
        &self,
        deployment: &Deployment,
        instrument: &InstrumentMeta,
        entry: Decimal,
        stop: Option<Decimal>,
    ) -> PortResult<Decimal> {
        let sizing = &deployment.sizing;
        let raw = if sizing.model == "FIXED_QTY" {
            sizing.fixed_qty.ok_or_else(|| {
                ExecutionError::new(ErrorCode::Internal, "FIXED_QTY sizing has a quantity")
            })?
        } else {
            let stop = stop.ok_or_else(|| {
                ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    "RISK_PCT sizing needs a stop price",
                )
            })?;
            let account = self
                .store
                .read(|uow| uow.accounts().get(&deployment.account_id))?
                .ok_or_else(|| {
                    ExecutionError::new(ErrorCode::Internal, "deployment account missing")
                })?;
            let pct = sizing.risk_pct.ok_or_else(|| {
                ExecutionError::new(ErrorCode::Internal, "RISK_PCT sizing has a percent")
            })?;
            let valuation = value_account(
                self.store.as_ref(),
                self.market.as_ref(),
                &account,
                deployment.mode.order_mode(),
                self.clock.now_ms(),
                60_000,
                None,
            )?;
            let equity = valuation.equity.ok_or_else(|| {
                ExecutionError::new(ErrorCode::ValidationFailed, "equity unknown; cannot size")
            })?;
            let risk_amount = equity * pct / Decimal::ONE_HUNDRED;
            let distance = (entry - stop).abs();
            if distance.is_zero() {
                return Err(ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    "stop equals entry",
                ));
            }
            risk_amount / distance
        };
        let unit = entry * instrument.contract_multiplier;
        if unit.is_zero() {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "entry reference is zero",
            ));
        }
        let cap = deployment.limits.max_notional / unit;
        let quantity = floor_to_step(raw.min(cap), instrument.lot_size)?;
        if quantity < instrument.min_qty || quantity <= Decimal::ZERO {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "position size is below the minimum",
            ));
        }
        Ok(quantity)
    }
}
