// SPDX-License-Identifier: MIT
//! Order aggregate with an explicit state machine.
//!
//! Invariants: a state change not listed in [`TRANSITIONS`] is refused with
//! `CONFLICT`; terminal states are absorbing; a fill is applied at most once
//! per venue fill id; the filled quantity never exceeds the order quantity.
//! Every mutation bumps [`Order::version`] for optimistic concurrency.

use std::collections::BTreeSet;

use rust_decimal::Decimal;
use serde_json::{Value, json};

use crate::decimals::{fmt, fmt_optional, py_add, py_div, py_mul};
use crate::enums::{
    OrderMode, OrderRole, OrderSide, OrderState, OrderType, PriceBasis, TimeInForce,
};
use crate::error::{ErrorCode, ExecutionError};

use OrderState as S;

/// Permitted transitions per state.
///
/// The happy path is DRAFT -> VALIDATED -> RESERVED -> SUBMITTING ->
/// ACKNOWLEDGED -> PARTIALLY_FILLED -> FILLED. An unknown submit outcome
/// goes to UNKNOWN_RECONCILING, from which reconciliation may resubmit
/// (SUBMITTING) or apply what the venue reports. CANCEL_PENDING returns to
/// ACKNOWLEDGED or PARTIALLY_FILLED when the venue refuses the cancel. The
/// self-loops on PARTIALLY_FILLED and CANCEL_PENDING admit further fills.
pub const TRANSITIONS: &[(OrderState, &[OrderState])] = &[
    (S::Draft, &[S::Validated, S::Rejected]),
    (S::Validated, &[S::Reserved, S::Rejected]),
    (S::Reserved, &[S::Submitting, S::Canceled, S::Failed]),
    (
        S::Submitting,
        &[
            S::Acknowledged,
            S::PartiallyFilled,
            S::Filled,
            S::Rejected,
            S::Failed,
            S::UnknownReconciling,
            S::Canceled,
            S::Expired,
        ],
    ),
    (
        S::UnknownReconciling,
        &[
            S::Submitting,
            S::Acknowledged,
            S::PartiallyFilled,
            S::Filled,
            S::Rejected,
            S::Canceled,
            S::Expired,
            S::Failed,
        ],
    ),
    (
        S::Acknowledged,
        &[
            S::PartiallyFilled,
            S::Filled,
            S::CancelPending,
            S::Canceled,
            S::Expired,
            S::Rejected,
        ],
    ),
    (
        S::PartiallyFilled,
        &[
            S::PartiallyFilled,
            S::Filled,
            S::CancelPending,
            S::Canceled,
            S::Expired,
        ],
    ),
    (
        S::CancelPending,
        &[
            S::CancelPending,
            S::Canceled,
            S::Filled,
            S::Acknowledged,
            S::PartiallyFilled,
            S::Expired,
        ],
    ),
    (S::Filled, &[]),
    (S::Rejected, &[]),
    (S::Canceled, &[]),
    (S::Expired, &[]),
    (S::Failed, &[]),
];

/// Returns the states reachable from `current` in one step.
pub fn targets(current: OrderState) -> &'static [OrderState] {
    TRANSITIONS
        .iter()
        .find(|(state, _)| *state == current)
        .map_or(&[], |(_, targets)| *targets)
}

/// Checks whether `current -> target` is legal; a state reaches itself
/// only where the table lists the self-loop.
pub fn can_transition(current: OrderState, target: OrderState) -> bool {
    targets(current).contains(&target)
}

/// Execution of (part of) an order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fill {
    /// Joseph fill id.
    pub fill_id: String,
    /// Order filled.
    pub order_id: String,
    /// Account.
    pub account_id: String,
    /// Instrument.
    pub instrument_id: String,
    /// Venue fill id (idempotency key per account).
    pub exchange_fill_id: String,
    /// Order side.
    pub side: OrderSide,
    /// Fill price.
    pub price: Decimal,
    /// Filled base quantity (positive).
    pub quantity_base: Decimal,
    /// Fee paid (positive) or rebate (negative) in quote currency.
    pub fee: Decimal,
    /// Fee currency.
    pub fee_asset: String,
    /// `maker` or `taker`.
    pub liquidity: String,
    /// Venue fill time, UTC epoch milliseconds.
    pub ts_ms: i64,
    /// Order mode.
    pub mode: OrderMode,
    /// PnL realized by this fill, net of its fee.
    pub realized_pnl: Decimal,
}

