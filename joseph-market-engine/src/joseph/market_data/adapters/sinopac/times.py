# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Taipei clock conversions and XTAI session settlement times."""

from __future__ import annotations

import datetime

from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters.sinopac import constants


def wall_ms(ts_ns: int) -> int:
    """Converts a Shioaji ``ts`` (Taipei wall clock as epoch ns) to UTC.

    Args:
        ts_ns: Epoch nanoseconds of Taipei local time.

    Returns:
        UTC epoch milliseconds.
    """
    return int(ts_ns) // 1_000_000 - constants._TPE_OFFSET_MS


def local_ms(moment: datetime.datetime) -> int:
    """Converts a stream ``datetime`` (naive Taipei time) to UTC.

    Args:
        moment: Naive local time, or an aware time.

    Returns:
        UTC epoch milliseconds.
    """
    if moment.tzinfo is None:
        moment = moment.replace(tzinfo=constants._TPE)
    return int(moment.timestamp() * 1000)


def taipei_day(ts_ms: int) -> datetime.date:
    """Returns the Taipei date of an instant.

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Date.
    """
    return datetime.datetime.fromtimestamp(ts_ms / 1000, constants._TPE).date()


def quota_reset_ms(now_ms: int) -> int:
    """Returns the next 08:00 Taipei, when the data allowance resets.

    Args:
        now_ms: Current time.

    Returns:
        UTC epoch milliseconds.
    """
    local = datetime.datetime.fromtimestamp(now_ms / 1000, constants._TPE)
    reset = datetime.datetime.combine(
        local.date(), constants._QUOTA_RESET, constants._TPE
    )
    if reset <= local:
        reset += datetime.timedelta(days=1)
    return int(reset.timestamp() * 1000)


def in_trading_hours(now_ms: int) -> bool:
    """Checks whether Shioaji's trading-hours query limits apply.

    Args:
        now_ms: Current time.

    Returns:
        True from 30 minutes before an XTAI open until 15 minutes after
        its close (a conservative reading of "盤中").
    """
    session = sessions.XTAI.session(taipei_day(now_ms))
    return session is not None and (
        session.open_ms - constants._BEFORE_OPEN_MS
        <= now_ms
        < session.close_ms + constants.DAY_SETTLE_MS
    )


def _session_of(ts_ms: int) -> sessions.Session | None:
    """Returns the XTAI session holding an instant (with closing grace).

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Session, or ``None`` outside ``[open, close + grace)``.
    """
    session = sessions.XTAI.session(taipei_day(ts_ms))
    if session is None:
        return None
    if (
        session.open_ms
        <= ts_ms
        < session.close_ms + sessions.XTAI.close_grace_ms
    ):
        return session
    return None


def settled_ms(start_ms: int, timeframe: timeframes.Timeframe) -> int:
    """Returns when no further trade can belong to an XTAI bar.

    Args:
        start_ms: Bar start.
        timeframe: Intraday resolution.

    Returns:
        The bar end, plus the closing grace for a session's last bar.
    """
    calendar = sessions.XTAI
    end = calendar.end_of(timeframe, start_ms)
    if not calendar.is_open(end):
        return end + calendar.close_grace_ms
    return end
