# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the paper, shadow, live, resolver and market adapters."""

from __future__ import annotations

import asyncio
import dataclasses
import decimal
from collections.abc import Callable
from typing import TypeAlias

import httpx
import pytest
import respx

from joseph_execution.adapters import market_http
from joseph_execution.adapters import market_static
from joseph_execution.adapters import paper
from joseph_execution.adapters import resolver
from joseph_execution.adapters import shadow
from joseph_execution.adapters.venues import catalog
from joseph_execution.domain import accounts
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import market
from joseph_execution.platform import clock as clock_lib
from joseph_execution.ports import trading
from joseph_execution.testing import harness

_Decimal = decimal.Decimal
_State = enums.OrderState
BTC = "mock:perp:BTCUSD"
_Validate: TypeAlias = Callable[[str, str, object], None]


def _setup() -> tuple[
    paper.PaperTradingAdapter, market_static.StaticMarketDataGateway
]:
    """Builds a paper adapter over a static gateway.

    Returns:
        The adapter and the gateway, which share a manual clock; the gateway
        lists the mock instruments with their default demo marks.
    """
    clock = clock_lib.ManualClock()
    gateway = market_static.StaticMarketDataGateway(clock)
    return paper.PaperTradingAdapter(gateway, clock), gateway


def _req(cid: str, **overrides: object) -> trading.VenueOrderRequest:
    """Builds a venue request for account ``a``.

    Args:
        cid: Client order id.
        **overrides: Request fields that replace the defaults.

    Returns:
        By default a 0.01 BTC market IOC buy.
    """
    fields: dict[str, object] = {
        "account_id": "a",
        "instrument_id": BTC,
        "client_order_id": cid,
        "side": enums.OrderSide.BUY,
        "order_type": enums.OrderType.MARKET,
        "quantity_base": _Decimal("0.01"),
        "time_in_force": enums.TimeInForce.IOC,
        "reduce_only": False,
    }
    fields.update(overrides)
    return trading.VenueOrderRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


async def test_market_order_fills_at_ask_with_taker_fee() -> None:
    """Market orders fill at once at the ask, as taker, and open a position."""
    adapter, _ = _setup()
    result = await adapter.submit_order(_req("c1"))
    assert result.accepted and result.state.status is _State.FILLED
    assert result.fills[0].price == _Decimal("95000.1")
    assert result.fills[0].liquidity == "taker"
    positions = await adapter.list_positions("a")
    assert positions[0].signed_qty == _Decimal("0.01")


async def test_duplicate_client_id_is_deduplicated() -> None:
    """Resubmitting a client id returns the existing order."""
    adapter, _ = _setup()
    await adapter.submit_order(_req("c1"))
    again = await adapter.submit_order(_req("c1"))
    assert again.state.status is _State.FILLED
    assert len(await adapter.list_recent_fills("a")) == 1


async def test_limit_rests_then_fills_as_maker_on_tick() -> None:
    """Resting limits fill as maker at their price once the market crosses."""
    adapter, gateway = _setup()
    req = _req(
        "c1",
        order_type=enums.OrderType.LIMIT,
        limit_price=_Decimal(94000),
        time_in_force=enums.TimeInForce.GTC,
    )
    result = await adapter.submit_order(req)
    assert result.state.status is _State.ACKNOWLEDGED and not result.fills
    assert await adapter.tick() == 0
    gateway.set_mark(BTC, _Decimal(93990))
    assert await adapter.tick() == 1
    state = await adapter.get_order_by_client_id("a", "c1")
    assert state is not None and state.status is _State.FILLED
    fills = await adapter.list_recent_fills("a")
    assert fills[0].price == _Decimal(94000) and fills[0].liquidity == "maker"


async def test_partial_fills_on_tick() -> None:
    """A partial-fill fraction splits a resting fill until it completes."""
    adapter, gateway = _setup()
    adapter.faults.partial_fill_fraction = _Decimal("0.5")
    await adapter.submit_order(
        _req(
            "c1",
            order_type=enums.OrderType.LIMIT,
            limit_price=_Decimal(94000),
            quantity_base=_Decimal("0.02"),
            time_in_force=enums.TimeInForce.GTC,
        )
    )
    gateway.set_mark(BTC, _Decimal(93000))
    await adapter.tick()
    state = await adapter.get_order_by_client_id("a", "c1")
    assert state is not None and state.status is _State.PARTIALLY_FILLED
    assert state.filled_base == _Decimal("0.01")
    for _ in range(20):
        await adapter.tick()
    state = await adapter.get_order_by_client_id("a", "c1")
    assert state is not None and state.status is _State.FILLED
    fills = await adapter.list_recent_fills("a")
    assert sum(f.quantity_base for f in fills) == _Decimal("0.02")


