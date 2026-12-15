# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Candle fetching for runs, with the live-window anchor.

``FetchingOperations.fetch`` pulls a request's candles from the
market data service, ``_anchor`` keeps a live indicator's window
fixed while new bars arrive, and ``_source_bars`` converts a batch
once per study. ``ANCHOR_SLACK`` is how many new bars move the
window.
"""

from __future__ import annotations

import bisect
import collections
import dataclasses
from typing import TYPE_CHECKING

from joseph.market_data.adapters import http
from joseph.market_data.app import service as market_service
from joseph.scripts import models
from joseph.scripts import script_bars

ANCHOR_SLACK = 250
"""Extra bars a live indicator window may grow by before it moves.

Live indicator runs keep their first bar fixed while new bars arrive, so
the evaluated history stays a prefix of the next run's and incremental
indicators resume instead of recomputing. The window moves, with one
complete run, once per this many new bars.
"""


class FetchingOperations:
    """Fetches a run's candles and anchors live windows."""

    if TYPE_CHECKING:
        _anchors: collections.OrderedDict[tuple[str, str, int], int]
        _converted: collections.OrderedDict[
            tuple[int, bool, int | None],
            tuple[market_service.CandleBatchResult, script_bars.SourceBars],
        ]
        market_data: market_service.MarketDataService

    async def fetch(
        self, request: models.ScriptRun
    ) -> market_service.CandleBatchResult:
        """Fetches the chart candles of a run request.

        Live indicator requests (provisional bar, no explicit range) fetch
        up to ANCHOR_SLACK more bars and start at the previous refresh's
        first bar, so they may hold more than ``limit`` bars.

        A run reads at most ``MAX_LIMIT`` (5,000) bars, the newest of its
        window; ``JOSEPH_MAX_ANCHORED_BARS`` does not apply here. It sizes
        the candle store (at least 20,000 bars per series), which therefore
        always holds a whole run, and an anchor further back than the run's
        bars is reported by the script as outside the loaded bars.

        Args:
            request: Instrument, resolution and range.

        Returns:
            The candle batch. Venue requests it causes yield the rate limit
            to waiting chart batches.
        """
        live = (
            request.include_open
            and request.from_ms is None
            and request.to_ms is None
        )
        fetched = min(market_service.MAX_LIMIT, request.limit + ANCHOR_SLACK)
        with http.background():
            batch = await self.market_data.get_batch(
                request.instrument_id,
                request.tf,
                from_ms=request.from_ms,
                to_ms=request.to_ms,
                limit=fetched if live else request.limit,
            )
        if not live:
            return batch
        return self._anchor(batch, request, fetched)

    def _anchor(
        self,
        batch: market_service.CandleBatchResult,
        request: models.ScriptRun,
        fetched: int,
    ) -> market_service.CandleBatchResult:
        """Starts a live window at the bar earlier refreshes started at.

        The window keeps at least ``request.limit`` bars while the fetch
        leaves room (at most five thousand), else at least the fetch minus
        ANCHOR_SLACK. It keeps its first bar until fewer bars than that
        follow it, then restarts that many bars from the newest.

        Args:
            batch: Up to ``fetched`` newest candles.
            request: Live run settings; the key is instrument, resolution
                and limit.
            fetched: Bars requested from the market data service.

        Returns:
            The batch from the anchored first bar, without earlier gaps.
        """
        candles = batch.candles
        if not candles:
            return batch
        minimum = min(request.limit, fetched - ANCHOR_SLACK)
        key = (request.instrument_id, request.tf.value, request.limit)
        anchor = self._anchors.get(key)
        starts = [candle.start_ms for candle in candles]
        index = bisect.bisect_left(starts, anchor) if anchor is not None else 0
        if (
            anchor is None
            or index >= len(candles)
            or starts[index] != anchor
            or len(candles) - index < minimum
        ):
            index = max(0, len(candles) - minimum)
        self._anchors[key] = starts[index]
        self._anchors.move_to_end(key)
        while len(self._anchors) > 1024:
            self._anchors.popitem(last=False)
        first = starts[index]
        return dataclasses.replace(
            batch,
            candles=candles[index:],
            gaps=tuple(gap for gap in batch.gaps if gap[1] > first),
        )

    def _source_bars(
        self,
        batch: market_service.CandleBatchResult,
        request: models.ScriptRun,
    ) -> script_bars.SourceBars:
        """Converts fetched candles once for every study of a batch.

        Studies of one batched run share the fetched candles and the bar
        selection, so the conversion is reused instead of repeated per study.

        Args:
            batch: Fetched candles, shared by the studies of a batch.
            request: Run settings selecting provisional and ended bars.

        Returns:
            Read-only bar records, their starts and closed-bar end times.
        """
        key = (id(batch), request.include_open, request.to_ms)
        found = self._converted.get(key)
        if found is not None and found[0] is batch:
            self._converted.move_to_end(key)
            return found[1]
        converted = script_bars.source_bars(batch, request)
        # The entry keeps the batch alive, so its id cannot be reused.
        self._converted[key] = (batch, converted)
        while len(self._converted) > 4:
            self._converted.popitem(last=False)
        return converted
