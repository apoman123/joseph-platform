# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

r"""Python side of the cross-engine PAPER simulator handover test.

``crates/execution-engine/tests/python_compat.rs`` hands one database back
and forth between the Python and the Rust Execution services. Each phase
"crashes" (it simply stops: everything it committed is all that remains),
the next engine restores its simulators from the database, must report
exactly the state the previous engine reported (the view), and trades on:

* ``start URL OUT`` (phase 0, Python): on a new database at ``URL``, opens
  a TWSE position (cash settling T+2) and a BTC position, rests a BTC
  limit, triggers a BTC stop-limit without filling it, rests a TWSE DAY
  limit, queues a TWSE market order after the close and leaves a BTC
  cancel pending; writes the view to ``OUT``.
* ``resume URL PHASE IN OUT`` (phases 2 and 4, Python): restores, checks
  the view against ``IN`` (written by Rust), runs the phase and writes the
  view to ``OUT`` (``-`` for none).

The Rust phases 1 and 3 run in the test. ``URL`` is a SQLAlchemy URL
(``sqlite:///path`` or ``postgresql+psycopg://...``). Run it from the
repository root, for example::

    uv run --project joseph-execution-engine python \\
        tools/execution_simulator_handover.py start sqlite:////tmp/h.db v0.json

The view is the client-visible state: each paper account's simulator
balances as the account summary reports them (``settled_cash`` and
``unsettled_cash`` byte for byte), its positions and open orders as the
simulator holds them, the stored positions, and the OMS state of every
order of the scenario by idempotency key.
"""

from __future__ import annotations

import asyncio
import datetime
import decimal
import json
import pathlib
import sys
from typing import Any

from joseph_execution import bootstrap
from joseph_execution.domain import accounts
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.domain import intents
from joseph_execution.platform import config
from joseph_execution.testing import equities as fixtures
from joseph_execution.testing import harness

MONDAY = datetime.date(2026, 11, 23)
"""Trading day of phase 0."""
TWD_A = accounts.paper_account_id("tenant-a", "TWD")
BTC = harness.BTC
_D = decimal.Decimal
_State = enums.OrderState


def _engine(url: str, now_ms: int, marks: dict[str, str]) -> harness.Harness:
    """Builds an engine on ``url`` with the securities fixtures.

    Args:
        url: SQLAlchemy URL.
        now_ms: Clock time.
        marks: Mark prices by instrument.

    Returns:
        Harness with tenant A's USD and TWD paper accounts.
    """
    securities = config.SecuritiesSettings(
        paper_twd_starting_cash=_D(3_000_000), closed_market_orders="queue"
    )
    h = harness.build(database_url=url, securities=securities)
    h.clock.current_ms = now_ms
    fixtures.install(h.market, MONDAY - datetime.timedelta(days=7))
    for instrument_id, mark in marks.items():
        h.market.set_mark(instrument_id, _D(mark))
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


def _limit(price: str) -> intents.OrderIntentRequest:
    """Builds a resting BTC GTC limit buy.

    Args:
        price: Limit price.

    Returns:
        The request.
    """
    return _crypto(order_type="limit", limit_price=price, time_in_force="GTC")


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
        "limit_price": _D(601),
        "quantity_base": _D(1000),
        "time_in_force": enums.TimeInForce.DAY,
        "reduce_only": False,
        "mode": enums.OrderMode.PAPER,
        "source": enums.IntentSource.MANUAL_TICKET,
    }
    fields.update(overrides)
    return intents.OrderIntentRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


async def _submit(
    h: harness.Harness, key: str, request: intents.OrderIntentRequest
) -> None:
    """Submits an intent of tenant A and requires it to pass risk.

    Args:
        h: Engine.
        key: Idempotency key (the order's name in the view).
        request: Request.

    Raises:
        SystemExit: When risk refuses it.
    """
    result = await h.container.services.oms.submit_intent(
        harness.TENANT_A, request, key
    )
    if not result.decision.allowed:
        raise SystemExit(f"{key} refused: {result.decision.failures()}")