async def test_stop_triggers_and_reduce_only_is_enforced() -> None:
    """Stops trigger on mark; reduce-only never opens a position."""
    adapter, gateway = _setup()
    lonely = await adapter.submit_order(
        _req("r1", side=enums.OrderSide.SELL, reduce_only=True)
    )
    assert lonely.state.status is _State.CANCELED
    await adapter.submit_order(_req("open"))
    await adapter.submit_order(
        _req(
            "sl",
            side=enums.OrderSide.SELL,
            reduce_only=True,
            order_type=enums.OrderType.STOP_MARKET,
            trigger_price=_Decimal(94000),
            time_in_force=enums.TimeInForce.GTC,
            quantity_base=_Decimal(1),
        )
    )
    gateway.set_mark(BTC, _Decimal(94500))
    assert await adapter.tick() == 0
    gateway.set_mark(BTC, _Decimal(93900))
    assert await adapter.tick() == 1
    positions = await adapter.list_positions("a")
    assert positions == []
    stop = await adapter.get_order_by_client_id("a", "sl")
    assert stop is not None and stop.filled_base == _Decimal("0.01")


async def test_post_only_and_ioc_semantics() -> None:
    """Crossing post-only orders reject; IOC limits cancel if not crossing."""
    adapter, _ = _setup()
    post = await adapter.submit_order(
        _req(
            "p",
            order_type=enums.OrderType.LIMIT,
            limit_price=_Decimal(96000),
            time_in_force=enums.TimeInForce.POST_ONLY,
        )
    )
    assert post.state.status is _State.REJECTED
    ioc = await adapter.submit_order(
        _req("i", order_type=enums.OrderType.LIMIT, limit_price=_Decimal(90000))
    )
    assert ioc.state.status is _State.CANCELED


async def test_fault_injection() -> None:
    """Faults produce timeouts, rejects, races and stream anomalies."""
    adapter, _ = _setup()
    adapter.faults.drop_ack_next = 1
    with pytest.raises(errors.AdapterTimeoutError):
        await adapter.submit_order(_req("lost"))
    found = await adapter.get_order_by_client_id("a", "lost")
    assert found is not None and found.status is _State.FILLED
    adapter.faults.timeout_before_next = 1
    with pytest.raises(errors.AdapterTimeoutError):
        await adapter.submit_order(_req("never"))
    assert await adapter.get_order_by_client_id("a", "never") is None
    adapter.faults.reject_next = 1
    rejected = await adapter.submit_order(_req("rej"))
    assert not rejected.accepted
    adapter.faults.unavailable = True
    with pytest.raises(errors.AdapterUnavailableError):
        await adapter.submit_order(_req("down"))
    assert await adapter.health() is enums.HealthState.UNAVAILABLE
    adapter.faults = paper.FaultPlan(duplicate_events=True, reverse_events=True)
    adapter.drain_events("a")
    await adapter.submit_order(_req("dup"))
    events = adapter.drain_events("a")
    assert len(events) == 4
    assert events[0].order is not None
    adapter.faults = paper.FaultPlan(query_by_client_id=False)
    with pytest.raises(errors.AdapterUnavailableError):
        await adapter.get_order_by_client_id("a", "dup")
    caps = await adapter.capabilities("a")
    assert not caps.query_by_client_id


async def test_cancel_race_reports_fill() -> None:
    """A fill that lands before the cancel is reported as FILLED."""
    adapter, _ = _setup()
    await adapter.submit_order(
        _req(
            "c",
            order_type=enums.OrderType.LIMIT,
            limit_price=_Decimal(94000),
            time_in_force=enums.TimeInForce.GTC,
        )
    )
    adapter.faults.fill_before_cancel_next = 1
    state = await adapter.cancel_order("a", "c")
    assert state.status is _State.FILLED


async def test_shadow_records_without_sending() -> None:
    """Shadow orders are only recorded, with their deviation from the mark."""
    clock = clock_lib.ManualClock()
    gateway = market_static.StaticMarketDataGateway(clock)
    adapter = shadow.ShadowAdapter(gateway, clock)
    await adapter.submit_order(_req("s1"))
    assert len(adapter.records) == 1
    record = adapter.records[0]
    assert record.decision_mark == _Decimal(95000)
    assert record.deviation_bps is not None and record.deviation_bps > 0
    caps = await adapter.capabilities("a")
    assert "never sent" in caps.notes[0]


