// SPDX-License-Identifier: MIT
//! Individual pre-trade risk checks and the default pipeline.
//!
//! Each check is a pure function of a [`RiskContext`] returning one
//! [`RiskCheckResult`]. A missing input never yields PASS: the check returns
//! UNKNOWN (which blocks), FAIL, or SKIP where another check already covers
//! the gap. Many checks relax for risk-reducing orders so positions can
//! always be closed. Names, codes, messages and observed/limit texts match
//! Python `joseph_execution.risk.checks`.

use rust_decimal::Decimal;

use crate::decimals::{self, HUNDRED, fmt};
use crate::domain::equities::{self, LotKind};
use crate::domain::risk::RiskCheckResult;
use crate::enums::{
    AccountStatus, CheckOutcome as Outcome, DeploymentMode, DeploymentState, FeedState,
    HealthState, InstrumentStatus, IntentSource, OrderMode, OrderSide, OrderType,
    RiskDomain as Domain, TimeInForce, TradingStatus,
};
use crate::error::ErrorCode as Code;
use crate::risk::context::RiskContext;

/// A risk check function.
pub type Check = fn(&RiskContext) -> RiskCheckResult;

/// Formats a decimal for an observed or limit field.
fn dec(value: Decimal) -> Option<String> {
    Some(fmt(value))
}

/// Wraps text for an observed or limit field.
fn txt(value: impl Into<String>) -> Option<String> {
    Some(value.into())
}

/// Builds a result of `check` in `domain` with `outcome`, `message`,
/// failure `code` and the `observed` and `limit` texts.
fn result(
    check: &str,
    domain: Domain,
    outcome: Outcome,
    message: impl Into<String>,
    code: Option<Code>,
    observed: Option<String>,
    limit: Option<String>,
) -> RiskCheckResult {
    RiskCheckResult {
        check: check.to_owned(),
        domain,
        outcome,
        message: message.into(),
        code,
        observed,
        limit,
    }
}

/// Builds a result of `check` in `domain` with `outcome`, `message` and
/// failure `code`, without observed or limit values.
fn simple(
    check: &str,
    domain: Domain,
    outcome: Outcome,
    message: impl Into<String>,
    code: Option<Code>,
) -> RiskCheckResult {
    result(check, domain, outcome, message, code, None, None)
}

/// Returns WARN for a risk-reducing order in `ctx`, else `otherwise`.
fn warn_if_reducing(ctx: &RiskContext, otherwise: Outcome) -> Outcome {
    if ctx.risk_reducing() {
        Outcome::Warn
    } else {
        otherwise
    }
}

/// Checks the order mode against the account, the LIVE gates and consent.
///
/// Gates in order: known account; account modes include the order mode
/// (PAPER and SHADOW then pass); LIVE needs the global gate and AVAILABLE
/// capabilities; STRATEGY needs an ENABLED AUTO_LIVE deployment with valid
/// consent; manual orders need an ARMED account (risk-reducing ones WARN).
pub fn mode_allowed(ctx: &RiskContext) -> RiskCheckResult {
    let name = "mode.allowed";
    let req = &ctx.request;
    let Some(account) = &ctx.account else {
        return simple(
            name,
            Domain::Mode,
            Outcome::Unknown,
            "Account is unknown.",
            Some(Code::NotFound),
        );
    };
    if !account.modes.contains(&req.mode) {
        let modes: Vec<&str> = account.modes.iter().map(|m| m.as_str()).collect();
        return result(
            name,
            Domain::Mode,
            Outcome::Fail,
            format!("{} orders are not enabled for this account.", req.mode),
            Some(Code::TradeModeDisabled),
            txt(req.mode.as_str()),
            txt(modes.join(",")),
        );
    }
    if req.mode != OrderMode::Live {
        return simple(
            name,
            Domain::Mode,
            Outcome::Pass,
            format!("{} order; no real venue order is sent.", req.mode),
            None,
        );
    }
    if !ctx.live_trading_enabled {
        return simple(
            name,
            Domain::Mode,
            Outcome::Fail,
            "Live trading is disabled on this deployment.",
            Some(Code::LiveTradingDisabled),
        );
    }
    let caps = ctx.capabilities.as_ref();
    if caps.is_none_or(|c| c.status != TradingStatus::Available) {
        return result(
            name,
            Domain::Mode,
            Outcome::Fail,
            "The venue adapter cannot trade for this account.",
            Some(Code::TradeModeDisabled),
            caps.map(|c| c.status.as_str().to_owned()),
            txt("AVAILABLE"),
        );
    }
    if req.source == IntentSource::Strategy {
        let ok = ctx.deployment.as_ref().is_some_and(|dep| {
            dep.mode == DeploymentMode::AutoLive
                && dep.state == DeploymentState::Enabled
                && dep.consent_valid(&account.venue, ctx.now_ms)
        });
        if !ok {
            return simple(
                name,
                Domain::Mode,
                Outcome::Fail,
                "AUTO_LIVE needs an enabled deployment with valid consent.",
                Some(Code::TradeModeDisabled),
            );
        }
    }
    if req.source.is_manual() {
        let state = ctx
            .live_arming
            .as_ref()
            .map_or("NOT_ARMED", |a| a.state(account, ctx.now_ms));
        if state != "ARMED" {
            if ctx.risk_reducing() {
                return result(
                    name,
                    Domain::Mode,
                    Outcome::Warn,
                    "Live trading is not armed; risk-reducing order allowed.",
                    None,
                    txt(state),
                    None,
                );
            }
            return result(
                name,
                Domain::Mode,
                Outcome::Fail,
                "Live trading is not armed for this account; arm it with a step-up code first.",
                Some(Code::LiveNotArmed),
                txt(state),
                txt("ARMED"),
            );
        }
    }
    simple(
        name,
        Domain::Mode,
        Outcome::Pass,
        "Live trading is permitted for this scope.",
        None,
    )
}

