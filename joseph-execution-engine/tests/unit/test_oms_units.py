# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the OMS helper, valuation and domain coverage gaps."""

from __future__ import annotations

import asyncio
import dataclasses
import decimal
from typing import cast

import pytest

from joseph_execution.adapters import market_static
from joseph_execution.domain import accounts
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.domain import orders
from joseph_execution.oms import order_helpers
from joseph_execution.oms import valuation
from joseph_execution.platform import clock as clock_lib
from joseph_execution.ports import market as market_port
from joseph_execution.ports import trading

_Decimal = decimal.Decimal
BTC = "mock:perp:BTCUSD"
NOW = 1_000_000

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
    return intents.OrderIntentRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


def _bracketed(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a request carrying a stop-loss bracket.

    Args:
        **overrides: Request fields that replace the defaults.

    Returns:
        The market buy of ``_request`` plus a stop-loss leg at 94000.
    """
    return _request(
        bracket=intents.Bracket(
            stop_loss=intents.StopLossSpec(trigger=_Decimal(94000))
        ),
        **overrides,
    )


def _order(
    state: enums.OrderState = enums.OrderState.ACKNOWLEDGED,
    qty: str = "1",
) -> orders.Order:
    """Builds a paper limit buy of the mock BTC perp at 100.

    Args:
        state: Initial state.
        qty: Base quantity, as a decimal string.

    Returns:
        Order ``o1`` (client id ``c1``) in ``state``, version 0.
    """
    return orders.Order(
        order_id="o1",
        intent_id="i1",
        tenant_id="t",
        account_id="a",
        instrument_id=BTC,
        client_order_id="c1",
        mode=enums.OrderMode.PAPER,
        role=enums.OrderRole.PRIMARY,
        side=enums.OrderSide.BUY,
        order_type=enums.OrderType.LIMIT,
        time_in_force=enums.TimeInForce.GTC,
        quantity_base=_Decimal(qty),
        reduce_only=False,
        state=state,
        created_at_ms=1,
        updated_at_ms=1,
        limit_price=_Decimal(100),
    )


def _fill(fid: str, qty: str, price: str = "100") -> orders.Fill:
    """Builds a maker buy fill of order ``o1`` without fees.

    Args:
        fid: Venue fill id; the fill id is ``f-<fid>``.
        qty: Base quantity, as a decimal string.
        price: Fill price, as a decimal string.

    Returns:
        The fill.
    """
    return orders.Fill(
        fill_id=f"f-{fid}",
        order_id="o1",
        account_id="a",
        instrument_id=BTC,
        exchange_fill_id=fid,
        side=enums.OrderSide.BUY,
        price=_Decimal(price),
        quantity_base=_Decimal(qty),
        fee=_Decimal(0),
        fee_asset="USD",
        liquidity="maker",
        ts_ms=2,
        mode=enums.OrderMode.PAPER,
    )


class _BrokenGateway:
    """A market gateway whose every call fails."""

    async def quote(self, instrument_id: str) -> market.MarketQuote | None:
        """Raises for every quote request.

        Args:
            instrument_id: Instrument (ignored).

        Returns:
            Never; the call always raises.

        Raises:
            errors.ExecutionError: Always.
        """
        raise errors.ExecutionError("MARKET_STALE", "feed down")

    async def order_book(
        self, instrument_id: str, depth: int = 50
    ) -> market.BookView | None:
        """Raises for every book request.

        Args:
            instrument_id: Instrument (ignored).
            depth: Book depth (ignored).

        Returns:
            Never; the call always raises.

        Raises:
            errors.ExecutionError: Always.
        """
        raise errors.ExecutionError("MARKET_STALE", "feed down")


class _CountingGateway:
    """A market gateway that counts quote reads.

    Attributes:
        quotes: Number of quote reads served so far.
        fixed_quote: The quote every read returns.
    """

    def __init__(self) -> None:
        """Initializes the counter and a fixed quote."""
        self.quotes = 0
        self.fixed_quote = market.MarketQuote(
            BTC, enums.FeedState.LIVE, NOW, _Decimal(95000)
        )

    async def quote(self, instrument_id: str) -> market.MarketQuote | None:
        """Returns the fixed quote and counts the read.

        Args:
            instrument_id: Instrument (ignored).

        Returns:
            The fixed quote.
        """
        self.quotes += 1
        return self.fixed_quote

    async def order_book(
        self, instrument_id: str, depth: int = 50
    ) -> market.BookView | None:
        """Returns no book.

        Args:
            instrument_id: Instrument (ignored).
            depth: Book depth (ignored).

        Returns:
            Always ``None``.
        """
        return None


class _SnapshotAdapter:
    """A trading adapter whose balance snapshot always fails."""

    async def account_snapshot(
        self, account_id: str
    ) -> trading.VenueAccountSnapshot:
        """Raises for every snapshot request.

        Args:
            account_id: Account (ignored).

        Returns:
            Never; the call always raises.

        Raises:
            errors.ExecutionError: Always.
        """
        raise errors.ExecutionError("VENUE_UNAVAILABLE", "down")


# --- order_helpers ---------------------------------------------------------


def test_quantum_drops_trailing_zeros() -> None:
    """A trailing zero does not change the implied increment."""
    assert order_helpers.quantum(_Decimal("0.010")) == _Decimal("0.01")


def test_quantum_of_integer_is_one() -> None:
    """An integer quantity implies an increment of one."""
    assert order_helpers.quantum(_Decimal(2)) == _Decimal(1)


def test_quantum_of_non_finite_raises() -> None:
    """A non-finite quantity is rejected."""
    with pytest.raises(AssertionError):
        order_helpers.quantum(_Decimal("Infinity"))


def test_protection_info_empty_bracket() -> None:
    """A request without protective legs reports none requested."""
    info = order_helpers.protection_info(CAPS, _request())
    assert info["note"] == "No protective orders requested."
    assert info["native_stop_loss"] is True


def test_protection_info_native_venue_note() -> None:
    """Native SL and TP capabilities report the venue-held note."""
    info = order_helpers.protection_info(CAPS, _bracketed())
    assert "placed at the venue" in str(info["note"])


def test_protection_info_software_note() -> None:
    """Missing native capabilities report the software-managed note."""
    software = dataclasses.replace(CAPS, native_take_profit=False)
    info = order_helpers.protection_info(software, _bracketed())
    assert "software-managed" in str(info["note"])
    unknown = order_helpers.protection_info(None, _bracketed())
    assert "software-managed" in str(unknown["note"])


async def test_venue_balances_maps_adapter_failure() -> None:
    """A failing venue snapshot yields no balances."""
    account = accounts.Account(
        "venue-acct",
        "t",
        "binance",
        "Venue",
        enums.AccountStatus.CONNECTED,
        (enums.OrderMode.LIVE,),
        "USD",
        1,
        None,
        False,
    )
    balances = await order_helpers.venue_balances(
        cast(trading.TradingAdapter, _SnapshotAdapter()),
        account,
        enums.OrderMode.LIVE,
        CAPS,
    )
    assert balances is None


# --- valuation -------------------------------------------------------------


async def test_quote_or_none_maps_gateway_failure() -> None:
    """A failing gateway yields no quote instead of raising."""
    gateway = cast(market_port.MarketDataGateway, _BrokenGateway())
    assert await valuation.quote_or_none(gateway, BTC) is None


# --- market_static ---------------------------------------------------------


def test_set_quote_pins_the_instrument() -> None:
    """A pinned quote keeps its own observation time."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    quote = market.MarketQuote(BTC, enums.FeedState.LIVE, 123, _Decimal(95000))
    gateway.set_quote(quote)
    fetched = asyncio.run(gateway.quote(BTC))
    assert fetched is not None and fetched.as_of_ms == 123


def test_set_book_stale_clears_the_flag() -> None:
    """Clearing the stale flag yields a fresh book."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    gateway.set_book_stale(BTC, True)
    gateway.set_book_stale(BTC, False)
    book = asyncio.run(gateway.order_book(BTC, 50))
    assert book is not None and book.stale is False


def test_walk_moves_marks_within_budget() -> None:
    """The demo walk stays inside the basis-point budget."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    before: dict[str, decimal.Decimal] = {}
    for instrument in (BTC, "mock:perp:ETHUSD", "mock:perp:SOLUSD"):
        quote = asyncio.run(gateway.quote(instrument))
        assert quote is not None and quote.mark is not None
        before[instrument] = quote.mark
    gateway.walk(5)
    for instrument, mark in before.items():
        after = asyncio.run(gateway.quote(instrument))
        assert after is not None and after.mark is not None
        moved = abs(after.mark - mark) / mark * decimals.BPS
        assert moved <= 5.0001


def test_sessions_unavailable_returns_none() -> None:
    """An unavailable gateway reports no sessions."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    gateway.unavailable = True
    assert asyncio.run(gateway.sessions("24x7", 0, 1)) is None


def test_sessions_continuous_returns_empty() -> None:
    """A 24x7 calendar has no sessions."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    assert asyncio.run(gateway.sessions("24x7", 0, 1)) == ()


def test_sessions_unknown_calendar_returns_none() -> None:
    """An unconfigured calendar reports no sessions."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    assert asyncio.run(gateway.sessions("NOPE", 0, 1)) is None


def test_previous_close_handles_unavailable() -> None:
    """The previous close is unknown when the gateway is down."""
    gateway = market_static.StaticMarketDataGateway(clock_lib.ManualClock())
    gateway.set_previous_close(BTC, _Decimal(94000))
    assert asyncio.run(gateway.previous_close(BTC)) == _Decimal(94000)
    gateway.unavailable = True
    assert asyncio.run(gateway.previous_close(BTC)) is None


# --- decimals --------------------------------------------------------------


def test_to_decimal_rejects_unsupported_types() -> None:
    """Values that are not numbers are rejected."""
    with pytest.raises(ValueError):
        decimals.to_decimal(None)
    with pytest.raises(ValueError):
        decimals.to_decimal([1])


def test_floor_to_step_rejects_non_positive_step() -> None:
    """A non-positive step cannot floor a value."""
    with pytest.raises(ValueError):
        decimals.floor_to_step(decimals.ONE, decimals.ZERO)
    with pytest.raises(ValueError):
        decimals.floor_to_step(decimals.ONE, _Decimal(-1))


def test_round_to_step_rejects_non_positive_step() -> None:
    """A non-positive step cannot round a value."""
    with pytest.raises(ValueError):
        decimals.round_to_step(decimals.ONE, decimals.ZERO)


def test_is_multiple_rejects_non_positive_step() -> None:
    """A non-positive step makes every value a non-multiple."""
    assert decimals.is_multiple(decimals.ONE, decimals.ZERO) is False
    assert decimals.is_multiple(decimals.ONE, _Decimal(-1)) is False


# --- orders ----------------------------------------------------------------


def test_remaining_base_after_partial_fill() -> None:
    """The remaining base is the quantity less the filled base."""
    order = _order(qty="1")
    assert order.apply_fill(_fill("x1", "0.4"), 2) is True
    assert order.remaining_base == _Decimal("0.6")


def test_apply_fill_rejects_non_positive_quantity() -> None:
    """A fill without quantity is rejected."""
    order = _order()
    with pytest.raises(errors.ExecutionError) as caught:
        order.apply_fill(_fill("x1", "0"), 2)
    assert caught.value.code == "VALIDATION_FAILED"


def test_acknowledge_outside_submitting_only_touches() -> None:
    """An ACKNOWLEDGED order keeps its state on a late acknowledge."""
    order = _order(state=enums.OrderState.ACKNOWLEDGED)
    version = order.version
    order.acknowledge("x9", 5)
    assert order.state is enums.OrderState.ACKNOWLEDGED
    assert order.exchange_order_id == "x9"
    assert order.version == version + 1


def test_amend_sets_trigger_price() -> None:
    """An amendment carries a new trigger price."""
    order = _order()
    order.amend(5, trigger_price=_Decimal(99))
    assert order.trigger_price == _Decimal(99)
    assert order.version == 1


# --- intents ---------------------------------------------------------------


def test_trigger_price_rejected_for_market_order() -> None:
    """A market order cannot carry a trigger price."""
    with pytest.raises(errors.ExecutionError) as caught:
        _request(order_type=enums.OrderType.MARKET, trigger_price=_Decimal(99))
    assert caught.value.code == "VALIDATION_FAILED"


def test_negative_price_rejected() -> None:
    """A non-positive price is rejected."""
    with pytest.raises(errors.ExecutionError) as caught:
        _request(order_type=enums.OrderType.LIMIT, limit_price=_Decimal(-1))
    assert caught.value.code == "VALIDATION_FAILED"


def test_is_risk_reducing_flag() -> None:
    """The risk-reducing flag mirrors reduce_only."""
    assert _request(reduce_only=True).is_risk_reducing is True
    assert _request().is_risk_reducing is False


def test_price_hint_prefers_limit_then_trigger() -> None:
    """The price hint is the limit, else the trigger, else nothing."""
    limit = _request(order_type=enums.OrderType.LIMIT, limit_price=_Decimal(99))
    assert limit.price_hint == _Decimal(99)
    stop = _request(
        order_type=enums.OrderType.STOP_MARKET, trigger_price=_Decimal(98)
    )
    assert stop.price_hint == _Decimal(98)
    assert _request().price_hint is None


def test_from_contract_rejects_empty_body() -> None:
    """An empty contract body is rejected."""
    with pytest.raises(errors.ExecutionError) as caught:
        intents.OrderIntentRequest.from_contract({})
    assert caught.value.code == "VALIDATION_FAILED"


# --- market ----------------------------------------------------------------


def test_reference_price_falls_back() -> None:
    """The reference price falls back to last, then the mid."""
    last_only = market.MarketQuote(
        BTC, enums.FeedState.LIVE, NOW, None, _Decimal(100)
    )
    assert last_only.reference_price == _Decimal(100)
    mid = market.MarketQuote(
        BTC, enums.FeedState.LIVE, NOW, None, None, _Decimal(99), _Decimal(101)
    )
    assert mid.reference_price == _Decimal(100)
    empty = market.MarketQuote(BTC, enums.FeedState.LIVE, NOW)
    assert empty.reference_price is None


def test_spread_pct_edge_cases() -> None:
    """The spread is unknown without sides or with a non-positive mid."""
    one_sided = market.MarketQuote(
        BTC, enums.FeedState.LIVE, NOW, None, None, _Decimal(99), None
    )
    assert one_sided.reference_price is None
    assert one_sided.spread_pct is None
    crossed = market.MarketQuote(
        BTC, enums.FeedState.LIVE, NOW, None, None, _Decimal(-1), _Decimal(1)
    )
    assert crossed.spread_pct is None
    both = market.MarketQuote(
        BTC, enums.FeedState.LIVE, NOW, None, None, _Decimal(99), _Decimal(101)
    )
    assert both.spread_pct == _Decimal(2)


def test_walk_thin_book_returns_none() -> None:
    """A book too thin for the quantity has no average price."""
    book = market.BookView(BTC, (), ((_Decimal(100), _Decimal(1)),), NOW)
    assert book.walk(enums.OrderSide.BUY, _Decimal(5)) is None


def test_slippage_thin_book_returns_none() -> None:
    """Slippage of a book too thin to fill is unknown."""
    book = market.BookView(BTC, (), ((_Decimal(100), _Decimal(1)),), NOW)
    assert book.slippage_pct(enums.OrderSide.BUY, _Decimal(5)) is None
