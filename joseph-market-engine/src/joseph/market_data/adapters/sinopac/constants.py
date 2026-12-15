# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Source labels, documented Shioaji limits and the adapter's timing knobs."""

from __future__ import annotations

import datetime
import decimal
import zoneinfo

from joseph.domain import timeframes

SOURCE = "sinopac"
"""Provider prefix of every Shioaji-sourced value."""
KBAR_SOURCE = "sinopac.kbars"
TICK_SOURCE = "sinopac.ticks"
BOOK_SOURCE = "sinopac.ws"
DOCS_URL = "https://sinotrade.github.io/"
LOT = decimal.Decimal(1000)
"""Shares per board lot (Shioaji volumes of common stock are lots)."""
HISTORY_FLOOR = datetime.date(2020, 3, 2)
"""First day of Shioaji stock history (tutor/market_data/historical)."""
KBARS_MAX_DAYS = 30
"""Longest ``kbars`` query range, in days."""
# Shioaji's documented limits (tutor/limit): ``ticks`` and ``kbars`` queries
# per day in trading hours, and subscriptions. The budgets in
# ``SinopacConfig`` stay below them.
INTRADAY_TICKS_LIMIT = 10
INTRADAY_KBARS_LIMIT = 270
MAX_SUBSCRIPTIONS = 200
_TPE = zoneinfo.ZoneInfo("Asia/Taipei")
_TPE_OFFSET_MS = 8 * 3_600_000
_M1 = timeframes.Timeframe.M1
KBAR_SETTLE_MS = 5_000
"""A kbar ending this long before its query is complete."""
# The trading-hours query budget applies from this long before the open.
_BEFORE_OPEN_MS = 30 * 60_000
DAY_SETTLE_MS = 15 * 60_000
"""History of a session is read as final this long after its close.

The trading-hours query budget applies until then as well.
"""
_BOOK_GRACE_MS = 2_000
"""A bid/ask update proves tick delivery up to this long before it."""
# Token bucket of 4 queries/s with bursts of 5: at most 45 queries per 10 s,
# below Shioaji's 50 market-data queries per 10 s.
_RATE_PER_S = 4.0
_BURST = 5
# How long a failed login and an outage pause SDK calls before a retry.
_LOGIN_RETRY_MS = 10 * 60_000
_OUTAGE_RETRY_MS = 60_000
# Taipei time at which the daily data allowance resets.
_QUOTA_RESET = datetime.time(8, 0)
WATCH_TTL_MS = 30 * 60_000
"""A streamed code without listeners is dropped after this idle time."""
# Shioaji session ``event_code`` values: 1 (down) and 2 (connect failed)
# mark the source down, 0 (up) and 13 (reconnected) end that outage, and 12
# (reconnecting) only makes the feeds suspect.
_DOWN_EVENTS = frozenset({1, 2})
_UP_EVENTS = frozenset({0, 13})
_RECONNECTING = 12