/// Checks that the caller's tenant owns a usable account: FAIL when it is
/// missing, foreign, DISCONNECTED or PENDING_VERIFICATION.
pub fn identity_scope(ctx: &RiskContext) -> RiskCheckResult {
    let name = "identity.account_scope";
    let Some(account) = &ctx.account else {
        return simple(
            name,
            Domain::Identity,
            Outcome::Fail,
            "Account not found.",
            Some(Code::NotFound),
        );
    };
    if account.tenant_id != ctx.principal.tenant_id {
        return simple(
            name,
            Domain::Identity,
            Outcome::Fail,
            "Account belongs to another tenant.",
            Some(Code::Forbidden),
        );
    }
    if matches!(
        account.status,
        AccountStatus::Disconnected | AccountStatus::PendingVerification
    ) {
        return result(
            name,
            Domain::Identity,
            Outcome::Fail,
            format!("Account is {}.", account.status),
            Some(Code::AuthScopeMissing),
            txt(account.status.as_str()),
            None,
        );
    }
    simple(
        name,
        Domain::Identity,
        Outcome::Pass,
        "Account in scope.",
        None,
    )
}

/// Checks free margin for new exposure (SKIP for securities and
/// risk-reducing orders; UNKNOWN without margin figures).
pub fn account_margin(ctx: &RiskContext) -> RiskCheckResult {
    let name = "account.margin";
    if ctx.security() {
        return simple(
            name,
            Domain::Account,
            Outcome::Skip,
            "Securities are bought from cash (see account.cash).",
            None,
        );
    }
    if ctx.risk_reducing() {
        return simple(
            name,
            Domain::Account,
            Outcome::Skip,
            "Risk-reducing order needs no new margin.",
            None,
        );
    }
    let (Some(available), Some(required)) = (ctx.available_margin, ctx.margin_required) else {
        return simple(
            name,
            Domain::Account,
            Outcome::Unknown,
            "Free margin or required margin is unknown.",
            Some(Code::InsufficientMargin),
        );
    };
    if required > available {
        return result(
            name,
            Domain::Account,
            Outcome::Fail,
            "Not enough free margin.",
            Some(Code::InsufficientMargin),
            dec(required),
            dec(available),
        );
    }
    result(
        name,
        Domain::Account,
        Outcome::Pass,
        "Margin available.",
        None,
        dec(required),
        dec(available),
    )
}

/// Blocks new exposure while orders or positions are unreconciled
/// (WARN for risk-reducing orders).
pub fn account_state_known(ctx: &RiskContext) -> RiskCheckResult {
    let name = "account.state_known";
    if !ctx.account_state_unknown {
        return simple(
            name,
            Domain::Account,
            Outcome::Pass,
            "No unreconciled orders or positions.",
            None,
        );
    }
    if ctx.risk_reducing() {
        return simple(
            name,
            Domain::Account,
            Outcome::Warn,
            "Account is reconciling; reduce-only is allowed.",
            None,
        );
    }
    simple(
        name,
        Domain::Account,
        Outcome::Fail,
        "Unknown orders or positions are being reconciled.",
        Some(Code::PositionUnknown),
    )
}

/// Checks that the instrument is TRADING (UNKNOWN without metadata).
pub fn market_status(ctx: &RiskContext) -> RiskCheckResult {
    let name = "market.instrument_status";
    let Some(inst) = &ctx.instrument else {
        return simple(
            name,
            Domain::MarketStatus,
            Outcome::Unknown,
            "Instrument metadata unavailable.",
            Some(Code::VenueUnavailable),
        );
    };
    if inst.status != InstrumentStatus::Trading {
        return result(
            name,
            Domain::MarketStatus,
            Outcome::Fail,
            format!("Instrument is {}.", inst.status),
            Some(Code::VenueUnavailable),
            txt(inst.status.as_str()),
            txt("TRADING"),
        );
    }
    simple(
        name,
        Domain::MarketStatus,
        Outcome::Pass,
        "Instrument is trading.",
        None,
    )
}

/// Checks quote freshness and provenance: LIVE orders need LIVE data,
/// PAPER/SHADOW accept other feeds with a warning, risk-reducing orders
/// never fail it.
pub fn data_quote_fresh(ctx: &RiskContext) -> RiskCheckResult {
    let name = "data.quote_fresh";
    let reducing = ctx.risk_reducing();
    let Some(quote) = ctx.quote.as_ref().filter(|q| q.reference_price().is_some()) else {
        return simple(
            name,
            Domain::DataQuality,
            warn_if_reducing(ctx, Outcome::Unknown),
            "No usable mark/last price.",
            Some(Code::MarketStale),
        );
    };
    let age = quote.age_ms(ctx.now_ms);
    if age > ctx.limits.max_quote_age_ms
        || matches!(
            quote.feed_state,
            FeedState::Stale | FeedState::Unavailable | FeedState::Connecting | FeedState::Delayed
        )
    {
        return result(
            name,
            Domain::DataQuality,
            warn_if_reducing(ctx, Outcome::Fail),
            "Market data is stale.",
            Some(Code::MarketStale),
            txt(format!("{age}ms {}", quote.feed_state)),
            txt(format!("{}ms", ctx.limits.max_quote_age_ms)),
        );
    }
    if quote.feed_state == FeedState::Live {
        return result(
            name,
            Domain::DataQuality,
            Outcome::Pass,
            "Live market data.",
            None,
            txt(format!("{age}ms")),
            None,
        );
    }
    if ctx.request.mode == OrderMode::Live && !reducing {
        return result(
            name,
            Domain::DataQuality,
            Outcome::Fail,
            "Live orders need live market data.",
            Some(Code::MarketStale),
            txt(quote.feed_state.as_str()),
            txt("LIVE"),
        );
    }
    result(
        name,
        Domain::DataQuality,
        Outcome::Warn,
        format!("Using {} market data.", quote.feed_state),
        None,
        txt(quote.feed_state.as_str()),
        None,
    )
}

/// Checks lot size, minimum and maximum quantity.
pub fn size_quantity(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.quantity";
    let qty = ctx.request.quantity_base;
    let Some(inst) = &ctx.instrument else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Lot size unknown.",
            Some(Code::InvalidLotSize),
        );
    };
    if !decimals::is_multiple(qty, inst.lot_size) {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Quantity is not a multiple of the lot size.",
            Some(Code::InvalidLotSize),
            dec(qty),
            dec(inst.lot_size),
        );
    }
    if qty < inst.min_qty {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Quantity is below the minimum.",
            Some(Code::InvalidLotSize),
            dec(qty),
            dec(inst.min_qty),
        );
    }
    if let Some(max) = inst.max_qty.filter(|max| qty > *max) {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Quantity is above the maximum.",
            Some(Code::InvalidLotSize),
            dec(qty),
            dec(max),
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Pass,
        "Quantity is valid.",
        None,
        dec(qty),
        None,
    )
}

