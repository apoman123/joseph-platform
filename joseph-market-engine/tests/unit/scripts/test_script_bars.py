# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bar-record helpers: intrabar slicing and calendar period bounds."""

from __future__ import annotations

from typing import Any

import pytest

from joseph.domain import errors
from joseph.scripts import script_bars


def _bar(start: int, duration: int) -> dict[str, Any]:
    """Builds one closed bar record.

    Args:
        start: Bar start in UTC milliseconds.
        duration: Bar length in milliseconds.

    Returns:
        A bar carrying ``time_ms`` and ``end_ms``.
    """
    return {"time_ms": start, "end_ms": start + duration}


def test_slice_intrabars_groups_fully_contained_bars() -> None:
    """Lower bars join the chart bar that holds them; spans join neither."""
    chart = [_bar(0, 10), _bar(10, 10), _bar(20, 10)]
    lower = [
        _bar(-5, 10),
        _bar(0, 5),
        _bar(5, 10),
        _bar(15, 5),
        _bar(20, 10),
        _bar(35, 5),
    ]
    assert script_bars.slice_intrabars(lower, chart) == [
        [lower[1]],
        [lower[3]],
        [lower[4]],
    ]


def test_slice_intrabars_handles_empty_inputs() -> None:
    """Empty lower bars give empty rows; no chart bars give no rows."""
    assert script_bars.slice_intrabars([], [_bar(0, 10)]) == [[]]
    assert script_bars.slice_intrabars([_bar(0, 5)], []) == []


def test_period_bounds_reject_bars_outside_the_calendar() -> None:
    """A bar before the calendar's first session fails validation."""
    with pytest.raises(errors.ValidationFailedError, match="no session"):
        script_bars.period_bounds("mock:stock:ACME", [_bar(0, 60_000)], ("1d",))
