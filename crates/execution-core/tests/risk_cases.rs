// SPDX-License-Identifier: AGPL-3.0-only
//! Risk Gateway checks, aggregation, limits and contexts.
//!
//! Ports of the Python `tests/unit/test_risk.py` (crypto and LIVE gates)
//! and `tests/unit/test_equity_risk.py` (broker routing and securities
//! checks). Every case evaluates checks or the gateway on a hand-built
//! [`RiskContext`]; none needs the OMS service, HTTP, SQL or a venue.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::{
    AAPL, BTC, GLOBALWAFERS, TSMC, UST10Y, account, book, crypto_caps, d, ibkr, ibkr_caps, quote,
    sinopac, taipei, tpex, twse, us, xtai_sessions, ymd,
};
use joseph_execution_core::domain::accounts::{
    Account, LIVE_ARM_ACKNOWLEDGEMENT, LIVE_ARM_CEILING_MS, LIVE_ARM_DEFAULT_MS, LiveArming,
};
use joseph_execution_core::domain::deployments::{
    Deployment, DeploymentLimits, LiveConsent, SizingModel, consent_scope_hash,
};
use joseph_execution_core::domain::equities::CashBalance;
use joseph_execution_core::domain::identity::Principal;
use joseph_execution_core::domain::intents::{
    Bracket, OrderIntentRequest, StopLossSpec, TakeProfitSpec,
};
use joseph_execution_core::domain::kill_switch::KillSwitch;
use joseph_execution_core::domain::market::{BookView, InstrumentMeta, MarketQuote};
use joseph_execution_core::domain::positions::Position;
use joseph_execution_core::domain::risk::RiskCheckResult;
use joseph_execution_core::enums::{
    AccountStatus, CheckOutcome, Decision, DeploymentMode, DeploymentState, FeedState, HealthState,
    InstrumentStatus, IntentSource, KillSwitchScope, OrderMode, OrderSide, OrderType,
    PositionEffect, PriceBasis, TimeInForce, TradingStatus,
};
use joseph_execution_core::error::ErrorCode;
use joseph_execution_core::risk::checks::{self, Check, CheckSpec, PIPELINE};
use joseph_execution_core::risk::context::RiskContext;
use joseph_execution_core::risk::gateway::RiskGateway;
use joseph_execution_core::risk::limits::{self, POLICY_VERSION, RiskLimits};
use rust_decimal::Decimal;

/// Evaluation time of the crypto cases.
const NOW: i64 = 1_000_000;

/// Builds the paper account `acct` of tenant `t` on `mock` (PAPER and
/// SHADOW, USD, 100,000 starting equity).
fn paper_account() -> Account {
    account(
        "acct",
        "t",
        "mock",
        "Paper",
        AccountStatus::Connected,
        &[OrderMode::Paper, OrderMode::Shadow],
        "USD",
        Some(d("100000")),
        true,
    )
}

/// Builds the LIVE twin of the paper account with credential `cred-1`.
fn live_account() -> Account {
    let mut account = paper_account();
    account.modes = vec![OrderMode::Live];
    account.is_paper = false;
    account.credential_id = Some("cred-1".into());
    account
}

/// Builds the mock BTC perpetual metadata of the risk cases.
fn instrument() -> InstrumentMeta {
    let mut meta = InstrumentMeta::new(
        BTC,
        "mock",
        d("0.1"),
        d("0.001"),
        d("0.001"),
        InstrumentStatus::Trading,
    );
    meta.min_notional = Some(d("5"));
    meta.max_leverage = Some(d("50"));
    meta
}

/// Builds the live BTC quote at `NOW` (95,000 with a 0.2 spread).
fn btc_quote() -> MarketQuote {
    quote(
        BTC,
        FeedState::Live,
        NOW,
        ["95000", "95000", "94999.9", "95000.1"],
    )
}

/// Builds the fresh BTC book at `NOW` with 10 BTC on each side.
fn btc_book() -> BookView {
    book(BTC, NOW, ("94999.9", "10"), ("95000.1", "10"))
}

/// Builds the default crypto request: a manual paper IOC market buy of
/// 0.01 BTC on `acct`.
fn request() -> OrderIntentRequest {
    let mut req = OrderIntentRequest::draft(
        "acct",
        BTC,
        OrderSide::Buy,
        OrderType::Market,
        d("0.01"),
        OrderMode::Paper,
        IntentSource::ManualTicket,
    );
    req.time_in_force = TimeInForce::Ioc;
    req
}

/// Returns the default request in `mode`.
fn request_in(mode: OrderMode) -> OrderIntentRequest {
    let mut req = request();
    req.mode = mode;
    req
}

/// Returns a GTC limit variant of the default request at `price`.
fn limit_request(price: &str) -> OrderIntentRequest {
    let mut req = request();
    req.order_type = OrderType::Limit;
    req.limit_price = Some(d(price));
    req.time_in_force = TimeInForce::Gtc;
    req
}

/// Returns a strategy request of `s:v1` for signal `sig` in `mode`.
fn strategy_request(mode: OrderMode) -> OrderIntentRequest {
    let mut req = request_in(mode);
    req.source = IntentSource::Strategy;
    req.strategy_version_id = Some("s:v1".into());
    req.signal_id = Some("sig".into());
    req
}

/// Builds a crypto context in which every check passes.
fn ctx() -> RiskContext {
    let mut ctx = RiskContext::new(
        request(),
        Principal::new("t", "u"),
        NOW,
        RiskLimits::default(),
    );
    ctx.account = Some(paper_account());
    ctx.capabilities = Some(crypto_caps());
    ctx.adapter_health = Some(HealthState::Healthy);
    ctx.instrument = Some(instrument());
    ctx.quote = Some(btc_quote());
    ctx.book = Some(btc_book());
    ctx.gross_notional = Some(Decimal::ZERO);
    ctx.equity = Some(d("100000"));
    ctx.available_margin = Some(d("100000"));
    ctx.daily_realized_pnl = Some(Decimal::ZERO);
    ctx.notional = Some(d("950"));
    ctx.margin_required = Some(d("950"));
    ctx.slippage_pct = Some(d("0.0001"));
    ctx
}

/// Returns the baseline context changed by `edit`.
fn ctx_with(edit: impl FnOnce(&mut RiskContext)) -> RiskContext {
    let mut ctx = ctx();
    edit(&mut ctx);
    ctx
}

/// Builds a LIVE context on the LIVE account with the gate open, changed
/// by `edit`; it is not armed unless `edit` arms it.
fn live_ctx(edit: impl FnOnce(&mut RiskContext)) -> RiskContext {
    ctx_with(|c| {
        c.request = request_in(OrderMode::Live);
        c.account = Some(live_account());
        c.live_trading_enabled = true;
        edit(c);
    })
}

/// Builds a paper long of `qty` BTC bought at 95,000.
fn long(qty: &str) -> Position {
    let mut pos = Position::flat("t", "acct", BTC, OrderMode::Paper);
    pos.apply_fill(OrderSide::Buy, d(qty), d("95000"), d("0"), 1, None);
    pos
}

/// Builds a reduce-only market sell of `qty` closing the long.
fn close(qty: &str) -> OrderIntentRequest {
    let mut req = request();
    req.side = OrderSide::Sell;
    req.position_effect = PositionEffect::Close;
    req.quantity_base = d(qty);
    req.reduce_only = true;
    req
}

