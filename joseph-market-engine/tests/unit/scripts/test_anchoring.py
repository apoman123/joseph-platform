# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks that live study windows keep their first bar between moves."""

from __future__ import annotations

import types
from typing import Any
from typing import cast

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.app import service as market_service
from joseph.scripts import models
from joseph.scripts import service

_STEP = 60_000
"""One-minute bars."""


def _batch(first: int, last: int) -> market_service.CandleBatchResult:
    """Builds a batch of minute bars by index.

    Args:
        first: Index of the oldest bar.
        last: Index of the newest bar, inclusive.

    Returns:
        Batch whose candles carry only their start times.
    """
    return market_service.CandleBatchResult(
        instrument_id=instruments.InstrumentId.parse("mock:perp:BTCUSD"),
        timeframe=timeframes.Timeframe.M1,
        candles=cast(
            "Any",
            tuple(
                types.SimpleNamespace(start_ms=index * _STEP)
                for index in range(first, last + 1)
            ),
        ),
        feed_state=quality.FeedState.LIVE,
        source="test",
        as_of_ms=0,
        gaps=((0, _STEP), ((last - 1) * _STEP, last * _STEP)),
    )


def _request(limit: int) -> models.ScriptRun:
    """Builds a live indicator request.

    Args:
        limit: Requested bars.

    Returns:
        Run with a provisional bar and no explicit range.
    """
    return models.ScriptRun(
        instrument_id="mock:perp:BTCUSD",
        tf=timeframes.Timeframe.M1,
        limit=limit,
        include_open=True,
    )


def test_window_grows_until_the_slack_is_used_then_moves() -> None:
    """The first bar stays for ANCHOR_SLACK new bars, then restarts."""
    scripts = service.ScriptService(
        cast("Any", None), cast("Any", None), cast("Any", None)
    )
    slack = service.ANCHOR_SLACK
    request = _request(100)
    fetched = 100 + slack
    first = scripts._anchor(_batch(0, fetched - 1), request, fetched)
    assert len(first.candles) == 100
    assert first.candles[0].start_ms == slack * _STEP
    assert first.gaps == (((fetched - 2) * _STEP, (fetched - 1) * _STEP),)
    for new in (1, slack):
        later = scripts._anchor(
            _batch(new, fetched - 1 + new), request, fetched
        )
        assert later.candles[0].start_ms == slack * _STEP
        assert len(later.candles) == 100 + new
    moved = scripts._anchor(
        _batch(slack + 1, fetched + slack), request, fetched
    )
    assert len(moved.candles) == 100
    assert moved.candles[0].start_ms == (2 * slack + 1) * _STEP
    other = scripts._anchor(_batch(0, fetched - 1), _request(50), fetched)
    assert len(other.candles) == 50


def test_full_length_windows_keep_the_fetch_minus_the_slack() -> None:
    """At the market limit the window holds at least limit - slack bars."""
    scripts = service.ScriptService(
        cast("Any", None), cast("Any", None), cast("Any", None)
    )
    limit = market_service.MAX_LIMIT
    window = scripts._anchor(_batch(0, limit - 1), _request(limit), limit)
    assert len(window.candles) == limit - service.ANCHOR_SLACK
    short = scripts._anchor(_batch(0, 9), _request(limit), limit)
    assert len(short.candles) == 10
    empty = _batch(0, -1)
    assert scripts._anchor(empty, _request(7), 257) is empty


class _Market:
    """Market data stand-in that records the bars a fetch asks for.

    Attributes:
        limits: ``limit`` of every batch request.
    """

    def __init__(self) -> None:
        """Starts without requests."""
        self.limits: list[int] = []

    async def get_batch(
        self, instrument_id: str, tf: object, **query: Any
    ) -> market_service.CandleBatchResult:
        """Returns that many minute bars.

        Args:
            instrument_id: Instrument (unused).
            tf: Resolution (unused).
            **query: ``from_ms``, ``to_ms`` and ``limit``.

        Returns:
            Batch of ``limit`` bars.
        """
        del instrument_id, tf
        self.limits.append(int(query["limit"]))
        return _batch(0, int(query["limit"]) - 1)


async def test_fetches_stay_within_the_series_history_budget() -> None:
    """JOSEPH_MAX_ANCHORED_BARS bounds every fetch of the scripts path."""
    market = _Market()
    scripts = service.ScriptService(
        cast("Any", None), cast("Any", None), cast("Any", market), max_bars=2000
    )
    window = await scripts.fetch(_request(2000))
    assert market.limits == [2000]
    assert len(window.candles) == 2000 - service.ANCHOR_SLACK
    await scripts.fetch(_request(1000))
    assert market.limits[-1] == 1000 + service.ANCHOR_SLACK
    with pytest.raises(errors.ValidationFailedError, match="2000 bars"):
        await scripts.fetch(_request(2001))
    assert len(market.limits) == 2