/// Checks that limit, trigger and bracket prices sit on the tick grid.
pub fn size_tick(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.tick";
    let req = &ctx.request;
    let mut prices: Vec<Decimal> = [req.limit_price, req.trigger_price]
        .into_iter()
        .flatten()
        .collect();
    if let Some(stop) = &req.bracket.stop_loss {
        prices.push(stop.trigger);
    }
    prices.extend(req.bracket.take_profit.iter().map(|l| l.trigger));
    if prices.is_empty() {
        return simple(
            name,
            Domain::Size,
            Outcome::Skip,
            "No price to check.",
            None,
        );
    }
    let Some(inst) = &ctx.instrument else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Tick size unknown.",
            Some(Code::InvalidTickSize),
        );
    };
    for price in prices {
        if !equities::on_tick(price, inst) {
            return result(
                name,
                Domain::Size,
                Outcome::Fail,
                "Price is not a multiple of the tick size.",
                Some(Code::InvalidTickSize),
                dec(price),
                dec(inst.tick_for(price)),
            );
        }
    }
    simple(
        name,
        Domain::Size,
        Outcome::Pass,
        "Prices on tick grid.",
        None,
    )
}

/// Checks the venue minimum notional (SKIP when none is published).
pub fn size_min_notional(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.min_notional";
    let Some(minimum) = ctx.instrument.as_ref().and_then(|i| i.min_notional) else {
        return simple(
            name,
            Domain::Size,
            Outcome::Skip,
            "No minimum notional published.",
            None,
        );
    };
    let Some(notional) = ctx.notional else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Notional unknown.",
            Some(Code::MinNotional),
        );
    };
    if notional < minimum && !ctx.risk_reducing() {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Order is below the minimum notional.",
            Some(Code::MinNotional),
            dec(notional),
            dec(minimum),
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Pass,
        "Notional valid.",
        None,
        dec(notional),
        dec(minimum),
    )
}

/// Checks leverage against the lowest of the account, instrument and
/// deployment caps.
pub fn size_leverage(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.leverage";
    let mut cap = ctx.limits.max_leverage;
    if let Some(max) = ctx.instrument.as_ref().and_then(|i| i.max_leverage) {
        cap = cap.min(max);
    }
    if let Some(dep) = &ctx.deployment {
        cap = cap.min(dep.limits.max_leverage);
    }
    let leverage = ctx.request.leverage;
    if leverage > cap {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Leverage exceeds the allowed maximum.",
            Some(Code::RiskLimit),
            dec(leverage),
            dec(cap),
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Pass,
        "Leverage within limits.",
        None,
        dec(leverage),
        dec(cap),
    )
}

/// Checks that the limit (else trigger) price is within the deviation
/// band around the reference price.
pub fn size_price_band(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.price_band";
    let Some(price) = ctx.request.price_hint() else {
        return simple(name, Domain::Size, Outcome::Skip, "Market order.", None);
    };
    let Some(reference) = ctx.quote.as_ref().and_then(|q| q.reference_price()) else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "No reference price for the price band.",
            Some(Code::RiskLimit),
        );
    };
    let deviation = (price - reference).abs() / reference * HUNDRED;
    if deviation > ctx.limits.max_price_deviation_pct {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Price is too far from the mark.",
            Some(Code::RiskLimit),
            dec(deviation),
            dec(ctx.limits.max_price_deviation_pct),
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Pass,
        "Price within band.",
        None,
        dec(deviation),
        None,
    )
}

/// Checks the order type and time in force against capabilities, and that
/// a reduce-only order can be marked reduce-only (except a sell on a
/// long-only securities account).
pub fn size_order_type(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.order_type";
    let req = &ctx.request;
    let Some(caps) = &ctx.capabilities else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Capabilities unknown.",
            Some(Code::UnsupportedOrderType),
        );
    };
    if !caps.order_types.contains(&req.order_type) {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "The venue does not support this order type.",
            Some(Code::UnsupportedOrderType),
            txt(req.order_type.as_str()),
            None,
        );
    }
    if !caps.time_in_force.contains(&req.time_in_force) {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "The venue does not support this time in force.",
            Some(Code::UnsupportedOrderType),
            txt(req.time_in_force.as_str()),
            None,
        );
    }
    let long_only_sell = ctx.security() && !caps.short_selling && req.side == OrderSide::Sell;
    if req.reduce_only && !caps.native_reduce_only && !long_only_sell {
        return simple(
            name,
            Domain::Size,
            Outcome::Fail,
            "The venue has no native reduce-only.",
            Some(Code::UnsupportedOrderType),
        );
    }
    simple(
        name,
        Domain::Size,
        Outcome::Pass,
        "Order type supported.",
        None,
    )
}

