# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the risk-check branches the baseline suite leaves open."""

from __future__ import annotations

import dataclasses
import decimal

import pytest

from joseph_execution.domain import accounts
from joseph_execution.domain import deployments
from joseph_execution.domain import enums
from joseph_execution.domain import identity
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.risk import checks
from joseph_execution.risk import context
from joseph_execution.risk import limits

_Decimal = decimal.Decimal
_Outcome = enums.CheckOutcome
NOW = 1_000_000
BTC = "mock:perp:BTCUSD"

PAPER = accounts.Account(
    "acct",
    "t",
    "mock",
    "Paper",
    enums.AccountStatus.CONNECTED,
    (enums.OrderMode.PAPER, enums.OrderMode.SHADOW),
    "USD",
    1,
    _Decimal(100000),
    True,
)
CAPS = accounts.TradingCapabilities(
    "mock",
    enums.TradingStatus.AVAILABLE,
    tuple(enums.OrderType),
    tuple(enums.TimeInForce),
    True,
    True,
    True,
    False,
    True,
    False,
    ("ONE_WAY",),
    (enums.MarginMode.ISOLATED,),
    True,
    True,
)
INSTRUMENT = market.InstrumentMeta(
    BTC,
    "mock",
    _Decimal("0.1"),
    _Decimal("0.001"),
    _Decimal("0.001"),
    enums.InstrumentStatus.TRADING,
    min_notional=_Decimal(5),
    max_leverage=_Decimal(50),
)
QUOTE = market.MarketQuote(
    BTC,
    enums.FeedState.LIVE,
    NOW,
    _Decimal(95000),
    _Decimal(95000),
    _Decimal("94999.9"),
    _Decimal("95000.1"),
)
BOOK = market.BookView(
    BTC,
    ((_Decimal("94999.9"), _Decimal(10)),),
    ((_Decimal("95000.1"), _Decimal(10)),),
    NOW,
)


