# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""A PAPER simulator restarted on its database resumes where it stopped.

The first engine trades and is dropped without any shutdown (as after a
crash: every unit of work it committed is all that remains). A second
engine on the same database file restores its simulators and must agree
with the stored positions, report the same cash, keep the resting and
ACKNOWLEDGED orders working, complete the pending cancel and continue the
simulator ids without reusing one.
"""

from __future__ import annotations

import asyncio
import datetime
import decimal
import pathlib
import uuid
from collections.abc import Iterator

import pytest
import sqlalchemy as sa
from sqlalchemy import pool as sa_pool

from joseph_execution import bootstrap
from joseph_execution.domain import accounts
from joseph_execution.domain import enums
from joseph_execution.domain import intents
from joseph_execution.platform import config
from joseph_execution.ports import trading
from joseph_execution.testing import equities as fixtures
from joseph_execution.testing import harness

_Decimal = decimal.Decimal
_State = enums.OrderState
_TENANT_A = harness.TENANT_A
MONDAY = datetime.date(2026, 11, 23)
TWD_A = accounts.paper_account_id("tenant-a", "TWD")


@pytest.fixture
def database_url(
    tmp_path: pathlib.Path, postgres_harness: str | None
) -> Iterator[str]:
    """Returns the URL of a new database that outlives one engine.

    Args:
        tmp_path: Directory of the SQLite file.
        postgres_harness: PostgreSQL server URL when the suite runs on
            PostgreSQL (``JOSEPH_TEST_POSTGRES_URL``), else ``None``.

    Yields:
        A SQLite file URL, or a URL scoped to a new PostgreSQL schema that
        is dropped afterwards.
    """
    if postgres_harness is None:
        yield f"sqlite:///{tmp_path / 'execution.db'}"
        return
    schema = f"joseph_restart_{uuid.uuid4().hex[:12]}"
    admin = sa.create_engine(postgres_harness, poolclass=sa_pool.NullPool)
    with admin.begin() as conn:
        conn.execute(sa.text(f"CREATE SCHEMA {schema}"))
    separator = "&" if "?" in postgres_harness else "?"
    try:
        yield (
            f"{postgres_harness}{separator}options=-c%20search_path%3D{schema}"
        )
    finally:
        with admin.begin() as conn:
            conn.execute(sa.text(f"DROP SCHEMA IF EXISTS {schema} CASCADE"))
        admin.dispose()


def _engine(url: str, now_ms: int) -> harness.Harness:
    """Builds an engine on a database with the securities fixtures.

    Args:
        url: Database URL (the database outlives the engine).
        now_ms: Clock time.

    Returns:
        Harness with tenant A's USD and TWD paper accounts.
    """
    securities = config.SecuritiesSettings(
        paper_twd_starting_cash=_Decimal(3_000_000),
        closed_market_orders="queue",
    )
    h = harness.build(database_url=url, securities=securities)
    h.clock.current_ms = now_ms
    fixtures.install(h.market, MONDAY - datetime.timedelta(days=7))
    return h


def _crypto(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a PAPER BTC request on tenant A's USD account.

    Args:
        **overrides: Contract body fields.

    Returns:
        The request (a 0.010 BTC market IOC buy unless overridden).
    """
    return intents.OrderIntentRequest.from_contract(
        harness.intent_body(**overrides)
    )