/// Ensures reduce-only orders cannot flip or open a position.
pub fn size_reduce_only(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.reduce_only";
    let req = &ctx.request;
    if !req.reduce_only {
        return simple(name, Domain::Size, Outcome::Skip, "Opening order.", None);
    }
    if ctx.risk_reducing() {
        return simple(
            name,
            Domain::Size,
            Outcome::Pass,
            "Reduce-only order cannot exceed the position.",
            None,
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Fail,
        "Reduce-only order exceeds or opposes the position.",
        Some(Code::ValidationFailed),
        dec(req.quantity_base),
        ctx.position.as_ref().and_then(|p| dec(p.quantity())),
    )
}

/// Checks gross, position, deployment and open-position limits, in that
/// order (SKIP for risk-reducing orders).
pub fn exposure_limits(ctx: &RiskContext) -> RiskCheckResult {
    let name = "exposure.notional";
    if ctx.risk_reducing() {
        return simple(
            name,
            Domain::Exposure,
            Outcome::Skip,
            "Risk-reducing order.",
            None,
        );
    }
    let (Some(notional), Some(gross_now)) = (ctx.notional, ctx.gross_notional) else {
        return simple(
            name,
            Domain::Exposure,
            Outcome::Unknown,
            "Exposure cannot be computed.",
            Some(Code::RiskLimit),
        );
    };
    let limits = &ctx.limits;
    let gross = gross_now + notional;
    if gross > limits.max_account_notional {
        return result(
            name,
            Domain::Exposure,
            Outcome::Fail,
            "Account notional limit exceeded.",
            Some(Code::RiskLimit),
            dec(gross),
            dec(limits.max_account_notional),
        );
    }
    // Without a reference price the position counts as zero here; such an
    // order (not risk-reducing) is already UNKNOWN in data_quote_fresh.
    let reference = ctx.quote.as_ref().and_then(|q| q.reference_price());
    let current = match (&ctx.position, reference) {
        (Some(p), Some(r)) => p.quantity() * r,
        _ => Decimal::ZERO,
    };
    if current + notional > limits.max_position_notional {
        return result(
            name,
            Domain::Exposure,
            Outcome::Fail,
            "Position notional limit exceeded.",
            Some(Code::RiskLimit),
            dec(current + notional),
            dec(limits.max_position_notional),
        );
    }
    let opens_new = ctx.position.as_ref().is_none_or(|p| p.signed_qty.is_zero());
    let mut max_open = limits.max_open_positions;
    if let Some(dep) = &ctx.deployment {
        max_open = max_open.min(dep.limits.max_open_positions);
        if notional > dep.limits.max_notional {
            return result(
                name,
                Domain::Exposure,
                Outcome::Fail,
                "Deployment notional limit exceeded.",
                Some(Code::RiskLimit),
                dec(notional),
                dec(dep.limits.max_notional),
            );
        }
    }
    if opens_new && ctx.open_position_count + 1 > max_open {
        return result(
            name,
            Domain::Exposure,
            Outcome::Fail,
            "Too many open positions.",
            Some(Code::RiskLimit),
            txt((ctx.open_position_count + 1).to_string()),
            txt(max_open.to_string()),
        );
    }
    result(
        name,
        Domain::Exposure,
        Outcome::Pass,
        "Exposure within limits.",
        None,
        dec(gross),
        dec(limits.max_account_notional),
    )
}

/// Pauses new exposure once the realized loss since 00:00 UTC reaches the
/// lower of the account and deployment limits.
pub fn exposure_daily_loss(ctx: &RiskContext) -> RiskCheckResult {
    let name = "exposure.daily_loss";
    if ctx.risk_reducing() {
        return simple(
            name,
            Domain::Exposure,
            Outcome::Skip,
            "Risk-reducing order.",
            None,
        );
    }
    let Some(pnl) = ctx.daily_realized_pnl else {
        return simple(
            name,
            Domain::Exposure,
            Outcome::Unknown,
            "Daily PnL unknown.",
            Some(Code::RiskLimit),
        );
    };
    let mut limit = ctx.limits.max_daily_loss;
    if let Some(dep) = &ctx.deployment {
        limit = limit.min(dep.limits.max_daily_loss);
    }
    if -pnl >= limit {
        return result(
            name,
            Domain::Exposure,
            Outcome::Fail,
            "Daily loss limit reached; new exposure paused.",
            Some(Code::RiskLimit),
            dec(-pnl),
            dec(limit),
        );
    }
    result(
        name,
        Domain::Exposure,
        Outcome::Pass,
        "Daily loss within limit.",
        None,
        dec(-pnl),
        dec(limit),
    )
}

/// Checks the bid/ask spread.
pub fn liquidity_spread(ctx: &RiskContext) -> RiskCheckResult {
    let name = "liquidity.spread";
    let Some(spread) = ctx.quote.as_ref().and_then(|q| q.spread_pct()) else {
        return simple(
            name,
            Domain::Liquidity,
            warn_if_reducing(ctx, Outcome::Unknown),
            "Spread unknown.",
            Some(Code::MarketStale),
        );
    };
    if spread > ctx.limits.max_spread_pct && !ctx.risk_reducing() {
        return result(
            name,
            Domain::Liquidity,
            Outcome::Fail,
            "Spread is too wide.",
            Some(Code::RiskLimit),
            dec(spread),
            dec(ctx.limits.max_spread_pct),
        );
    }
    result(
        name,
        Domain::Liquidity,
        Outcome::Pass,
        "Spread acceptable.",
        None,
        dec(spread),
        dec(ctx.limits.max_spread_pct),
    )
}

/// Checks estimated slippage of market orders from a fresh book.
pub fn liquidity_slippage(ctx: &RiskContext) -> RiskCheckResult {
    let name = "liquidity.slippage";
    if ctx.request.order_type != OrderType::Market {
        return simple(
            name,
            Domain::Liquidity,
            Outcome::Skip,
            "Resting order; no taker slippage estimate.",
            None,
        );
    }
    let reducing = ctx.risk_reducing();
    let fresh = ctx
        .book
        .as_ref()
        .is_some_and(|b| !b.stale && ctx.now_ms - b.as_of_ms <= ctx.limits.max_book_age_ms);
    if !fresh {
        return simple(
            name,
            Domain::Liquidity,
            warn_if_reducing(ctx, Outcome::Fail),
            "Order book is missing or stale.",
            Some(Code::MarketStale),
        );
    }
    let Some(slippage) = ctx.slippage_pct else {
        return simple(
            name,
            Domain::Liquidity,
            warn_if_reducing(ctx, Outcome::Fail),
            "Book depth is insufficient for this size.",
            Some(Code::RiskLimit),
        );
    };
    if slippage > ctx.limits.max_slippage_pct && !reducing {
        return result(
            name,
            Domain::Liquidity,
            Outcome::Fail,
            "Estimated slippage too high.",
            Some(Code::RiskLimit),
            dec(slippage),
            dec(ctx.limits.max_slippage_pct),
        );
    }
    result(
        name,
        Domain::Liquidity,
        Outcome::Pass,
        "Slippage acceptable.",
        None,
        dec(slippage),
        dec(ctx.limits.max_slippage_pct),
    )
}

/// Checks deployment, instrument allow-list and signal age of STRATEGY
/// orders.
pub fn decision_quality(ctx: &RiskContext) -> RiskCheckResult {
    let name = "decision.strategy";
    let req = &ctx.request;
    if req.source != IntentSource::Strategy {
        return simple(
            name,
            Domain::DecisionQuality,
            Outcome::Skip,
            "Manual order.",
            None,
        );
    }
    let Some(dep) = ctx.deployment.as_ref().filter(|d| {
        matches!(
            d.state,
            DeploymentState::Enabled | DeploymentState::PendingConsent
        )
    }) else {
        return simple(
            name,
            Domain::DecisionQuality,
            Outcome::Fail,
            "No enabled deployment for this strategy version.",
            Some(Code::TradeModeDisabled),
        );
    };
    if Some(dep.strategy_version_id.as_str()) != req.strategy_version_id.as_deref() {
        return simple(
            name,
            Domain::DecisionQuality,
            Outcome::Fail,
            "Deployment is bound to another strategy version.",
            Some(Code::TradeModeDisabled),
        );
    }
    if dep.mode.order_mode() != req.mode {
        return simple(
            name,
            Domain::DecisionQuality,
            Outcome::Fail,
            "Order mode does not match the deployment.",
            Some(Code::TradeModeDisabled),
        );
    }
    let allowed = &dep.limits.allowed_instruments;
    if (!allowed.is_empty() || dep.mode == DeploymentMode::AutoLive)
        && !allowed.contains(&req.instrument_id)
    {
        return result(
            name,
            Domain::DecisionQuality,
            Outcome::Fail,
            "Instrument is not allowed by the deployment.",
            Some(Code::RiskLimit),
            txt(req.instrument_id.clone()),
            None,
        );
    }
    let Some(age) = ctx.signal_age_ms else {
        return simple(
            name,
            Domain::DecisionQuality,
            Outcome::Unknown,
            "Signal age unknown.",
            Some(Code::RiskLimit),
        );
    };
    if age > ctx.limits.max_signal_age_ms {
        return result(
            name,
            Domain::DecisionQuality,
            Outcome::Fail,
            "Signal is too old.",
            Some(Code::RiskLimit),
            txt(format!("{age}ms")),
            txt(format!("{}ms", ctx.limits.max_signal_age_ms)),
        );
    }
    simple(
        name,
        Domain::DecisionQuality,
        Outcome::Pass,
        "Strategy deployment and signal valid.",
        None,
    )
}

/// Blocks a second intent per signal and concurrent strategy orders.
pub fn duplicate_guard(ctx: &RiskContext) -> RiskCheckResult {
    let name = "duplicate.guard";
    let req = &ctx.request;
    if req.signal_id.is_some() && ctx.signal_intents > 0 {
        return result(
            name,
            Domain::Duplicate,
            Outcome::Fail,
            "An intent already exists for this signal.",
            Some(Code::DuplicateIntent),
            txt(ctx.signal_intents.to_string()),
            txt("0"),
        );
    }
    if req.source == IntentSource::Strategy && ctx.strategy_open_orders > 0 {
        return result(
            name,
            Domain::Duplicate,
            Outcome::Fail,
            "The strategy already has a working order here.",
            Some(Code::DuplicateIntent),
            txt(ctx.strategy_open_orders.to_string()),
            txt("0"),
        );
    }
    simple(
        name,
        Domain::Duplicate,
        Outcome::Pass,
        "No duplicate.",
        None,
    )
}

/// Checks adapter health and reject spikes.
pub fn connectivity(ctx: &RiskContext) -> RiskCheckResult {
    let name = "connectivity.adapter";
    let Some(health) = ctx.adapter_health else {
        return simple(
            name,
            Domain::Connectivity,
            Outcome::Unknown,
            "Adapter health unknown.",
            Some(Code::VenueUnavailable),
        );
    };
    if matches!(health, HealthState::Unavailable | HealthState::Stale) {
        return result(
            name,
            Domain::Connectivity,
            Outcome::Fail,
            "Venue connection is down.",
            Some(Code::VenueUnavailable),
            txt(health.as_str()),
            None,
        );
    }
    if ctx.recent_rejects >= ctx.limits.reject_spike_threshold {
        return result(
            name,
            Domain::Connectivity,
            Outcome::Fail,
            "Venue reject spike; trading paused.",
            Some(Code::VenueUnavailable),
            txt(ctx.recent_rejects.to_string()),
            txt(ctx.limits.reject_spike_threshold.to_string()),
        );
    }
    if health == HealthState::Degraded {
        let live = ctx.request.mode == OrderMode::Live;
        let outcome = if live && !ctx.risk_reducing() {
            Outcome::Fail
        } else {
            Outcome::Warn
        };
        return simple(
            name,
            Domain::Connectivity,
            outcome,
            "Venue connection degraded.",
            Some(Code::VenueUnavailable),
        );
    }
    simple(
        name,
        Domain::Connectivity,
        Outcome::Pass,
        "Venue connection healthy.",
        None,
    )
}

/// Blocks new exposure under an engaged kill switch or the platform halt;
/// risk-reducing orders pass with a warning.
pub fn kill_switch_guard(ctx: &RiskContext) -> RiskCheckResult {
    let name = "kill_switch.engaged";
    let req = &ctx.request;
    let engaged: Vec<&str> = if ctx.emergency_halt {
        vec!["PLATFORM_HALT"]
    } else {
        ctx.kill_switches
            .iter()
            .filter(|s| s.applies_to(&req.account_id, req.strategy_version_id.as_deref()))
            .map(|s| s.scope.as_str())
            .collect()
    };
    if engaged.is_empty() {
        return simple(
            name,
            Domain::KillSwitch,
            Outcome::Pass,
            "No kill switch engaged.",
            None,
        );
    }
    if ctx.risk_reducing() {
        return result(
            name,
            Domain::KillSwitch,
            Outcome::Warn,
            "Kill switch engaged; risk-reducing order allowed.",
            None,
            txt(engaged.join(",")),
            None,
        );
    }
    result(
        name,
        Domain::KillSwitch,
        Outcome::Fail,
        "Kill switch engaged; new exposure is blocked.",
        Some(Code::KillSwitchEngaged),
        txt(engaged.join(",")),
        None,
    )
}

/// Requires a venue-native stop-loss for automated LIVE orders; other
/// orders with protective legs WARN when the legs are software-managed.
pub fn protection(ctx: &RiskContext) -> RiskCheckResult {
    let name = "protection.stop_loss";
    let req = &ctx.request;
    let native_sl = ctx
        .capabilities
        .as_ref()
        .is_some_and(|c| c.native_stop_loss);
    if req.mode == OrderMode::Live && req.source == IntentSource::Strategy {
        if !native_sl {
            return simple(
                name,
                Domain::Protection,
                Outcome::Fail,
                "Auto-live requires venue-native stop-loss.",
                Some(Code::Unsupported),
            );
        }
        if req.bracket.stop_loss.is_none() {
            return simple(
                name,
                Domain::Protection,
                Outcome::Fail,
                "Auto-live orders must carry a stop-loss.",
                Some(Code::ValidationFailed),
            );
        }
        return simple(
            name,
            Domain::Protection,
            Outcome::Pass,
            "Venue-native stop-loss attached.",
            None,
        );
    }
    if req.bracket.is_empty() {
        return simple(
            name,
            Domain::Protection,
            Outcome::Skip,
            "No protective orders requested.",
            None,
        );
    }
    if native_sl {
        return simple(
            name,
            Domain::Protection,
            Outcome::Pass,
            "Protective orders are venue-held.",
            None,
        );
    }
    simple(
        name,
        Domain::Protection,
        Outcome::Warn,
        "Protective orders are software-managed and not guaranteed.",
        None,
    )
}

/// Checks that the account may trade the instrument's venue
/// ([`equities::route`] and the adapter's tradable exchanges).
pub fn routing_venue(ctx: &RiskContext) -> RiskCheckResult {
    let name = "routing.venue";
    let req = &ctx.request;
    let Some(account) = &ctx.account else {
        return simple(
            name,
            Domain::Account,
            Outcome::Unknown,
            "Account is unknown.",
            Some(Code::NotFound),
        );
    };
    let verdict = equities::route(
        &account.venue,
        account.is_paper,
        &account.currency,
        &req.instrument_id,
    );
    if !verdict.allowed {
        return result(
            name,
            Domain::Account,
            Outcome::Fail,
            verdict.message,
            Some(Code::Unsupported),
            txt(req.instrument_id.clone()),
            txt(account.venue.clone()),
        );
    }
    let venue = equities::parse_instrument_id(&req.instrument_id).venue;
    if let Some(caps) = &ctx.capabilities
        && equities::EXCHANGE_VENUES.contains(&venue.as_str())
        && !caps.tradable_venues.is_empty()
        && !caps.tradable_venues.contains(&venue)
    {
        return result(
            name,
            Domain::Account,
            Outcome::Fail,
            format!("The {} adapter does not route {venue} orders.", caps.venue),
            Some(Code::Unsupported),
            txt(venue.clone()),
            txt(caps.tradable_venues.join(",")),
        );
    }
    simple(name, Domain::Account, Outcome::Pass, verdict.message, None)
}

/// Applies exchange-session rules from the instrument's calendar.
///
/// Crypto: FAIL for DAY or outside-RTH orders, else SKIP. Securities:
/// outside-RTH needs the capability and a limit or stop-limit order;
/// UNKNOWN (WARN when reducing) without a calendar; PASS inside a session.
/// While closed: a DAY MARKET order WARNs when queueing is configured and
/// supported, other MARKET orders FAIL; IOC/FOK FAIL; others WARN.
pub fn market_session(ctx: &RiskContext) -> RiskCheckResult {
    let name = "market.session";
    let req = &ctx.request;
    if !ctx.security() {
        if req.time_in_force == TimeInForce::Day {
            return result(
                name,
                Domain::MarketStatus,
                Outcome::Fail,
                "DAY orders expire at an exchange close; this market trades around the clock. Use GTC.",
                Some(Code::UnsupportedOrderType),
                txt(req.time_in_force.as_str()),
                None,
            );
        }
        if req.outside_rth {
            return simple(
                name,
                Domain::MarketStatus,
                Outcome::Fail,
                "Outside-RTH applies to exchange-listed securities only.",
                Some(Code::UnsupportedOrderType),
            );
        }
        return simple(
            name,
            Domain::MarketStatus,
            Outcome::Skip,
            "Market trades 24x7.",
            None,
        );
    }
    let caps = ctx.capabilities.as_ref();
    if req.outside_rth {
        if !caps.is_some_and(|c| c.outside_rth) {
            return simple(
                name,
                Domain::MarketStatus,
                Outcome::Fail,
                "This account cannot flag orders for outside regular hours.",
                Some(Code::UnsupportedOrderType),
            );
        }
        if !matches!(req.order_type, OrderType::Limit | OrderType::StopLimit) {
            return result(
                name,
                Domain::MarketStatus,
                Outcome::Fail,
                "Outside-RTH orders must be limit or stop-limit orders.",
                Some(Code::UnsupportedOrderType),
                txt(req.order_type.as_str()),
                None,
            );
        }
    }
    let Some(sessions) = &ctx.sessions else {
        return simple(
            name,
            Domain::MarketStatus,
            warn_if_reducing(ctx, Outcome::Unknown),
            "The exchange session calendar is unavailable.",
            Some(Code::MarketStale),
        );
    };
    let state = equities::session_state(sessions, ctx.now_ms);
    if let Some(current) = &state.current {
        return simple(
            name,
            Domain::MarketStatus,
            Outcome::Pass,
            format!(
                "Market open until {}.",
                equities::utc_minute_text(current.close_ms)
            ),
            None,
        );
    }
    let next_open = match &state.next_session {
        None => "the next open".to_owned(),
        Some(s) => format!("the next open ({})", equities::utc_minute_text(s.open_ms)),
    };
    if req.order_type == OrderType::Market {
        let queueable =
            ctx.queue_closed_market_orders && caps.is_some_and(|c| c.queue_market_when_closed);
        if queueable && req.time_in_force == TimeInForce::Day {
            return simple(
                name,
                Domain::MarketStatus,
                Outcome::Warn,
                format!("Market closed; the market order queues as DAY for {next_open}."),
                None,
            );
        }
        if queueable {
            return result(
                name,
                Domain::MarketStatus,
                Outcome::Fail,
                format!(
                    "Market closed; submit the market order as DAY to queue it for {next_open}."
                ),
                Some(Code::UnsupportedOrderType),
                txt(req.time_in_force.as_str()),
                txt("DAY"),
            );
        }
        return simple(
            name,
            Domain::MarketStatus,
            Outcome::Fail,
            format!("Market closed; market orders are rejected until {next_open}."),
            Some(Code::VenueUnavailable),
        );
    }
    if matches!(req.time_in_force, TimeInForce::Ioc | TimeInForce::Fok) {
        return result(
            name,
            Domain::MarketStatus,
            Outcome::Fail,
            format!(
                "Market closed; {} orders need an open session ({next_open}).",
                req.time_in_force
            ),
            Some(Code::UnsupportedOrderType),
            txt(req.time_in_force.as_str()),
            None,
        );
    }
    if req.outside_rth {
        return simple(
            name,
            Domain::MarketStatus,
            Outcome::Warn,
            "Outside regular hours; the broker routes the order to extended-hours trading where the venue offers it.",
            None,
        );
    }
    simple(
        name,
        Domain::MarketStatus,
        Outcome::Warn,
        format!("Market closed; the order rests until {next_open}."),
        None,
    )
}

/// Checks board lots and intraday odd-lot rules (TWSE, TPEx).
pub fn size_board_lot(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.board_lot";
    let req = &ctx.request;
    let lot = match ctx.instrument.as_ref().and_then(|i| i.board_lot) {
        Some(lot) if ctx.security() => lot,
        _ => {
            return simple(
                name,
                Domain::Size,
                Outcome::Skip,
                "No board-lot rule applies.",
                None,
            );
        }
    };
    let qty = req.quantity_base;
    match equities::lot_kind(qty, Some(lot)) {
        LotKind::Board => {
            return simple(
                name,
                Domain::Size,
                Outcome::Pass,
                format!("{} board lot(s) of {} shares.", fmt(qty / lot), fmt(lot)),
                None,
            );
        }
        LotKind::Mixed => {
            let whole = (qty / lot).floor() * lot;
            return result(
                name,
                Domain::Size,
                Outcome::Fail,
                format!(
                    "{} shares is not a whole number of {}-share board lots; send {} as board lots and {} as an intraday odd-lot order.",
                    fmt(qty),
                    fmt(lot),
                    fmt(whole),
                    fmt(qty - whole)
                ),
                Some(Code::InvalidLotSize),
                dec(qty),
                dec(lot),
            );
        }
        LotKind::Odd => {}
    }
    let Some(caps) = &ctx.capabilities else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Capabilities unknown; odd-lot support cannot be checked.",
            Some(Code::InvalidLotSize),
        );
    };
    if !caps.odd_lot {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "This account cannot send intraday odd-lot orders.",
            Some(Code::InvalidLotSize),
            dec(qty),
            dec(lot),
        );
    }
    if req.order_type != OrderType::Limit {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Intraday odd-lot orders must be limit orders.",
            Some(Code::UnsupportedOrderType),
            txt(req.order_type.as_str()),
            None,
        );
    }
    if req.time_in_force != TimeInForce::Day {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Intraday odd-lot orders are ROD (DAY) only.",
            Some(Code::UnsupportedOrderType),
            txt(req.time_in_force.as_str()),
            txt("DAY"),
        );
    }
    simple(
        name,
        Domain::Size,
        Outcome::Pass,
        format!("Intraday odd-lot order of {} shares.", fmt(qty)),
        None,
    )
}

