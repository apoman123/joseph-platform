# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the OMS guard branches the baseline suite leaves open."""

from __future__ import annotations

import decimal

import pytest

from joseph_execution.domain import deployments
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import intents
from joseph_execution.ports import trading
from joseph_execution.testing import harness

_Decimal = decimal.Decimal
_State = enums.OrderState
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


# --- submit guards ----------------------------------------------------------


async def test_blank_and_oversized_idempotency_key_rejected() -> None:
    """A blank or 200+ character key is refused before anything else."""
    h = harness.build()
    oms = h.container.services.oms
    for key in ("", "   ", "k" * 201):
        with pytest.raises(errors.ExecutionError) as caught:
            await oms.submit_intent(_TENANT_A, _req(), key)
        assert caught.value.code == "VALIDATION_FAILED"


async def test_unknown_deployment_id_rejected() -> None:
    """A missing or foreign-tenant deployment is NOT_FOUND."""
    h = harness.build()
    services = h.container.services
    dep = services.deployments.create(
        harness.TENANT_B,
        "ema-trend-long:v3",
        harness.PAPER_B,
        enums.DeploymentMode.PAPER,
        deployments.DeploymentLimits(
            _Decimal(50000), 3, _Decimal(1000), (harness.BTC,), _Decimal(5)
        ),
        deployments.SizingModel("FIXED_QTY", fixed_qty=_Decimal("0.01")),
    )
    with pytest.raises(errors.ExecutionError) as caught:
        await services.oms.submit_intent(
            _TENANT_A, _req(), "k1", deployment_id="dep-nope"
        )
    assert caught.value.code == "NOT_FOUND"
    with pytest.raises(errors.ExecutionError) as caught:
        await services.oms.submit_intent(
            _TENANT_A, _req(), "k2", deployment_id=dep.deployment_id
        )
    assert caught.value.code == "NOT_FOUND"


# --- send guards ------------------------------------------------------------


async def _submit_unavailable(
    request: trading.VenueOrderRequest,
) -> trading.VenueSubmitResult:
    """Refuses every submit as if the venue were down.

    Args:
        request: Order (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.AdapterUnavailableError: Always.
    """
    raise errors.AdapterUnavailableError("simulator down")


async def _submit_explodes(
    request: trading.VenueOrderRequest,
) -> trading.VenueSubmitResult:
    """Raises an unexpected error for every submit.

    Args:
        request: Order (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        RuntimeError: Always.
    """
    raise RuntimeError("simulator bug")


