# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Interactive Brokers adapter against a fake IB."""

from __future__ import annotations

import asyncio
import datetime
import decimal
import importlib
import types
from typing import Any
from typing import NoReturn

import pytest

from joseph_execution.adapters import market_static
from joseph_execution.adapters.brokers import base
from joseph_execution.adapters.brokers import ibkr
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.platform import clock as clock_lib
from joseph_execution.ports import trading
from joseph_execution.testing import equities as fixtures
from joseph_execution.testing import fake_ib

_Decimal = decimal.Decimal
_State = enums.OrderState
MONDAY = datetime.date(2026, 11, 23)
ACCOUNT = "acct-ib"
NUMBER = "DU1234567"


class _Rig:
    """An IBKR adapter wired to a fake IB client, clock and market gateway.

    Attributes:
        adapter: Adapter under test; ``ACCOUNT`` maps to ``NUMBER``.
        ib: Fake IB client the adapter talks to.
        factory: Factory that hands out ``ib`` and counts the clients made.
        clock: Manual clock, at 10:00 New York on ``MONDAY``.
        gateway: Static market gateway with the securities fixtures.
    """

    def __init__(self, gate: str | None = None, **config: Any) -> None:
        """Builds the rig.

        Args:
            gate: Reason the adapter is gated; ``None`` leaves it open.
            **config: ``IbkrConfig`` fields that replace the short test
                timeouts.
        """
        self.clock = clock_lib.ManualClock(fixtures.new_york(MONDAY, 10))
        self.gateway = market_static.StaticMarketDataGateway(self.clock)
        fixtures.install(self.gateway, MONDAY)
        self.ib = fake_ib.FakeIB()
        self.factory = fake_ib.FakeIbFactory(self.ib)
        settings = {
            "ack_timeout_s": 0.05,
            "commission_wait_s": 0.01,
            "reconnect_base_s": 0.001,
            "reconnect_max_s": 0.002,
            **config,
        }
        self.adapter = ibkr.IbkrAdapter(
            ibkr.IbkrConfig(**settings),
            lambda: self.factory,
            self.gateway,
            self.clock,
            {ACCOUNT: NUMBER}.get,
            gate,
        )

    def cid(self, n: int, age_ms: int = 0) -> str:
        """Builds a Joseph client id created ``age_ms`` ago.

        Args:
            n: Distinguishing number, the id's random part.
            age_ms: Age of the id, in milliseconds.

        Returns:
            ``j`` + 12 hex digits of the creation ms + 18 hex digits of ``n``.
        """
        return f"j{self.clock.now_ms() - age_ms:012x}{n:018x}"


def _req(cid: str, **overrides: object) -> trading.VenueOrderRequest:
    """Builds a venue request for AAPL.

    Args:
        cid: Client order id.
        **overrides: Request fields that replace the defaults.

    Returns:
        By default a DAY limit buy of 10 AAPL at 190.01 on ``ACCOUNT``.
    """
    fields: dict[str, object] = {
        "account_id": ACCOUNT,
        "instrument_id": fixtures.AAPL,
        "client_order_id": cid,
        "side": enums.OrderSide.BUY,
        "order_type": enums.OrderType.LIMIT,
        "quantity_base": _Decimal(10),
        "time_in_force": enums.TimeInForce.DAY,
        "reduce_only": False,
        "limit_price": _Decimal("190.01"),
    }
    fields.update(overrides)
    return trading.VenueOrderRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


def _missing_module(name: str) -> NoReturn:
    """Fails like ``importlib.import_module`` without the ``ibkr`` extra.

    Args:
        name: Module name.

    Raises:
        ImportError: Always.
    """
    raise ImportError(name)


async def test_gated_adapter_never_creates_a_client() -> None:
    """While gated nothing connects and every call is refused."""
    rig = _Rig(gate="live trading is disabled")
    caps = await rig.adapter.capabilities(ACCOUNT)
    assert caps.status is enums.TradingStatus.TRADING_UNAVAILABLE
    assert "live trading is disabled" in caps.notes[-1]
    assert await rig.adapter.health() is enums.HealthState.UNAVAILABLE
    calls = (
        rig.adapter.submit_order(_req(rig.cid(1))),
        rig.adapter.cancel_order(ACCOUNT, "x"),
        rig.adapter.amend_order(ACCOUNT, "x", _Decimal(1), None, None),
        rig.adapter.get_order_by_client_id(ACCOUNT, "x"),
        rig.adapter.account_snapshot(ACCOUNT),
        rig.adapter.list_positions(ACCOUNT),
        rig.adapter.list_open_orders(ACCOUNT),
        rig.adapter.list_recent_fills(ACCOUNT),
    )
    for call in calls:
        with pytest.raises(errors.AdapterUnavailableError) as info:
            await call
        assert info.value.code == "LIVE_TRADING_DISABLED"
    with pytest.raises(errors.AdapterUnavailableError):
        await anext(rig.adapter.stream_account_events(ACCOUNT))
    assert not rig.adapter.bind(ACCOUNT)
    assert await rig.adapter.resync() == 0
    assert rig.factory.created == 0 and rig.ib.connects == []
    assert "submit_order" in rig.adapter.calls