/// Checks limit prices against the daily limits (TWSE/TPEx +-10%).
pub fn size_price_limit(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.price_limit";
    let inst = match &ctx.instrument {
        Some(inst) if ctx.security() && inst.price_limit_pct.is_some() => inst,
        _ => {
            return simple(
                name,
                Domain::Size,
                Outcome::Skip,
                "No daily price limit.",
                None,
            );
        }
    };
    let Some(price) = ctx.request.limit_price else {
        return simple(
            name,
            Domain::Size,
            Outcome::Skip,
            "Market and stop orders execute inside the exchange limits.",
            None,
        );
    };
    let Some(limits) = ctx
        .previous_close
        .and_then(|reference| equities::price_limits(reference, inst))
    else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "The reference price (previous close) is unknown; daily limits cannot be checked.",
            Some(Code::MarketStale),
        );
    };
    let band = format!("{}-{}", fmt(limits.low), fmt(limits.high));
    if !limits.contains(price) {
        let pct = inst.price_limit_pct.map(fmt).unwrap_or_default();
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            format!(
                "Limit price is outside today's {pct}% band from the {} reference ({band}).",
                fmt(limits.reference)
            ),
            Some(Code::RiskLimit),
            dec(price),
            txt(band),
        );
    }
    result(
        name,
        Domain::Size,
        Outcome::Pass,
        "Limit price within the daily limits.",
        None,
        dec(price),
        txt(band),
    )
}

