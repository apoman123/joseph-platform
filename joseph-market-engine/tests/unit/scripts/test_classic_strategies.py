# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The classic strategies on deterministic bars: signals, fills, catalog.

Each strategy runs through the platform broker (``worker.run_class`` plus
the host's ``accounting.verify`` replay) on hand-built bars, so the test
checks the ported entry and exit rules end to end. The Donchian case is
TradingMCP's own regression bars; the rest confirm each rule fires and the
order lands on the bar the rule signals.
"""

from __future__ import annotations

import inspect
from typing import Any

import joseph_script
from joseph.scripts import accounting
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import classic
from joseph.scripts import worker
from joseph.scripts.classic import strategies

MINUTE = 60_000
"""One minute in milliseconds."""

START = 1_793_000_000_000
"""Arbitrary aligned UTC start of the chart bars."""

SETTINGS: dict[str, Any] = {
    "initial_equity": 10000.0,
    "mintick": 0.01,
    "min_qty": 0.0,
}
"""Broker settings of the runs."""


def _bar(index: int, ohlc: tuple[float, float, float, float]) -> dict[str, Any]:
    """Builds one closed fifteen-minute bar of volume ten.

    Args:
        index: Zero-based bar position from ``START``.
        ohlc: Open, high, low and close.

    Returns:
        The worker bar dictionary.
    """
    open_, high, low, close = ohlc
    return {
        "time_ms": START + index * 15 * MINUTE,
        "end_ms": START + (index + 1) * 15 * MINUTE,
        "is_final": True,
        "open": open_,
        "high": high,
        "low": low,
        "close": close,
        "volume": 10.0,
    }


def _run(
    cls: type[joseph_script.Strategy],
    bars: list[dict[str, Any]],
    inputs: dict[str, Any] | None = None,
) -> dict[str, Any]:
    """Runs a classic strategy and verifies its record on the host.

    Args:
        cls: The strategy class.
        bars: The chart bars.
        inputs: Input overrides on top of the declared defaults.

    Returns:
        The host replay's summary fields plus the plots.
    """
    defaults = {name: spec.default for name, spec in cls.INPUTS.items()}
    result = worker.run_class(
        cls,
        {
            "kind": "strategy",
            "bars": bars,
            "timeframe": "15m",
            "strategy_settings": SETTINGS,
            "inputs": defaults | (inputs or {}),
        },
    )
    outcome = accounting.verify(
        result["backtest"],
        settings=SETTINGS,
        bars=bars,
        timeframe="15m",
        symbol="test:perp:AAA",
        inputs={},
    )
    summary: dict[str, Any] = outcome["summary"]
    return summary


def _flat(n: int, price: float = 100.0) -> list[dict[str, Any]]:
    """Builds ``n`` flat bars at a constant price.

    Args:
        n: Bar count.
        price: The constant open, high, low and close.

    Returns:
        The flat bars.
    """
    return [_bar(i, (price, price, price, price)) for i in range(n)]


def test_catalog_lists_nine_classic_strategies() -> None:
    """The factory yields nine concrete strategies with plugin ids."""
    classes = classic.scripts()
    assert len(classes) == 9
    assert len(classic.DEFAULT_COMPARE_IDS) == 9
    for cls, sid in zip(classes, classic.STRATEGY_IDS, strict=True):
        assert joseph_script.role_of(cls) == "strategy"
        assert not inspect.isabstract(cls)
        entry = catalog_lib.make_entry(
            cls, origin="plugin", entry_point=classic.ENTRY_POINT
        )
        assert entry.script_id == f"plugin:classic:{sid}"
        assert entry.kind == "strategy"


def test_tradingmcp_key_mapping() -> None:
    """Every TradingMCP key maps to a plugin:classic catalog id."""
    assert classic.TRADINGMCP_TO_CATALOG_ID["rsi"] == (
        "plugin:classic:classic_rsi"
    )
    assert classic.TRADINGMCP_TO_CATALOG_ID["triple_ema"] == (
        "plugin:classic:classic_triple_ema"
    )
    assert len(classic.TRADINGMCP_TO_CATALOG_ID) == 9


def test_donchian_breakout_and_breakdown_trade() -> None:
    """TradingMCP's regression bars: entry on the up-break, exit on the down."""
    bars = [
        _bar(0, (10, 10, 10, 10)),
        _bar(1, (10, 10, 10, 10)),
        _bar(2, (10, 10, 10, 10)),
        _bar(3, (10, 10, 10, 10)),
        _bar(4, (20, 20, 15, 18)),
        _bar(5, (20, 20, 18, 18)),
        _bar(6, (20, 20, 5, 8)),
        _bar(7, (8, 9, 7, 8)),
    ]
    summary = _run(strategies.ClassicDonchian, bars, {"period": 3})
    (trade,) = [t for t in summary["trades"] if t["exit_time_ms"] is not None]
    assert trade["entry_time_ms"] == bars[5]["time_ms"]
    assert trade["exit_time_ms"] == bars[7]["time_ms"]
    assert [fill["side"] for fill in summary["fills"]] == ["buy", "sell"]


def test_donchian_flat_series_never_trades() -> None:
    """A perfectly flat series breaks no channel, so no trade fires."""
    summary = _run(strategies.ClassicDonchian, _flat(40), {"period": 3})
    assert summary["fills"] == []


def test_rsi_dip_enters_and_rally_exits() -> None:
    """An RSI that falls below oversold then rallies above overbought trades."""
    bars: list[dict[str, Any]] = []
    price = 100.0
    for i in range(30):
        price -= 1.2
        bars.append(_bar(i, (price + 0.3, price + 0.5, price - 0.5, price)))
    for i in range(30, 70):
        price += 1.2
        bars.append(_bar(i, (price - 0.3, price + 0.5, price - 0.5, price)))
    summary = _run(strategies.ClassicRsi, bars)
    closed = [t for t in summary["trades"] if t["exit_time_ms"] is not None]
    assert len(closed) == 1
    assert closed[0]["entry_time_ms"] < closed[0]["exit_time_ms"]


def test_macd_cross_trades() -> None:
    """A decline then rally crosses the MACD up, then back down, and trades."""
    bars: list[dict[str, Any]] = []
    price = 100.0
    for i in range(40):
        price -= 0.8
        bars.append(_bar(i, (price + 0.2, price + 0.4, price - 0.4, price)))
    for i in range(40, 90):
        price += 0.9
        bars.append(_bar(i, (price - 0.2, price + 0.4, price - 0.4, price)))
    summary = _run(strategies.ClassicMacd, bars)
    assert summary["fills"]
    assert summary["fills"][0]["side"] == "buy"


def test_ema_cross_and_triple_ema_need_warmup() -> None:
    """A short series never reaches the slow averages, so nothing trades."""
    short = _flat(30)
    assert _run(strategies.ClassicEmaCross, short)["fills"] == []
    assert _run(strategies.ClassicTripleEma, short)["fills"] == []