async def test_capabilities_negotiate_with_the_gateway() -> None:
    """Capabilities connect and verify the managed account."""
    rig = _Rig(host="ib-gateway", port=4004, client_id=9)
    caps = await rig.adapter.capabilities(ACCOUNT)
    assert caps.status is enums.TradingStatus.AVAILABLE
    assert caps.tradable_venues == ("nasdaq", "nyse", "cboe")
    assert caps.outside_rth and caps.cash_account and caps.simulation
    assert rig.ib.connects == [
        {"host": "ib-gateway", "port": 4004, "client_id": 9}
    ]
    assert await rig.adapter.health() is enums.HealthState.HEALTHY
    assert set(rig.ib.requests) >= {"open", "completed", "executions"}
    unbound = await rig.adapter.capabilities("other")
    assert "no IBKR account number" in unbound.notes[-1]
    rig.ib.managed = ["U7654321"]
    foreign = await rig.adapter.capabilities(ACCOUNT)
    assert foreign.status is enums.TradingStatus.TRADING_UNAVAILABLE
    assert "***4567" in foreign.notes[-1]


async def test_readonly_and_unreachable_gateways_are_unavailable() -> None:
    """Read-only sessions and a down gateway cannot trade."""
    readonly = _Rig(readonly=True)
    caps = await readonly.adapter.capabilities(ACCOUNT)
    assert "read-only" in caps.notes[-1]
    down = _Rig()
    down.ib.connect_failures = 1
    caps = await down.adapter.capabilities(ACCOUNT)
    assert "unreachable" in caps.notes[-1]
    assert await down.adapter.health() is enums.HealthState.UNAVAILABLE
    with pytest.raises(errors.AdapterUnavailableError):
        await _Rig(short_selling=True).adapter.submit_order(
            _req("x", account_id="nobody")
        )


def test_order_mapping() -> None:
    """Venue requests map to IBKR order types, TIF and outsideRth."""
    limit = ibkr.order_fields(_req("j1", outside_rth=True), NUMBER)
    assert limit == {
        "action": "BUY",
        "totalQuantity": 10,
        "orderType": "LMT",
        "tif": "DAY",
        "outsideRth": True,
        "orderRef": "j1",
        "account": NUMBER,
        "transmit": True,
        "lmtPrice": _Decimal("190.01"),
    }
    market = ibkr.order_fields(
        _req(
            "j2",
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            side=enums.OrderSide.SELL,
            time_in_force=enums.TimeInForce.IOC,
        ),
        NUMBER,
    )
    assert (market["orderType"], market["action"], market["tif"]) == (
        "MKT",
        "SELL",
        "IOC",
    )
    assert "lmtPrice" not in market
    stop = ibkr.order_fields(
        _req(
            "j3",
            order_type=enums.OrderType.STOP_MARKET,
            limit_price=None,
            trigger_price=_Decimal(180),
            time_in_force=enums.TimeInForce.GTC,
        ),
        NUMBER,
    )
    assert (stop["orderType"], stop["auxPrice"]) == ("STP", _Decimal(180))
    stop_limit = ibkr.order_fields(
        _req(
            "j4",
            order_type=enums.OrderType.STOP_LIMIT,
            trigger_price=_Decimal(185),
        ),
        NUMBER,
    )
    assert stop_limit["orderType"] == "STP LMT"
    assert (stop_limit["lmtPrice"], stop_limit["auxPrice"]) == (
        _Decimal("190.01"),
        _Decimal(185),
    )
    with pytest.raises(errors.AdapterUnavailableError):
        ibkr.order_fields(_req("j5", time_in_force=enums.TimeInForce.FOK), "x")
    with pytest.raises(errors.AdapterUnavailableError):
        ibkr.order_fields(_req("j6", quantity_base=_Decimal("0.5")), "x")


def test_contract_naming() -> None:
    """Listing exchanges map to primaryExchange; share classes use spaces."""
    assert ibkr.primary_exchange("Nasdaq", "nasdaq") == "NASDAQ"
    assert ibkr.primary_exchange("NYSE Arca", "nyse") == "ARCA"
    assert ibkr.primary_exchange("NYSE American", "nyse") == "AMEX"
    assert ibkr.primary_exchange(None, "nyse") == "NYSE"
    assert ibkr.primary_exchange("Cboe", "nasdaq") == "NASDAQ"
    assert ibkr.primary_exchange("Cboe BZX", "cboe") == "BATS"
    assert ibkr.primary_exchange(None, "cboe") == "BATS"
    with pytest.raises(errors.AdapterUnavailableError):
        ibkr.primary_exchange(None, "twse")
    assert ibkr.ib_symbol("BRK.B") == "BRK B"
    assert ibkr.joseph_symbol("BRK B") == "BRK.B"
    assert ibkr.fill_id("0000e0d5.65f1a2b3.01.02") == (
        "ibkr-0000e0d5.65f1a2b3.01"
    )
    assert ibkr.fill_id("abc") == "ibkr-abc"