/// Checks cash buying power and currency for securities (no margin).
pub fn account_cash(ctx: &RiskContext) -> RiskCheckResult {
    let name = "account.cash";
    let req = &ctx.request;
    if !ctx.security() {
        return simple(
            name,
            Domain::Account,
            Outcome::Skip,
            "Not a securities order.",
            None,
        );
    }
    if req.side == OrderSide::Sell && req.quantity_base <= ctx.long_qty() {
        return simple(
            name,
            Domain::Account,
            Outcome::Skip,
            "Selling shares already held needs no cash.",
            None,
        );
    }
    let Some(cash) = &ctx.cash else {
        return simple(
            name,
            Domain::Account,
            Outcome::Unknown,
            "Cash buying power is unknown.",
            Some(Code::InsufficientMargin),
        );
    };
    let quote = ctx.instrument.as_ref().map(|i| i.quote.as_str());
    let currency = equities::instrument_currency(&req.instrument_id, quote);
    if currency != cash.currency {
        return result(
            name,
            Domain::Account,
            Outcome::Fail,
            format!(
                "{} trades in {currency}; the account holds {}.",
                req.instrument_id, cash.currency
            ),
            Some(Code::Unsupported),
            txt(currency.clone()),
            txt(cash.currency.clone()),
        );
    }
    let Some(notional) = ctx.notional else {
        return simple(
            name,
            Domain::Account,
            Outcome::Unknown,
            "Order cost is unknown.",
            Some(Code::InsufficientMargin),
        );
    };
    let needed = notional + ctx.estimated_fee.unwrap_or(Decimal::ZERO);
    if needed > cash.available {
        return result(
            name,
            Domain::Account,
            Outcome::Fail,
            format!(
                "Not enough {} cash; securities are bought from cash without margin.",
                cash.currency
            ),
            Some(Code::InsufficientMargin),
            dec(needed),
            dec(cash.available),
        );
    }
    result(
        name,
        Domain::Account,
        Outcome::Pass,
        format!("{} cash available.", cash.currency),
        None,
        dec(needed),
        dec(cash.available),
    )
}