def _request(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a market buy request.

    Args:
        **overrides: Request fields that replace the defaults.

    Returns:
        By default a manual paper IOC market buy of 0.01 BTC.
    """
    fields: dict[str, object] = {
        "account_id": "acct",
        "instrument_id": BTC,
        "side": enums.OrderSide.BUY,
        "position_effect": enums.PositionEffect.OPEN,
        "order_type": enums.OrderType.MARKET,
        "quantity_base": _Decimal("0.01"),
        "time_in_force": enums.TimeInForce.IOC,
        "reduce_only": False,
        "mode": enums.OrderMode.PAPER,
        "source": enums.IntentSource.MANUAL_TICKET,
    }
    fields.update(overrides)
    return intents.OrderIntentRequest(**fields)  # type: ignore[arg-type]  # fields holds each field's own type


def _deployment(**overrides: object) -> deployments.Deployment:
    """Builds an enabled PAPER deployment with generous limits.

    Args:
        **overrides: Deployment fields that replace the defaults.

    Returns:
        A deployment bound to strategy version ``s:v1``.
    """
    fields: dict[str, object] = {
        "deployment_id": "d1",
        "tenant_id": "t",
        "strategy_version_id": "s:v1",
        "account_id": "acct",
        "mode": enums.DeploymentMode.PAPER,
        "state": enums.DeploymentState.ENABLED,
        "limits": deployments.DeploymentLimits(
            _Decimal(50000), 3, _Decimal(1000), (), _Decimal(5)
        ),
        "sizing": deployments.SizingModel("RISK_PCT", risk_pct=_Decimal(1)),
        "created_at_ms": NOW,
        "updated_at_ms": NOW,
    }
    fields.update(overrides)
    return deployments.Deployment(**fields)  # type: ignore[arg-type]  # fields holds each field's own type


def _ctx(**overrides: object) -> context.RiskContext:
    """Builds a context in which every check passes.

    Args:
        **overrides: Context fields that replace the defaults.

    Returns:
        A paper context for ``_request()`` on the ``PAPER`` account.
    """
    fields: dict[str, object] = {
        "request": _request(),
        "principal": identity.Principal("t", "u"),
        "now_ms": NOW,
        "limits": limits.RiskLimits(),
        "live_trading_enabled": False,
        "emergency_halt": False,
        "account": PAPER,
        "capabilities": CAPS,
        "adapter_health": enums.HealthState.HEALTHY,
        "instrument": INSTRUMENT,
        "quote": QUOTE,
        "book": BOOK,
        "position": None,
        "open_position_count": 0,
        "gross_notional": _Decimal(0),
        "equity": _Decimal(100000),
        "available_margin": _Decimal(100000),
        "daily_realized_pnl": _Decimal(0),
        "account_state_unknown": False,
        "kill_switches": (),
        "deployment": None,
        "signal_age_ms": None,
        "signal_intents": 0,
        "strategy_open_orders": 0,
        "recent_rejects": 0,
        "notional": _Decimal(950),
        "margin_required": _Decimal(950),
        "slippage_pct": _Decimal("0.0001"),
    }
    fields.update(overrides)
    return context.RiskContext(**fields)  # type: ignore[arg-type]  # fields holds each field's own type


def test_identity_scope_without_account_fails() -> None:
    """A missing account fails the identity scope check."""
    result = checks.identity_scope(_ctx(account=None))
    assert result.outcome is _Outcome.FAIL
    assert result.code == "NOT_FOUND"


def test_size_quantity_above_maximum_fails() -> None:
    """A quantity above the instrument maximum fails the size check."""
    instrument = dataclasses.replace(INSTRUMENT, max_qty=_Decimal("0.005"))
    result = checks.size_quantity(_ctx(instrument=instrument))
    assert result.outcome is _Outcome.FAIL
    assert result.code == "INVALID_LOT_SIZE"


def test_size_tick_without_instrument_is_unknown() -> None:
    """A bracketed order without instrument metadata is UNKNOWN."""
    request = _request(
        order_type=enums.OrderType.LIMIT,
        limit_price=_Decimal(94000),
        time_in_force=enums.TimeInForce.GTC,
    )
    result = checks.size_tick(_ctx(request=request, instrument=None))
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "INVALID_TICK_SIZE"


def test_size_min_notional_without_notional_is_unknown() -> None:
    """An unknown notional against a published minimum is UNKNOWN."""
    result = checks.size_min_notional(_ctx(notional=None))
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "MIN_NOTIONAL"


def test_size_price_band_without_reference_is_unknown() -> None:
    """A limit order without a quote has no reference price band."""
    request = _request(
        order_type=enums.OrderType.LIMIT,
        limit_price=_Decimal(94000),
        time_in_force=enums.TimeInForce.GTC,
    )
    result = checks.size_price_band(_ctx(request=request, quote=None))
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "RISK_LIMIT"


def test_size_order_type_without_capabilities_is_unknown() -> None:
    """Unknown capabilities leave the order type UNKNOWN."""
    result = checks.size_order_type(_ctx(capabilities=None))
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "UNSUPPORTED_ORDER_TYPE"


def test_size_order_type_rejects_unsupported_time_in_force() -> None:
    """A time in force the venue does not offer fails the check."""
    caps = dataclasses.replace(CAPS, time_in_force=(enums.TimeInForce.IOC,))
    result = checks.size_order_type(
        _ctx(
            capabilities=caps,
            request=_request(time_in_force=(enums.TimeInForce.GTC)),
        )
    )
    assert result.outcome is _Outcome.FAIL
    assert result.code == "UNSUPPORTED_ORDER_TYPE"


def test_exposure_limits_deployment_notional_cap() -> None:
    """An order above the deployment notional cap fails the check."""
    dep = _deployment(
        limits=deployments.DeploymentLimits(
            _Decimal(500), 3, _Decimal(1000), (), _Decimal(5)
        )
    )
    result = checks.exposure_limits(_ctx(deployment=dep))
    assert result.outcome is _Outcome.FAIL
    assert result.code == "RISK_LIMIT"


def test_exposure_daily_loss_without_pnl_is_unknown() -> None:
    """An unknown daily PnL leaves the daily loss check UNKNOWN."""
    result = checks.exposure_daily_loss(_ctx(daily_realized_pnl=None))
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "RISK_LIMIT"


def test_decision_quality_mode_mismatch_fails() -> None:
    """A PAPER order on an AUTO_LIVE deployment fails the check."""
    request = _request(
        source=enums.IntentSource.STRATEGY,
        strategy_version_id="s:v1",
        signal_id="sig-1",
    )
    dep = _deployment(mode=enums.DeploymentMode.AUTO_LIVE)
    result = checks.decision_quality(_ctx(request=request, deployment=dep))
    assert result.outcome is _Outcome.FAIL
    assert result.code == "TRADE_MODE_DISABLED"


def test_decision_quality_without_signal_age_is_unknown() -> None:
    """A strategy order without a signal age is UNKNOWN."""
    request = _request(
        source=enums.IntentSource.STRATEGY,
        strategy_version_id="s:v1",
        signal_id="sig-1",
    )
    result = checks.decision_quality(
        _ctx(request=request, deployment=_deployment(), signal_age_ms=None)
    )
    assert result.outcome is _Outcome.UNKNOWN
    assert result.code == "RISK_LIMIT"


@pytest.mark.parametrize(
    ("mode", "outcome"),
    [
        (enums.OrderMode.LIVE, _Outcome.FAIL),
        (enums.OrderMode.PAPER, _Outcome.WARN),
    ],
)
def test_connectivity_degraded(
    mode: enums.OrderMode, outcome: _Outcome
) -> None:
    """A degraded venue fails LIVE orders and warns paper ones."""
    request = _request(mode=mode)
    result = checks.connectivity(
        _ctx(request=request, adapter_health=enums.HealthState.DEGRADED)
    )
    assert result.outcome is outcome
    assert result.code == "VENUE_UNAVAILABLE"


def test_protection_software_managed_warns() -> None:
    """A bracket without venue-held stops warns about software management."""
    caps = dataclasses.replace(CAPS, native_stop_loss=False)
    request = _request(
        bracket=intents.Bracket(
            stop_loss=intents.StopLossSpec(trigger=_Decimal(94000))
        )
    )
    result = checks.protection(_ctx(request=request, capabilities=caps))
    assert result.outcome is _Outcome.WARN
