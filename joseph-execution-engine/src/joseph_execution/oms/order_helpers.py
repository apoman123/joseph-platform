# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Stateless helpers of the order path.

Pure computations behind the OMS service: sizing a securities close, the
quantum of an order quantity, the protection info of a preview and the
venue balances of a LIVE risk check. None of them holds state; each is a
function of its arguments.
"""

from __future__ import annotations

import decimal

from joseph_execution.domain import accounts
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.domain import equities
from joseph_execution.domain import errors
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.ports import trading


def security_close_qty(
    held: decimal.Decimal,
    instrument: market.InstrumentMeta | None,
    order_type: enums.OrderType,
) -> decimal.Decimal:
    """Sizes a securities close to what one order may carry.

    Board-lot markets (TWSE, TPEx) cannot mix board and odd lots in one
    order: above one board lot the close covers the whole lots (close the
    odd remainder separately); below one lot it is an odd-lot limit order.

    Args:
        held: Shares held.
        instrument: Instrument metadata, if known.
        order_type: Close order type.

    Returns:
        Shares to close.

    Raises:
        ExecutionError: ``VALIDATION_FAILED`` for an odd-lot market close.
    """
    lot = None if instrument is None else instrument.board_lot
    kind = equities.lot_kind(held, lot)
    if kind is equities.LotKind.MIXED:
        if lot is None:
            raise AssertionError("a MIXED holding has a board lot")
        return decimals.floor_to_step(held, lot)
    if kind is equities.LotKind.ODD and order_type is enums.OrderType.MARKET:
        raise errors.ExecutionError(
            "VALIDATION_FAILED",
            "odd-lot positions close with a limit order (DAY)",
        )
    return held


def quantum(value: decimal.Decimal) -> decimal.Decimal:
    """Returns the smallest increment implied by a decimal's exponent.

    Trailing zeros do not count, and integers give 1.

    Args:
        value: Finite quantity such as ``0.010``.

    Returns:
        Increment such as ``0.01``.
    """
    exponent = value.normalize().as_tuple().exponent
    if not isinstance(exponent, int):
        raise AssertionError("order quantities are finite")
    return decimal.Decimal(1).scaleb(min(exponent, 0))


def protection_info(
    caps: accounts.TradingCapabilities | None,
    request: intents.OrderIntentRequest,
) -> dict[str, object]:
    """Describes how protective orders would be held.

    Args:
        caps: Negotiated capabilities; ``None`` (unknown) counts as no
            native protective orders.
        request: Request.

    Returns:
        Contract ``ProtectionInfo``.
    """
    native_sl = bool(caps and caps.native_stop_loss)
    native_tp = bool(caps and caps.native_take_profit)
    if request.bracket.empty:
        note = "No protective orders requested."
    elif native_sl and native_tp:
        note = (
            "Stop-loss and take-profit are placed at the venue as "
            "reduce-only trigger orders after the entry fills."
        )
    else:
        note = (
            "Protective orders are software-managed by Joseph and are "
            "not guaranteed; Auto-Live refuses this path."
        )
    return {
        "native_stop_loss": native_sl,
        "native_take_profit": native_tp,
        "note": note,
    }


async def venue_balances(
    adapter: trading.TradingAdapter,
    account: accounts.Account,
    mode: enums.OrderMode,
    caps: accounts.TradingCapabilities | None,
) -> trading.VenueAccountSnapshot | None:
    """Fetches venue balances for LIVE risk checks on a venue account.

    Only an ``AVAILABLE`` adapter is asked (so a closed gate or missing
    credentials never cause network calls); failures yield ``None``, which
    keeps the margin check UNKNOWN and the order blocked.

    Args:
        adapter: Venue adapter.
        account: Account.
        mode: Order mode.
        caps: Negotiated capabilities.

    Returns:
        Snapshot or ``None``.
    """
    if (
        mode is not enums.OrderMode.LIVE
        or account.starting_equity is not None
        or caps is None
        or caps.status is not enums.TradingStatus.AVAILABLE
    ):
        return None
    try:
        return await adapter.account_snapshot(account.account_id)
    except errors.ExecutionError:
        return None