def _state(h: harness.Harness, key: str) -> str:
    """Returns the OMS state of the first order of an intent.

    Args:
        h: Engine.
        key: Idempotency key.

    Returns:
        Order state.

    Raises:
        SystemExit: When the intent has no order.
    """
    with h.container.uow_factory() as uow:
        stored = uow.intents.find_by_idempotency("tenant-a", key)
        if stored is None:
            raise SystemExit(f"unknown intent {key}")
        for order in uow.orders.list(intent_id=stored.intent.intent_id):
            if order.parent_order_id is None:
                return order.state.value
    raise SystemExit(f"{key} has no order")


async def _cancel_pending(h: harness.Harness, key: str) -> None:
    """Cancels an order whose cancel answer is lost (CANCEL_PENDING).

    Args:
        h: Engine.
        key: Idempotency key.

    Raises:
        SystemExit: When the order is not left CANCEL_PENDING.
    """
    with h.container.uow_factory() as uow:
        stored = uow.intents.find_by_idempotency("tenant-a", key)
        if stored is None:
            raise SystemExit(f"unknown intent {key}")
        order_id = uow.orders.list(intent_id=stored.intent.intent_id)[
            0
        ].order_id
    h.container.paper.faults.cancel_timeout_next = 1
    order = await h.container.services.oms.cancel_order(
        harness.TENANT_A, order_id
    )
    if order.state is not _State.CANCEL_PENDING:
        raise SystemExit(f"{key} is {order.state.value}")


def _expect(h: harness.Harness, expected: dict[str, str]) -> None:
    """Checks OMS order states.

    Args:
        h: Engine.
        expected: State by idempotency key.

    Raises:
        SystemExit: On a different state.
    """
    for key, state in expected.items():
        actual = _state(h, key)
        if actual != state:
            raise SystemExit(f"{key}: expected {state}, got {actual}")


_KEYS = (
    "tsmc-buy",
    "btc-buy",
    "btc-rest",
    "btc-stop",
    "tsmc-day",
    "tsmc-queued",
    "btc-cancel",
    "btc-rest-2",
    "btc-cancel-2",
    "btc-again",
)
"""Idempotency keys of the scenario's orders, in submission order."""


async def view(h: harness.Harness, marks: dict[str, str]) -> dict[str, Any]:
    """Reads the client-visible state.

    Args:
        h: Engine.
        marks: Marks in force (the next engine sets the same).

    Returns:
        The view (JSON-compatible).
    """
    paper = h.container.paper
    service = h.container.services.accounts
    out: dict[str, Any] = {
        "now_ms": h.clock.now_ms(),
        "marks": marks,
        "accounts": {},
    }
    for account_id in (harness.PAPER_A, TWD_A):
        summary = await service.summary(harness.TENANT_A, account_id)
        snapshot = await paper.account_snapshot(account_id)
        out["accounts"][account_id] = {
            "settled_cash": summary["settled_cash"],
            "unsettled_cash": summary["unsettled_cash"],
            "equity": str(snapshot.equity),
            "positions": sorted(
                [p["instrument_id"], p["quantity_base"], p["entry_price"]]
                for p in summary["positions"]  # type: ignore[attr-defined]  # summaries are JSON objects
            ),
            "simulated_positions": sorted(
                [
                    p.instrument_id,
                    decimals.fmt(p.signed_qty),
                    decimals.fmt_optional(p.entry_price),
                ]
                for p in await paper.list_positions(account_id)
            ),
            "simulated_open_orders": sorted(
                [
                    o.client_order_id,
                    o.status.value,
                    decimals.fmt(o.filled_base),
                    o.exchange_order_id,
                ]
                for o in await paper.list_open_orders(account_id)
            ),
        }
    out["orders"] = {}
    with h.container.uow_factory() as uow:
        for key in _KEYS:
            if uow.intents.find_by_idempotency("tenant-a", key) is not None:
                out["orders"][key] = _state(h, key)
    return out