async def test_submit_acknowledges_and_is_idempotent() -> None:
    """Orders are qualified, placed once and acknowledged."""
    rig = _Rig()
    cid = rig.cid(1)
    request = _req(cid, instrument_id=fixtures.SPY, limit_price=_Decimal(580))
    result = await rig.adapter.submit_order(request)
    assert result.accepted and result.state.status is _State.ACKNOWLEDGED
    assert result.state.exchange_order_id == "900001"
    placed = rig.ib.placed[0]
    assert placed.orderRef == cid and placed.account == NUMBER
    assert rig.ib.trades()[0].contract.primaryExchange == "ARCA"
    again = await rig.adapter.submit_order(request)
    assert again.accepted and len(rig.ib.placed) == 1
    events = rig.adapter.drain_events(ACCOUNT)
    assert [e.order.status for e in events if e.order] == [_State.ACKNOWLEDGED]
    assert rig.adapter.event_accounts() == []


async def test_cboe_listings_qualify_on_bats() -> None:
    """A Cboe BZX ETF is SMART-routed with primaryExchange BATS."""
    rig = _Rig()
    result = await rig.adapter.submit_order(
        _req(rig.cid(1), instrument_id=fixtures.GOVT, limit_price=_Decimal(23))
    )
    assert result.accepted
    contract = rig.ib.trades()[0].contract
    assert (contract.symbol, contract.exchange) == ("GOVT", "SMART")
    assert contract.primaryExchange == "BATS"


async def test_rejections_and_unknown_outcomes() -> None:
    """Error 201 rejects; a missing acknowledgement is an unknown outcome."""
    rig = _Rig()
    rig.ib.reject_next = (201, "Order rejected - reason: no permissions")
    rejected = await rig.adapter.submit_order(_req(rig.cid(1)))
    assert not rejected.accepted and rejected.state.status is _State.REJECTED
    assert "no permissions" in (rejected.state.reason or "")
    rig.ib.ack = None
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.submit_order(_req(rig.cid(2)))
    rig.ib.unknown_symbols.add("MSFT")
    with pytest.raises(errors.AdapterUnavailableError) as info:
        await rig.adapter.submit_order(
            _req(rig.cid(3), instrument_id="nasdaq:stock:MSFT")
        )
    assert info.value.code == "UNSUPPORTED"
    with pytest.raises(errors.AdapterUnavailableError):
        await rig.adapter.submit_order(
            _req(rig.cid(4), instrument_id="binance:perp:BTCUSDT")
        )
    assert len(rig.ib.placed) == 2


async def test_fills_carry_commissions() -> None:
    """Fills are emitted with their commission, or after a short wait."""
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    trade = rig.ib.trades()[0]
    rig.ib.execute(trade, 4, 190.01, commission=1.25)
    rig.ib.execute(trade, 6, 190.0, commission=None)
    events = rig.adapter.drain_events(ACCOUNT)
    fills = [e.fill for e in events if e.fill]
    assert fills[0] is not None and fills[0].fee == _Decimal("1.25")
    assert len(fills) == 1
    await asyncio.sleep(0.05)
    late = [e.fill for e in rig.adapter.drain_events(ACCOUNT) if e.fill]
    assert late[0] is not None and late[0].fee == _Decimal(0)
    assert late[0].quantity_base == _Decimal(6) and late[0].liquidity == "taker"
    states = [e.order.status for e in events if e.order]
    assert _State.PARTIALLY_FILLED in states
    listed = await rig.adapter.list_recent_fills(ACCOUNT)
    assert {f.price for f in listed} == {_Decimal("190.01"), _Decimal(190)}
    assert await rig.adapter.list_recent_fills(ACCOUNT, 2**62) == []
    assert await rig.adapter.list_open_orders(ACCOUNT) == []


