# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared run-cost helpers for the compare and walk-forward services.

Both services expose TradingMCP's cost knobs -- a commission and a
slippage percentage per side, and the initial capital -- and map them onto
the run endpoint's settings. The engine resolves them itself: a
``commission_bps`` becomes a percent-of-value commission
(``bps / 100``) and a ``slippage_bps`` becomes whole ticks at the run's
first open (``first_open * bps / 10000 / mintick``), so a service only has
to scale TradingMCP's percentages into basis points (``pct * 100``).

The engine caps both at 1000 basis points (10 percent), narrower than
TradingMCP's 100 percent sanity guard, so the validation here rejects the
same range the run request can carry.
"""

from __future__ import annotations

import math

DEFAULT_INITIAL_CAPITAL: float = 10_000.0
"""TradingMCP's default starting capital."""

DEFAULT_COMMISSION_PCT: float = 0.1
"""TradingMCP's default commission, percent of value per side."""

DEFAULT_SLIPPAGE_PCT: float = 0.05
"""TradingMCP's default slippage, percent of price per side."""

MAX_COST_PCT: float = 10.0
"""The largest cost percentage the run settings carry (1000 basis points)."""


def validate_costs(
    initial_capital: float,
    commission_pct: float,
    slippage_pct: float,
) -> str | None:
    """Checks a capital and cost triple against the run settings' range.

    Args:
        initial_capital: Starting simulated cash, in quote units.
        commission_pct: Commission, percent of value per side.
        slippage_pct: Slippage, percent of price per side.

    Returns:
        An error message when a value is out of range, else None.
    """
    if not math.isfinite(initial_capital) or initial_capital <= 0:
        return (
            f"initial_capital must be finite and positive, "
            f"got {initial_capital}"
        )
    if not 0.0 <= commission_pct <= MAX_COST_PCT:
        return (
            f"commission_pct must be between 0 and {MAX_COST_PCT}, "
            f"got {commission_pct}"
        )
    if not 0.0 <= slippage_pct <= MAX_COST_PCT:
        return (
            f"slippage_pct must be between 0 and {MAX_COST_PCT}, "
            f"got {slippage_pct}"
        )
    return None


def commission_bps(commission_pct: float) -> float:
    """Scales a commission percentage into the run's basis points.

    Args:
        commission_pct: Commission, percent of value per side.

    Returns:
        The basis points the run request carries (``pct * 100``).
    """
    return commission_pct * 100.0


def slippage_bps(slippage_pct: float) -> float:
    """Scales a slippage percentage into the run's basis points.

    The engine turns these basis points into adverse ticks at the run's
    first open, which is how TradingMCP's percent slippage maps onto a
    tick-based broker.

    Args:
        slippage_pct: Slippage, percent of price per side.

    Returns:
        The basis points the run request carries (``pct * 100``).
    """
    return slippage_pct * 100.0
