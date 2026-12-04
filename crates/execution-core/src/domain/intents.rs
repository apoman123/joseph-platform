// SPDX-License-Identifier: AGPL-3.0-only
//! Order intents: the single entry point of every order path.
//!
//! Manual tickets, chart trades, strategy signals and emergency closes all
//! produce an immutable [`OrderIntent`] that must pass the Risk Gateway
//! before the OMS may create venue orders.

use rust_decimal::Decimal;
use serde_json::{Map, Value, json};

use crate::decimals::{fmt, fmt_optional};
use crate::domain::wire::{
    bool_field, decimal_field, optional_decimal, optional_i64, optional_string, string_field,
    truthy,
};
use crate::enums::{
    IntentSource, MarginMode, OrderMode, OrderSide, OrderType, PositionEffect, PriceBasis,
    TimeInForce,
};
use crate::error::{ErrorCode, ExecutionError};
use crate::ids;

/// A protective stop-loss leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StopLossSpec {
    /// Trigger price.
    pub trigger: Decimal,
    /// Price the trigger is compared with (mark or last).
    pub basis: PriceBasis,
}

/// A take-profit leg.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakeProfitSpec {
    /// Limit price of the take-profit order.
    pub trigger: Decimal,
    /// Fraction of the filled quantity (0 < f <= 1).
    pub fraction: Decimal,
}

/// Optional protective orders attached to an opening intent.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Bracket {
    /// Stop-loss leg, if any.
    pub stop_loss: Option<StopLossSpec>,
    /// Take-profit legs.
    pub take_profit: Vec<TakeProfitSpec>,
}

impl Bracket {
    /// Whether no protective leg is requested.
    pub fn is_empty(&self) -> bool {
        self.stop_loss.is_none() && self.take_profit.is_empty()
    }
}

/// A client-submitted (or strategy-generated) order draft.
///
/// [`OrderIntentRequest::validate`] checks the structural invariants that
/// Python checks in `__post_init__`; the Risk Gateway checks everything that
/// depends on state or market data.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderIntentRequest {
    /// Target account.
    pub account_id: String,
    /// Canonical instrument id.
    pub instrument_id: String,
    /// Buy or sell.
    pub side: OrderSide,
    /// Open, close or reduce.
    pub position_effect: PositionEffect,
    /// Order type.
    pub order_type: OrderType,
    /// Base-asset quantity (positive).
    pub quantity_base: Decimal,
    /// Time in force.
    pub time_in_force: TimeInForce,
    /// Venue reduce-only flag; required for close and reduce intents.
    pub reduce_only: bool,
    /// PAPER, SHADOW or LIVE.
    pub mode: OrderMode,
    /// Origin of the intent.
    pub source: IntentSource,
    /// Limit price; set exactly for limit and stop-limit orders.
    pub limit_price: Option<Decimal>,
    /// Trigger price; set exactly for stop orders.
    pub trigger_price: Option<Decimal>,
    /// Trigger basis for stop orders.
    pub trigger_basis: Option<PriceBasis>,
    /// Margin mode.
    pub margin_mode: MarginMode,
    /// Requested leverage (positive; 1 means unlevered).
    pub leverage: Decimal,
    /// Protective legs.
    pub bracket: Bracket,
    /// Strategy version; required for STRATEGY intents.
    pub strategy_version_id: Option<String>,
    /// Originating signal; required for STRATEGY intents.
    pub signal_id: Option<String>,
    /// Optional intent expiry, UTC epoch milliseconds.
    pub expires_at_ms: Option<i64>,
    /// Token from a preview binding these parameters.
    pub preview_token: Option<String>,
    /// Allow execution outside regular trading hours (securities only).
    pub outside_rth: bool,
}

impl OrderIntentRequest {
    /// Returns a request for `account_id` and `instrument_id` with `side`,
    /// `order_type`, `quantity_base`, `mode` and `source`, and the Python
    /// defaults otherwise (open, GTC, not reduce-only, isolated, 1x).
    ///
    /// The result is not validated; call [`Self::validate`].
    pub fn draft(
        account_id: &str,
        instrument_id: &str,
        side: OrderSide,
        order_type: OrderType,
        quantity_base: Decimal,
        mode: OrderMode,
        source: IntentSource,
    ) -> Self {
        Self {
            account_id: account_id.to_owned(),
            instrument_id: instrument_id.to_owned(),
            side,
            position_effect: PositionEffect::Open,
            order_type,
            quantity_base,
            time_in_force: TimeInForce::Gtc,
            reduce_only: false,
            mode,
            source,
            limit_price: None,
            trigger_price: None,
            trigger_basis: None,
            margin_mode: MarginMode::Isolated,
            leverage: Decimal::ONE,
            bracket: Bracket::default(),
            strategy_version_id: None,
            signal_id: None,
            expires_at_ms: None,
            preview_token: None,
            outside_rth: false,
        }
    }