/// Builds a one-hour LIVE arming of `account` granted by `user:u` at
/// `granted_ms`.
fn armed_at(account: &Account, granted_ms: i64) -> LiveArming {
    LiveArming::grant(account, "user:u", granted_ms, 3_600_000)
}

/// Builds a one-hour LIVE arming of `account` granted one second before
/// `NOW`.
fn armed(account: &Account) -> LiveArming {
    armed_at(account, NOW - 1_000)
}

/// Builds an engaged switch of tenant `t` in `scope` on `target`.
fn engaged(scope: KillSwitchScope, target: Option<&str>) -> KillSwitch {
    KillSwitch {
        tenant_id: "t".into(),
        scope,
        target_id: target.map(str::to_owned),
        engaged: true,
        cancel_open_orders: false,
        flatten_positions: false,
        reason: "r".into(),
        actor: "u".into(),
        changed_at_ms: 1,
    }
}

/// Returns the outcomes of `checks` by check name.
fn outcomes(checks: &[RiskCheckResult]) -> BTreeMap<String, CheckOutcome> {
    checks
        .iter()
        .map(|c| (c.check.clone(), c.outcome))
        .collect()
}

/// Passes every check on the baseline context.
#[test]
fn baseline_context_allows() {
    let decision = RiskGateway::default().evaluate(&ctx());
    assert!(decision.allowed(), "{:?}", decision.failures());
    assert_eq!(decision.checks.len(), PIPELINE.len());
}

/// Fails (or reports unknown) each check with an actionable code
/// (`test_check_failures`, one row per parametrized case).
#[test]
fn check_failures() {
    /// Edits the baseline context of one case.
    type Edit = fn(&mut RiskContext);
    use CheckOutcome::{Fail, Unknown};
    let cases: Vec<(&str, Check, Edit, CheckOutcome, ErrorCode)> = vec![
        (
            "mode_allowed live",
            checks::mode_allowed,
            |c| c.request = request_in(OrderMode::Live),
            Fail,
            ErrorCode::TradeModeDisabled,
        ),
        (
            "mode_allowed no account",
            checks::mode_allowed,
            |c| c.account = None,
            Unknown,
            ErrorCode::NotFound,
        ),
        (
            "identity_scope tenant",
            checks::identity_scope,
            |c| {
                if let Some(a) = c.account.as_mut() {
                    a.tenant_id = "other".into();
                }
            },
            Fail,
            ErrorCode::Forbidden,
        ),
        (
            "identity_scope disconnected",
            checks::identity_scope,
            |c| {
                if let Some(a) = c.account.as_mut() {
                    a.status = AccountStatus::Disconnected;
                }
            },
            Fail,
            ErrorCode::AuthScopeMissing,
        ),
        (
            "account_margin short",
            checks::account_margin,
            |c| c.available_margin = Some(d("10")),
            Fail,
            ErrorCode::InsufficientMargin,
        ),
        (
            "account_margin unknown",
            checks::account_margin,
            |c| c.available_margin = None,
            Unknown,
            ErrorCode::InsufficientMargin,
        ),
        (
            "account_state_known",
            checks::account_state_known,
            |c| c.account_state_unknown = true,
            Fail,
            ErrorCode::PositionUnknown,
        ),
        (
            "market_status halted",
            checks::market_status,
            |c| {
                if let Some(i) = c.instrument.as_mut() {
                    i.status = InstrumentStatus::Halted;
                }
            },
            Fail,
            ErrorCode::VenueUnavailable,
        ),
        (
            "market_status unknown",
            checks::market_status,
            |c| c.instrument = None,
            Unknown,
            ErrorCode::VenueUnavailable,
        ),
        (
            "data_quote_fresh missing",
            checks::data_quote_fresh,
            |c| c.quote = None,
            Unknown,
            ErrorCode::MarketStale,
        ),
        (
            "data_quote_fresh old",
            checks::data_quote_fresh,
            |c| {
                if let Some(q) = c.quote.as_mut() {
                    q.as_of_ms = NOW - 60_000;
                }
            },
            Fail,
            ErrorCode::MarketStale,
        ),
        (
            "data_quote_fresh stale feed",
            checks::data_quote_fresh,
            |c| {
                if let Some(q) = c.quote.as_mut() {
                    q.feed_state = FeedState::Stale;
                }
            },
            Fail,
            ErrorCode::MarketStale,
        ),
        (
            "size_quantity lot",
            checks::size_quantity,
            |c| c.request.quantity_base = d("0.0105"),
            Fail,
            ErrorCode::InvalidLotSize,
        ),
        (
            "size_quantity minimum",
            checks::size_quantity,
            |c| {
                if let Some(i) = c.instrument.as_mut() {
                    i.min_qty = d("1");
                }
            },
            Fail,
            ErrorCode::InvalidLotSize,
        ),
        (
            "size_tick",
            checks::size_tick,
            |c| c.request = limit_request("95000.05"),
            Fail,
            ErrorCode::InvalidTickSize,
        ),
        (
            "size_min_notional",
            checks::size_min_notional,
            |c| c.notional = Some(d("1")),
            Fail,
            ErrorCode::MinNotional,
        ),
        (
            "size_leverage",
            checks::size_leverage,
            |c| c.request.leverage = d("60"),
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "size_price_band",
            checks::size_price_band,
            |c| c.request = limit_request("50000"),
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "size_order_type",
            checks::size_order_type,
            |c| {
                if let Some(caps) = c.capabilities.as_mut() {
                    caps.order_types = vec![OrderType::Limit];
                }
            },
            Fail,
            ErrorCode::UnsupportedOrderType,
        ),
        (
            "size_reduce_only",
            checks::size_reduce_only,
            |c| c.request = close("0.02"),
            Fail,
            ErrorCode::ValidationFailed,
        ),
        (
            "exposure_limits gross",
            checks::exposure_limits,
            |c| c.gross_notional = Some(d("999500")),
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "exposure_limits count",
            checks::exposure_limits,
            |c| c.open_position_count = 10,
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "exposure_limits unknown",
            checks::exposure_limits,
            |c| c.gross_notional = None,
            Unknown,
            ErrorCode::RiskLimit,
        ),
        (
            "exposure_daily_loss",
            checks::exposure_daily_loss,
            |c| c.daily_realized_pnl = Some(d("-5000")),
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "liquidity_spread",
            checks::liquidity_spread,
            |c| {
                if let Some(q) = c.quote.as_mut() {
                    q.best_bid = Some(d("94000"));
                    q.best_ask = Some(d("96000"));
                }
            },
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "liquidity_slippage stale book",
            checks::liquidity_slippage,
            |c| {
                if let Some(b) = c.book.as_mut() {
                    b.stale = true;
                }
            },
            Fail,
            ErrorCode::MarketStale,
        ),
        (
            "liquidity_slippage high",
            checks::liquidity_slippage,
            |c| c.slippage_pct = Some(d("3")),
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "liquidity_slippage unknown",
            checks::liquidity_slippage,
            |c| c.slippage_pct = None,
            Fail,
            ErrorCode::RiskLimit,
        ),
        (
            "duplicate_guard",
            checks::duplicate_guard,
            |c| {
                c.request.signal_id = Some("s".into());
                c.signal_intents = 1;
            },
            Fail,
            ErrorCode::DuplicateIntent,
        ),
        (
            "connectivity unavailable",
            checks::connectivity,
            |c| c.adapter_health = Some(HealthState::Unavailable),
            Fail,
            ErrorCode::VenueUnavailable,
        ),
        (
            "connectivity rejects",
            checks::connectivity,
            |c| c.recent_rejects = 5,
            Fail,
            ErrorCode::VenueUnavailable,
        ),
        (
            "connectivity unknown",
            checks::connectivity,
            |c| c.adapter_health = None,
            Unknown,
            ErrorCode::VenueUnavailable,
        ),
        (
            "kill_switch_guard switch",
            checks::kill_switch_guard,
            |c| c.kill_switches = vec![engaged(KillSwitchScope::Global, None)],
            Fail,
            ErrorCode::KillSwitchEngaged,
        ),
        (
            "kill_switch_guard halt",
            checks::kill_switch_guard,
            |c| c.emergency_halt = true,
            Fail,
            ErrorCode::KillSwitchEngaged,
        ),
    ];
    for (name, check, edit, outcome, code) in cases {
        let baseline = check(&ctx()).outcome;
        assert!(
            matches!(
                baseline,
                CheckOutcome::Pass | CheckOutcome::Skip | CheckOutcome::Warn
            ),
            "{name}: baseline {baseline}"
        );
        let result = check(&ctx_with(edit));
        assert_eq!(result.outcome, outcome, "{name}: {result:?}");
        assert_eq!(result.code, Some(code), "{name}: {result:?}");
    }
}

