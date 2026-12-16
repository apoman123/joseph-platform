# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the kill-switch guard branches the suite leaves open."""

from __future__ import annotations

import pytest

from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import identity
from joseph_execution.domain import intents
from joseph_execution.domain import orders
from joseph_execution.oms import service as oms_service
from joseph_execution.testing import harness

_TENANT_A = harness.TENANT_A


def _req(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a market buy request from the harness body.

    Args:
        **overrides: Contract body fields passed on to
            ``harness.intent_body``.

    Returns:
        The request; by default a 0.010 BTC paper market buy for tenant A.
    """
    return intents.OrderIntentRequest.from_contract(
        harness.intent_body(**overrides)
    )


def _limit(price: str, **overrides: object) -> intents.OrderIntentRequest:
    """Builds a GTC limit buy.

    Args:
        price: Limit price, as a decimal string.
        **overrides: Further body fields passed on to ``_req``.

    Returns:
        The limit request.
    """
    return _req(
        order_type="limit", limit_price=price, time_in_force="GTC", **overrides
    )


async def _cancel_refused(
    principal: identity.Principal, order_id: str
) -> orders.Order:
    """Refuses every cancel.

    Args:
        principal: Caller (ignored).
        order_id: Order (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("ORDER_UNKNOWN", "cancel is not safe yet")


async def _submit_refused(
    principal: identity.Principal,
    request: intents.OrderIntentRequest,
    idempotency_key: str,
    *,
    deployment_id: str | None = None,
    signal_age_ms: int | None = None,
) -> oms_service.SubmitResult:
    """Refuses every submission.

    Args:
        principal: Caller (ignored).
        request: Request (ignored).
        idempotency_key: Key (ignored).
        deployment_id: Deployment (ignored).
        signal_age_ms: Signal age (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("MARKET_STALE", "feed down")


async def test_scoped_switch_needs_a_target() -> None:
    """A scoped switch without a target is VALIDATION_FAILED."""
    h = harness.build()
    switches = h.container.services.kill_switches
    for scope in (
        enums.KillSwitchScope.ACCOUNT,
        enums.KillSwitchScope.STRATEGY,
    ):
        with pytest.raises(errors.ExecutionError) as caught:
            await switches.set(
                _TENANT_A, scope, None, True, False, False, "test"
            )
        assert caught.value.code == "VALIDATION_FAILED"


async def test_account_switch_requires_own_account() -> None:
    """An ACCOUNT switch targets only the caller's own accounts."""
    h = harness.build()
    switches = h.container.services.kill_switches
    for target in ("acct-nope", harness.PAPER_B):
        with pytest.raises(errors.ExecutionError) as caught:
            await switches.set(
                _TENANT_A,
                enums.KillSwitchScope.ACCOUNT,
                target,
                True,
                False,
                False,
                "test",
            )
        assert caught.value.code == "NOT_FOUND"


async def test_strategy_switch_never_flattens() -> None:
    """Strategy switches block exposure but never flatten positions."""
    h = harness.build()
    services = h.container.services
    await services.oms.submit_intent(_TENANT_A, _req(), "open")
    switch = await services.kill_switches.set(
        _TENANT_A,
        enums.KillSwitchScope.STRATEGY,
        "ema-trend-long:v3",
        True,
        False,
        True,
        "test",
    )
    assert switch.engaged
    assert len(await services.oms.list_positions(_TENANT_A)) == 1


async def test_cancel_failure_during_engage_is_skipped(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failing cancel is logged and skipped; the switch stays engaged."""
    h = harness.build()
    services = h.container.services
    order = (
        await services.oms.submit_intent(_TENANT_A, _limit("90000"), "k")
    ).orders[0]
    monkeypatch.setattr(services.oms, "cancel_order", _cancel_refused)
    switch = await services.kill_switches.set(
        _TENANT_A,
        enums.KillSwitchScope.ACCOUNT,
        harness.PAPER_A,
        True,
        True,
        False,
        "test",
    )
    assert switch.engaged
    working = services.oms.get_order(_TENANT_A, order.order_id)
    assert working.state is enums.OrderState.ACKNOWLEDGED


async def test_flatten_failure_during_engage_is_skipped(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failing flatten is skipped; the position and switch remain."""
    h = harness.build()
    services = h.container.services
    await services.oms.submit_intent(_TENANT_A, _req(), "open")
    monkeypatch.setattr(services.oms, "submit_intent", _submit_refused)
    switch = await services.kill_switches.set(
        _TENANT_A,
        enums.KillSwitchScope.ACCOUNT,
        harness.PAPER_A,
        True,
        False,
        True,
        "test",
    )
    assert switch.engaged
    assert len(await services.oms.list_positions(_TENANT_A)) == 1