    /// Validates the structural invariants of the request.
    ///
    /// # Errors
    ///
    /// Returns `VALIDATION_FAILED` listing every problem (joined with `; `,
    /// and as the `problems` detail).
    pub fn validate(&self) -> Result<(), ExecutionError> {
        let mut problems: Vec<&str> = Vec::new();
        if self.quantity_base <= Decimal::ZERO {
            problems.push("quantity_base must be positive");
        }
        let needs_limit = matches!(self.order_type, OrderType::Limit | OrderType::StopLimit);
        let needs_trigger = matches!(
            self.order_type,
            OrderType::StopMarket | OrderType::StopLimit
        );
        if needs_limit && self.limit_price.is_none() {
            problems.push("limit_price is required for limit orders");
        }
        if !needs_limit && self.limit_price.is_some() {
            problems.push("limit_price is only valid for limit orders");
        }
        if needs_trigger && self.trigger_price.is_none() {
            problems.push("trigger_price is required for stop orders");
        }
        if !needs_trigger && self.trigger_price.is_some() {
            problems.push("trigger_price is only valid for stop orders");
        }
        for price in [self.limit_price, self.trigger_price].into_iter().flatten() {
            if price <= Decimal::ZERO {
                problems.push("prices must be positive");
            }
        }
        if self.leverage <= Decimal::ZERO {
            problems.push("leverage must be positive");
        }
        if self.position_effect != PositionEffect::Open && !self.reduce_only {
            problems.push("close/reduce intents must be reduce_only");
        }
        let missing = |v: &Option<String>| v.as_deref().is_none_or(str::is_empty);
        if self.source == IntentSource::Strategy
            && (missing(&self.strategy_version_id) || missing(&self.signal_id))
        {
            problems.push("STRATEGY intents need strategy_version_id and signal_id");
        }
        let fractions: Decimal = self.bracket.take_profit.iter().map(|l| l.fraction).sum();
        if fractions > Decimal::ONE {
            problems.push("take_profit fractions exceed 1");
        }
        if problems.is_empty() {
            return Ok(());
        }
        Err(
            ExecutionError::new(ErrorCode::ValidationFailed, problems.join("; ")).with_detail(
                "problems",
                Value::Array(
                    problems
                        .iter()
                        .map(|p| Value::String((*p).to_owned()))
                        .collect(),
                ),
            ),
        )
    }

    /// Returns the validated request.
    ///
    /// # Errors
    ///
    /// Returns `VALIDATION_FAILED` from [`Self::validate`].
    pub fn checked(self) -> Result<Self, ExecutionError> {
        self.validate()?;
        Ok(self)
    }

    /// Whether the intent can only reduce exposure (reduce-only).
    pub const fn is_risk_reducing(&self) -> bool {
        self.reduce_only
    }

    /// Returns the limit price, else the trigger price; `None` for market.
    pub fn price_hint(&self) -> Option<Decimal> {
        self.limit_price.or(self.trigger_price)
    }

    /// Returns the request with `preview_token` cleared.
    #[must_use]
    pub fn without_token(&self) -> Self {
        Self {
            preview_token: None,
            ..self.clone()
        }
    }

    /// Hashes the request without the preview token (hex SHA-256 of the
    /// canonical contract body), to detect a reused idempotency key.
    pub fn body_hash(&self) -> String {
        let mut body = self.to_contract();
        if let Value::Object(map) = &mut body {
            map.remove("preview_token");
        }
        ids::sha256_hex(&ids::canonical_json(&body))
    }