/// Warns on DEMO data for PAPER and fails it for LIVE.
#[test]
fn paper_on_demo_data_warns_but_live_fails() {
    let demo = |c: &mut RiskContext| {
        if let Some(q) = c.quote.as_mut() {
            q.feed_state = FeedState::Demo;
        }
    };
    assert_eq!(
        checks::data_quote_fresh(&ctx_with(demo)).outcome,
        CheckOutcome::Warn
    );
    let live = ctx_with(|c| {
        demo(c);
        c.request = request_in(OrderMode::Live);
    });
    assert_eq!(checks::data_quote_fresh(&live).outcome, CheckOutcome::Fail);
}

/// Blocks LIVE on each missing gate: flag, capability, arming, consent.
#[test]
fn live_requires_flag_account_capability_and_consent() {
    let mut live_paper = paper_account();
    live_paper.modes = vec![OrderMode::Live];
    let base = |edit: &dyn Fn(&mut RiskContext)| {
        ctx_with(|c| {
            c.request = request_in(OrderMode::Live);
            c.account = Some(live_paper.clone());
            edit(c);
        })
    };
    let flag_off = base(&|_| {});
    assert_eq!(
        checks::mode_allowed(&flag_off).code,
        Some(ErrorCode::LiveTradingDisabled)
    );
    let unavailable = base(&|c| {
        c.live_trading_enabled = true;
        if let Some(caps) = c.capabilities.as_mut() {
            caps.status = TradingStatus::TradingUnavailable;
        }
    });
    assert_eq!(
        checks::mode_allowed(&unavailable).code,
        Some(ErrorCode::TradeModeDisabled)
    );
    let unarmed = base(&|c| c.live_trading_enabled = true);
    assert_eq!(
        checks::mode_allowed(&unarmed).code,
        Some(ErrorCode::LiveNotArmed)
    );
    let arming = armed(&live_paper);
    let manual_ok = base(&|c| {
        c.live_trading_enabled = true;
        c.live_arming = Some(arming.clone());
    });
    assert_eq!(checks::mode_allowed(&manual_ok).outcome, CheckOutcome::Pass);
    let no_consent = base(&|c| {
        c.live_trading_enabled = true;
        c.request = strategy_request(OrderMode::Live);
    });
    assert_eq!(
        checks::mode_allowed(&no_consent).outcome,
        CheckOutcome::Fail
    );
}

/// Fails missing, expired, revoked or foreign armings with LIVE_NOT_ARMED
/// (`test_manual_live_orders_need_a_valid_arming`, one row per case).
#[test]
fn manual_live_orders_need_a_valid_arming() {
    let live = live_account();
    let mut stretched = armed(&live);
    stretched.expires_at_ms = NOW + 86_400_000;
    let mut other_account = live.clone();
    other_account.account_id = "other".into();
    let mut other_credential = live.clone();
    other_credential.credential_id = Some("cred-2".into());
    let cases: Vec<(Option<LiveArming>, &str)> = vec![
        (None, "NOT_ARMED"),
        (Some(armed_at(&live, NOW - 3_600_000)), "EXPIRED"),
        (Some(armed(&live).revoke("user:u", NOW - 1)), "REVOKED"),
        (Some(armed(&other_account)), "OUT_OF_SCOPE"),
        (Some(stretched), "OUT_OF_SCOPE"),
        (Some(armed(&other_credential)), "OUT_OF_SCOPE"),
    ];
    for (arming, state) in cases {
        let ctx = live_ctx(|c| c.live_arming = arming);
        let result = checks::mode_allowed(&ctx);
        assert_eq!(result.outcome, CheckOutcome::Fail, "{state}");
        assert_eq!(result.code, Some(ErrorCode::LiveNotArmed), "{state}");
        assert_eq!(result.observed.as_deref(), Some(state));
        assert_eq!(result.limit.as_deref(), Some("ARMED"));
        let decision = RiskGateway::default().evaluate(&ctx);
        assert_eq!(decision.decision, Decision::Block, "{state}");
        assert_eq!(decision.primary_code(), ErrorCode::LiveNotArmed, "{state}");
    }
}

/// Passes ticket, chart and quick-trade LIVE orders with a valid arming
/// (`test_every_manual_source_passes_once_armed`, one row per source).
#[test]
fn every_manual_source_passes_once_armed() {
    for source in [
        IntentSource::ManualTicket,
        IntentSource::Chart,
        IntentSource::QuickTrade,
    ] {
        let ctx = live_ctx(|c| {
            c.request.source = source;
            c.live_arming = Some(armed(&live_account()));
        });
        assert_eq!(
            checks::mode_allowed(&ctx).outcome,
            CheckOutcome::Pass,
            "{source}"
        );
        assert!(RiskGateway::default().evaluate(&ctx).allowed(), "{source}");
    }
}

/// Passes a disarmed reduce-only close with WARN; a flipping one fails.
#[test]
fn risk_reducing_live_orders_pass_while_disarmed() {
    let mut live_long = long("0.02");
    live_long.mode = OrderMode::Live;
    let ctx = live_ctx(|c| {
        c.request = close("0.02");
        c.request.mode = OrderMode::Live;
        c.position = Some(live_long.clone());
    });
    let result = checks::mode_allowed(&ctx);
    assert_eq!(result.outcome, CheckOutcome::Warn);
    assert_eq!(result.observed.as_deref(), Some("NOT_ARMED"));
    let decision = RiskGateway::default().evaluate(&ctx);
    assert!(decision.allowed(), "{:?}", decision.failures());
    let flip = live_ctx(|c| {
        c.request = close("0.05");
        c.request.mode = OrderMode::Live;
        c.position = Some(live_long.clone());
    });
    assert_eq!(
        checks::mode_allowed(&flip).code,
        Some(ErrorCode::LiveNotArmed)
    );
}

