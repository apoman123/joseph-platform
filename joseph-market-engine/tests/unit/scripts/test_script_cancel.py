# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tests for the original-API ``cancel()`` of the Python strategy context."""

from __future__ import annotations

from collections.abc import Callable
from typing import Any

import pytest

import joseph_script
from joseph.scripts import accounting
from joseph.scripts import worker

START = 1_767_225_600_000
"""2026-01-01 00:00 UTC."""

HOUR = 3_600_000
"""One hour in milliseconds."""


def _bars(*ohlc: tuple[float, float, float, float]) -> list[dict[str, Any]]:
    """Builds hourly bars.

    Args:
        *ohlc: Open, high, low and close of each bar.

    Returns:
        Bar dictionaries, oldest first.
    """
    return [
        {
            "time_ms": START + index * HOUR,
            "open": o,
            "high": h,
            "low": low,
            "close": c,
            "volume": 10.0,
        }
        for index, (o, h, low, c) in enumerate(ohlc)
    ]


def _run(
    body: Callable[[Any], None], bars: list[dict[str, Any]]
) -> tuple[dict[str, Any], dict[str, Any]]:
    """Runs a strategy body and returns the verified outcome and the record.

    Args:
        body: Strategy body, called with the context on every bar.
        bars: Chart bars.

    Returns:
        The host outcome and the worker's raw result with the record.
    """

    class Probe(joseph_script.Strategy):
        """Runs the test body.

        Attributes:
            ID: Stable catalog slug.
        """

        ID = "cancel_probe"

        def on_bar(self, ctx: Any) -> None:
            """Runs the body.

            Args:
                ctx: Script context.
            """
            body(ctx)

    settings: dict[str, Any] = {"mintick": 0.01, "min_qty": 0.0}
    bundle = {
        "kind": "strategy",
        "bars": bars,
        "timeframe": "1h",
        "inputs": {},
        "instrument_id": "test:spot:AAA",
        "strategy_settings": settings,
    }
    raw = worker.run_class(Probe, bundle)
    outcome = accounting.verify(
        raw["backtest"],
        settings=settings,
        bars=bars,
        timeframe="1h",
        symbol="test:spot:AAA",
        inputs={},
    )
    return outcome, raw


def test_cancel_withdraws_waiting_entries() -> None:
    """A waiting entry is withdrawn; a filled position is not."""
    results: list[bool] = []

    def body(ctx: Any) -> None:
        """Runs the cancel schedule of bars zero to four.

        Args:
            ctx: Script context.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.entry("long", 2.0, stop=90.0)
            results.append(ctx.cancel())
        elif index == 1:
            ctx.entry("short", 1.0, stop=105.0)
            results.append(ctx.cancel())
        elif index == 2:
            ctx.entry("long", 1.0, stop=95.0)
        elif index == 3:
            results.append(ctx.cancel())
        elif index == 4:
            ctx.close("done")

    bars = _bars(
        (100.0, 101.0, 99.0, 100.0),
        (101.0, 102.0, 100.0, 101.0),
        (101.0, 103.0, 100.0, 102.0),
        (102.0, 104.0, 101.0, 103.0),
        (103.0, 104.0, 102.0, 103.0),
        (103.0, 104.0, 102.0, 103.0),
    )
    outcome, raw = _run(body, bars)
    assert results == [True, True, False]
    fills = [
        (fill["bar"], fill["price"], fill["qty"])
        for fill in outcome["strategy"]["fills"]
    ]
    assert fills == [(3, 102.0, 1.0), (5, 103.0, -1.0)]
    # The withdrawn entries dropped their protective levels; the entry
    # that filled keeps its recorded stop.
    protections = raw["backtest"]["protections"]
    assert protections == [
        {"bar": 2, "id": "long", "stop": 95.0, "target": None}
    ]


def test_cancel_needs_a_strategy() -> None:
    """An indicator context has nothing to cancel."""
    context = worker.Context({"kind": "indicator", "bars": []})
    with pytest.raises(ValueError, match="only strategy"):
        context.cancel()