async def test_cancel_paths() -> None:
    """Cancels confirm, conflict on IBKR errors or stay unknown."""
    rig = _Rig()
    first = rig.cid(1)
    await rig.adapter.submit_order(_req(first))
    state = await rig.adapter.cancel_order(ACCOUNT, first)
    assert state.status is _State.CANCELED
    assert (await rig.adapter.cancel_order(ACCOUNT, first)).status is (
        _State.CANCELED
    )
    assert len(rig.ib.canceled) == 1
    second = rig.cid(2)
    await rig.adapter.submit_order(_req(second))
    rig.ib.cancel_mode = "error"
    with pytest.raises(errors.ExecutionError) as info:
        await rig.adapter.cancel_order(ACCOUNT, second)
    assert info.value.code == "CONFLICT"
    third = rig.cid(3)
    rig.ib.cancel_mode = "ok"
    await rig.adapter.submit_order(_req(third))
    rig.ib.cancel_mode = "hold"
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.cancel_order(ACCOUNT, third)
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.get_order_by_client_id(ACCOUNT, third)
    with pytest.raises(errors.ExecutionError) as missing:
        await rig.adapter.cancel_order(ACCOUNT, rig.cid(9))
    assert missing.value.code == "NOT_FOUND"


async def test_cancel_refusal_is_a_conflict_not_a_rejection() -> None:
    """A refused cancel (10148) conflicts; the order is never REJECTED.

    ``ib_async`` marks the trade ``Cancelled`` with error 10148 before the
    adapter sees the error; the order is still IBKR's to report.
    """
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    rig.adapter.drain_events(ACCOUNT)
    rig.ib.cancel_mode = "error"
    with pytest.raises(errors.ExecutionError) as info:
        await rig.adapter.cancel_order(ACCOUNT, cid)
    assert info.value.code == "CONFLICT"
    assert "cannot be cancelled" in info.value.message
    trade = rig.ib.trades()[0]
    assert trade.log[-1].errorCode == 10148
    assert trade.orderStatus.status == "PendingCancel"
    events = rig.adapter.drain_events(ACCOUNT)
    assert [e for e in events if e.order] == []
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.get_order_by_client_id(ACCOUNT, cid)
    # IBKR's own report settles it: the order had filled.
    rig.ib.execute(trade, 10, 190.01)
    states = [
        e.order.status for e in rig.adapter.drain_events(ACCOUNT) if e.order
    ]
    assert states == [_State.FILLED]
    found = await rig.adapter.get_order_by_client_id(ACCOUNT, cid)
    assert found is not None and found.status is _State.FILLED
    assert ibkr.map_status(trade) is _State.FILLED


async def test_refused_cancel_then_cancel_reports_canceled() -> None:
    """After a refused cancel, a later real cancel is CANCELED, not REJECTED."""
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    rig.ib.cancel_mode = "error"
    with pytest.raises(errors.ExecutionError):
        await rig.adapter.cancel_order(ACCOUNT, cid)
    rig.ib.cancel_mode = "ok"
    state = await rig.adapter.cancel_order(ACCOUNT, cid)
    assert state.status is _State.CANCELED
    assert state.reason is None


async def test_amend_modifies_the_working_order() -> None:
    """Amendments re-place the same IBKR order id."""
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    state = await rig.adapter.amend_order(
        ACCOUNT, cid, _Decimal(189), None, _Decimal(20)
    )
    assert state.status is _State.ACKNOWLEDGED
    order = rig.ib.trades()[0].order
    assert (order.lmtPrice, order.totalQuantity) == (_Decimal(189), 20)
    assert rig.ib.placed[-1] is order
    stop = rig.cid(2)
    await rig.adapter.submit_order(
        _req(
            stop,
            order_type=enums.OrderType.STOP_MARKET,
            limit_price=None,
            trigger_price=_Decimal(180),
        )
    )
    await rig.adapter.amend_order(ACCOUNT, stop, None, _Decimal(181), None)
    assert rig.ib.trades()[1].order.auxPrice == _Decimal(181)
    assert rig.ib.trades()[1].log[-1].message == "Modified"
    await rig.adapter.cancel_order(ACCOUNT, cid)
    with pytest.raises(errors.ExecutionError) as done:
        await rig.adapter.amend_order(ACCOUNT, cid, _Decimal(188), None, None)
    assert done.value.code == "CONFLICT"
    with pytest.raises(errors.ExecutionError) as missing:
        await rig.adapter.amend_order(
            ACCOUNT, rig.cid(7), _Decimal(1), None, None
        )
    assert missing.value.code == "NOT_FOUND"