/// Enforces no leverage and long-only selling for securities.
pub fn size_cash_account(ctx: &RiskContext) -> RiskCheckResult {
    let name = "size.cash_account";
    let req = &ctx.request;
    if !ctx.security() {
        return simple(
            name,
            Domain::Size,
            Outcome::Skip,
            "Not a securities order.",
            None,
        );
    }
    let Some(caps) = &ctx.capabilities else {
        return simple(
            name,
            Domain::Size,
            Outcome::Unknown,
            "Capabilities unknown.",
            Some(Code::Unsupported),
        );
    };
    if caps.cash_account && req.leverage != Decimal::ONE {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            "Cash accounts trade securities without leverage (use 1).",
            Some(Code::RiskLimit),
            dec(req.leverage),
            dec(Decimal::ONE),
        );
    }
    let held = ctx.long_qty();
    if req.side == OrderSide::Sell && req.quantity_base > held && !caps.short_selling {
        return result(
            name,
            Domain::Size,
            Outcome::Fail,
            format!(
                "Long-only account: sell at most the {} shares held.",
                fmt(held)
            ),
            Some(Code::ValidationFailed),
            dec(req.quantity_base),
            dec(held),
        );
    }
    simple(
        name,
        Domain::Size,
        Outcome::Pass,
        "Cash-account rules satisfied.",
        None,
    )
}