def _tsmc(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a PAPER 2330 board-lot DAY limit buy at 601 TWD.

    Args:
        **overrides: Request fields that replace the defaults.

    Returns:
        The request on tenant A's TWD account.
    """
    fields: dict[str, object] = {
        "account_id": TWD_A,
        "instrument_id": fixtures.TSMC,
        "side": enums.OrderSide.BUY,
        "position_effect": enums.PositionEffect.OPEN,
        "order_type": enums.OrderType.LIMIT,
        "limit_price": _Decimal(601),
        "quantity_base": _Decimal(1000),
        "time_in_force": enums.TimeInForce.DAY,
        "reduce_only": False,
        "mode": enums.OrderMode.PAPER,
        "source": enums.IntentSource.MANUAL_TICKET,
    }
    fields.update(overrides)
    return intents.OrderIntentRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


async def _view(h: harness.Harness) -> dict[str, object]:
    """Reads what a client sees of tenant A's paper accounts.

    Args:
        h: Engine.

    Returns:
        Both account summaries (positions, cash, open orders).
    """
    service = h.container.services.accounts
    return {
        account_id: await service.summary(_TENANT_A, account_id)
        for account_id in (harness.PAPER_A, TWD_A)
    }


class _HangingCancel:
    """A venue cancel that never answers (the process dies during it).

    Attributes:
        reached: Set once the OMS has sent the cancel.
    """

    def __init__(self) -> None:
        """Initializes the stand-in."""
        self.reached = asyncio.Event()

    async def __call__(
        self, account_id: str, client_order_id: str
    ) -> trading.VenueOrderState:
        """Records the call and waits forever.

        Args:
            account_id: Account.
            client_order_id: Client order id.

        Returns:
            Never returns.
        """
        del account_id, client_order_id
        self.reached.set()
        await asyncio.Event().wait()
        raise AssertionError("unreachable")


async def _trade_then_crash(
    url: str, monkeypatch: pytest.MonkeyPatch
) -> tuple[dict[str, str], dict[str, object], int]:
    """Builds every kind of simulator state, then drops the engine.

    Args:
        url: Database URL.
        monkeypatch: Patches the venue cancel that the crash interrupts.

    Returns:
        ``(order ids by role, client view before the crash, clock)``.
    """
    h = _engine(url, fixtures.taipei(MONDAY, 10))
    oms = h.container.services.oms
    ids: dict[str, str] = {}
    # An open TWSE position whose cash settles T+2, and a BTC position.
    bought = await oms.submit_intent(_TENANT_A, _tsmc(), "tsmc-buy")
    assert bought.orders[0].state is _State.FILLED
    btc = await oms.submit_intent(_TENANT_A, _crypto(), "btc-buy")
    assert btc.orders[0].state is _State.FILLED
    # Resting limits (a TWSE DAY order and a BTC GTC order) and a BTC
    # stop-limit sell that has triggered but whose limit has not crossed.
    day = await oms.submit_intent(
        _TENANT_A, _tsmc(limit_price=_Decimal(590)), "tsmc-rest"
    )
    ids["day"] = day.orders[0].order_id
    resting = await oms.submit_intent(
        _TENANT_A,
        _crypto(order_type="limit", limit_price="93000", time_in_force="GTC"),
        "btc-rest",
    )
    ids["resting"] = resting.orders[0].order_id
    stop = await oms.submit_intent(
        _TENANT_A,
        _crypto(
            side="sell",
            position_effect="close",
            reduce_only=True,
            order_type="stop_limit",
            trigger_price="94000",
            limit_price="99000",
            time_in_force="GTC",
        ),
        "btc-stop",
    )
    assert stop.decision.allowed, stop.decision.failures()
    ids["stop"] = stop.orders[0].order_id
    h.set_mark(harness.BTC, "93900")
    await h.pump()
    assert oms.get_order(_TENANT_A, ids["stop"]).state is _State.ACKNOWLEDGED
    # A DAY market order queued after the close stays ACKNOWLEDGED.
    h.clock.current_ms = fixtures.taipei(MONDAY, 15)
    queued = await oms.submit_intent(
        _TENANT_A,
        _tsmc(order_type=enums.OrderType.MARKET, limit_price=None),
        "tsmc-queued",
    )
    ids["queued"] = queued.orders[0].order_id
    assert queued.orders[0].state is _State.ACKNOWLEDGED
    # A BTC limit whose cancel is in flight when the process dies.
    victim = await oms.submit_intent(
        _TENANT_A,
        _crypto(order_type="limit", limit_price="90000", time_in_force="GTC"),
        "btc-cancel",
    )
    ids["cancel"] = victim.orders[0].order_id
    hanging = _HangingCancel()
    monkeypatch.setattr(h.container.paper, "cancel_order", hanging)
    cancel = asyncio.create_task(oms.cancel_order(_TENANT_A, ids["cancel"]))
    await hanging.reached.wait()
    assert oms.get_order(_TENANT_A, ids["cancel"]).state is (
        _State.CANCEL_PENDING
    )
    view = await _view(h)
    cancel.cancel()
    return ids, view, h.clock.now_ms()


async def test_paper_state_survives_a_crash(
    database_url: str, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Positions, cash and every kind of working order resume after a crash."""
    ids, before, now = await _trade_then_crash(database_url, monkeypatch)
    h = _engine(database_url, now)
    h.set_mark(harness.BTC, "93900")
    bootstrap.restore_simulators(h.container)
    oms = h.container.services.oms

    # The restored simulator agrees with the database and reports the
    # same positions and cash.
    assert await _view(h) == before
    report = await h.container.services.reconciler.run_once()
    assert report.mismatches == 0
    with h.container.uow_factory() as uow:
        assert not [p for p in uow.positions.list() if p.unknown]

    # The pending cancel completes on the first tick, and the DAY order
    # accepted on Monday expires: the close has passed.
    await h.pump()
    assert oms.get_order(_TENANT_A, ids["cancel"]).state is _State.CANCELED
    assert oms.get_order(_TENANT_A, ids["day"]).state is _State.EXPIRED

    # The stop kept its trigger: its limit fills although the price is
    # back above the trigger.
    h.set_mark(harness.BTC, "99500")
    await h.pump()
    assert oms.get_order(_TENANT_A, ids["stop"]).state is _State.FILLED

    # The resting limit fills when the price comes down to it, the queued
    # market order at the next open.
    h.set_mark(harness.BTC, "92000")
    await h.pump()
    assert oms.get_order(_TENANT_A, ids["resting"]).state is _State.FILLED
    h.clock.current_ms = fixtures.taipei(MONDAY + datetime.timedelta(days=1), 9)
    await h.pump()
    assert oms.get_order(_TENANT_A, ids["queued"]).state is _State.FILLED

    # New orders pass the risk gateway and the simulator ids continue.
    again = await oms.submit_intent(_TENANT_A, _crypto(), "btc-again")
    assert again.decision.allowed and again.orders[0].state is _State.FILLED
    with h.container.uow_factory() as uow:
        fills = uow.fills.list("tenant-a", limit=1_000)
        orders = uow.orders.list(tenant_id="tenant-a", limit=1_000)
    assert len({f.exchange_fill_id for f in fills}) == len(fills) == 6
    venue_ids = [o.exchange_order_id for o in orders if o.exchange_order_id]
    assert len(set(venue_ids)) == len(venue_ids)

    # The Monday purchase settles at the Wednesday open (T+2).
    h.clock.current_ms = fixtures.taipei(MONDAY + datetime.timedelta(days=2), 9)
    summary = await h.container.services.accounts.summary(_TENANT_A, TWD_A)
    assert before[TWD_A]["unsettled_cash"] == "-601856"  # type: ignore[index]  # summaries are JSON objects
    assert summary["settled_cash"] == str(3_000_000 - 601_856)


async def test_restart_without_activity_changes_nothing(
    database_url: str,
) -> None:
    """Restoring an empty or idle database keeps fresh simulators."""
    h = _engine(database_url, fixtures.taipei(MONDAY, 10))
    bootstrap.restore_simulators(h.container)
    assert h.container.paper.account_ids() == []
    view = await _view(h)
    again = _engine(database_url, fixtures.taipei(MONDAY, 10))
    bootstrap.restore_simulators(again.container)
    assert await _view(again) == view