async def test_amend_waits_for_ibkr_and_conflicts_on_refusal() -> None:
    """Amend returns IBKR's answer; a refused modification is a CONFLICT.

    ``ib_async`` logs ``Modify`` before IBKR answers, so the log alone
    must not count as the answer.
    """
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    rig.adapter.drain_events(ACCOUNT)
    rig.ib.modify_mode = "error"
    rig.ib.modify_error = (201, "Order rejected - reason: account DU1234567")
    with pytest.raises(errors.ExecutionError) as info:
        await rig.adapter.amend_order(ACCOUNT, cid, _Decimal(150), None, None)
    assert info.value.code == "CONFLICT"
    assert "***4567" in info.value.message
    assert "DU1234567" not in info.value.message
    trade = rig.ib.trades()[0]
    assert trade.log[-1].errorCode == 201
    assert trade.orderStatus.status == "Submitted"
    assert [e for e in rig.adapter.drain_events(ACCOUNT) if e.order] == []
    found = await rig.adapter.get_order_by_client_id(ACCOUNT, cid)
    assert found is not None and found.status is _State.ACKNOWLEDGED
    rig.ib.modify_mode = "hold"
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.amend_order(ACCOUNT, cid, _Decimal(151), None, None)
    rig.ib.modify_mode = "ok"
    state = await rig.adapter.amend_order(
        ACCOUNT, cid, _Decimal(152), None, None
    )
    assert state.status is _State.ACKNOWLEDGED
    canceled = await rig.adapter.cancel_order(ACCOUNT, cid)
    assert canceled.status is _State.CANCELED


async def test_amend_of_a_presubmitted_order_waits_for_the_echo() -> None:
    """An unchanged PreSubmitted status is answered by the openOrder echo."""
    rig = _Rig()
    rig.ib.ack = "PreSubmitted"
    stop = rig.cid(1)
    await rig.adapter.submit_order(
        _req(
            stop,
            order_type=enums.OrderType.STOP_MARKET,
            limit_price=None,
            trigger_price=_Decimal(180),
        )
    )
    rig.ib.trades()[0].log.clear()
    state = await rig.adapter.amend_order(
        ACCOUNT, stop, None, _Decimal("181.5"), None
    )
    assert state.status is _State.ACKNOWLEDGED
    assert [e.message for e in rig.ib.trades()[0].log] == ["Modify"]
    wrong = rig.ib.openOrderEvent.handlers[0]
    rig.ib.modify_mode = "hold"
    task = asyncio.ensure_future(
        rig.adapter.amend_order(ACCOUNT, stop, None, _Decimal(182), None)
    )
    await asyncio.sleep(0)
    # An echo of other values is not the answer.
    rig.ib.trades()[0].order.auxPrice = 181.5
    wrong(rig.ib.trades()[0])
    with pytest.raises(errors.AdapterTimeoutError):
        await task


async def test_query_by_client_id() -> None:
    """Orders are found by orderRef; absence is confirmed only if recent."""
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    found = await rig.adapter.get_order_by_client_id(ACCOUNT, cid)
    assert found is not None and found.status is _State.ACKNOWLEDGED
    assert await rig.adapter.get_order_by_client_id(ACCOUNT, rig.cid(2)) is None
    with pytest.raises(errors.AdapterTimeoutError):
        await rig.adapter.get_order_by_client_id(
            ACCOUNT, rig.cid(3, age_ms=13 * 3_600_000)
        )
    restarted = _Rig()
    restarted.ib = rig.ib
    restarted.factory.ib = rig.ib
    rig.ib._connected = False
    state = await restarted.adapter.get_order_by_client_id(ACCOUNT, cid)
    assert state is not None and state.client_order_id == cid


async def test_connectivity_codes_drive_health() -> None:
    """TWS connectivity codes map to adapter health and trigger resyncs."""
    rig = _Rig()
    await rig.adapter.capabilities(ACCOUNT)
    rig.ib.errorEvent.emit(-1, 1100, "Connectivity lost", None)
    assert await rig.adapter.health() is enums.HealthState.UNAVAILABLE
    rig.ib.requests.clear()
    rig.ib.errorEvent.emit(-1, 1102, "restored - data maintained", None)
    await asyncio.sleep(0)
    assert await rig.adapter.health() is enums.HealthState.HEALTHY
    assert "open" in rig.ib.requests
    rig.ib.errorEvent.emit(-1, 100, "Max rate exceeded", None)
    assert await rig.adapter.health() is enums.HealthState.DEGRADED
    rig.ib.errorEvent.emit(-1, 504, "Not connected", None)
    assert await rig.adapter.health() is enums.HealthState.UNAVAILABLE
    rig.ib.errorEvent.emit(-1, 2104, "Market data farm OK", None)
    rig.ib.errorEvent.emit(77, 202, "Order canceled", None)


async def test_reconnect_resyncs_missed_events() -> None:
    """After a disconnect the adapter reconnects and replays missed fills."""
    rig = _Rig()
    cid = rig.cid(1)
    await rig.adapter.submit_order(_req(cid))
    rig.adapter.drain_events(ACCOUNT)
    trade = rig.ib.trades()[0]
    rig.ib.connect_failures = 1
    rig.ib.disconnect()
    assert await rig.adapter.health() is enums.HealthState.UNAVAILABLE
    assert rig.ib.trades() == []
    rig.ib.execute(trade, 10, 190.01, emit=False)
    for _ in range(50):
        await asyncio.sleep(0.005)
        if await rig.adapter.health() is enums.HealthState.HEALTHY:
            break
    assert await rig.adapter.health() is enums.HealthState.HEALTHY
    assert len(rig.ib.connects) == 3
    events = rig.adapter.drain_events(ACCOUNT)
    assert any(e.fill is not None for e in events)
    assert any(e.order and e.order.status is _State.FILLED for e in events)
    assert await rig.adapter.resync() == 0
    await rig.adapter.close()
    assert not rig.ib.isConnected()
    assert await rig.adapter.resync() == 0