async def test_adapter_unavailable_fails_order_and_releases_margin(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A refused submit fails the order and frees its reservation."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "submit_order", _submit_unavailable)
    oms = h.container.services.oms
    result = await oms.submit_intent(_TENANT_A, _req(), "k")
    assert result.orders[0].state is _State.FAILED
    with h.container.uow_factory() as uow:
        assert uow.reservations.active_total(harness.PAPER_A) == 0
        actions = [e.action for e in uow.audit.chain("tenant-a")]
    assert "order.failed" in actions


async def test_unexpected_submit_error_moves_order_to_unknown(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Any other adapter error leaves the outcome unknown, never resent."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "submit_order", _submit_explodes)
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.UNKNOWN_RECONCILING


# --- context guards ---------------------------------------------------------


async def _instrument_down(instrument_id: str) -> object:
    """Refuses every instrument query.

    Args:
        instrument_id: Instrument (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("MARKET_STALE", "feed down")


async def _caps_down(account_id: str) -> object:
    """Refuses every capabilities query.

    Args:
        account_id: Account (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("VENUE_UNAVAILABLE", "down")


async def _book_down(instrument_id: str, depth: int = 50) -> object:
    """Refuses every book query.

    Args:
        instrument_id: Instrument (ignored).
        depth: Book depth (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("MARKET_STALE", "feed down")


async def test_unknown_instrument_blocks_submission(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Without instrument metadata the intent is denied, never sent."""
    h = harness.build()
    monkeypatch.setattr(h.market, "instrument", _instrument_down)
    oms = h.container.services.oms
    result = await oms.submit_intent(_TENANT_A, _req(), "k")
    assert not result.decision.allowed
    assert result.orders == ()
    assert h.container.paper.submit_calls == 0


async def test_venue_caps_failure_blocks_submission(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Unknown capabilities or an unreadable book fail the intent closed."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "capabilities", _caps_down)
    monkeypatch.setattr(h.market, "order_book", _book_down)
    oms = h.container.services.oms
    result = await oms.submit_intent(_TENANT_A, _req(), "k")
    assert not result.decision.allowed
    assert result.orders == ()


# --- reconcile and dispatch guards ------------------------------------------


async def test_reconcile_and_dispatch_of_finished_order_are_noops() -> None:
    """A terminal order is only outbox-finished; a missing one returns."""
    h = harness.build()
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.FILLED
    await oms.reconcile_order(order.order_id)
    await oms.dispatch_order(order.order_id)
    await oms.reconcile_order("missing")
    assert oms.get_order(_TENANT_A, order.order_id).state is _State.FILLED


async def test_cancel_pending_absent_at_venue_is_failed() -> None:
    """A CANCEL_PENDING order the venue never saw is failed, not stuck.

    Reconciliation of a cancel whose venue record is gone takes the
    CANCEL_PENDING -> FAILED edge: the order reaches its terminal state,
    its margin is released, the RECONCILE outbox item is finished and
    the dispatch loop stops retrying it.
    """
    h = harness.build()
    oms = h.container.services.oms
    resting = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[
        0
    ]
    h.container.paper.faults.cancel_timeout_next = 1
    pending = await oms.cancel_order(_TENANT_A, resting.order_id)
    assert pending.state is _State.CANCEL_PENDING
    sim_state = h.container.paper._acct(harness.PAPER_A)
    sim_state.orders.pop(resting.client_order_id)
    await oms.reconcile_order(resting.order_id)
    final = oms.get_order(_TENANT_A, resting.order_id)
    assert final.state is _State.FAILED
    assert final.state_reason == "venue has no record of the order"
    with h.container.uow_factory() as uow:
        assert uow.reservations.active_total(harness.PAPER_A) == 0
        items = uow.outbox.for_aggregate(resting.order_id)
        assert items
        assert all(item.status != "PENDING" for item in items)
    h.clock.advance(60_000)
    assert await oms.dispatch_pending() == 0
    assert oms.get_order(_TENANT_A, resting.order_id).state is _State.FAILED


async def test_resubmit_budget_exhausted_fails() -> None:
    """An absent order beyond the resubmit budget is failed, not resent."""
    h = harness.build()
    oms = h.container.services.oms
    h.container.paper.faults.timeout_before_next = 1
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.UNKNOWN_RECONCILING
    with h.container.uow_factory() as uow:
        stored = uow.orders.get(order.order_id)
        assert stored is not None
        version = stored.version
        stored.submit_attempts = 3
        uow.orders.save(stored, version)
    await oms.reconcile_order(order.order_id)
    final = oms.get_order(_TENANT_A, order.order_id)
    assert final.state is _State.FAILED
    assert h.container.paper.submit_calls == 1


# --- cancel guards ----------------------------------------------------------


async def test_cancel_of_reconciling_order_is_refused() -> None:
    """While the outcome is reconciled, cancel raises ORDER_UNKNOWN."""
    h = harness.build()
    oms = h.container.services.oms
    h.container.paper.faults.drop_ack_next = 1
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.UNKNOWN_RECONCILING
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.cancel_order(_TENANT_A, order.order_id)
    assert caught.value.code == "ORDER_UNKNOWN"
    assert caught.value.retryable


async def test_cancel_before_submit_cancels_locally() -> None:
    """A RESERVED order is canceled locally and its margin released."""
    h = harness.build()
    oms = h.container.services.oms
    oms.settings = type(oms.settings)(inline_dispatch=False)
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.RESERVED
    canceled = await oms.cancel_order(_TENANT_A, order.order_id)
    assert canceled.state is _State.CANCELED
    with h.container.uow_factory() as uow:
        assert uow.reservations.active_total(harness.PAPER_A) == 0


async def _cancel_refused(
    account_id: str, client_order_id: str
) -> trading.VenueOrderState:
    """Refuses every cancel with a venue error.

    Args:
        account_id: Account (ignored).
        client_order_id: Client id (ignored).

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("VENUE_UNAVAILABLE", "venue down")


async def _cancel_rejected(
    account_id: str, client_order_id: str
) -> trading.VenueOrderState:
    """Answers every cancel with an acknowledge (the cancel lost).

    Args:
        account_id: Account (ignored).
        client_order_id: Client id of the order.

    Returns:
        An ACKNOWLEDGED state with no fills.
    """
    return trading.VenueOrderState(
        client_order_id=client_order_id,
        exchange_order_id="sim-x",
        status=_State.ACKNOWLEDGED,
        filled_base=_Decimal(0),
        reason="cancel rejected",
        ts_ms=1,
    )


async def test_cancel_venue_error_restores_working(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A venue error during cancel returns the order to its state."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "cancel_order", _cancel_refused)
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    restored = await oms.cancel_order(_TENANT_A, order.order_id)
    assert restored.state is _State.ACKNOWLEDGED
    assert "cancel failed" in (restored.state_reason or "")


async def test_cancel_rejected_by_venue_restores_working(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A venue that answers ACKNOWLEDGED to a cancel keeps it working."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "cancel_order", _cancel_rejected)
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    restored = await oms.cancel_order(_TENANT_A, order.order_id)
    assert restored.state is _State.ACKNOWLEDGED
    assert "cancel rejected" in (restored.state_reason or "")


# --- protective children ----------------------------------------------------


async def test_tp_leg_rounded_to_zero_is_skipped() -> None:
    """A take-profit leg below the lot is dropped; the SL leg stays."""
    h = harness.build()
    oms = h.container.services.oms
    bracket = {
        "stop_loss": {"trigger": "94000", "basis": "mark"},
        "take_profit": [{"trigger": "97000", "fraction": "0.05"}],
    }
    await oms.submit_intent(_TENANT_A, _req(bracket=bracket), "k")
    children = [o for o in oms.list_orders(_TENANT_A) if o.parent_order_id]
    assert {c.role for c in children} == {enums.OrderRole.STOP_LOSS}