/// Keeps deployment consent for AUTO_LIVE and exempts emergency closes
/// from arming.
#[test]
fn strategy_and_emergency_live_orders_do_not_use_arming() {
    let deployment_limits = DeploymentLimits {
        max_notional: d("10000"),
        max_open_positions: 3,
        max_daily_loss: d("500"),
        allowed_instruments: vec![BTC.into()],
        max_leverage: d("5"),
    };
    let expires = NOW + 3_600_000;
    let deployment = Deployment {
        deployment_id: "d".into(),
        tenant_id: "t".into(),
        strategy_version_id: "s:v1".into(),
        account_id: "acct".into(),
        mode: DeploymentMode::AutoLive,
        state: DeploymentState::Enabled,
        limits: deployment_limits.clone(),
        sizing: SizingModel::new("FIXED_QTY", None, Some(d("0.01"))).unwrap(),
        created_at_ms: 1,
        updated_at_ms: 1,
        live_consent: Some(LiveConsent {
            consented_at_ms: NOW,
            expires_at_ms: expires,
            scope_hash: consent_scope_hash("acct", "mock", "s:v1", &deployment_limits, expires),
            actor: "user:u".into(),
        }),
    };
    let consented = live_ctx(|c| {
        c.request = strategy_request(OrderMode::Live);
        c.deployment = Some(deployment.clone());
    });
    assert_eq!(checks::mode_allowed(&consented).outcome, CheckOutcome::Pass);
    // REVOKED is reserved by the contract and stops trading like DISABLED,
    // even with a consent that would still be valid.
    for stopped in [DeploymentState::Disabled, DeploymentState::Revoked] {
        let halted = live_ctx(|c| {
            c.request = strategy_request(OrderMode::Live);
            c.deployment = Some(Deployment {
                state: stopped,
                ..deployment.clone()
            });
        });
        assert_eq!(
            checks::mode_allowed(&halted).code,
            Some(ErrorCode::TradeModeDisabled),
            "{stopped}"
        );
    }
    let armed_only = live_ctx(|c| {
        c.request = strategy_request(OrderMode::Live);
        c.live_arming = Some(armed(&live_account()));
    });
    assert_eq!(
        checks::mode_allowed(&armed_only).code,
        Some(ErrorCode::TradeModeDisabled)
    );
    let emergency = live_ctx(|c| c.request.source = IntentSource::Emergency);
    assert_eq!(checks::mode_allowed(&emergency).outcome, CheckOutcome::Pass);
}

/// Expires an arming, revokes it once, keeps it revoked and serializes it.
#[test]
fn live_arming_domain_lifecycle() {
    let live = live_account();
    let arming = armed(&live);
    assert_eq!(arming.expires_at_ms, NOW - 1_000 + 3_600_000);
    assert_eq!(arming.acknowledgement, LIVE_ARM_ACKNOWLEDGEMENT);
    assert!(arming.scope_hash.starts_with("sha256:"));
    assert!(arming.valid_for(&live, NOW));
    assert_eq!(arming.state(&live, arming.expires_at_ms), "EXPIRED");
    let revoked = arming.revoke("user:x", NOW);
    assert_eq!(revoked.revoke("user:y", NOW + 5), revoked);
    assert_eq!(revoked.revoked_by.as_deref(), Some("user:x"));
    assert_eq!(revoked.revoked_at_ms, Some(NOW));
    assert!(!revoked.valid_for(&live, NOW));
    let body = revoked.to_contract();
    assert_eq!(body["granted_by"], "user:u");
    assert_eq!(body["revoked_by"], "user:x");
    assert_eq!(LIVE_ARM_DEFAULT_MS, 8 * 3_600_000);
    assert_eq!(LIVE_ARM_CEILING_MS, 24 * 3_600_000);
}

/// Requires a venue-native stop and a stop leg for automated LIVE orders.
#[test]
fn auto_live_requires_native_stop_loss() {
    let no_native = ctx_with(|c| {
        c.request = strategy_request(OrderMode::Live);
        if let Some(caps) = c.capabilities.as_mut() {
            caps.native_stop_loss = false;
        }
    });
    assert_eq!(
        checks::protection(&no_native).code,
        Some(ErrorCode::Unsupported)
    );
    let no_leg = ctx_with(|c| c.request = strategy_request(OrderMode::Live));
    assert_eq!(
        checks::protection(&no_leg).code,
        Some(ErrorCode::ValidationFailed)
    );
    let with_leg = ctx_with(|c| {
        c.request = strategy_request(OrderMode::Live);
        c.request.bracket = Bracket {
            stop_loss: Some(StopLossSpec {
                trigger: d("94000"),
                basis: PriceBasis::Mark,
            }),
            take_profit: Vec::new(),
        };
    });
    assert_eq!(checks::protection(&with_leg).outcome, CheckOutcome::Pass);
}

/// Lets reduce-only closes pass a kill switch with a warning.
#[test]
fn kill_switch_allows_risk_reducing_orders() {
    let ctx = ctx_with(|c| {
        c.request = close("0.02");
        c.position = Some(long("0.02"));
        c.kill_switches = vec![engaged(KillSwitchScope::Account, Some("acct"))];
        c.account_state_unknown = true;
        c.quote = None;
        c.book = None;
    });
    let decision = RiskGateway::default().evaluate(&ctx);
    assert!(decision.allowed(), "{:?}", decision.failures());
    let outcomes = outcomes(&decision.checks);
    assert_eq!(outcomes["kill_switch.engaged"], CheckOutcome::Warn);
    assert_eq!(outcomes["size.reduce_only"], CheckOutcome::Pass);
}

/// Requires a matching deployment and a fresh signal for strategy intents.
#[test]
fn strategy_decision_quality() {
    let deployment_limits = DeploymentLimits {
        max_notional: d("10000"),
        max_open_positions: 3,
        max_daily_loss: d("500"),
        allowed_instruments: Vec::new(),
        max_leverage: d("5"),
    };
    let deployment = Deployment {
        deployment_id: "d".into(),
        tenant_id: "t".into(),
        strategy_version_id: "s:v1".into(),
        account_id: "acct".into(),
        mode: DeploymentMode::Paper,
        state: DeploymentState::Enabled,
        limits: deployment_limits.clone(),
        sizing: SizingModel::new("FIXED_QTY", None, Some(d("0.01"))).unwrap(),
        created_at_ms: 1,
        updated_at_ms: 1,
        live_consent: None,
    };
    let strategy = |dep: Option<&Deployment>, age: Option<i64>| {
        ctx_with(|c| {
            c.request = strategy_request(OrderMode::Paper);
            c.deployment = dep.cloned();
            c.signal_age_ms = age;
        })
    };
    assert_eq!(
        checks::decision_quality(&strategy(None, None)).outcome,
        CheckOutcome::Fail
    );
    assert_eq!(
        checks::decision_quality(&strategy(Some(&deployment), Some(1000))).outcome,
        CheckOutcome::Pass
    );
    assert_eq!(
        checks::decision_quality(&strategy(Some(&deployment), Some(999_999))).outcome,
        CheckOutcome::Fail
    );
    let other = Deployment {
        strategy_version_id: "s:v2".into(),
        ..deployment.clone()
    };
    assert_eq!(
        checks::decision_quality(&strategy(Some(&other), Some(1))).outcome,
        CheckOutcome::Fail
    );
    let allow_list = Deployment {
        limits: DeploymentLimits {
            allowed_instruments: vec!["mock:perp:ETHUSD".into()],
            ..deployment_limits
        },
        ..deployment.clone()
    };
    assert_eq!(
        checks::decision_quality(&strategy(Some(&allow_list), Some(1))).outcome,
        CheckOutcome::Fail
    );
    let mut busy = strategy(Some(&deployment), Some(1));
    busy.strategy_open_orders = 1;
    assert_eq!(
        checks::duplicate_guard(&busy).code,
        Some(ErrorCode::DuplicateIntent)
    );
}