async def _reconnected(rig: _Rig) -> None:
    """Drops the connection and waits until the adapter is back.

    Args:
        rig: Rig whose fake IB disconnects.
    """
    rig.ib.disconnect()
    for _ in range(100):
        await asyncio.sleep(0.005)
        if await rig.adapter.health() is enums.HealthState.HEALTHY:
            return
    raise AssertionError("the adapter did not reconnect")


async def test_reconnect_rebinds_tracked_orders() -> None:
    """After a reconnect, cancels, amends and fills reach the new trades."""
    rig = _Rig()
    first, second = rig.cid(1), rig.cid(2)
    await rig.adapter.submit_order(_req(first))
    await rig.adapter.submit_order(_req(second))
    old = rig.ib.trades()[0]
    await _reconnected(rig)
    fresh = rig.ib.trades()[0]
    assert fresh is not old and fresh.order.orderRef == first
    state = await rig.adapter.cancel_order(ACCOUNT, first)
    assert state.status is _State.CANCELED
    amended = await rig.adapter.amend_order(
        ACCOUNT, second, _Decimal(189), None, None
    )
    assert amended.status is _State.ACKNOWLEDGED
    rig.adapter.drain_events(ACCOUNT)
    rig.ib.execute(rig.ib.trades()[1], 10, 189.0)
    found = await rig.adapter.get_order_by_client_id(ACCOUNT, second)
    assert found is not None and found.status is _State.FILLED


async def test_bound_accounts_receive_orders_placed_before_restart() -> None:
    """Bound accounts route events of orders this process did not place."""
    first = _Rig()
    cid = first.cid(1)
    await first.adapter.submit_order(_req(cid))
    second = _Rig()
    second.ib = first.ib
    second.factory.ib = first.ib
    first.ib._connected = False
    assert second.adapter.bind(ACCOUNT)
    assert not second.adapter.bind("unknown")
    await second.adapter.capabilities(ACCOUNT)
    assert second.adapter.event_accounts() == [ACCOUNT]
    first.ib.execute(first.ib.trades()[0], 10, 190.0)
    events = second.adapter.drain_events(ACCOUNT)
    assert any(e.fill is not None for e in events)


async def test_account_summary_and_positions() -> None:
    """Balances and positions map from the IBKR account summary."""
    rig = _Rig()
    rig.ib.summary = [
        fake_ib.FakeAccountValue(NUMBER, "NetLiquidation", "25000.5", "USD"),
        fake_ib.FakeAccountValue(NUMBER, "AvailableFunds", "12000", "USD"),
        fake_ib.FakeAccountValue(NUMBER, "SettledCash", "9000", "USD"),
        fake_ib.FakeAccountValue(NUMBER, "TotalCashValue", "10000", "USD"),
        fake_ib.FakeAccountValue("U999", "NetLiquidation", "1", "USD"),
    ]
    snap = await rig.adapter.account_snapshot(ACCOUNT)
    assert (snap.equity, snap.available_margin) == (
        _Decimal("25000.5"),
        _Decimal(12000),
    )
    assert (snap.settled_cash, snap.unsettled_cash) == (
        _Decimal(9000),
        _Decimal(1000),
    )
    rig.ib.summary = rig.ib.summary[:1]
    with pytest.raises(errors.AdapterUnavailableError):
        await rig.adapter.account_snapshot(ACCOUNT)
    await rig.adapter.submit_order(
        _req(rig.cid(1), instrument_id=fixtures.SPY, limit_price=_Decimal(580))
    )
    spy = rig.ib.trades()[0].contract
    rig.ib.position_rows = [
        fake_ib.FakePosition(NUMBER, spy, 5, 579.5),
        fake_ib.FakePosition(
            NUMBER, fake_ib.FakeContract("BRK B", "NYSE", conId=1), 2, 400.0
        ),
        fake_ib.FakePosition(
            NUMBER, fake_ib.FakeContract("QQQ", "NASDAQ", conId=2), -3, 1.0
        ),
        fake_ib.FakePosition(
            NUMBER, fake_ib.FakeContract("XYZ", "BATS", conId=3), 1, 1.0
        ),
        fake_ib.FakePosition(
            NUMBER, fake_ib.FakeContract("OTC", "PINK", conId=4), 1, 1.0
        ),
    ]
    rows = {
        p.instrument_id: p.signed_qty
        for p in await rig.adapter.list_positions(ACCOUNT)
    }
    assert rows == {
        fixtures.SPY: _Decimal(5),
        "nyse:stock:BRK.B": _Decimal(2),
        "nasdaq:stock:QQQ": _Decimal(-3),
        "cboe:stock:XYZ": _Decimal(1),
    }


