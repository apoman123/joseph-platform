# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared Alpaca venue constants: endpoints, budgets and grids.

The request budgets keep all REST traffic inside Alpaca's
free-plan limits; the timeframe grids name the XNYS-aligned
resolutions the adapter serves.
"""

from __future__ import annotations

from joseph.domain import timeframes

DATA_URL = "https://data.alpaca.markets"

STREAM_URL = "wss://stream.data.alpaca.markets/v2/{feed}"

DOCS_URL = "https://docs.alpaca.markets/docs/about-market-data-api"

SOURCE = "alpaca"

_M1 = timeframes.Timeframe.M1

_D1 = timeframes.Timeframe.D1

_PERIODIC = (timeframes.Timeframe.W1, timeframes.Timeframe.MN1)

_INTRADAY = tuple(
    tf for tf in timeframes.MINUTE_AND_ABOVE if tf.duration_ms < _D1.duration_ms
)

_TF = (*timeframes.SECONDS, *timeframes.MINUTE_AND_ABOVE)

_PAGE_LIMIT = 10_000

MAX_PAGES = 20
"""REST pages per call (the oldest data is kept when the cap truncates)."""

_BAR_SETTLE_MS = 60_000
"""Age after its end at which a minute bar is final.

Late trades revise a minute bar for about 30 s after it ends.
"""

CLOSING_REQUESTS_PER_FETCH = 20
"""Closing-window requests one history fetch may send (newest first)."""

CLOSING_REQUESTS_PER_MINUTE = 60
"""Closing-window requests per rolling minute, all symbols (of 200/min)."""

HEATMAP_REQUESTS_PER_MINUTE = 40
"""Multi-symbol heatmap bar requests per rolling minute (of 200/min)."""

HEATMAP_SYMBOLS_PER_REQUEST = 100
"""Symbols per multi-symbol bars request."""

_CLOSING_CACHE_SESSIONS = 100_000
"""Symbol sessions whose closing prints are kept (oldest dropped)."""

_CLOSING_RETRY_MS = 15_000
"""A stream retries an unanswered closing window after this long."""