/// Panics to simulate a buggy check of `_ctx`.
fn explode(_ctx: &RiskContext) -> RiskCheckResult {
    panic!("bug")
}

/// Rejects size failures, pauses on daily loss and blocks unknowns,
/// including a check that panics (fail closed).
#[test]
fn aggregation_reject_pause_block_and_fail_closed() {
    let gateway = RiskGateway::default();
    let reject = gateway.evaluate(&ctx_with(|c| c.notional = Some(d("1"))));
    assert_eq!(reject.decision, Decision::Reject);
    let pause = gateway.evaluate(&ctx_with(|c| c.daily_realized_pnl = Some(d("-6000"))));
    assert_eq!(pause.decision, Decision::Pause);
    let block = gateway.evaluate(&ctx_with(|c| c.quote = None));
    assert_eq!(block.decision, Decision::Block);
    let broken = RiskGateway::new(
        vec![CheckSpec {
            name: "explode",
            check: explode,
            pause_on_fail: false,
            reject_on_fail: false,
        }],
        POLICY_VERSION,
    );
    let decision = broken.evaluate(&ctx());
    assert_eq!(decision.decision, Decision::Block);
    assert_eq!(decision.checks[0].outcome, CheckOutcome::Unknown);
}

/// Clamps user limits to platform caps and rejects unknown keys and bad
/// values.
#[test]
fn limits_are_clamped_and_validated() {
    let mapping = |pairs: &[(&str, &str)]| -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect()
    };
    let effective = limits::from_mapping_default(
        Some(&mapping(&[
            ("max_leverage", "500"),
            ("max_open_positions", "3"),
        ])),
        "USD",
    )
    .unwrap();
    assert_eq!(
        effective.max_leverage,
        RiskLimits::platform_hard().max_leverage
    );
    assert_eq!(effective.max_open_positions, 3);
    let unknown =
        limits::from_mapping_default(Some(&mapping(&[("max_leverge", "2")])), "USD").unwrap_err();
    assert!(unknown.message.contains("unknown risk limit"), "{unknown}");
    let negative =
        limits::from_mapping_default(Some(&mapping(&[("max_leverage", "-1")])), "USD").unwrap_err();
    assert!(negative.message.contains("invalid value"), "{negative}");
    assert_eq!(
        limits::from_mapping_default(Some(&effective.to_map()), "USD").unwrap(),
        effective
    );
}

// ---------------------------------------------------------------------
// Securities and broker routing (test_equity_risk.py).
// ---------------------------------------------------------------------

/// Returns Monday 2026-11-23 as an epoch day.
fn monday() -> i64 {
    ymd(2026, 11, 23)
}

/// Returns 10:00 Taipei on Monday (in session).
fn open_now() -> i64 {
    taipei(monday(), 10, 0)
}

/// Returns 15:00 Taipei on Monday (after the close).
fn closed_now() -> i64 {
    taipei(monday(), 15, 0)
}

/// Builds the LIVE SinoPac account `acct-sp` holding TWD.
fn sinopac_account() -> Account {
    account(
        "acct-sp",
        "t",
        "sinopac",
        "SinoPac",
        AccountStatus::Connected,
        &[OrderMode::Live],
        "TWD",
        None,
        false,
    )
}

/// Builds the TWD paper account `acct-twd-paper-t` with 3,000,000 TWD.
fn paper_twd() -> Account {
    account(
        "acct-twd-paper-t",
        "t",
        "mock",
        "Paper TWD",
        AccountStatus::Connected,
        &[OrderMode::Paper],
        "TWD",
        Some(d("3000000")),
        true,
    )
}

/// Builds the default securities request: a manual LIVE DAY limit buy of
/// 1000 TSMC shares at 600 TWD on the SinoPac account.
fn eq_request() -> OrderIntentRequest {
    let mut req = OrderIntentRequest::draft(
        "acct-sp",
        TSMC,
        OrderSide::Buy,
        OrderType::Limit,
        d("1000"),
        OrderMode::Live,
        IntentSource::ManualTicket,
    );
    req.limit_price = Some(d("600"));
    req.time_in_force = TimeInForce::Day;
    req
}

/// Returns the default securities request changed by `edit`.
fn eq_request_with(edit: impl FnOnce(&mut OrderIntentRequest)) -> OrderIntentRequest {
    let mut req = eq_request();
    edit(&mut req);
    req
}

/// Builds a securities context in which every check passes, changed by
/// `edit`; unless `edit` sets an arming, the effective account is armed
/// for an hour from one second before the effective `now_ms`.
fn eq_ctx(edit: impl FnOnce(&mut RiskContext)) -> RiskContext {
    let limits = RiskLimits {
        max_account_notional: d("10000000"),
        max_position_notional: d("5000000"),
        ..RiskLimits::default()
    };
    let mut ctx = RiskContext::new(eq_request(), Principal::new("t", "u"), open_now(), limits);
    ctx.live_trading_enabled = true;
    ctx.account = Some(sinopac_account());
    ctx.capabilities = Some(sinopac());
    ctx.adapter_health = Some(HealthState::Healthy);
    ctx.instrument = Some(twse());
    ctx.quote = Some(quote(
        TSMC,
        FeedState::Live,
        open_now(),
        ["600", "600", "599", "601"],
    ));
    ctx.book = Some(book(TSMC, open_now(), ("599", "5000"), ("601", "5000")));
    ctx.gross_notional = Some(Decimal::ZERO);
    ctx.equity = Some(d("2000000"));
    ctx.available_margin = Some(d("2000000"));
    ctx.daily_realized_pnl = Some(Decimal::ZERO);
    ctx.notional = Some(d("600000"));
    ctx.margin_required = Some(d("600855"));
    ctx.slippage_pct = Some(d("0.1"));
    ctx.sessions = Some(xtai_sessions(monday(), 10));
    ctx.previous_close = Some(d("600"));
    ctx.cash = Some(CashBalance::local("TWD", d("1000000")));
    ctx.estimated_fee = Some(d("855"));
    edit(&mut ctx);
    if ctx.live_arming.is_none()
        && let Some(account) = &ctx.account
    {
        // LIVE manual orders need an account arming; these cases target
        // the securities checks, so the effective account is armed.
        ctx.live_arming = Some(LiveArming::grant(
            account,
            "user:u",
            ctx.now_ms - 1_000,
            3_600_000,
        ));
    }
    ctx
}

/// Builds a LIVE long of `qty` TSMC shares on the SinoPac account bought
/// at 590.
fn held(qty: &str) -> Position {
    let mut pos = Position::flat("t", "acct-sp", TSMC, OrderMode::Live);
    pos.apply_fill(OrderSide::Buy, d(qty), d("590"), d("0"), 1, None);
    pos
}