async def test_positions_after_restart_qualify_unknown_contracts() -> None:
    """Holdings this process never qualified are looked up by contract id.

    TWS position messages carry no primary exchange.
    """
    rig = _Rig()

    def held(symbol: str, con_id: int, exchange: str) -> fake_ib.FakeContract:
        """Builds a position contract as TWS reports it.

        Args:
            symbol: Symbol.
            con_id: Contract id.
            exchange: Exchange field (no primary exchange).

        Returns:
            Contract.
        """
        return fake_ib.FakeContract(symbol, "", exchange=exchange, conId=con_id)

    rig.ib.listings = {
        11: fake_ib.FakeContract("MSFT", "NASDAQ", conId=11),
        12: fake_ib.FakeContract("BRK B", "NYSE", conId=12),
        13: fake_ib.FakeContract("OTC", "PINK", conId=13),
        14: fake_ib.FakeContract("XYZ", "BATS", conId=14),
    }
    rig.ib.position_rows = [
        fake_ib.FakePosition(NUMBER, held("MSFT", 11, "NASDAQ"), 5, 400.0),
        fake_ib.FakePosition(NUMBER, held("BRK B", 12, "NYSE"), 2, 450.0),
        fake_ib.FakePosition(NUMBER, held("OTC", 13, "PINK"), 1, 1.0),
        fake_ib.FakePosition(NUMBER, held("XYZ", 14, ""), -1, 9.0),
        fake_ib.FakePosition(NUMBER, held("GONE", 15, ""), 1, 1.0),
    ]
    rows = {
        p.instrument_id: p.signed_qty
        for p in await rig.adapter.list_positions(ACCOUNT)
    }
    assert rows == {
        "nasdaq:stock:MSFT": _Decimal(5),
        "nyse:stock:BRK.B": _Decimal(2),
        "cboe:stock:XYZ": _Decimal(-1),
    }
    assert [c.conId for c in rig.ib.qualified] == [11, 12, 13, 14, 15]
    await rig.adapter.list_positions(ACCOUNT)
    # Known and unlisted contracts are cached; unknown ids are retried.
    assert [c.conId for c in rig.ib.qualified][5:] == [15]
    rig.ib.position_rows.append(
        fake_ib.FakePosition(NUMBER, held("NEW", 16, ""), 1, 1.0)
    )
    rig.ib.hang.add("contract")
    with pytest.raises(errors.AdapterUnavailableError) as info:
        await rig.adapter.list_positions(ACCOUNT)
    assert "contract lookup failed (TimeoutError)" in info.value.message


async def test_requests_are_bounded(monkeypatch: pytest.MonkeyPatch) -> None:
    """Resyncs, summaries and contract lookups never wait forever."""
    monkeypatch.setattr(ibkr, "_REQUEST_TIMEOUT_S", 0.01)
    rig = _Rig()
    rig.ib.hang.add("summary")
    with pytest.raises(errors.AdapterUnavailableError) as summary:
        await rig.adapter.account_snapshot(ACCOUNT)
    assert "account summary failed (TimeoutError)" in summary.value.message
    rig.ib.hang.add("contract")
    with pytest.raises(errors.AdapterUnavailableError) as lookup:
        await rig.adapter.submit_order(_req(rig.cid(1)))
    assert "contract lookup failed (TimeoutError)" in lookup.value.message
    assert rig.ib.placed == []
    rig.ib.hang.add("open")
    assert await rig.adapter.resync() == 0
    rig.ib.hang.clear()
    rig.ib._connected = False
    with pytest.raises(errors.AdapterUnavailableError) as cut:
        await rig.adapter._qualify(fake_ib.FakeContract("AAPL"))
    assert "contract lookup failed (ConnectionError)" in cut.value.message


