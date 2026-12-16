# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the amend and close-request guard branches."""

from __future__ import annotations

import decimal

import pytest

from joseph_execution.domain import accounts
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.testing import harness

_Decimal = decimal.Decimal
_State = enums.OrderState
_TENANT_A = harness.TENANT_A

NO_AMEND_CAPS = accounts.TradingCapabilities(
    "mock",
    enums.TradingStatus.AVAILABLE,
    tuple(enums.OrderType),
    tuple(enums.TimeInForce),
    True,
    True,
    True,
    False,
    False,
    False,
    ("ONE_WAY",),
    (enums.MarginMode.ISOLATED,),
    True,
    True,
)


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


async def _caps_without_amend(account_id: str) -> accounts.TradingCapabilities:
    """Reports a venue without the amend capability.

    Args:
        account_id: Account (ignored).

    Returns:
        The fixed capabilities.
    """
    return NO_AMEND_CAPS


async def _instrument_unknown(
    instrument_id: str,
) -> market.InstrumentMeta | None:
    """Reports no instrument metadata.

    Args:
        instrument_id: Instrument (ignored).

    Returns:
        Always ``None``.
    """
    return None


# --- amend guards -----------------------------------------------------------


async def test_amend_of_non_working_order_conflicts() -> None:
    """Only ACKNOWLEDGED and PARTIALLY_FILLED orders can be amended."""
    h = harness.build()
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _req(), "k")).orders[0]
    assert order.state is _State.FILLED
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.amend_order(_TENANT_A, order.order_id, None, None, None, None)
    assert caught.value.code == "CONFLICT"


async def test_amend_unsupported_venue(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A venue without the amend capability refuses with UNSUPPORTED."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "capabilities", _caps_without_amend)
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    assert order.state is _State.ACKNOWLEDGED
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.amend_order(_TENANT_A, order.order_id, None, None, None, None)
    assert caught.value.code == "UNSUPPORTED"


async def test_amend_without_instrument_metadata(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """An unknown instrument makes the amendment MARKET_STALE."""
    h = harness.build()
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    monkeypatch.setattr(h.market, "instrument", _instrument_unknown)
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.amend_order(_TENANT_A, order.order_id, None, None, None, None)
    assert caught.value.code == "MARKET_STALE"


async def test_amend_off_lot_quantity_rejected() -> None:
    """A quantity off the lot grid is refused with INVALID_LOT_SIZE."""
    h = harness.build()
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.amend_order(
            _TENANT_A, order.order_id, None, None, _Decimal("0.0005"), None
        )
    assert caught.value.code == "INVALID_LOT_SIZE"


async def test_amend_off_tick_price_rejected() -> None:
    """A price off the tick grid is refused with INVALID_TICK_SIZE."""
    h = harness.build()
    oms = h.container.services.oms
    order = (await oms.submit_intent(_TENANT_A, _limit("90000"), "k")).orders[0]
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.amend_order(
            _TENANT_A, order.order_id, _Decimal("90000.0001"), None, None, None
        )
    assert caught.value.code == "INVALID_TICK_SIZE"


# --- close guards -----------------------------------------------------------


async def test_close_request_validation_guards() -> None:
    """Bad fractions, order types and unknown positions are refused."""
    h = harness.build()
    oms = h.container.services.oms
    for fraction in (_Decimal(0), _Decimal("1.5"), _Decimal(-1)):
        with pytest.raises(errors.ExecutionError) as caught:
            await oms.close_request(
                _TENANT_A, "pos-1", fraction, enums.OrderType.MARKET, None
            )
        assert caught.value.code == "VALIDATION_FAILED"
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.close_request(
            _TENANT_A,
            "pos-1",
            _Decimal(1),
            enums.OrderType.STOP_MARKET,
            None,
        )
    assert caught.value.code == "VALIDATION_FAILED"
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.close_request(
            _TENANT_A, "pos-nope", _Decimal(1), enums.OrderType.MARKET, None
        )
    assert caught.value.code == "NOT_FOUND"


async def test_close_foreign_position_is_not_found() -> None:
    """Another tenant's position is NOT_FOUND for this caller."""
    h = harness.build()
    oms = h.container.services.oms
    await oms.submit_intent(
        harness.TENANT_B, _req(account_id=harness.PAPER_B), "b"
    )
    positions = await oms.list_positions(harness.TENANT_B)
    pos_id = str(positions[0]["position_id"])
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.close_request(
            _TENANT_A, pos_id, _Decimal(1), enums.OrderType.MARKET, None
        )
    assert caught.value.code == "NOT_FOUND"


async def test_close_partial_needs_instrument_and_lot(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A partial close needs metadata and a lot-rounded quantity."""
    h = harness.build()
    oms = h.container.services.oms
    await oms.submit_intent(_TENANT_A, _req(), "k")
    positions = await oms.list_positions(_TENANT_A)
    pos_id = str(positions[0]["position_id"])
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.close_request(
            _TENANT_A, pos_id, _Decimal("0.05"), enums.OrderType.MARKET, None
        )
    assert caught.value.code == "INVALID_LOT_SIZE"
    monkeypatch.setattr(h.market, "instrument", _instrument_unknown)
    with pytest.raises(errors.ExecutionError) as caught:
        await oms.close_request(
            _TENANT_A, pos_id, _Decimal("0.5"), enums.OrderType.MARKET, None
        )
    assert caught.value.code == "MARKET_STALE"