/// Checks that protective legs can be placed with the account's orders
/// (STOP_MARKET for a stop-loss, LIMIT for take-profits, GTC).
pub fn protection_bracket(ctx: &RiskContext) -> RiskCheckResult {
    let name = "protection.bracket_orders";
    let bracket = &ctx.request.bracket;
    if bracket.is_empty() {
        return simple(
            name,
            Domain::Protection,
            Outcome::Skip,
            "No protective orders.",
            None,
        );
    }
    let Some(caps) = &ctx.capabilities else {
        return simple(
            name,
            Domain::Protection,
            Outcome::Unknown,
            "Capabilities unknown.",
            Some(Code::Unsupported),
        );
    };
    let mut missing: Vec<&str> = Vec::new();
    if bracket.stop_loss.is_some() && !caps.order_types.contains(&OrderType::StopMarket) {
        missing.push("stop-market");
    }
    if !bracket.take_profit.is_empty() && !caps.order_types.contains(&OrderType::Limit) {
        missing.push("limit");
    }
    if !caps.time_in_force.contains(&TimeInForce::Gtc) {
        missing.push("GTC");
    }
    if !missing.is_empty() {
        return result(
            name,
            Domain::Protection,
            Outcome::Fail,
            format!(
                "Protective orders need {} support, which {} does not offer.",
                missing.join(", "),
                caps.venue
            ),
            Some(Code::Unsupported),
            txt(missing.join(",")),
            None,
        );
    }
    simple(
        name,
        Domain::Protection,
        Outcome::Pass,
        "Protective order types are supported.",
        None,
    )
}

/// A check in the pipeline and the decision its FAIL leads to.
///
/// A FAIL leads to BLOCK unless a flag is set; UNKNOWN always blocks.
#[derive(Debug, Clone, Copy)]
pub struct CheckSpec {
    /// Python function name, recorded when the check panics.
    pub name: &'static str,
    /// Check function.
    pub check: Check,
    /// A FAIL leads to PAUSE instead.
    pub pause_on_fail: bool,
    /// A FAIL leads to REJECT; takes precedence over `pause_on_fail`.
    pub reject_on_fail: bool,
}

/// Builds a pipeline entry for `check` named `name` whose FAIL blocks.
const fn block(name: &'static str, check: Check) -> CheckSpec {
    CheckSpec {
        name,
        check,
        pause_on_fail: false,
        reject_on_fail: false,
    }
}

/// Builds a pipeline entry for `check` named `name` whose FAIL rejects.
const fn reject(name: &'static str, check: Check) -> CheckSpec {
    CheckSpec {
        name,
        check,
        pause_on_fail: false,
        reject_on_fail: true,
    }
}

/// Builds a pipeline entry for `check` named `name` whose FAIL pauses.
const fn pause(name: &'static str, check: Check) -> CheckSpec {
    CheckSpec {
        name,
        check,
        pause_on_fail: true,
        reject_on_fail: false,
    }
}

/// Default pipeline: every check runs for every intent, in this order.
pub const PIPELINE: &[CheckSpec] = &[
    block("mode_allowed", mode_allowed),
    block("identity_scope", identity_scope),
    reject("routing_venue", routing_venue),
    block("account_state_known", account_state_known),
    block("account_margin", account_margin),
    block("account_cash", account_cash),
    block("market_status", market_status),
    reject("market_session", market_session),
    block("data_quote_fresh", data_quote_fresh),
    reject("size_quantity", size_quantity),
    reject("size_board_lot", size_board_lot),
    reject("size_tick", size_tick),
    reject("size_price_limit", size_price_limit),
    reject("size_min_notional", size_min_notional),
    reject("size_leverage", size_leverage),
    reject("size_cash_account", size_cash_account),
    reject("size_price_band", size_price_band),
    reject("size_order_type", size_order_type),
    reject("size_reduce_only", size_reduce_only),
    block("exposure_limits", exposure_limits),
    pause("exposure_daily_loss", exposure_daily_loss),
    block("liquidity_spread", liquidity_spread),
    block("liquidity_slippage", liquidity_slippage),
    block("decision_quality", decision_quality),
    block("duplicate_guard", duplicate_guard),
    pause("connectivity", connectivity),
    block("kill_switch_guard", kill_switch_guard),
    block("protection", protection),
    reject("protection_bracket", protection_bracket),
];