    /// Serializes to the contract `OrderIntentRequest`.
    pub fn to_contract(&self) -> Value {
        let bracket = if self.bracket.is_empty() {
            Value::Null
        } else {
            let stop = self.bracket.stop_loss.as_ref().map_or(
                Value::Null,
                |s| json!({"trigger": fmt(s.trigger), "basis": s.basis.as_str()}),
            );
            let legs: Vec<Value> = self
                .bracket
                .take_profit
                .iter()
                .map(|l| json!({"trigger": fmt(l.trigger), "fraction": fmt(l.fraction)}))
                .collect();
            json!({"stop_loss": stop, "take_profit": legs})
        };
        let mut body = Map::new();
        body.insert("account_id".into(), json!(self.account_id));
        body.insert("instrument_id".into(), json!(self.instrument_id));
        body.insert("side".into(), json!(self.side.as_str()));
        body.insert(
            "position_effect".into(),
            json!(self.position_effect.as_str()),
        );
        body.insert("order_type".into(), json!(self.order_type.as_str()));
        body.insert("quantity_base".into(), json!(fmt(self.quantity_base)));
        body.insert("limit_price".into(), json!(fmt_optional(self.limit_price)));
        body.insert(
            "trigger_price".into(),
            json!(fmt_optional(self.trigger_price)),
        );
        body.insert(
            "trigger_basis".into(),
            json!(self.trigger_basis.map(PriceBasis::as_str)),
        );
        body.insert("time_in_force".into(), json!(self.time_in_force.as_str()));
        body.insert("reduce_only".into(), json!(self.reduce_only));
        body.insert("margin_mode".into(), json!(self.margin_mode.as_str()));
        body.insert("leverage".into(), json!(fmt(self.leverage)));
        body.insert("bracket".into(), bracket);
        body.insert("mode".into(), json!(self.mode.as_str()));
        body.insert("source".into(), json!(self.source.as_str()));
        body.insert(
            "strategy_version_id".into(),
            json!(self.strategy_version_id),
        );
        body.insert("signal_id".into(), json!(self.signal_id));
        body.insert("expires_at_ms".into(), json!(self.expires_at_ms));
        body.insert("preview_token".into(), json!(self.preview_token));
        if self.outside_rth {
            // Emitted only when set so body hashes and preview tokens of
            // requests without the flag are unchanged.
            body.insert("outside_rth".into(), json!(true));
        }
        Value::Object(body)
    }

    /// Builds a validated request from a contract-shaped `body`; optional
    /// fields fall back to the Python defaults.
    ///
    /// # Errors
    ///
    /// Returns `VALIDATION_FAILED` when a field is missing or invalid, or
    /// the request breaks an invariant.
    pub fn from_contract(body: &Value) -> Result<Self, ExecutionError> {
        Self::parse(body)
            .map_err(|err| {
                ExecutionError::new(
                    ErrorCode::ValidationFailed,
                    format!("invalid order intent: {}", err.message),
                )
            })?
            .checked()
    }

    /// Parses the fields of `body` without validating invariants.
    ///
    /// # Errors
    ///
    /// Returns `VALIDATION_FAILED` for a missing or malformed field.
    fn parse(body: &Value) -> Result<Self, ExecutionError> {
        let mut bracket = Bracket::default();
        if let Some(raw) = body.get("bracket").filter(|v| v.is_object()) {
            if let Some(stop) = raw.get("stop_loss").filter(|v| v.is_object()) {
                let basis = match stop.get("basis") {
                    None => PriceBasis::Mark,
                    Some(value) => string_field(value, "basis")?.parse()?,
                };
                bracket.stop_loss = Some(StopLossSpec {
                    trigger: decimal_field(stop, "trigger")?,
                    basis,
                });
            }
            if let Some(Value::Array(legs)) = raw.get("take_profit") {
                for leg in legs {
                    let fraction = match leg.get("fraction") {
                        None => Decimal::ONE,
                        Some(_) => decimal_field(leg, "fraction")?,
                    };
                    bracket.take_profit.push(TakeProfitSpec {
                        trigger: decimal_field(leg, "trigger")?,
                        fraction,
                    });
                }
            }
        }
        let text = |key: &str| -> Result<String, ExecutionError> {
            body.get(key)
                .ok_or_else(|| ExecutionError::new(ErrorCode::ValidationFailed, format!("'{key}'")))
                .and_then(|v| string_field(v, key))
        };
        let margin_mode = match optional_string(body, "margin_mode")? {
            Some(m) if !m.is_empty() => m.parse()?,
            _ => MarginMode::Isolated,
        };
        // Python: `to_decimal(leverage) if leverage else ONE`, so only a
        // falsy JSON value (null, "", 0, false) falls back to 1.
        let leverage = if body.get("leverage").is_none_or(|v| !truthy(v)) {
            Decimal::ONE
        } else {
            decimal_field(body, "leverage")?
        };
        Ok(Self {
            account_id: text("account_id")?,
            instrument_id: text("instrument_id")?,
            side: text("side")?.parse()?,
            position_effect: text("position_effect")?.parse()?,
            order_type: text("order_type")?.parse()?,
            quantity_base: decimal_field(body, "quantity_base")?,
            time_in_force: text("time_in_force")?.parse()?,
            reduce_only: bool_field(body, "reduce_only")?,
            mode: text("mode")?.parse()?,
            source: text("source")?.parse()?,
            limit_price: optional_decimal(body, "limit_price")?,
            trigger_price: optional_decimal(body, "trigger_price")?,
            trigger_basis: optional_string(body, "trigger_basis")?
                .map(|b| b.parse())
                .transpose()?,
            margin_mode,
            leverage,
            bracket,
            strategy_version_id: optional_string(body, "strategy_version_id")?,
            signal_id: optional_string(body, "signal_id")?,
            expires_at_ms: optional_i64(body, "expires_at_ms")?,
            preview_token: optional_string(body, "preview_token")?,
            outside_rth: match body.get("outside_rth") {
                None | Some(Value::Null) => false,
                Some(_) => bool_field(body, "outside_rth")?,
            },
        })
    }
}

