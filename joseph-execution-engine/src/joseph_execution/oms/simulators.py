# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Rebuilds the PAPER and SHADOW simulators from the database at start.

The simulators keep their state in memory; everything they need to resume
is in the database, written in the transaction of each change: orders,
fills and positions by the OMS, and the simulator facts the OMS records
beside them (``SimulatorRepository``). Restoring reads one consistent
snapshot per mode, so after a restart, cutover or rollback (Python or Rust,
either way) the simulator agrees with the stored positions, ACKNOWLEDGED
orders keep working, pending cancels complete and cash carries over.
"""

from __future__ import annotations

import dataclasses

from joseph_execution.domain import enums
from joseph_execution.domain import simulation
from joseph_execution.ports import repositories
from joseph_execution.ports import trading

_ALL_ROWS = 1_000_000_000
"""Row limit that reads every working order."""


def load_snapshot(
    uow: repositories.UnitOfWork, mode: enums.OrderMode, name: str
) -> trading.SimulatorSnapshot:
    """Reads what the simulator of one mode restores.

    Args:
        uow: Unit of work to read in.
        mode: PAPER or SHADOW.
        name: Simulator name, the prefix of its order and fill ids.

    Returns:
        Working orders (oldest first, with their requests as last
        amended), non-flat positions, every fill with its settlement, and
        the highest stored order and fill numbers.
    """
    records = uow.simulator.orders(mode)
    working = [
        o
        for o in uow.orders.list(
            states=simulation.RESTORED_STATES, limit=_ALL_ROWS
        )
        if o.mode is mode
    ]
    working.sort(key=lambda o: (o.created_at_ms, o.order_id))
    restored = []
    for order in working:
        stored = uow.intents.get(order.intent_id)
        request = trading.VenueOrderRequest(
            account_id=order.account_id,
            instrument_id=order.instrument_id,
            client_order_id=order.client_order_id,
            side=order.side,
            order_type=order.order_type,
            quantity_base=order.quantity_base,
            time_in_force=order.time_in_force,
            reduce_only=order.reduce_only,
            limit_price=order.limit_price,
            trigger_price=order.trigger_price,
            trigger_basis=order.trigger_basis,
        )
        if stored is not None:
            intent = stored.intent.request
            request = dataclasses.replace(
                request,
                leverage=intent.leverage,
                margin_mode=intent.margin_mode,
                outside_rth=intent.outside_rth,
            )
        restored.append(
            trading.RestoredOrder(
                request=request,
                exchange_order_id=order.exchange_order_id,
                filled_base=order.filled_base,
                cancel_pending=order.state is enums.OrderState.CANCEL_PENDING,
                record=records.get((order.account_id, order.client_order_id)),
                created_at_ms=order.created_at_ms,
                updated_at_ms=order.updated_at_ms,
            )
        )
    positions = tuple(
        (
            p.account_id,
            trading.VenuePosition(
                instrument_id=p.instrument_id,
                signed_qty=p.signed_qty,
                entry_price=p.entry_price,
            ),
        )
        for p in sorted(
            uow.positions.list(), key=lambda p: (p.account_id, p.instrument_id)
        )
        if p.mode is mode and p.signed_qty != 0
    )
    fills = tuple(uow.simulator.ledger(mode))
    fill_prefix = f"{name}-fill-"
    order_prefix = f"{name}-"
    return trading.SimulatorSnapshot(
        orders=tuple(restored),
        positions=positions,
        fills=fills,
        last_order_seq=max(
            (
                simulation.sequence_of(i, order_prefix)
                for i in uow.simulator.exchange_order_ids(mode)
            ),
            default=0,
        ),
        last_fill_seq=max(
            (
                simulation.sequence_of(f.exchange_fill_id, fill_prefix)
                for f in fills
            ),
            default=0,
        ),
    )


def restore(
    uow_factory: repositories.UnitOfWorkFactory,
    simulators: dict[enums.OrderMode, trading.SimulatedVenue],
) -> None:
    """Rebuilds each simulator from one consistent read of its mode.

    Args:
        uow_factory: Unit of work factory.
        simulators: Simulator by mode (PAPER, SHADOW).
    """
    with uow_factory() as uow:
        snapshots = {
            mode: load_snapshot(uow, mode, simulator.name)
            for mode, simulator in simulators.items()
        }
    for mode, simulator in simulators.items():
        simulator.restore(snapshots[mode])
