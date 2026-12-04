// SPDX-License-Identifier: AGPL-3.0-only
//! Inputs of a risk evaluation, gathered by the OMS before checks run.
//!
//! `None` means the value is unknown; checks then report UNKNOWN (or FAIL)
//! rather than assume a safe default.

use rust_decimal::Decimal;

use crate::domain::accounts::{Account, LiveArming, TradingCapabilities};
use crate::domain::deployments::Deployment;
use crate::domain::equities::{self, CashBalance};
use crate::domain::identity::Principal;
use crate::domain::intents::OrderIntentRequest;
use crate::domain::kill_switch::KillSwitch;
use crate::domain::market::{BookView, InstrumentMeta, MarketQuote, TradingSession};
use crate::domain::positions::Position;
use crate::enums::{HealthState, OrderSide};
use crate::risk::limits::RiskLimits;

/// Snapshot of everything the checks may consult.
#[derive(Debug, Clone)]
pub struct RiskContext {
    /// Normalized intent request.
    pub request: OrderIntentRequest,
    /// Caller.
    pub principal: Principal,
    /// Evaluation time, UTC epoch milliseconds.
    pub now_ms: i64,
    /// Effective account limits (clamped, in the account currency).
    pub limits: RiskLimits,
    /// Deployment-wide LIVE flag (`JOSEPH_LIVE_TRADING_ENABLED`).
    pub live_trading_enabled: bool,
    /// Platform-wide halt flag (`JOSEPH_EMERGENCY_HALT`).
    pub emergency_halt: bool,
    /// Target account (`None` if missing).
    pub account: Option<Account>,
    /// Negotiated adapter capabilities (`None` when unknown).
    pub capabilities: Option<TradingCapabilities>,
    /// Adapter/private stream health (`None` when unknown).
    pub adapter_health: Option<HealthState>,
    /// Instrument metadata.
    pub instrument: Option<InstrumentMeta>,
    /// Latest quote.
    pub quote: Option<MarketQuote>,
    /// Order book.
    pub book: Option<BookView>,
    /// Current position of the instrument in this mode.
    pub position: Option<Position>,
    /// Non-flat positions of the account in this mode.
    pub open_position_count: i64,
    /// Gross notional of the account's positions at marks.
    pub gross_notional: Option<Decimal>,
    /// Account equity.
    pub equity: Option<Decimal>,
    /// Free margin after positions and reservations.
    pub available_margin: Option<Decimal>,
    /// Realized PnL since 00:00 UTC (negative is a loss).
    pub daily_realized_pnl: Option<Decimal>,
    /// Unreconciled orders or unknown positions exist on the account.
    pub account_state_unknown: bool,
    /// Kill switches of the tenant, engaged or not.
    pub kill_switches: Vec<KillSwitch>,
    /// Deployment for STRATEGY intents.
    pub deployment: Option<Deployment>,
    /// Age of the originating signal in milliseconds.
    pub signal_age_ms: Option<i64>,
    /// Intents already created for the signal.
    pub signal_intents: i64,
    /// Working opening orders of the same strategy version and instrument.
    pub strategy_open_orders: i64,
    /// Venue rejects inside the reject window (capped at threshold + 1).
    pub recent_rejects: i64,
    /// Order notional at the reference price.
    pub notional: Option<Decimal>,
    /// Margin needed by the order.
    pub margin_required: Option<Decimal>,
    /// Estimated market-order slippage in percent.
    pub slippage_pct: Option<Decimal>,
    /// Exchange sessions around `now_ms` for securities.
    pub sessions: Option<Vec<TradingSession>>,
    /// Reference price of daily limits (securities).
    pub previous_close: Option<Decimal>,
    /// Cash buying power of the account (securities).
    pub cash: Option<CashBalance>,
    /// Estimated fee of the order.
    pub estimated_fee: Option<Decimal>,
    /// DAY market orders may queue for the next open while closed.
    pub queue_closed_market_orders: bool,
    /// Current LIVE arming of the account, `None` when never armed.
    pub live_arming: Option<LiveArming>,
}

impl RiskContext {
    /// Returns a context for `request` by `principal` at `now_ms` under
    /// `limits` with every optional input unknown, every flag off and every
    /// count zero; callers fill in what they know.
    pub fn new(
        request: OrderIntentRequest,
        principal: Principal,
        now_ms: i64,
        limits: RiskLimits,
    ) -> Self {
        Self {
            request,
            principal,
            now_ms,
            limits,
            live_trading_enabled: false,
            emergency_halt: false,
            account: None,
            capabilities: None,
            adapter_health: None,
            instrument: None,
            quote: None,
            book: None,
            position: None,
            open_position_count: 0,
            gross_notional: None,
            equity: None,
            available_margin: None,
            daily_realized_pnl: None,
            account_state_unknown: false,
            kill_switches: Vec::new(),
            deployment: None,
            signal_age_ms: None,
            signal_intents: 0,
            strategy_open_orders: 0,
            recent_rejects: 0,
            notional: None,
            margin_required: None,
            slippage_pct: None,
            sessions: None,
            previous_close: None,
            cash: None,
            estimated_fee: None,
            queue_closed_market_orders: false,
            live_arming: None,
        }
    }

    /// Whether the order is for an exchange-listed security.
    pub fn security(&self) -> bool {
        equities::is_security(&self.request.instrument_id)
    }

    /// Returns the long base quantity held (0 when flat, short or unknown).
    pub fn long_qty(&self) -> Decimal {
        match &self.position {
            Some(p) if p.signed_qty > Decimal::ZERO => p.signed_qty,
            _ => Decimal::ZERO,
        }
    }

    /// Whether the order can only reduce the current position: reduce-only,
    /// opposite to a known non-flat position, and no larger than it.
    pub fn risk_reducing(&self) -> bool {
        let req = &self.request;
        let Some(position) = self.position.as_ref().filter(|_| req.reduce_only) else {
            return false;
        };
        let qty = position.signed_qty;
        if qty.is_zero() {
            return false;
        }
        let opposite = if qty > Decimal::ZERO {
            OrderSide::Sell
        } else {
            OrderSide::Buy
        };
        req.side == opposite && req.quantity_base <= qty.abs()
    }
}