impl Fill {
    /// Serializes to the contract `Fill`.
    pub fn to_contract(&self) -> Value {
        json!({
            "fill_id": self.fill_id,
            "order_id": self.order_id,
            "account_id": self.account_id,
            "instrument_id": self.instrument_id,
            "exchange_fill_id": self.exchange_fill_id,
            "side": self.side.as_str(),
            "price": fmt(self.price),
            "quantity_base": fmt(self.quantity_base),
            "fee": fmt(self.fee),
            "fee_asset": self.fee_asset,
            "liquidity": self.liquidity,
            "ts_ms": self.ts_ms,
            "mode": self.mode.as_str(),
        })
    }
}

/// Mutable order aggregate; mutate only through its methods.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    /// Joseph order id.
    pub order_id: String,
    /// Originating intent.
    pub intent_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Account.
    pub account_id: String,
    /// Instrument.
    pub instrument_id: String,
    /// Venue client order id (unique per account).
    pub client_order_id: String,
    /// Order mode.
    pub mode: OrderMode,
    /// Role within the intent.
    pub role: OrderRole,
    /// Side.
    pub side: OrderSide,
    /// Type.
    pub order_type: OrderType,
    /// Time in force.
    pub time_in_force: TimeInForce,
    /// Order quantity in base units.
    pub quantity_base: Decimal,
    /// Reduce-only flag.
    pub reduce_only: bool,
    /// Current state.
    pub state: OrderState,
    /// Creation time, UTC epoch milliseconds.
    pub created_at_ms: i64,
    /// Last update time; never moves backwards.
    pub updated_at_ms: i64,
    /// Optimistic concurrency version (increments on mutation).
    pub version: u64,
    /// Cumulative filled quantity, at most `quantity_base`.
    pub filled_base: Decimal,
    /// Volume-weighted fill price (`None` before the first fill).
    pub avg_fill_price: Option<Decimal>,
    /// Limit price.
    pub limit_price: Option<Decimal>,
    /// Trigger price.
    pub trigger_price: Option<Decimal>,
    /// Trigger basis.
    pub trigger_basis: Option<PriceBasis>,
    /// Venue order id once acknowledged.
    pub exchange_order_id: Option<String>,
    /// Parent for bracket children.
    pub parent_order_id: Option<String>,
    /// Explanation of the current state.
    pub state_reason: Option<String>,
    /// Strategy version for strategy orders.
    pub strategy_version_id: Option<String>,
    /// Originating signal.
    pub signal_id: Option<String>,
    /// Number of venue submissions.
    pub submit_attempts: u32,
    /// True when automatic recovery stopped.
    pub manual_intervention: bool,
    /// Venue fill ids already applied (the fill idempotency set).
    pub fill_ids: BTreeSet<String>,
}

/// The identity, routing and economics of a new [`Order`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewOrder {
    /// Joseph order id.
    pub order_id: String,
    /// Originating intent.
    pub intent_id: String,
    /// Owning tenant.
    pub tenant_id: String,
    /// Account.
    pub account_id: String,
    /// Instrument.
    pub instrument_id: String,
    /// Venue client order id.
    pub client_order_id: String,
    /// Order mode.
    pub mode: OrderMode,
    /// Role within the intent.
    pub role: OrderRole,
    /// Side.
    pub side: OrderSide,
    /// Type.
    pub order_type: OrderType,
    /// Time in force.
    pub time_in_force: TimeInForce,
    /// Quantity in base units.
    pub quantity_base: Decimal,
    /// Reduce-only flag.
    pub reduce_only: bool,
    /// Limit price.
    pub limit_price: Option<Decimal>,
    /// Trigger price.
    pub trigger_price: Option<Decimal>,
    /// Trigger basis.
    pub trigger_basis: Option<PriceBasis>,
    /// Parent for bracket children.
    pub parent_order_id: Option<String>,
    /// Strategy version.
    pub strategy_version_id: Option<String>,
    /// Originating signal.
    pub signal_id: Option<String>,
}