/// An immutable, server-side order intent.
///
/// Fields are private: an intent never changes once the OMS created it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderIntent {
    /// UUIDv7 generated by the server.
    intent_id: String,
    /// Owning tenant.
    tenant_id: String,
    /// Acting user (or service principal).
    user_id: String,
    /// Client-supplied idempotency key, unique per tenant.
    idempotency_key: String,
    /// Venue client order id of the primary order.
    client_order_id: String,
    /// Creation time, UTC epoch milliseconds.
    created_at_ms: i64,
    /// The validated request.
    request: OrderIntentRequest,
    /// Deployment for STRATEGY intents, if any.
    deployment_id: Option<String>,
}

impl OrderIntent {
    /// Creates the intent `intent_id` of `tenant_id`/`user_id` for the
    /// validated `request` under `idempotency_key`, created at
    /// `created_at_ms` for `deployment_id`; the client order id derives
    /// from the intent id.
    ///
    /// # Errors
    ///
    /// Returns `VALIDATION_FAILED` when `request` breaks an invariant.
    pub fn new(
        intent_id: &str,
        tenant_id: &str,
        user_id: &str,
        idempotency_key: &str,
        created_at_ms: i64,
        request: OrderIntentRequest,
        deployment_id: Option<String>,
    ) -> Result<Self, ExecutionError> {
        request.validate()?;
        Ok(Self {
            intent_id: intent_id.to_owned(),
            tenant_id: tenant_id.to_owned(),
            user_id: user_id.to_owned(),
            idempotency_key: idempotency_key.to_owned(),
            client_order_id: ids::client_order_id(intent_id),
            created_at_ms,
            request,
            deployment_id,
        })
    }

    /// Returns the intent id.
    pub fn intent_id(&self) -> &str {
        &self.intent_id
    }

    /// Returns the owning tenant.
    pub fn tenant_id(&self) -> &str {
        &self.tenant_id
    }

    /// Returns the acting user.
    pub fn user_id(&self) -> &str {
        &self.user_id
    }

    /// Returns the idempotency key.
    pub fn idempotency_key(&self) -> &str {
        &self.idempotency_key
    }

    /// Returns the client order id of the primary order.
    pub fn client_order_id(&self) -> &str {
        &self.client_order_id
    }

    /// Returns the creation time.
    pub const fn created_at_ms(&self) -> i64 {
        self.created_at_ms
    }

    /// Returns the validated request.
    pub const fn request(&self) -> &OrderIntentRequest {
        &self.request
    }

    /// Returns the deployment of a STRATEGY intent, if any.
    pub fn deployment_id(&self) -> Option<&str> {
        self.deployment_id.as_deref()
    }

    /// Serializes to the contract `OrderIntent`.
    pub fn to_contract(&self) -> Value {
        json!({
            "intent_id": self.intent_id,
            "tenant_id": self.tenant_id,
            "user_id": self.user_id,
            "idempotency_key": self.idempotency_key,
            "client_order_id": self.client_order_id,
            "created_at_ms": self.created_at_ms,
            "request": self.request.to_contract(),
        })
    }
}
