# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The classic strategy library: TradingMCP's nine backtest strategies.

The package is a script plugin: its :func:`scripts` factory is the entry
point the catalog loads (``classic = "joseph.scripts.classic:scripts"``),
so each strategy is runnable as ``plugin:classic:<id>`` through the normal
``POST /v1/scripts/{script_id}/run`` path. The ids carry a ``classic_``
prefix so they never collide with a built-in.

The mapping from the TradingMCP strategy keys to the catalog ids is
:mapping:`TRADINGMCP_TO_CATALOG_ID`, and the warmup each strategy needs
before it can trade is ``WARMUP_BARS`` -- the two SMA200 strategies need
about 220 bars, which is why walk-forward validation refuses them.
"""

from __future__ import annotations

from typing import Final

from joseph.scripts.classic import strategies

ENTRY_POINT: Final[str] = "classic"
"""The catalog entry-point name the factory is registered under."""

CATALOG_PREFIX: Final[str] = "plugin:classic"
"""Prefix of every catalog id this package provides."""

STRATEGY_IDS: Final[tuple[str, ...]] = (
    "classic_rsi",
    "classic_bollinger",
    "classic_macd",
    "classic_ema_cross",
    "classic_supertrend",
    "classic_donchian",
    "classic_rsi_pullback",
    "classic_keltner_breakout",
    "classic_triple_ema",
)
"""The nine strategy ids, in TradingMCP's ``_STRATEGY_MAP`` order."""

TRADINGMCP_KEYS: Final[tuple[str, ...]] = (
    "rsi",
    "bollinger",
    "macd",
    "ema_cross",
    "supertrend",
    "donchian",
    "rsi_pullback",
    "keltner_breakout",
    "triple_ema",
)
"""The TradingMCP strategy keys, parallel to :data:`STRATEGY_IDS`."""

TRADINGMCP_TO_CATALOG_ID: Final[dict[str, str]] = {
    key: f"{CATALOG_PREFIX}:{sid}"
    for key, sid in zip(TRADINGMCP_KEYS, STRATEGY_IDS, strict=True)
}
"""TradingMCP strategy key to its catalog id, e.g. ``rsi`` ->
``plugin:classic:classic_rsi``."""

DEFAULT_COMPARE_IDS: Final[tuple[str, ...]] = tuple(
    f"{CATALOG_PREFIX}:{sid}" for sid in STRATEGY_IDS
)
"""The nine catalog ids the compare service races by default."""

WARMUP_BARS: Final[dict[str, int]] = {
    "classic_rsi": 14,
    "classic_bollinger": 20,
    "classic_macd": 35,
    "classic_ema_cross": 50,
    "classic_supertrend": 10,
    "classic_donchian": 20,
    "classic_rsi_pullback": 200,
    "classic_keltner_breakout": 20,
    "classic_triple_ema": 200,
}
"""Bars each strategy needs before its slowest indicator trades, ported
from TradingMCP's ``_STRATEGY_WARMUP_BARS``."""

SMA200_STRATEGIES: Final[frozenset[str]] = frozenset(
    {"classic_rsi_pullback", "classic_triple_ema"}
)
"""The strategies whose SMA200 warmup exceeds typical fold sizes."""

SMA200_MIN_BARS: Final[int] = 220
"""Bars the SMA200 strategies need to produce signals."""


def scripts() -> list[type]:
    """Returns the package's strategy classes in catalog order.

    Returns:
        The nine classic strategy classes, TradingMCP's order.
    """
    return [
        strategies.ClassicRsi,
        strategies.ClassicBollinger,
        strategies.ClassicMacd,
        strategies.ClassicEmaCross,
        strategies.ClassicSupertrend,
        strategies.ClassicDonchian,
        strategies.ClassicRsiPullback,
        strategies.ClassicKeltnerBreakout,
        strategies.ClassicTripleEma,
    ]