/// Passes every check for a board-lot TWSE limit buy in session with cash.
#[test]
fn clean_securities_order_is_allowed() {
    let decision = RiskGateway::default().evaluate(&eq_ctx(|_| {}));
    assert!(decision.allowed(), "{:?}", decision.failures());
    let names = outcomes(&decision.checks);
    assert_eq!(names["routing.venue"], CheckOutcome::Pass);
    assert_eq!(names["market.session"], CheckOutcome::Pass);
    assert_eq!(names["size.board_lot"], CheckOutcome::Pass);
    assert_eq!(names["size.price_limit"], CheckOutcome::Pass);
    assert_eq!(names["account.cash"], CheckOutcome::Pass);
    assert_eq!(names["account.margin"], CheckOutcome::Skip);
    assert_eq!(names["size.cash_account"], CheckOutcome::Pass);
}

/// Routes TPEx orders via SinoPac under the TWSE lot and limit rules.
#[test]
fn tpex_orders_follow_taiwan_rules() {
    let run = |edit: &dyn Fn(&mut OrderIntentRequest)| -> BTreeMap<String, RiskCheckResult> {
        let request = eq_request_with(|r| {
            r.instrument_id = GLOBALWAFERS.into();
            r.limit_price = Some(d("460"));
            edit(r);
        });
        let ctx = eq_ctx(|c| {
            c.request = request;
            c.instrument = Some(tpex());
            c.quote = Some(quote(
                GLOBALWAFERS,
                FeedState::Live,
                open_now(),
                ["460", "460", "459.5", "460.5"],
            ));
            c.book = Some(book(
                GLOBALWAFERS,
                open_now(),
                ("459.5", "5000"),
                ("460.5", "5000"),
            ));
            c.previous_close = Some(d("441.5"));
            c.notional = Some(d("460000"));
        });
        RiskGateway::default()
            .evaluate(&ctx)
            .checks
            .into_iter()
            .map(|c| (c.check.clone(), c))
            .collect()
    };
    let clean = run(&|_| {});
    let failures: Vec<_> = clean
        .values()
        .filter(|c| c.outcome == CheckOutcome::Fail)
        .collect();
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(clean["routing.venue"].outcome, CheckOutcome::Pass);
    let off_tick = run(&|r| r.limit_price = Some(d("460.1")));
    assert_eq!(off_tick["size.tick"].outcome, CheckOutcome::Fail);
    let above = run(&|r| r.limit_price = Some(d("486")));
    assert_eq!(above["size.price_limit"].outcome, CheckOutcome::Fail);
    let mixed = run(&|r| r.quantity_base = d("1500"));
    assert_eq!(mixed["size.board_lot"].outcome, CheckOutcome::Fail);
    let odd = run(&|r| r.quantity_base = d("300"));
    assert_eq!(odd["size.board_lot"].outcome, CheckOutcome::Pass);
}

/// Rejects orders for venues an account does not serve
/// (`test_routing_rejects_unserved_venues`, one row per case).
#[test]
fn routing_rejects_unserved_venues() {
    let mut ibkr_account = sinopac_account();
    ibkr_account.venue = "ibkr".into();
    ibkr_account.currency = "USD".into();
    let mut binance_account = sinopac_account();
    binance_account.venue = "binance".into();
    let cases = [
        (sinopac_account(), AAPL, "TWSE and TPEx listings"),
        (ibkr_account, TSMC, "Nasdaq, NYSE and Cboe BZX"),
        (sinopac_account(), UST10Y, "rate series"),
        (binance_account, TSMC, "binance instruments only"),
    ];
    for (account, instrument, fragment) in cases {
        let ctx = eq_ctx(|c| {
            c.account = Some(account);
            c.request.instrument_id = instrument.into();
        });
        let result = checks::routing_venue(&ctx);
        assert_eq!(result.outcome, CheckOutcome::Fail, "{fragment}");
        assert!(result.message.contains(fragment), "{}", result.message);
        assert_eq!(result.code, Some(ErrorCode::Unsupported));
        let decision = RiskGateway::default().evaluate(&ctx);
        assert_eq!(decision.decision, Decision::Reject, "{fragment}");
    }
}

/// Reports unknown accounts as UNKNOWN and requires the adapter to route
/// the exchange.
#[test]
fn routing_unknown_account_and_adapter_venues() {
    assert_eq!(
        checks::routing_venue(&eq_ctx(|c| c.account = None)).outcome,
        CheckOutcome::Unknown
    );
    let mut narrow = sinopac();
    narrow.tradable_venues = vec!["nasdaq".into()];
    let result = checks::routing_venue(&eq_ctx(|c| c.capabilities = Some(narrow)));
    assert_eq!(result.outcome, CheckOutcome::Fail);
    assert!(
        result.message.contains("does not route"),
        "{}",
        result.message
    );
}

/// Keeps crypto decisions unchanged; securities checks only skip.
#[test]
fn crypto_orders_skip_securities_checks() {
    let mut paper = paper_twd();
    paper.account_id = "acct".into();
    paper.currency = "USD".into();
    paper.starting_equity = Some(d("1"));
    let instrument = InstrumentMeta::new(
        BTC,
        "mock",
        d("0.1"),
        d("0.001"),
        d("0.001"),
        InstrumentStatus::Trading,
    );
    let ctx = eq_ctx(|c| {
        c.account = Some(paper);
        c.capabilities = Some(crypto_caps());
        c.instrument = Some(instrument);
        c.request = eq_request_with(|r| {
            r.account_id = "acct".into();
            r.instrument_id = BTC.into();
            r.mode = OrderMode::Paper;
            r.limit_price = Some(d("95000"));
            r.quantity_base = d("0.01");
            r.time_in_force = TimeInForce::Gtc;
        });
        if let Some(q) = c.quote.as_mut() {
            q.instrument_id = BTC.into();
            q.mark = Some(d("95000"));
        }
        c.notional = Some(d("950"));
        c.margin_required = Some(d("950"));
        c.available_margin = Some(d("100000"));
        c.cash = None;
        c.sessions = None;
    });
    let new: BTreeSet<&str> = [
        "routing_venue",
        "market_session",
        "size_board_lot",
        "size_price_limit",
        "account_cash",
        "size_cash_account",
        "protection_bracket",
    ]
    .into_iter()
    .collect();
    let old_pipeline: Vec<CheckSpec> = PIPELINE
        .iter()
        .copied()
        .filter(|s| !new.contains(s.name))
        .collect();
    let full = RiskGateway::default().evaluate(&ctx);
    let legacy = RiskGateway::new(old_pipeline, POLICY_VERSION).evaluate(&ctx);
    assert_eq!(full.decision, Decision::Allow, "{:?}", full.failures());
    assert_eq!(legacy.decision, Decision::Allow);
    let skipped = [
        "market.session",
        "size.board_lot",
        "size.price_limit",
        "account.cash",
        "size.cash_account",
        "protection.bracket_orders",
    ];
    for result in &full.checks {
        if skipped.contains(&result.check.as_str()) {
            assert_eq!(result.outcome, CheckOutcome::Skip, "{}", result.check);
        }
    }
}

