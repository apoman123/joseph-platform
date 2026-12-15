# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""One-minute bar assembly, layer merging and the report cache."""

from __future__ import annotations

import dataclasses
import datetime
from collections.abc import Callable
from collections.abc import Sequence
from typing import TypeAlias

from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import sinopac as sinopac_lib
from joseph.market_data.adapters.twse import dates
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import session_bars

_M1 = timeframes.Timeframe.M1


def month_complete(year: int, month: int, read_ms: int) -> bool:
    """Checks whether a monthly report read at a time held the whole month.

    A month is complete once it has ended: a read on its own last days (or
    the 29th-31st of a short read) may still miss the sessions after it.

    Args:
        year: Year.
        month: Month.
        read_ms: When the report was read.

    Returns:
        True when the read happened on or after the next month's first day
        (Taipei), so the cached report can never change.
    """
    following = datetime.date(year + month // 12, month % 12 + 1, 1)
    return dates.taipei_date(read_ms) >= following


def _span_end(spans: Sequence[candle_rules.Span], ts_ms: int) -> int | None:
    """Returns the end of the span containing an instant.

    Args:
        spans: Disjoint ascending spans.
        ts_ms: Instant.

    Returns:
        Span end, or ``None`` when no span contains it.
    """
    for low, high in spans:
        if low <= ts_ms < high:
            return high
    return None


def _overlaps(spans: Sequence[candle_rules.Span], low: int, high: int) -> bool:
    """Checks whether ``[low, high)`` overlaps any span.

    Args:
        spans: Spans.
        low: Inclusive start.
        high: Exclusive end.

    Returns:
        True on overlap.
    """
    return any(a < high and b > low for a, b in spans)


def provider(candle: market.Candle) -> str:
    """Returns the source family of a bar (``sinopac``, ``twse``, ...).

    Args:
        candle: Candle.

    Returns:
        The part of ``source`` before the first dot.
    """
    return candle.source.split(".", 1)[0]


Layer: TypeAlias = tuple[list[market.Candle], list[candle_rules.Span]]
"""One source's one-minute bars and the whole minutes it covers."""


def combine_layers(layers: Sequence[Layer]) -> Layer:
    """Combines one-minute bars of several sources, best source first.

    A source's bar is kept only for a minute no better source has a bar
    for or covers; its coverage only where no better source's coverage
    is, so a minute is covered by exactly one source.

    Args:
        layers: ``(bars, whole-minute spans)`` per source, preferred first.

    Returns:
        Ascending bars and the merged coverage.
    """
    claimed: list[candle_rules.Span] = []
    taken: dict[int, market.Candle] = {}
    spans: list[candle_rules.Span] = []
    for bars, covered in layers:
        for bar in bars:
            if bar.start_ms in taken or _overlaps(
                claimed, bar.start_ms, bar.end_ms
            ):
                continue
            taken[bar.start_ms] = bar
        spans.extend(candle_rules.subtract_spans(covered, claimed))
        claimed = candle_rules.merge_spans([*claimed, *covered])
    return [taken[s] for s in sorted(taken)], candle_rules.merge_spans(spans)


def aggregate_minutes(
    minutes: Sequence[market.Candle],
    timeframe: timeframes.Timeframe,
    covered: Sequence[candle_rules.Span],
    now_ms: int,
    covered_to: Callable[[int], int | None] | None = None,
) -> Layer:
    """Aggregates one-minute bars on the XTAI grid, one source per bar.

    Args:
        minutes: One-minute bars (any order).
        timeframe: Target intraday resolution.
        covered: Coverage of the minutes.
        now_ms: Receipt time.
        covered_to: Maps a bar start to the time its minutes are complete
            through (``None`` skips the bar); by default the end of the
            coverage span holding the start.

    Returns:
        Aggregates and the coverage without the slots of bars that would
        mix sources (they are not emitted); for ``1m`` the minutes as given
        and the merged coverage.
    """
    spans = candle_rules.merge_spans(covered)
    if timeframe is _M1:
        return list(minutes), spans
    calendar = sessions.XTAI
    groups: dict[int, list[market.Candle]] = {}
    for bar in sorted(minutes, key=lambda c: c.start_ms):
        groups.setdefault(calendar.floor(timeframe, bar.start_ms), []).append(
            bar
        )
    out: list[market.Candle] = []
    holes: list[candle_rules.Span] = []
    for start, group in sorted(groups.items()):
        if len({provider(bar) for bar in group}) > 1:
            holes.append((start, calendar.end_of(timeframe, start)))
            continue
        if covered_to is None:
            through = _span_end(spans, start)
            through = start if through is None else through
        else:
            found = covered_to(start)
            if found is None:
                continue
            through = found
        out.extend(
            session_bars.aggregate(
                group, timeframe, now_ms=now_ms, covered_to_ms=through
            )
        )
    return out, candle_rules.subtract_spans(spans, holes)


def _touched_minutes(
    event: sinopac_lib.Event, minutes: dict[int, market.Candle]
) -> set[int]:
    """Returns the streamed minutes a feed event changes.

    A new segment drops the open tick-built minutes (they lost trades).

    Args:
        event: Feed event.
        minutes: Minutes held by the stream (pruned in place).

    Returns:
        Minute starts to rebuild.
    """
    if event.kind == "trade" and event.trade is not None:
        return {sessions.XTAI.floor(_M1, event.trade.venue_event_ts_ms)}
    if event.kind == "segment":
        stale = {
            start
            for start, bar in minutes.items()
            if not bar.is_final and provider(bar) == sinopac_lib.SOURCE
        }
        for start in stale:
            del minutes[start]
        return stale
    if event.kind == "proof":
        return {start for start, bar in minutes.items() if not bar.is_final}
    return set()


def _changed(before: market.Candle | None, after: market.Candle) -> bool:
    """Checks whether a streamed bar changed in values or finality.

    Args:
        before: Last emitted observation.
        after: New observation.

    Returns:
        True when it should be emitted.
    """
    if before is None:
        return True
    return (
        before.open,
        before.high,
        before.low,
        before.close,
        before.base_volume,
        before.is_final,
        before.taker_buy_base_volume,
    ) != (
        after.open,
        after.high,
        after.low,
        after.close,
        after.base_volume,
        after.is_final,
        after.taker_buy_base_volume,
    )


@dataclasses.dataclass(frozen=True, slots=True)
class _TodayKbars:
    """Kbars of today read during the session.

    Attributes:
        day: Trading date.
        bars: Final one-minute bars.
        covered_to_ms: Every minute ending by this time is in ``bars``.
        fetched_ms: When read.
    """

    day: datetime.date
    bars: list[market.Candle]
    covered_to_ms: int
    fetched_ms: int


@dataclasses.dataclass(slots=True)
class _Month:
    """Cached month of daily bars.

    Attributes:
        bars: Daily candles.
        fetched_ms: When read.
    """

    bars: list[market.Candle]
    fetched_ms: int


def _day_due(cached: _Month, now_ms: int) -> bool:
    """Checks whether a closed session is still missing from a month.

    Args:
        cached: Cached month.
        now_ms: Current time.

    Returns:
        True when today's session has closed but has no row yet.
    """
    session = sessions.XTAI.session(dates.taipei_date(now_ms))
    if session is None or now_ms < session.close_ms:
        return False
    return all(bar.start_ms != session.open_ms for bar in cached.bars)
