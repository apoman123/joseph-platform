# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bounded in-memory candle store with merge semantics and fetch coverage.

Besides bars, each series keeps its *coverage*: spans in which a fetch or a
live session delivered every bar (``candle_rules.CandleCoverage``). It is
recorded only for venues with sparse bars (``ports.sparse_bars``), where a
slot without a bar inside coverage had no trades and is not a gap. Coverage
lives with the bars, in memory: evicting bars also drops the coverage over
them, so an evicted bar is missing again (and repaired) instead of being
taken for a quiet interval.
"""

from __future__ import annotations

import bisect
import threading
from collections.abc import Iterable
from typing import TypeAlias

from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.domain import candles as candle_rules

SeriesKey: TypeAlias = tuple[instruments.InstrumentId, timeframes.Timeframe]
MAX_COVERAGE_SPANS = 1_000
"""Disjoint coverage spans kept per series (the oldest are dropped)."""
# Open upper bound for clipping: later than any epoch-millisecond time.
_FOREVER_MS = 2**63


class _Series:
    """Ordered bars and coverage of one series.

    Attributes:
        starts: Ascending bar starts.
        bars: Bars by start.
        coverage: Disjoint ascending coverage spans.
        floor_ms: Coverage never reaches below this (the oldest bar kept
            after an eviction).
    """

    def __init__(self) -> None:
        """Initializes an empty series."""
        self.starts: list[int] = []
        self.bars: dict[int, market.Candle] = {}
        self.coverage: list[candle_rules.Span] = []
        self.floor_ms: int | None = None

    def clip_coverage(self) -> None:
        """Drops coverage below the eviction floor and beyond the bound."""
        if self.floor_ms is not None:
            self.coverage = candle_rules.clip_spans(
                self.coverage, self.floor_ms, _FOREVER_MS
            )
        if len(self.coverage) > MAX_COVERAGE_SPANS:
            del self.coverage[: len(self.coverage) - MAX_COVERAGE_SPANS]


class CandleStore:
    """Thread-safe bounded store keyed by ``(instrument, timeframe)``.

    Seconds series grow by up to 86,400 bars a day, so they have their own,
    smaller bound (two hours of 1s bars by default, which still holds a
    full 5,000-bar batch).

    Attributes:
        revisions: Number of final bars replaced by a final bar with other
            values (``MergeAction.REVISED``) since the store was created.
    """

    def __init__(
        self,
        max_bars_per_series: int = 20_000,
        max_seconds_bars_per_series: int = 7_200,
    ) -> None:
        """Initializes the store.

        Args:
            max_bars_per_series: Bars kept per series of a minute or
                longer timeframe; the oldest beyond it are evicted.
            max_seconds_bars_per_series: The same bound for seconds
                timeframes.
        """
        self._max = max_bars_per_series
        self._max_seconds = max_seconds_bars_per_series
        self._series: dict[SeriesKey, _Series] = {}
        self._lock = threading.Lock()
        self.revisions = 0

    def invalidate(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
    ) -> None:
        """Drops a series and its coverage before refreshing adjusted history.

        Args:
            instrument: Exact source instrument whose price basis may change.
            timeframe: Resolution to invalidate; other series remain cached.

        Returns:
            None; removes only the in-memory bars and coverage under the lock.
        """
        with self._lock:
            self._series.pop((instrument, timeframe), None)

    def series_timeframes(
        self, instrument: instruments.InstrumentId
    ) -> list[timeframes.Timeframe]:
        """Lists the timeframes the store holds a series of for an instrument.

        Args:
            instrument: Instrument whose series are listed.

        Returns:
            Timeframes with a series (bars or coverage), in no fixed order.
        """
        with self._lock:
            return [tf for inst, tf in self._series if inst == instrument]

    def upsert(self, candle: market.Candle) -> candle_rules.MergeResult:
        """Merges one candle.

        Evicts the oldest bars of the series (and the coverage over them)
        when the merge pushes it past its bound, never the merged bar itself
        (see ``upsert_many``).

        Args:
            candle: Candle to store.

        Returns:
            The merge outcome; the stored bar is unchanged when
            ``result.changed`` is false.
        """
        with self._lock:
            result = self._merge(candle)
            self._evict(
                (candle.instrument_id, candle.timeframe),
                candle.start_ms,
                candle.start_ms,
            )
            return result

    def _merge(self, candle: market.Candle) -> candle_rules.MergeResult:
        """Merges one candle without evicting; the caller holds the lock.

        Args:
            candle: Candle to store.

        Returns:
            The merge outcome.
        """
        key = (candle.instrument_id, candle.timeframe)
        series = self._series.setdefault(key, _Series())
        result = candle_rules.merge_candle(
            series.bars.get(candle.start_ms), candle
        )
        if result.changed:
            if candle.start_ms not in series.bars:
                bisect.insort(series.starts, candle.start_ms)
            series.bars[candle.start_ms] = result.candle
            if result.action is candle_rules.MergeAction.REVISED:
                self.revisions += 1
        return result

    def _evict(self, key: SeriesKey, keep_from: int, keep_to: int) -> None:
        """Trims a series to its bound, sparing the bars just written.

        The bars starting in ``[keep_from, keep_to]`` were just merged and
        are what the caller reads next. Bars older than them are evicted
        first, then bars newer than them, so a deep window fetched into a
        series full of recent bars stays readable instead of evicting
        itself; the live edge evicted instead is repaired by the next read
        that needs it. Only when the kept range alone exceeds the bound are
        its oldest bars evicted. The caller holds the lock.

        Args:
            key: Series to trim.
            keep_from: Start of the oldest bar just written, epoch ms.
            keep_to: Start of the newest bar just written, epoch ms.
        """
        series = self._series.get(key)
        if series is None:
            return
        bound = self._max_seconds if key[1].is_seconds else self._max
        excess = len(series.starts) - bound
        if excess <= 0:
            return
        older = bisect.bisect_left(series.starts, keep_from)
        newer = len(series.starts) - bisect.bisect_right(
            series.starts, keep_to
        )
        bottom = min(excess, older)
        top = min(excess - bottom, newer)
        bottom += excess - bottom - top
        if top:
            cut = series.starts[-top]
            for newest in series.starts[-top:]:
                del series.bars[newest]
            del series.starts[-top:]
            # The coverage above the evicted bars no longer has its bars.
            series.coverage = candle_rules.clip_spans(
                series.coverage, 0, cut
            )
        if bottom:
            for oldest in series.starts[:bottom]:
                del series.bars[oldest]
            del series.starts[:bottom]
            series.floor_ms = series.starts[0]
        series.clip_coverage()

    def upsert_many(
        self, rows: list[market.Candle]
    ) -> list[candle_rules.MergeResult]:
        """Merges many candles in time order.

        A series pushed past its bound keeps every merged bar it can hold:
        bars outside the merged range are evicted first (see ``_evict``).

        Args:
            rows: Candles of any series, in any order.

        Returns:
            One merge result per candle, ordered by start and then by
            receive time (the order they were merged in).
        """
        ordered = sorted(rows, key=lambda c: (c.start_ms, c.received_at_ms))
        spans: dict[SeriesKey, tuple[int, int]] = {}
        with self._lock:
            results = [self._merge(c) for c in ordered]
            for c in ordered:
                key = (c.instrument_id, c.timeframe)
                low, high = spans.get(key, (c.start_ms, c.start_ms))
                spans[key] = (min(low, c.start_ms), max(high, c.start_ms))
            for key, (low, high) in spans.items():
                self._evict(key, low, high)
        return results

    def add_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        spans: Iterable[candle_rules.Span],
    ) -> None:
        """Records spans in which every bar of a series was delivered.

        Call after the bars of the spans were upserted. Only venues with
        sparse bars record coverage.

        Args:
            instrument: Instrument of the series.
            timeframe: Resolution of the series.
            spans: Covered half-open ``[start_ms, end_ms)`` spans; merged
                with the recorded ones.
        """
        added = list(spans)
        if not added:
            return
        with self._lock:
            series = self._series.setdefault((instrument, timeframe), _Series())
            series.coverage = candle_rules.merge_spans(
                [*series.coverage, *added]
            )
            series.clip_coverage()

    def coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
    ) -> list[candle_rules.Span]:
        """Returns the recorded coverage inside ``[start, end)``.

        Args:
            instrument: Instrument of the series.
            timeframe: Resolution of the series.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.

        Returns:
            Disjoint ascending spans, minus the slots of non-final bars
            (an open bar is not proven, whatever the coverage says).
        """
        with self._lock:
            series = self._series.get((instrument, timeframe))
            if series is None or not series.coverage:
                return []
            spans = candle_rules.clip_spans(series.coverage, start_ms, end_ms)
            lo = bisect.bisect_left(series.starts, start_ms)
            hi = bisect.bisect_left(series.starts, end_ms)
            open_bars = [
                (bar.start_ms, bar.end_ms)
                for bar in (series.bars[s] for s in series.starts[lo:hi])
                if not bar.is_final
            ]
        return candle_rules.subtract_spans(spans, open_bars)

    def range(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
    ) -> list[market.Candle]:
        """Returns stored bars starting in ``[start, end)``.

        Args:
            instrument: Instrument of the series.
            timeframe: Resolution of the series.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.

        Returns:
            Candles ascending by start, final or not; empty when none.
        """
        with self._lock:
            series = self._series.get((instrument, timeframe))
            if series is None:
                return []
            lo = bisect.bisect_left(series.starts, start_ms)
            hi = bisect.bisect_left(series.starts, end_ms)
            return [series.bars[s] for s in series.starts[lo:hi]]

    def latest(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
    ) -> market.Candle | None:
        """Returns the newest stored bar.

        Args:
            instrument: Instrument of the series.
            timeframe: Resolution of the series.

        Returns:
            The bar with the latest start (final or not), or ``None`` when
            the series holds no bar.
        """
        with self._lock:
            series = self._series.get((instrument, timeframe))
            if series is None or not series.starts:
                return None
            return series.bars[series.starts[-1]]

    def final_gaps(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
    ) -> list[tuple[int, int]]:
        """Finds closed-bar slots in range that hold no final bar.

        Slots follow the instrument's session calendar, so the time between
        sessions is never reported missing; slots wholly inside recorded
        coverage without a bar had no trades and are not missing either.
        This drives repair fetches.

        Args:
            instrument: Instrument of the series.
            timeframe: Resolution of the series.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end (typically the current bar start).

        Returns:
            Missing half-open ``(start_ms, end_ms)`` ranges, ascending.
        """
        finals = [
            c.start_ms
            for c in self.range(instrument, timeframe, start_ms, end_ms)
            if c.is_final
        ]
        return candle_rules.find_gaps(
            finals,
            timeframe,
            start_ms,
            end_ms,
            calendar=sessions.for_instrument(instrument),
            covered=self.coverage(instrument, timeframe, start_ms, end_ms),
        )