impl Order {
    /// Creates a DRAFT order from `spec` at `now_ms`, version 0.
    pub fn draft(spec: NewOrder, now_ms: i64) -> Self {
        Self {
            order_id: spec.order_id,
            intent_id: spec.intent_id,
            tenant_id: spec.tenant_id,
            account_id: spec.account_id,
            instrument_id: spec.instrument_id,
            client_order_id: spec.client_order_id,
            mode: spec.mode,
            role: spec.role,
            side: spec.side,
            order_type: spec.order_type,
            time_in_force: spec.time_in_force,
            quantity_base: spec.quantity_base,
            reduce_only: spec.reduce_only,
            state: OrderState::Draft,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
            version: 0,
            filled_base: Decimal::ZERO,
            avg_fill_price: None,
            limit_price: spec.limit_price,
            trigger_price: spec.trigger_price,
            trigger_basis: spec.trigger_basis,
            exchange_order_id: None,
            parent_order_id: spec.parent_order_id,
            state_reason: None,
            strategy_version_id: spec.strategy_version_id,
            signal_id: spec.signal_id,
            submit_attempts: 0,
            manual_intervention: false,
            fill_ids: BTreeSet::new(),
        }
    }

    /// Returns the unfilled base quantity.
    pub fn remaining_base(&self) -> Decimal {
        self.quantity_base - self.filled_base
    }

    /// Moves to `target` at `now_ms` if the state machine allows it,
    /// storing `reason` (`None` keeps the previous reason).
    ///
    /// # Errors
    ///
    /// Returns the `CONFLICT` invalid-transition error, leaving the order
    /// unchanged, when the table does not allow it.
    pub fn transition(
        &mut self,
        target: OrderState,
        now_ms: i64,
        reason: Option<&str>,
    ) -> Result<(), ExecutionError> {
        if !can_transition(self.state, target) {
            return Err(ExecutionError::invalid_transition(
                self.state.as_str(),
                target.as_str(),
            ));
        }
        self.state = target;
        if let Some(reason) = reason {
            self.state_reason = Some(reason.to_owned());
        }
        self.touch(now_ms);
        Ok(())
    }