async def test_live_adapters_fail_closed(contract_validate: _Validate) -> None:
    """Every live venue adapter refuses trading and reports unavailable."""
    adapters = catalog.build_live_adapters()
    assert sorted(adapters) == [
        "binance",
        "bitget",
        "hyperliquid",
        "lighter",
        "mexc",
    ]
    for venue, adapter in adapters.items():
        caps = await adapter.capabilities("x")
        assert caps.status is enums.TradingStatus.TRADING_UNAVAILABLE
        contract_validate(
            "execution.schema.json",
            "TradingCapabilities",
            caps.to_contract(),
        )
        assert await adapter.health() is enums.HealthState.UNAVAILABLE
        with pytest.raises(errors.AdapterUnavailableError) as info:
            await adapter.submit_order(_req("x"))
        assert info.value.code == "LIVE_TRADING_DISABLED"
        for call in (
            adapter.cancel_order("a", "x"),
            adapter.get_order_by_client_id("a", "x"),
            adapter.list_positions("a"),
        ):
            with pytest.raises(errors.AdapterUnavailableError):
                await call
        assert harness.live_calls(adapter)[0] == "submit_order", venue
    mexc = await adapters["mexc"].capabilities("x")
    assert any("eligibility" in note for note in mexc.notes)


def test_resolver_routes_by_mode() -> None:
    """PAPER and SHADOW resolve to simulators, LIVE to the account venue."""
    adapter, gateway = _setup()
    shadow_adapter = shadow.ShadowAdapter(gateway, clock_lib.ManualClock())
    live = catalog.build_live_adapters()
    registry = resolver.AdapterRegistry(adapter, shadow_adapter, live)
    account = accounts.Account(
        "a", "t", "binance", "x", enums.AccountStatus.CONNECTED, (), "USD", 1
    )
    assert registry.resolve(account, enums.OrderMode.PAPER) is adapter
    assert registry.resolve(account, enums.OrderMode.SHADOW) is shadow_adapter
    assert registry.resolve(account, enums.OrderMode.LIVE) is live["binance"]
    mock = dataclasses.replace(account, venue="mock")
    assert registry.resolve(mock, enums.OrderMode.LIVE).name == "mock"


async def test_static_gateway_staleness_and_books() -> None:
    """Pinned quotes age; stale books are flagged; outages return None."""
    clock = clock_lib.ManualClock()
    gateway = market_static.StaticMarketDataGateway(clock)
    quote = await gateway.quote(BTC)
    assert quote is not None and quote.feed_state is enums.FeedState.DEMO
    gateway.set_mark(BTC, _Decimal(95000), as_of_ms=clock.now_ms())
    clock.advance(20_000)
    aged = await gateway.quote(BTC)
    assert aged is not None and aged.age_ms(clock.now_ms()) == 20_000
    gateway.set_book_stale(BTC)
    book = await gateway.order_book(BTC)
    assert book is not None and book.stale
    gateway.unavailable = True
    assert await gateway.quote(BTC) is None
    assert await gateway.instrument(BTC) is None


@respx.mock
async def test_http_gateway_parses_market_engine_contracts() -> None:
    """The HTTP gateway parses contract payloads and fails closed."""
    base = "http://market.test"
    respx.get(f"{base}/v1/instruments").mock(
        return_value=httpx.Response(
            200,
            json={
                "instruments": [
                    {
                        "instrument_id": "binance:perp:BTCUSDT",
                        "key": {"venue": "binance", "quote": "USDT"},
                        "tick_size": "0.1",
                        "lot_size": "0.001",
                        "min_qty": "0.001",
                        "min_notional": "100",
                        "contract_multiplier": "1",
                        "status": "TRADING",
                        "max_leverage": "125",
                    }
                ],
                "as_of_ms": 1,
            },
        )
    )
    respx.get(f"{base}/v1/market/snapshot").mock(
        return_value=httpx.Response(
            200,
            json={
                "instrument_id": "binance:perp:BTCUSDT",
                "mark": "95000",
                "last": "95001",
                "best_bid": "94999",
                "best_ask": "95001",
                "feed_state": "LIVE",
                "as_of_ms": 5,
                "stale": False,
                "data_age_ms": 1,
                "source": "binance.ws",
            },
        )
    )
    respx.get(f"{base}/v1/market/orderbook").mock(
        return_value=httpx.Response(
            200,
            json={
                "instrument_id": "binance:perp:BTCUSDT",
                "bids": [["94999", "1"]],
                "asks": [["95001", "2"]],
                "snapshot_ts_ms": 5,
                "received_at_ms": 5,
                "depth": 1,
                "stale": False,
                "source": "binance.rest",
            },
        )
    )
    gateway = market_http.HttpMarketDataGateway(base)
    meta = await gateway.instrument("binance:perp:BTCUSDT")
    assert meta is not None and meta.min_notional == _Decimal(100)
    quote = await gateway.quote("binance:perp:BTCUSDT")
    assert quote is not None and quote.feed_state is enums.FeedState.LIVE
    book = await gateway.order_book("binance:perp:BTCUSDT")
    assert book is not None and book.asks[0] == (_Decimal(95001), _Decimal(2))
    respx.get(f"{base}/v1/market/snapshot").mock(
        return_value=httpx.Response(
            200,
            json={
                "instrument_id": "binance:perp:BTCUSDT",
                "feed_state": "LIVE",
                "stale": True,
                "as_of_ms": 1,
            },
        )
    )
    stale = await gateway.quote("binance:perp:BTCUSDT")
    assert stale is not None and stale.feed_state is enums.FeedState.STALE
    respx.get(f"{base}/v1/market/snapshot").mock(
        side_effect=httpx.ConnectError("down")
    )
    assert await gateway.quote("binance:perp:BTCUSDT") is None
    await gateway.close()