/// Rejects DAY and outside-RTH orders for 24x7 crypto markets.
#[test]
fn day_and_outside_rth_need_an_exchange() {
    let crypto = eq_request_with(|r| {
        r.instrument_id = "binance:perp:BTCUSDT".into();
        r.quantity_base = d("0.01");
        r.limit_price = Some(d("95000"));
    });
    let day = eq_ctx(|c| c.request = crypto.clone());
    assert_eq!(checks::market_session(&day).outcome, CheckOutcome::Fail);
    let mut gtc = crypto;
    gtc.time_in_force = TimeInForce::Gtc;
    gtc.outside_rth = true;
    let result = checks::market_session(&eq_ctx(|c| c.request = gtc));
    assert_eq!(result.outcome, CheckOutcome::Fail);
    assert!(result.message.contains("Outside-RTH"), "{}", result.message);
}

/// Rejects market and IOC orders while closed; limits rest with a warning.
#[test]
fn session_closed_rules() {
    let market_order = eq_request_with(|r| {
        r.order_type = OrderType::Market;
        r.limit_price = None;
        r.time_in_force = TimeInForce::Ioc;
    });
    let rejected = checks::market_session(&eq_ctx(|c| {
        c.request = market_order;
        c.now_ms = closed_now();
    }));
    assert_eq!(rejected.outcome, CheckOutcome::Fail);
    assert!(
        rejected.message.contains("rejected until the next open"),
        "{}",
        rejected.message
    );
    let ioc = eq_request_with(|r| r.time_in_force = TimeInForce::Ioc);
    let ioc_result = checks::market_session(&eq_ctx(|c| {
        c.request = ioc;
        c.now_ms = closed_now();
    }));
    assert_eq!(ioc_result.outcome, CheckOutcome::Fail);
    let resting = checks::market_session(&eq_ctx(|c| c.now_ms = closed_now()));
    assert_eq!(resting.outcome, CheckOutcome::Warn);
    assert!(
        resting.message.contains("rests until"),
        "{}",
        resting.message
    );
    let unknown = checks::market_session(&eq_ctx(|c| c.sessions = None));
    assert_eq!(unknown.outcome, CheckOutcome::Unknown);
    let first_only = xtai_sessions(monday(), 10)[..1].to_vec();
    let after_last = checks::market_session(&eq_ctx(|c| {
        c.sessions = Some(first_only);
        c.now_ms = closed_now();
    }));
    assert_eq!(after_last.outcome, CheckOutcome::Warn);
    assert!(!after_last.message.contains('('), "{}", after_last.message);
}

/// Queues a DAY market order for the open under the queue policy.
#[test]
fn session_queue_policy_for_market_orders() {
    let mut paper_caps = sinopac();
    paper_caps.queue_market_when_closed = true;
    let day_market = eq_request_with(|r| {
        r.order_type = OrderType::Market;
        r.limit_price = None;
    });
    let queued = checks::market_session(&eq_ctx(|c| {
        c.request = day_market.clone();
        c.now_ms = closed_now();
        c.capabilities = Some(paper_caps.clone());
        c.queue_closed_market_orders = true;
    }));
    assert_eq!(queued.outcome, CheckOutcome::Warn);
    assert!(
        queued.message.contains("queues as DAY"),
        "{}",
        queued.message
    );
    let mut ioc_market = day_market.clone();
    ioc_market.time_in_force = TimeInForce::Ioc;
    let needs_day = checks::market_session(&eq_ctx(|c| {
        c.request = ioc_market;
        c.now_ms = closed_now();
        c.capabilities = Some(paper_caps);
        c.queue_closed_market_orders = true;
    }));
    assert_eq!(needs_day.outcome, CheckOutcome::Fail);
    assert!(
        needs_day.message.contains("as DAY"),
        "{}",
        needs_day.message
    );
    let broker_refuses = checks::market_session(&eq_ctx(|c| {
        c.request = day_market;
        c.now_ms = closed_now();
        c.queue_closed_market_orders = true;
    }));
    assert_eq!(broker_refuses.outcome, CheckOutcome::Fail);
}

/// Requires broker support and a limit or stop-limit order for outside-RTH.
#[test]
fn outside_rth_rules() {
    let flagged = eq_request_with(|r| r.outside_rth = true);
    assert_eq!(
        checks::market_session(&eq_ctx(|c| c.request = flagged.clone())).outcome,
        CheckOutcome::Fail
    );
    let market_flag = eq_request_with(|r| {
        r.outside_rth = true;
        r.order_type = OrderType::Market;
        r.limit_price = None;
    });
    let result = checks::market_session(&eq_ctx(|c| {
        c.request = market_flag;
        c.capabilities = Some(ibkr());
    }));
    assert_eq!(result.outcome, CheckOutcome::Fail);
    assert!(result.message.contains("limit"), "{}", result.message);
    let allowed = checks::market_session(&eq_ctx(|c| {
        c.request = flagged;
        c.capabilities = Some(ibkr());
        c.now_ms = closed_now();
    }));
    assert_eq!(allowed.outcome, CheckOutcome::Warn);
    assert!(
        allowed.message.contains("extended-hours"),
        "{}",
        allowed.message
    );
}

/// Applies TWSE board-lot and intraday odd-lot rules
/// (`test_board_and_odd_lots`, one row per parametrized case).
#[test]
fn board_and_odd_lots() {
    /// Edits the default request of one case.
    type Edit = fn(&mut OrderIntentRequest);
    let cases: [(Edit, CheckOutcome, &str); 5] = [
        (|_| {}, CheckOutcome::Pass, "board lot"),
        (
            |r| r.quantity_base = d("1500"),
            CheckOutcome::Fail,
            "500 as an intraday",
        ),
        (
            |r| r.quantity_base = d("300"),
            CheckOutcome::Pass,
            "odd-lot order of 300",
        ),
        (
            |r| {
                r.quantity_base = d("300");
                r.order_type = OrderType::Market;
                r.limit_price = None;
            },
            CheckOutcome::Fail,
            "must be limit",
        ),
        (
            |r| {
                r.quantity_base = d("300");
                r.time_in_force = TimeInForce::Ioc;
            },
            CheckOutcome::Fail,
            "ROD (DAY) only",
        ),
    ];
    for (edit, outcome, fragment) in cases {
        let result = checks::size_board_lot(&eq_ctx(|c| c.request = eq_request_with(edit)));
        assert_eq!(result.outcome, outcome, "{fragment}: {}", result.message);
        assert!(result.message.contains(fragment), "{}", result.message);
    }
}

/// Refuses 1-999 shares at brokers without odd lots; unknown capabilities
/// block and US listings skip.
#[test]
fn odd_lots_need_broker_support() {
    let odd = eq_request_with(|r| r.quantity_base = d("10"));
    let mut no_odd = sinopac();
    no_odd.odd_lot = false;
    assert_eq!(
        checks::size_board_lot(&eq_ctx(|c| {
            c.request = odd.clone();
            c.capabilities = Some(no_odd);
        }))
        .outcome,
        CheckOutcome::Fail
    );
    assert_eq!(
        checks::size_board_lot(&eq_ctx(|c| {
            c.request = odd;
            c.capabilities = None;
        }))
        .outcome,
        CheckOutcome::Unknown
    );
    let us_order = eq_request_with(|r| {
        r.instrument_id = AAPL.into();
        r.quantity_base = d("7");
    });
    assert_eq!(
        checks::size_board_lot(&eq_ctx(|c| {
            c.request = us_order;
            c.instrument = Some(us());
        }))
        .outcome,
        CheckOutcome::Skip
    );
}