async def _restore(
    url: str, expected: dict[str, Any]
) -> tuple[harness.Harness, dict[str, str]]:
    """Restores an engine on ``url`` and checks it reports the given view.

    Args:
        url: SQLAlchemy URL.
        expected: View written by the engine that crashed.

    Returns:
        The engine and the marks in force.

    Raises:
        SystemExit: When the views differ or a position is flagged.
    """
    marks: dict[str, str] = expected["marks"]
    h = _engine(url, expected["now_ms"], marks)
    bootstrap.restore_simulators(h.container)
    actual = await view(h, marks)
    if actual != expected:
        raise SystemExit(
            "restored view differs:\n"
            + json.dumps({"expected": expected, "actual": actual}, indent=1)
        )
    report = await h.container.services.reconciler.run_once()
    if report.mismatches:
        raise SystemExit(f"{report.mismatches} position mismatches")
    return h, marks


async def start(url: str) -> dict[str, Any]:
    """Runs phase 0.

    Args:
        url: SQLAlchemy URL of a new database.

    Returns:
        Its view.
    """
    marks = {BTC: "95000"}
    h = _engine(url, fixtures.taipei(MONDAY, 10), marks)
    await _submit(h, "tsmc-buy", _tsmc())
    await _submit(h, "btc-buy", _crypto())
    await _submit(h, "btc-rest", _limit("93000"))
    await _submit(
        h,
        "btc-stop",
        _crypto(
            side="sell",
            position_effect="close",
            reduce_only=True,
            order_type="stop_limit",
            trigger_price="94000",
            limit_price="99000",
            time_in_force="GTC",
        ),
    )
    marks[BTC] = "93900"
    h.market.set_mark(BTC, _D(marks[BTC]))
    await h.pump()
    await _submit(h, "tsmc-day", _tsmc(limit_price=_D(590)))
    h.clock.current_ms = fixtures.taipei(MONDAY, 15)
    await _submit(
        h,
        "tsmc-queued",
        _tsmc(order_type=enums.OrderType.MARKET, limit_price=None),
    )
    await _submit(h, "btc-cancel", _limit("90000"))
    await _cancel_pending(h, "btc-cancel")
    _expect(
        h,
        {
            "tsmc-buy": "FILLED",
            "btc-buy": "FILLED",
            "btc-rest": "ACKNOWLEDGED",
            "btc-stop": "ACKNOWLEDGED",
            "tsmc-day": "ACKNOWLEDGED",
            "tsmc-queued": "ACKNOWLEDGED",
            "btc-cancel": "CANCEL_PENDING",
        },
    )
    return await view(h, marks)


async def resume(
    url: str, phase: int, expected: dict[str, Any]
) -> dict[str, Any]:
    """Restores, checks the Rust view and runs phase 2 or 4.

    Args:
        url: SQLAlchemy URL.
        phase: 2 or 4.
        expected: View the Rust phase wrote.

    Returns:
        The view after the phase.

    Raises:
        SystemExit: On an unknown phase.
    """
    h, marks = await _restore(url, expected)
    if phase == 2:
        await h.pump()
        _expect(h, {"btc-cancel-2": "CANCELED"})
        h.clock.current_ms = fixtures.taipei(
            MONDAY + datetime.timedelta(days=1), 9
        )
        await h.pump()
        marks[BTC] = "92000"
        h.market.set_mark(BTC, _D(marks[BTC]))
        await h.pump()
        _expect(
            h,
            {
                "tsmc-queued": "FILLED",
                "btc-rest": "FILLED",
                "btc-rest-2": "FILLED",
            },
        )
    elif phase != 4:
        raise SystemExit(f"unknown phase {phase}")
    return await view(h, marks)


def _write(path: str, data: dict[str, Any]) -> None:
    """Writes a view as JSON.

    Args:
        path: File.
        data: View.
    """
    pathlib.Path(path).write_text(
        json.dumps(data, indent=1, sort_keys=True) + "\n", "utf-8"
    )


def main(argv: list[str]) -> int:
    """Runs a command.

    Args:
        argv: Command-line arguments.

    Returns:
        Process exit code.
    """
    if len(argv) == 3 and argv[0] == "start":
        _write(argv[2], asyncio.run(start(argv[1])))
        return 0
    if len(argv) == 5 and argv[0] == "resume":
        expected = json.loads(pathlib.Path(argv[3]).read_text("utf-8"))
        result = asyncio.run(resume(argv[1], int(argv[2]), expected))
        if argv[4] != "-":
            _write(argv[4], result)
        return 0
    print(__doc__)  # noqa: T201 - CLI script output
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
