# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Pure screener arithmetic: fixed metrics, column series and filters.

Every column of a screened instrument is a ``Series``: its values on the
last ``KEEP`` bars, oldest first, and whether the last bar is still
forming. The fixed columns come from daily bars (``fixed_series``), value
columns from a script's plot or alert events (``plot_series``,
``alert_series``). ``passes`` evaluates one filter on them.

The Rust Market service ports this module operation for operation
(``crates/market-core/src/screener.rs``), so both services give the same
numbers and the same rows.
"""

from __future__ import annotations

import bisect
import dataclasses
import math
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

KEEP = 22
"""Values kept per column: a cross 20 bars back, its previous bar, and one
more when a forming bar is left out."""

DAY_MS = 86_400_000
"""One day in milliseconds."""

MONTHS = {"perf_1m": 1, "perf_3m": 3, "perf_6m": 6, "perf_1y": 12}
"""Performance columns measured back a number of calendar months."""


@dataclasses.dataclass(frozen=True)
class Series:
    """A column's recent values.

    Attributes:
        values: Values of the last bars, oldest first; None where missing.
        forming: Whether the last value belongs to a bar still forming.
    """

    values: tuple[float | None, ...]
    forming: bool

    def latest(self) -> float | None:
        """Returns the last value, None when there is none."""
        return self.values[-1] if self.values else None


def _finite(value: Any) -> float | None:
    """Reads a finite number.

    Args:
        value: JSON value.

    Returns:
        The number as a float, or None.
    """
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None
    number = float(value)
    return number if math.isfinite(number) else None


def _pct(now: float | None, then: float | None) -> float | None:
    """Returns the change from ``then`` to ``now`` in percent.

    Args:
        now: Latest value.
        then: Earlier value.

    Returns:
        ``(now - then) / then * 100``, or None when either is missing or
        ``then`` is zero.
    """
    if now is None or then is None or then == 0:
        return None
    return _finite((now - then) / then * 100.0)


def _civil(days: int) -> tuple[int, int, int]:
    """Converts days since 1970-01-01 to a proleptic Gregorian date.

    Args:
        days: Days since the epoch.

    Returns:
        Year, month (1-12) and day (1-31).
    """
    z = days + 719_468
    era = (z if z >= 0 else z - 146_096) // 146_097
    doe = z - era * 146_097
    yoe = (doe - doe // 1460 + doe // 36_524 - doe // 146_096) // 365
    y = yoe + era * 400
    doy = doe - (365 * yoe + yoe // 4 - yoe // 100)
    mp = (5 * doy + 2) // 153
    d = doy - (153 * mp + 2) // 5 + 1
    m = mp + 3 if mp < 10 else mp - 9
    return (y + 1 if m <= 2 else y), m, d


def _days(year: int, month: int, day: int) -> int:
    """Converts a proleptic Gregorian date to days since 1970-01-01.

    Args:
        year: Year.
        month: Month, 1-12.
        day: Day of the month.

    Returns:
        Days since the epoch.
    """
    y = year - 1 if month <= 2 else year
    era = (y if y >= 0 else y - 399) // 400
    yoe = y - era * 400
    mp = month - 3 if month > 2 else month + 9
    doy = (153 * mp + 2) // 5 + day - 1
    doe = yoe * 365 + yoe // 4 - yoe // 100 + doy
    return era * 146_097 + doe - 719_468


def _month_days(year: int, month: int) -> int:
    """Returns the number of days of a month.

    Args:
        year: Year.
        month: Month, 1-12.

    Returns:
        28 to 31.
    """
    if month == 12:
        return _days(year + 1, 1, 1) - _days(year, 12, 1)
    return _days(year, month + 1, 1) - _days(year, month, 1)


def months_back(time_ms: int, months: int) -> int:
    """Moves a UTC time back whole calendar months.

    The day of the month is clamped to the target month's length; the time
    of day is kept.

    Args:
        time_ms: UTC epoch milliseconds.
        months: Months back.

    Returns:
        The earlier time, UTC epoch milliseconds.
    """
    days, of_day = divmod(time_ms, DAY_MS)
    year, month, day = _civil(days)
    index = year * 12 + (month - 1) - months
    year, month = divmod(index, 12)
    month += 1
    day = min(day, _month_days(year, month))
    return _days(year, month, day) * DAY_MS + of_day


def year_start(time_ms: int) -> int:
    """Returns the start of a UTC time's year.

    Args:
        time_ms: UTC epoch milliseconds.

    Returns:
        January 1, 00:00 UTC of that year, epoch milliseconds.
    """
    year, _, _ = _civil(time_ms // DAY_MS)
    return _days(year, 1, 1) * DAY_MS


def _reference(
    starts: Sequence[int], closes: Sequence[float | None], target: int
) -> float | None:
    """Returns the close of the last bar starting at or before a time.

    Args:
        starts: Bar starts, ascending.
        closes: Bar closes.
        target: Time, UTC epoch milliseconds.

    Returns:
        That close, or None when no bar starts that early.
    """
    index = bisect.bisect_right(starts, target) - 1
    return closes[index] if index >= 0 else None


def fixed_series(bars: Sequence[Mapping[str, Any]]) -> dict[str, Series]:
    """Measures the fixed columns from daily bars.

    ``price`` is the close, ``change`` and ``change_pct`` compare it with
    the previous bar's close, ``volume`` is the bar's volume, and each
    performance column compares the close with the close of the last bar
    starting at or before the same time 7 days (``perf_1w``) or 1, 3, 6 or
    12 calendar months earlier; ``perf_ytd`` uses the last bar starting
    before January 1 of the bar's year (UTC).

    Args:
        bars: Daily bar records, oldest first; the last may be forming.

    Returns:
        Series of every fixed column, over the last ``KEEP`` bars.
    """
    starts = [int(bar["time_ms"]) for bar in bars]
    closes = [_finite(bar.get("close")) for bar in bars]
    volumes = [_finite(bar.get("volume")) for bar in bars]
    first = max(0, len(bars) - KEEP)
    forming = bool(bars) and bars[-1].get("is_final") is False
    columns: dict[str, list[float | None]] = {}

    def put(column: str, value: float | None) -> None:
        """Appends one bar's value of a column.

        Args:
            column: Column id.
            value: Its value.
        """
        columns.setdefault(column, []).append(value)

    for index in range(first, len(bars)):
        close = closes[index]
        previous = closes[index - 1] if index > 0 else None
        start = starts[index]
        put("price", close)
        put(
            "change",
            None
            if close is None or previous is None
            else _finite(close - previous),
        )
        put("change_pct", _pct(close, previous))
        put("volume", volumes[index])
        put(
            "perf_1w",
            _pct(close, _reference(starts, closes, start - 7 * DAY_MS)),
        )
        for column, months in MONTHS.items():
            target = months_back(start, months)
            put(column, _pct(close, _reference(starts, closes, target)))
        put(
            "perf_ytd",
            _pct(close, _reference(starts, closes, year_start(start) - 1)),
        )
    order = (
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
    )
    return {
        column: Series(tuple(columns.get(column, [])), forming)
        for column in order
    }


def plot_series(points: Sequence[Mapping[str, Any]], forming: bool) -> Series:
    """Keeps the last values of a plot.

    Args:
        points: Plot points (``time_ms``, ``value``), oldest first.
        forming: Whether the run's last bar is forming.

    Returns:
        The plot's last ``KEEP`` values.
    """
    values = tuple(_finite(point.get("value")) for point in points[-KEEP:])
    return Series(values, forming)


def alert_series(
    starts: Sequence[int],
    alerts: Sequence[Mapping[str, Any]],
    name: str,
    forming: bool,
) -> Series:
    """Reads an alert condition as 1 on bars where it fired, else 0.

    Args:
        starts: Bar starts of the run, oldest first.
        alerts: The run's alert events (``name``, ``time_ms``).
        name: Alert condition title or alert name.
        forming: Whether the run's last bar is forming.

    Returns:
        The values of the last ``KEEP`` bars.
    """
    fired = {
        int(event["time_ms"])
        for event in alerts
        if event.get("name") == name and isinstance(event.get("time_ms"), int)
    }
    values = tuple(1.0 if start in fired else 0.0 for start in starts[-KEEP:])
    return Series(values, forming)


def _trimmed(series: Series, closed: bool) -> tuple[float | None, ...]:
    """Returns a series' values, without a forming bar when asked.

    Args:
        series: Series.
        closed: Whether to leave out a forming last bar.

    Returns:
        The values, oldest first.
    """
    if closed and series.forming:
        return series.values[:-1]
    return series.values


def _back(values: Sequence[float | None], offset: int) -> float | None:
    """Returns the value ``offset`` bars before the latest.

    Args:
        values: Values, oldest first.
        offset: Bars back; 0 is the latest.

    Returns:
        The value, or None when the series is shorter.
    """
    return values[-1 - offset] if offset < len(values) else None


def passes(  # noqa: PLR0911, PLR0912, PLR0917 - One operator per branch, each with its own fields.
    op: str,
    left: Series | None,
    value: float | None,
    value2: float | None,
    right: Series | None,
    within: int,
    closed: bool,
) -> bool:
    """Evaluates one filter.

    Comparisons read the latest value (the latest closed one with
    ``closed``); a cross is found when on one of the last ``within`` bars
    the column is above (below) the other side and on the bar before at or
    below (at or above) it. The other side is ``right``'s value on the same
    bar counted back from each series' latest bar, or ``value``. A missing
    value never passes.

    Args:
        op: Filter operator.
        left: The filtered column's series, or None when it has none.
        value: Number to compare with, or the lower bound of a range.
        value2: Upper bound of ``between`` and ``outside``.
        right: The other column's series when the filter compares two
            columns, else None.
        within: Bars a cross may be found on.
        closed: Whether forming bars are left out.

    Returns:
        Whether the row passes.
    """
    if left is None:
        return False
    mine = _trimmed(left, closed)
    theirs = None if right is None else _trimmed(right, closed)

    def other(offset: int) -> float | None:
        """Returns the other side on a bar.

        Args:
            offset: Bars back from the latest.

        Returns:
            The other column's value there, or ``value``.
        """
        if theirs is None:
            return value
        return _back(theirs, offset)

    now = _back(mine, 0)
    if op in {"crossed_above", "crossed_below"}:
        for offset in range(within):
            a, b = _back(mine, offset), other(offset)
            p, q = _back(mine, offset + 1), other(offset + 1)
            if a is None or b is None or p is None or q is None:
                continue
            if op == "crossed_above" and a > b and p <= q:
                return True
            if op == "crossed_below" and a < b and p >= q:
                return True
        return False
    if now is None:
        return False
    if op == "between":
        return (
            value is not None and value2 is not None and value <= now <= value2
        )
    if op == "outside":
        return (
            value is not None
            and value2 is not None
            and (now < value or now > value2)
        )
    target = other(0)
    if target is None:
        return False
    if op == "above":
        return now > target
    if op == "below":
        return now < target
    if op == "at_least":
        return now >= target
    if op == "at_most":
        return now <= target
    if op == "equal":
        return now == target
    return now != target