def test_refusals_map_to_no_state() -> None:
    """Refused cancels and modifications are not terminal states."""
    entry = fake_ib.FakeLogEntry
    order = fake_ib.FakeOrder(orderId=5, orderRef="j1")

    def trade(status: str, *log: fake_ib.FakeLogEntry) -> fake_ib.FakeTrade:
        """Builds a trade.

        Args:
            status: Current status.
            *log: Log entries.

        Returns:
            Trade.
        """
        return fake_ib.FakeTrade(
            fake_ib.FakeContract("AAPL"),
            order,
            fake_ib.FakeOrderStatus(status),
            list(log),
        )

    cancel = trade(
        "Cancelled",
        entry("Submitted"),
        entry("PendingCancel"),
        entry("Cancelled", "Error 10148, reqId 5: cannot cancel", 10148),
    )
    assert ibkr.refused(cancel) and ibkr.map_status(cancel) is None
    assert ibkr.status_before_refusal(cancel) == "PendingCancel"
    modify = trade(
        "Cancelled",
        entry("Submitted"),
        entry("Submitted", "Modify"),
        entry("Submitted", "Fill 1.0@2.0"),
        entry("ValidationError", "Warning 399, reqId 5: note", 399),
        entry("Cancelled", "Error 201, reqId 5: rejected", 201),
    )
    assert ibkr.map_status(modify) is None
    assert ibkr.status_before_refusal(modify) == "Submitted"
    later = trade(
        "Cancelled",
        entry("Submitted"),
        entry("Submitted", "Modify"),
        entry("Cancelled", "Error 201, reqId 5: rejected", 201),
        entry("Cancelled"),
    )
    assert ibkr.map_status(later) is _State.CANCELED
    state = ibkr.venue_state(later, 1)
    assert state is not None and state.reason is None
    rejected = trade(
        "Cancelled",
        entry("PendingSubmit"),
        entry("Cancelled", "Error 201, reqId 5: rejected", 201),
    )
    assert not ibkr.refused(rejected)
    assert ibkr.map_status(rejected) is _State.REJECTED


def test_broker_floats_beyond_the_decimal_range_read_as_zero() -> None:
    """Unset doubles, infinities and too-fine values read as zero."""
    assert base.exact_decimal(190.01) == _Decimal("190.01")
    assert base.exact_decimal(1.5e-05) == _Decimal("0.000015")
    assert base.exact_decimal(7e28) == _Decimal("7E+28")
    for value in (
        1.7976931348623157e308,
        float("inf"),
        float("-inf"),
        float("nan"),
        8e28,
        1.2345678901234567e-15,
        1e-29,
    ):
        assert base.exact_decimal(value) == 0, value


@pytest.mark.parametrize("blank", ["NetLiquidation", "AvailableFunds"])
async def test_blank_summary_value_is_unavailable(blank: str) -> None:
    """A tag TWS lists with a blank value makes the balance unavailable."""
    rig = _Rig()
    rig.ib.summary = [
        fake_ib.FakeAccountValue(NUMBER, "NetLiquidation", "25000.5", "USD"),
        fake_ib.FakeAccountValue(NUMBER, "AvailableFunds", "12000", "USD"),
    ]
    for row in rig.ib.summary:
        if row.tag == blank:
            row.value = ""
    with pytest.raises(errors.AdapterUnavailableError, match="blank"):
        await rig.adapter.account_snapshot(ACCOUNT)


async def test_streams_buffered_events() -> None:
    """The private stream yields buffered events."""
    rig = _Rig()
    await rig.adapter.submit_order(_req(rig.cid(1)))
    event = await anext(rig.adapter.stream_account_events(ACCOUNT))
    assert event.order is not None


async def test_pacer_limits_requests_per_window() -> None:
    """The pacer waits once the window is full."""
    now = [0.0]
    slept: list[float] = []

    async def sleep(seconds: float) -> None:
        """Records the delay and advances the fake time by it.

        Args:
            seconds: Delay in seconds.
        """
        slept.append(seconds)
        now[0] += seconds

    pacer = base.Pacer(2, 1.0, clock=lambda: now[0], sleep=sleep)
    for _ in range(3):
        await pacer.acquire()
    assert pacer.waits == 1 and slept == [1.0]
    await base.Pacer(0, 1.0).acquire()


def test_real_factory_requires_the_extra(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The ib_async factory fails closed when the extra is missing."""
    monkeypatch.setattr(importlib, "import_module", _missing_module)
    with pytest.raises(errors.AdapterUnavailableError):
        ibkr.IbAsyncFactory()


def test_real_factory_builds_ib_async_objects(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """The factory forwards to ib_async constructors."""
    module = types.SimpleNamespace(
        IB=lambda: "client",
        Stock=lambda *a, **k: ("stock", a, k),
        Order=lambda **k: ("order", k),
        ExecutionFilter=lambda **k: ("filter", k),
    )
    monkeypatch.setattr(importlib, "import_module", lambda name: module)
    factory = ibkr.IbAsyncFactory()
    assert factory.client() == "client"  # type: ignore[comparison-overlap]  # the stub IB returns a str
    assert factory.stock("AAPL", "NASDAQ") == (
        "stock",
        ("AAPL", "SMART", "USD"),
        {"primaryExchange": "NASDAQ"},
    )
    assert factory.order({"tif": "DAY"}) == ("order", {"tif": "DAY"})
    assert factory.execution_filter("DU1") == ("filter", {"acctCode": "DU1"})
