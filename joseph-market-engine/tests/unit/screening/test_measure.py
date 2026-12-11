# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Screener arithmetic: fixed metrics, series and filters."""

from __future__ import annotations

from typing import Any

import pytest

from joseph.screening import measure

_DAY = measure.DAY_MS
_START = 1_767_225_600_000  # 2026-01-01T00:00:00Z


def _daily(
    closes: list[float], *, start: int = _START, forming: bool = False
) -> list[dict[str, Any]]:
    """Builds daily bar records.

    Args:
        closes: Closes, oldest first.
        start: First bar start.
        forming: Whether the last bar is forming.

    Returns:
        Bar records.
    """
    return [
        {
            "time_ms": start + index * _DAY,
            "close": close,
            "volume": 10.0 * (index + 1),
            "is_final": not (forming and index == len(closes) - 1),
        }
        for index, close in enumerate(closes)
    ]


def _series(*values: float | None, forming: bool = False) -> measure.Series:
    """Builds a series.

    Args:
        *values: Values, oldest first.
        forming: Whether the last is forming.

    Returns:
        The series.
    """
    return measure.Series(tuple(values), forming)


def test_months_back_clamps_the_day() -> None:
    """March 31 one month back is February 28 (29 in a leap year)."""
    march_31 = 1_774_915_200_000  # 2026-03-31T00:00:00Z
    assert measure.months_back(march_31, 1) == 1_772_236_800_000
    leap = 1_711_843_200_000  # 2024-03-31T00:00:00Z
    assert measure.months_back(leap, 1) == 1_709_164_800_000
    assert measure.months_back(_START + 3_600_000, 12) == (
        1_735_689_600_000 + 3_600_000
    )
    assert measure.year_start(_START + 40 * _DAY) == _START


def test_fixed_columns_from_daily_bars() -> None:
    """Price, change, volume and performance read the daily closes."""
    closes = [100.0 + index for index in range(400)]
    series = measure.fixed_series(_daily(closes, start=_START - 380 * _DAY))
    assert list(series) == [
        "price",
        "change",
        "change_pct",
        "volume",
        "perf_1w",
        "perf_1m",
        "perf_3m",
        "perf_6m",
        "perf_ytd",
        "perf_1y",
    ]
    assert len(series["price"].values) == measure.KEEP
    assert series["price"].latest() == 499.0
    assert series["change"].latest() == 1.0
    assert series["change_pct"].latest() == pytest.approx(100 / 498)
    assert series["volume"].latest() == 4000.0
    assert series["perf_1w"].latest() == pytest.approx((499 - 492) / 492 * 100)
    # The last bar starts 19 days into 2026; YTD compares with Dec 31.
    assert series["perf_ytd"].latest() == pytest.approx((499 - 479) / 479 * 100)
    assert series["perf_1y"].latest() == pytest.approx((499 - 134) / 134 * 100)


def test_short_history_leaves_performance_missing() -> None:
    """Without a bar a year back the 1Y performance is missing."""
    series = measure.fixed_series(_daily([10.0, 11.0], forming=True))
    assert series["perf_1y"].values == (None, None)
    assert series["change"].values == (None, 1.0)
    assert series["price"].forming


def test_alert_series_marks_the_bars_that_fired() -> None:
    """An alertcondition column is 1 where its condition fired."""
    starts = [1, 2, 3]
    alerts = [{"name": "Up", "time_ms": 2}, {"name": "Down", "time_ms": 3}]
    assert measure.alert_series(starts, alerts, "Up", False).values == (
        0.0,
        1.0,
        0.0,
    )


def test_comparisons() -> None:
    """Comparisons read the latest value; a missing value never passes."""
    rsi = _series(40.0, 65.0)
    assert measure.passes("above", rsi, 60.0, None, None, 1, False)
    assert not measure.passes("below", rsi, 60.0, None, None, 1, False)
    assert measure.passes("at_least", rsi, 65.0, None, None, 1, False)
    assert measure.passes("at_most", rsi, 65.0, None, None, 1, False)
    assert measure.passes("equal", rsi, 65.0, None, None, 1, False)
    assert measure.passes("not_equal", rsi, 64.0, None, None, 1, False)
    assert measure.passes("between", rsi, 60.0, 70.0, None, 1, False)
    assert measure.passes("outside", rsi, 70.0, 80.0, None, 1, False)
    assert not measure.passes("above", _series(None), 0.0, None, None, 1, False)
    assert not measure.passes("above", None, 0.0, None, None, 1, False)


def test_crosses_against_a_value() -> None:
    """A cross is fresh: below or at the level on the bar before."""
    fresh = _series(50.0, 55.0, 58.0, 63.0)
    already = _series(61.0, 64.0, 66.0, 70.0)
    touched = _series(55.0, 60.0, 62.0)
    assert measure.passes("crossed_above", fresh, 60.0, None, None, 1, False)
    assert not measure.passes(
        "crossed_above", already, 60.0, None, None, 1, False
    )
    assert measure.passes("crossed_above", touched, 60.0, None, None, 1, False)
    down = _series(75.0, 72.0, 68.0)
    assert measure.passes("crossed_below", down, 70.0, None, None, 1, False)


def test_a_cross_within_the_last_bars() -> None:
    """A cross three bars back passes with ``within`` 3 or more."""
    rsi = _series(50.0, 58.0, 62.0, 64.0, 66.0)
    assert not measure.passes("crossed_above", rsi, 60.0, None, None, 2, False)
    assert measure.passes("crossed_above", rsi, 60.0, None, None, 3, False)


def test_closed_bars_leave_out_the_forming_one() -> None:
    """With ``closed`` a forming bar's cross does not count yet."""
    forming_cross = _series(50.0, 55.0, 61.0, forming=True)
    assert not measure.passes(
        "crossed_above", forming_cross, 60.0, None, None, 1, True
    )
    assert measure.passes(
        "crossed_above", forming_cross, 60.0, None, None, 1, False
    )
    closed_cross = _series(55.0, 61.0, 59.0, forming=True)
    assert measure.passes(
        "crossed_above", closed_cross, 60.0, None, None, 1, True
    )


def test_against_another_column() -> None:
    """Columns align from their latest bars back."""
    rsi = _series(40.0, 48.0, 55.0)
    average = _series(45.0, 50.0, 52.0)
    assert measure.passes("crossed_above", rsi, None, None, average, 1, False)
    assert not measure.passes("below", rsi, None, None, average, 1, False)
    assert measure.passes("above", rsi, None, None, average, 1, False)
    assert not measure.passes("above", rsi, None, None, _series(), 1, False)