/// Requires limit prices on the TWSE ladder tick of their price.
#[test]
fn ladder_ticks_in_size_tick() {
    let off = checks::size_tick(&eq_ctx(|c| c.request.limit_price = Some(d("600.5"))));
    assert_eq!(off.outcome, CheckOutcome::Fail);
    assert_eq!(off.limit.as_deref(), Some("1"));
    let on = checks::size_tick(&eq_ctx(|c| c.request.limit_price = Some(d("100.5"))));
    assert_eq!(on.outcome, CheckOutcome::Pass);
}

/// Keeps limit prices within +-10% of the previous close
/// (`test_daily_price_limits`, one row per parametrized case).
#[test]
fn daily_price_limits() {
    let cases = [
        ("660", CheckOutcome::Pass),
        ("661", CheckOutcome::Fail),
        ("540", CheckOutcome::Pass),
        ("539", CheckOutcome::Fail),
    ];
    for (price, outcome) in cases {
        let result = checks::size_price_limit(&eq_ctx(|c| c.request.limit_price = Some(d(price))));
        assert_eq!(result.outcome, outcome, "{price}");
        if outcome == CheckOutcome::Fail {
            assert!(result.message.contains("540-660"), "{}", result.message);
        }
    }
}

/// Skips market orders and US listings; an unknown reference fails closed.
#[test]
fn price_limit_skips_and_unknowns() {
    let market_order = eq_request_with(|r| {
        r.order_type = OrderType::Market;
        r.limit_price = None;
    });
    assert_eq!(
        checks::size_price_limit(&eq_ctx(|c| c.request = market_order)).outcome,
        CheckOutcome::Skip
    );
    assert_eq!(
        checks::size_price_limit(&eq_ctx(|c| c.previous_close = None)).outcome,
        CheckOutcome::Unknown
    );
    let us_order = eq_request_with(|r| {
        r.instrument_id = AAPL.into();
        r.limit_price = Some(d("190"));
    });
    assert_eq!(
        checks::size_price_limit(&eq_ctx(|c| {
            c.request = us_order;
            c.instrument = Some(us());
        }))
        .outcome,
        CheckOutcome::Skip
    );
}

/// Requires cash in the instrument currency for purchases; held sells
/// need none.
#[test]
fn cash_buying_power() {
    assert_eq!(
        checks::account_cash(&eq_ctx(|_| {})).outcome,
        CheckOutcome::Pass
    );
    let short = checks::account_cash(&eq_ctx(|c| {
        c.cash = Some(CashBalance::local("TWD", d("500000")));
    }));
    assert_eq!(short.outcome, CheckOutcome::Fail);
    assert_eq!(short.code, Some(ErrorCode::InsufficientMargin));
    let usd = checks::account_cash(&eq_ctx(|c| {
        c.cash = Some(CashBalance::local("USD", d("1000000000")));
    }));
    assert_eq!(usd.outcome, CheckOutcome::Fail);
    assert!(usd.message.contains("trades in TWD"), "{}", usd.message);
    assert_eq!(
        checks::account_cash(&eq_ctx(|c| c.cash = None)).outcome,
        CheckOutcome::Unknown
    );
    assert_eq!(
        checks::account_cash(&eq_ctx(|c| c.notional = None)).outcome,
        CheckOutcome::Unknown
    );
    let held_sell = checks::account_cash(&eq_ctx(|c| {
        c.request.side = OrderSide::Sell;
        c.position = Some(held("1000"));
        c.cash = None;
    }));
    assert_eq!(held_sell.outcome, CheckOutcome::Skip);
}

/// Trades cash accounts without leverage and never short.
#[test]
fn cash_account_rules() {
    let levered = checks::size_cash_account(&eq_ctx(|c| c.request.leverage = d("2")));
    assert_eq!(levered.outcome, CheckOutcome::Fail);
    assert!(levered.message.contains("leverage"), "{}", levered.message);
    let naked = checks::size_cash_account(&eq_ctx(|c| c.request.side = OrderSide::Sell));
    assert_eq!(naked.outcome, CheckOutcome::Fail);
    assert!(naked.message.contains("Long-only"), "{}", naked.message);
    let covered = checks::size_cash_account(&eq_ctx(|c| {
        c.request.side = OrderSide::Sell;
        c.position = Some(held("1000"));
    }));
    assert_eq!(covered.outcome, CheckOutcome::Pass);
    let us_sell = eq_request_with(|r| {
        r.instrument_id = AAPL.into();
        r.side = OrderSide::Sell;
        r.leverage = Decimal::ONE;
    });
    assert_eq!(
        checks::size_cash_account(&eq_ctx(|c| {
            c.request = us_sell;
            c.capabilities = Some(ibkr_caps(true, true));
        }))
        .outcome,
        CheckOutcome::Pass
    );
    assert_eq!(
        checks::size_cash_account(&eq_ctx(|c| c.capabilities = None)).outcome,
        CheckOutcome::Unknown
    );
}

/// Passes reduce-only sells on long-only accounts without native flags;
/// a reduce-only buy fails.
#[test]
fn reduce_only_sells_on_long_only_accounts() {
    let close = eq_request_with(|r| {
        r.side = OrderSide::Sell;
        r.reduce_only = true;
        r.position_effect = PositionEffect::Close;
    });
    assert_eq!(
        checks::size_order_type(&eq_ctx(|c| c.request = close.clone())).outcome,
        CheckOutcome::Pass
    );
    let mut cover = close;
    cover.side = OrderSide::Buy;
    assert_eq!(
        checks::size_order_type(&eq_ctx(|c| c.request = cover)).outcome,
        CheckOutcome::Fail
    );
}

/// Fails brackets at brokers without stop or GTC orders.
#[test]
fn brackets_need_stop_orders() {
    let with_bracket = eq_request_with(|r| {
        r.bracket = Bracket {
            stop_loss: Some(StopLossSpec {
                trigger: d("570"),
                basis: PriceBasis::Mark,
            }),
            take_profit: vec![TakeProfitSpec {
                trigger: d("650"),
                fraction: Decimal::ONE,
            }],
        };
    });
    let result = checks::protection_bracket(&eq_ctx(|c| c.request = with_bracket.clone()));
    assert_eq!(result.outcome, CheckOutcome::Fail);
    assert!(
        result.message.contains("stop-market") && result.message.contains("GTC"),
        "{}",
        result.message
    );
    let ok = checks::protection_bracket(&eq_ctx(|c| {
        c.request = with_bracket.clone();
        c.capabilities = Some(ibkr());
    }));
    assert_eq!(ok.outcome, CheckOutcome::Pass);
    assert_eq!(
        checks::protection_bracket(&eq_ctx(|_| {})).outcome,
        CheckOutcome::Skip
    );
    assert_eq!(
        checks::protection_bracket(&eq_ctx(|c| {
            c.request = with_bracket;
            c.capabilities = None;
        }))
        .outcome,
        CheckOutcome::Unknown
    );
    let tp_only = eq_request_with(|r| {
        r.bracket = Bracket {
            stop_loss: None,
            take_profit: vec![TakeProfitSpec {
                trigger: d("650"),
                fraction: Decimal::ONE,
            }],
        };
    });
    let mut no_limit = ibkr();
    no_limit.order_types = vec![OrderType::Market];
    let missing = checks::protection_bracket(&eq_ctx(|c| {
        c.request = tp_only;
        c.capabilities = Some(no_limit);
    }));
    assert!(missing.message.contains("limit"), "{}", missing.message);
}