    /// Applies `fill` at `now_ms` idempotently and advances the fill state.
    ///
    /// A new fill updates the filled quantity and average price, then moves
    /// a live order to FILLED when complete, keeps CANCEL_PENDING while a
    /// cancel is pending, or else moves it to PARTIALLY_FILLED. Fills on
    /// terminal orders are recorded (venue truth) without changing the
    /// state. Returns false for a duplicate (nothing changes).
    ///
    /// # Errors
    ///
    /// `VALIDATION_FAILED` for a non-positive quantity or `CONFLICT` for an
    /// overfill (order unchanged); the invalid-transition `CONFLICT` for an
    /// order never submitted (the fill is already counted then).
    pub fn apply_fill(&mut self, fill: &Fill, now_ms: i64) -> Result<bool, ExecutionError> {
        if self.fill_ids.contains(&fill.exchange_fill_id) {
            return Ok(false);
        }
        if fill.quantity_base <= Decimal::ZERO {
            return Err(ExecutionError::new(
                ErrorCode::ValidationFailed,
                "fill quantity must be positive",
            ));
        }
        let new_filled = self.filled_base + fill.quantity_base;
        if new_filled > self.quantity_base {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                format!(
                    "overfill on {}: {} > {}",
                    self.order_id, new_filled, self.quantity_base
                ),
            ));
        }
        let previous_cost = py_mul(
            self.avg_fill_price.unwrap_or(Decimal::ZERO),
            self.filled_base,
        );
        self.avg_fill_price = Some(py_div(
            py_add(previous_cost, py_mul(fill.price, fill.quantity_base)),
            new_filled,
        ));
        self.filled_base = new_filled;
        self.fill_ids.insert(fill.exchange_fill_id.clone());
        if self.state.is_terminal() {
            self.state_reason = Some("fill received after terminal venue report".to_owned());
            self.touch(now_ms);
        } else {
            let target = if new_filled == self.quantity_base {
                S::Filled
            } else if self.state == S::CancelPending {
                S::CancelPending
            } else {
                S::PartiallyFilled
            };
            self.transition(target, now_ms, None)?;
        }
        Ok(true)
    }

    /// Records a venue acknowledgement with `exchange_order_id` at
    /// `now_ms`; only SUBMITTING and UNKNOWN_RECONCILING orders move to
    /// ACKNOWLEDGED, others only bump the version.
    ///
    /// # Errors
    ///
    /// Never in practice: both pre-ack states may move to ACKNOWLEDGED.
    pub fn acknowledge(
        &mut self,
        exchange_order_id: Option<&str>,
        now_ms: i64,
    ) -> Result<(), ExecutionError> {
        if let Some(id) = exchange_order_id.filter(|id| !id.is_empty()) {
            self.exchange_order_id = Some(id.to_owned());
        }
        if matches!(self.state, S::Submitting | S::UnknownReconciling) {
            self.transition(S::Acknowledged, now_ms, None)
        } else {
            self.touch(now_ms);
            Ok(())
        }
    }

    /// Applies a venue-confirmed amendment at `now_ms`: `limit_price`,
    /// `trigger_price` and `quantity_base` replace the current values when
    /// given.
    ///
    /// # Errors
    ///
    /// `CONFLICT` when the order is not working, `VALIDATION_FAILED` when
    /// the quantity would not exceed the filled quantity.
    pub fn amend(
        &mut self,
        now_ms: i64,
        limit_price: Option<Decimal>,
        trigger_price: Option<Decimal>,
        quantity_base: Option<Decimal>,
    ) -> Result<(), ExecutionError> {
        if !self.state.is_working() {
            return Err(ExecutionError::new(
                ErrorCode::Conflict,
                format!("cannot amend an order in {}", self.state),
            ));
        }
        if let Some(quantity) = quantity_base {
            if quantity <= self.filled_base {
                return Err(ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    "amended quantity must exceed the filled quantity",
                ));
            }
            self.quantity_base = quantity;
        }
        if limit_price.is_some() {
            self.limit_price = limit_price;
        }
        if trigger_price.is_some() {
            self.trigger_price = trigger_price;
        }
        self.touch(now_ms);
        Ok(())
    }

    /// Bumps the version and moves the update time to `now_ms` unless that
    /// is earlier.
    pub fn touch(&mut self, now_ms: i64) {
        self.version += 1;
        self.updated_at_ms = self.updated_at_ms.max(now_ms);
    }

    /// Serializes to the contract `Order`.
    pub fn to_contract(&self) -> Value {
        json!({
            "order_id": self.order_id,
            "intent_id": self.intent_id,
            "tenant_id": self.tenant_id,
            "account_id": self.account_id,
            "instrument_id": self.instrument_id,
            "client_order_id": self.client_order_id,
            "exchange_order_id": self.exchange_order_id,
            "parent_order_id": self.parent_order_id,
            "mode": self.mode.as_str(),
            "role": self.role.as_str(),
            "side": self.side.as_str(),
            "order_type": self.order_type.as_str(),
            "time_in_force": self.time_in_force.as_str(),
            "quantity_base": fmt(self.quantity_base),
            "filled_base": fmt(self.filled_base),
            "avg_fill_price": fmt_optional(self.avg_fill_price),
            "limit_price": fmt_optional(self.limit_price),
            "trigger_price": fmt_optional(self.trigger_price),
            "reduce_only": self.reduce_only,
            "state": self.state.as_str(),
            "state_reason": self.state_reason,
            "strategy_version_id": self.strategy_version_id,
            "signal_id": self.signal_id,
            "created_at_ms": self.created_at_ms,
            "updated_at_ms": self.updated_at_ms,
            "version": self.version,
        })
    }
}