class _CountingGateway(market_static.StaticMarketDataGateway):
    """A static gateway that counts quote reads.

    Attributes:
        quotes: Quote reads so far.
    """

    def __init__(self, clock: clock_lib.ManualClock) -> None:
        """Initializes the gateway.

        Args:
            clock: Time source.
        """
        super().__init__(clock)
        self.quotes = 0

    async def quote(self, instrument_id: str) -> market.MarketQuote | None:
        """Counts and returns the quote.

        Args:
            instrument_id: Instrument.

        Returns:
            The static quote.
        """
        self.quotes += 1
        return await super().quote(instrument_id)


def _resting(cid: str) -> trading.VenueOrderRequest:
    """Builds a resting BTC GTC limit buy at 90,000.

    Args:
        cid: Client order id.

    Returns:
        The request.
    """
    return _req(
        cid,
        order_type=enums.OrderType.LIMIT,
        limit_price=_Decimal(90000),
        time_in_force=enums.TimeInForce.GTC,
    )


async def test_resting_orders_share_one_quote_per_instrument() -> None:
    """A tick reads each instrument once; ticks reuse it within the interval.

    Submissions always read fresh prices (and the first tick reuses that
    read), a quote older than the interval is read again, and without an
    interval every tick reads once.
    """
    clock = clock_lib.ManualClock()
    gateway = _CountingGateway(clock)
    quotes = paper.QuoteCache(gateway, clock, interval_ms=3_000)
    sim = paper.PaperTradingAdapter(gateway, clock, quotes=quotes)
    for index in range(5):
        await sim.submit_order(_resting(f"rest-{index}"))
    assert gateway.quotes == 5
    await sim.tick()
    assert gateway.quotes == 5
    clock.advance(3_000)
    await sim.tick()
    assert gateway.quotes == 6
    clock.advance(1_000)
    await sim.tick()
    assert gateway.quotes == 6
    clock.advance(2_000)
    await sim.tick()
    assert gateway.quotes == 7
    every_tick = paper.PaperTradingAdapter(gateway, clock)
    for index in range(3):
        await every_tick.submit_order(_resting(f"each-{index}"))
    before = gateway.quotes
    await every_tick.tick()
    await every_tick.tick()
    assert gateway.quotes == before + 2


class _SlowGateway(market_static.StaticMarketDataGateway):
    """A static gateway whose first quote waits until released.

    Attributes:
        release: Set to let the waiting quote answer.
    """

    def __init__(self, clock: clock_lib.ManualClock) -> None:
        """Initializes the gateway.

        Args:
            clock: Time source.
        """
        super().__init__(clock)
        self.release = asyncio.Event()

    async def quote(self, instrument_id: str) -> market.MarketQuote | None:
        """Waits for the release once, then returns the quote.

        Args:
            instrument_id: Instrument.

        Returns:
            The static quote.
        """
        if not self.release.is_set():
            await self.release.wait()
        return await super().quote(instrument_id)


async def test_a_tick_never_matches_an_order_still_being_submitted() -> None:
    """A tick during a submission's market read does not fill it again."""
    clock = clock_lib.ManualClock()
    gateway = _SlowGateway(clock)
    sim = paper.PaperTradingAdapter(gateway, clock)
    submitting = asyncio.create_task(sim.submit_order(_req("m1")))
    await asyncio.sleep(0)
    ticking = asyncio.create_task(sim.tick())
    await asyncio.sleep(0)
    gateway.release.set()
    result = await submitting
    await ticking
    assert result.state.status is _State.FILLED
    assert len(await sim.list_recent_fills("a")) == 1
