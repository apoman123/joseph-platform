# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Durable facts of the PAPER and SHADOW simulators.

The simulators keep their working state in memory. What the order, fill
and position tables do not already hold is recorded here, in the same
transaction as the change it belongs to, so a restarted simulator (Python
or Rust) resumes exactly where the database says it was.
"""

from __future__ import annotations

import dataclasses
import decimal

from joseph_execution.domain import decimals
from joseph_execution.domain import enums

SIMULATED_MODES = frozenset({enums.OrderMode.PAPER, enums.OrderMode.SHADOW})
"""Order modes whose venue is a simulator."""

RESTORED_STATES = (
    enums.OrderState.ACKNOWLEDGED,
    enums.OrderState.PARTIALLY_FILLED,
    enums.OrderState.CANCEL_PENDING,
)
"""OMS states of the orders a restarted simulator holds again.

SUBMITTING and UNKNOWN_RECONCILING orders are left to reconciliation: the
restarted simulator does not know them, so the OMS resubmits them within
its budget (a submit is idempotent by client order id) or fails them.
"""


@dataclasses.dataclass(frozen=True, slots=True)
class OrderRecord:
    """Simulator facts of one working order.

    Attributes:
        accepted_ms: When the simulator accepted the order, UTC epoch
            milliseconds (DAY orders expire at the close of that session).
        triggered: Whether its stop has triggered.
    """

    accepted_ms: int
    triggered: bool


@dataclasses.dataclass(frozen=True, slots=True)
class Settlement:
    """A simulated securities cash flow and when it settles.

    Attributes:
        amount: Cash flow net of fees (negative = payable).
        settles_at_ms: Settlement time (the open of the T+n session), UTC
            epoch milliseconds.
    """

    amount: decimal.Decimal
    settles_at_ms: int


@dataclasses.dataclass(frozen=True, slots=True)
class LedgerFill:
    """One stored simulated fill, as the simulator's cash ledger needs it.

    Attributes:
        account_id: Account.
        exchange_fill_id: Simulator fill id.
        realized_pnl: PnL the fill realized, net of its fee.
        settlement: Its securities settlement, or ``None`` when the fill
            settled at once (its realized PnL moved the cash).
    """

    account_id: str
    exchange_fill_id: str
    realized_pnl: decimal.Decimal
    settlement: Settlement | None


LEDGER_PLACES = 12
"""Decimal places of the simulators' cash ledger amounts."""

_LEDGER_CONTEXT = decimal.Context(prec=60, rounding=decimal.ROUND_HALF_EVEN)


def ledger_amount(value: decimal.Decimal) -> decimal.Decimal:
    """Returns a cash amount as the simulators' ledger adds it.

    Each fill's realized PnL and settlement flow is rounded half-even to
    ``LEDGER_PLACES`` decimals and written without trailing zeros. Sums of
    such amounts are exact (in Python's 28 digits as in Rust's decimals)
    whatever their order, so cash rebuilt from the stored fills equals, to
    the last digit, the cash the simulator accumulated fill by fill.

    Args:
        value: Amount.

    Returns:
        The rounded amount, normalized.
    """
    rounded = value.quantize(
        decimal.Decimal(1).scaleb(-LEDGER_PLACES), context=_LEDGER_CONTEXT
    )
    return decimals.to_decimal(decimals.fmt(rounded))


def sequence_of(identifier: str | None, prefix: str) -> int:
    """Returns the number a simulator id ends with.

    Args:
        identifier: Simulator id such as ``paper-12`` or ``paper-fill-7``.
        prefix: Prefix before the number (``paper-`` or ``paper-fill-``).

    Returns:
        The number, or 0 when ``identifier`` is not of that form.
    """
    if identifier is None or not identifier.startswith(prefix):
        return 0
    digits = identifier[len(prefix) :]
    return int(digits) if digits.isascii() and digits.isdigit() else 0
