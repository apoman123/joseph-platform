# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Candle-to-bar-record conversion for script runs.

Scripts consume closed candles as plain mappings, never as venue
candle objects: ``bar_record`` maps one candle, ``source_bars`` maps
a whole batch and reports the start milliseconds it covers,
``slice_intrabars`` groups lower-timeframe bars back onto the chart
grid, and ``period_bounds`` resolves the calendar period each bar
falls in. ``SourceBars`` carries the records with the window they
span.
"""

from __future__ import annotations

import dataclasses
from typing import Any

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.app import service as market_service
from joseph.scripts import models


@dataclasses.dataclass(frozen=True, slots=True)
class SourceBars:
    """Script bar records converted once from one fetched candle batch.

    Attributes:
        bars: bar_record dictionaries in order; shared by the studies of a
            batch and never modified.
        starts: UTC millisecond start times of those bars.
        closes: End time by start time (as a string) of each closed bar.
    """

    bars: list[dict[str, Any]]
    starts: frozenset[int]
    closes: dict[str, int]


def bar_record(bar: market.Candle) -> dict[str, Any]:
    """Converts a candle to the JSON bar shape scripts read.

    Args:
        bar: Source candle.

    Returns:
        time_ms/end_ms/is_final/OHLCV plus optional provider fields, which
        stay None when the source did not publish them.
    """
    return {
        "time_ms": bar.start_ms,
        "end_ms": bar.end_ms,
        "is_final": bar.is_final,
        "open": float(bar.open),
        "high": float(bar.high),
        "low": float(bar.low),
        "close": float(bar.close),
        "volume": float(bar.base_volume),
        "quote_turnover": None
        if bar.quote_turnover is None
        else float(bar.quote_turnover),
        "trade_count": bar.trade_count,
        "taker_buy_volume": None
        if bar.taker_buy_base_volume is None
        else float(bar.taker_buy_base_volume),
        "taker_buy_method": None
        if bar.taker_buy_method is None
        else str(bar.taker_buy_method.value),
    }


def source_bars(
    batch: market_service.CandleBatchResult, request: models.ScriptRun
) -> SourceBars:
    """Selects and converts the candles one script run reads.

    Args:
        batch: Fetched candles.
        request: Run settings selecting provisional and ended bars.

    Returns:
        Bar records, their starts and closed-bar end times.
    """
    bars = [
        bar_record(bar)
        for bar in batch.candles
        if (bar.is_final or request.include_open)
        and (request.to_ms is None or bar.end_ms <= request.to_ms)
    ]
    return SourceBars(
        bars=bars,
        starts=frozenset(bar["time_ms"] for bar in bars),
        closes={
            str(int(bar["time_ms"])): int(bar["end_ms"])
            for bar in bars
            if bar["is_final"]
        },
    )


def slice_intrabars(
    lower: list[dict[str, Any]],
    bars: list[dict[str, Any]],
) -> list[list[dict[str, Any]]]:
    """Groups lower-timeframe bars into the chart bars that hold them.

    A lower bar belongs to the chart bar that fully contains it; bars
    spanning a chart boundary belong to neither.

    Args:
        lower: Lower-timeframe bars in chronological order.
        bars: Chart bars in chronological order.

    Returns:
        One list of lower bars per chart bar, in order.
    """
    rows: list[list[dict[str, Any]]] = []
    start = 0
    for bar in bars:
        begin = int(bar["time_ms"])
        end = int(bar["end_ms"])
        while start < len(lower) and int(lower[start]["time_ms"]) < begin:
            start += 1
        row = []
        index = start
        while index < len(lower):
            candle = lower[index]
            candle_end = int(candle["end_ms"])
            if candle_end > end:
                break
            row.append(candle)
            index += 1
        rows.append(row)
    return rows


def period_bounds(
    instrument_id: str,
    bars: list[dict[str, Any]],
    periods: tuple[str, ...],
) -> dict[str, list[list[int]]]:
    """Computes the calendar period around every bar for ``ctx.period``.

    Args:
        instrument_id: Canonical instrument whose session calendar applies.
        bars: Source bars in order.
        periods: Declared periods ("1d", "1w", "1M").

    Returns:
        Per period, one [start, next start] pair per bar in UTC
        milliseconds.

    Raises:
        errors.ValidationFailedError: If a bar lies outside the calendar.
    """
    calendar = sessions.for_instrument(
        instruments.InstrumentId.parse(instrument_id)
    )
    table: dict[str, list[list[int]]] = {}
    for name in periods:
        tf = timeframes.parse(name)
        following: dict[int, int] = {}
        rows: list[list[int]] = []
        try:
            for bar in bars:
                start = calendar.floor(tf, int(bar["time_ms"]))
                if start not in following:
                    following[start] = calendar.shift(tf, start, 1)
                rows.append([start, following[start]])
        except ValueError as exc:
            raise errors.ValidationFailedError(str(exc)) from None
        table[name] = rows
    return table
