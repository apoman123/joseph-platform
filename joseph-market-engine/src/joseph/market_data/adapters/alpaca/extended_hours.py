# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alpaca extended-hours prices for US stocks and ETFs.

Port of TradingMCP's ``extended_hours_service``: the latest pre-market,
regular-session and post-market price of a symbol, each with its change
against the previous close (pre-market and regular) or the regular close
(post-market), an ``as_of_utc`` stamp and the derived ``market_state``.

Alpaca's consolidated tape carries the extended-hours prints: the
pre-market window starts at 04:00 New York and the post-market window
runs from the session close onwards (verified against the live API on
2026-12-16: the free plan reads ``sip`` trade history even though
real-time ``sip`` needs a subscription, while ``iex`` carries no
pre-market prints at all). The snapshot's ``latestTrade`` — the newest
consolidated print, delayed 15 minutes on the free plan — answers a
window whenever it falls inside one; only then does the block fall back
to a trades request (``sort=desc``, ``limit=1``) whose end stays
``_GUARD_MS`` behind the clock, because the free plan answers HTTP 403
``subscription does not permit querying recent SIP data`` for windows
reaching into the last ~15 minutes. The post-market window starts one
minute after the close so the closing cross is never mistaken for an
after-hours print; the regular block is the live last during the
session and the daily bar's close afterwards, so the closing cross is
the regular close. Previous closes come from the stock snapshot; when
the trading day has no prints of its own yet (a weekend, a holiday or
the small hours before 04:00) the daily bars endpoint supplies the last
two closes instead.

``market_state`` is derived from the New York clock and the XNYS
calendar: ``PRE`` from 04:00 to the open, ``REGULAR`` during the
session, ``POST`` from the close until 20:00 and ``CLOSED`` otherwise;
early closes end ``REGULAR`` at 13:00 like the calendar says. When the
trading day is past (weekend or overnight hours) the blocks describe
the newest session and the state is ``CLOSED``.

Failures raise domain errors instead of the error dicts TradingMCP
returned; ``exchange`` stays ``None`` because the stock snapshot does
not name the listing exchange.
"""

from __future__ import annotations

import datetime
import decimal
import zoneinfo
from collections.abc import Mapping
from typing import Any

from joseph.domain import errors
from joseph.domain import sessions
from joseph.market_data.adapters import base
from joseph.market_data.adapters.alpaca import credentials
from joseph.market_data.adapters.alpaca import rest
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.domain import us_trade_bars

TRADES_FEED = "sip"
"""Consolidated feed: IEX carries no pre-market or post-market prints."""

_SOURCE = "alpaca"
"""Provenance label of the response."""

_NY = zoneinfo.ZoneInfo("America/New_York")

_PRE_MARKET_OPEN = datetime.time(4, 0)
"""First pre-market print, New York time."""

_POST_MARKET_STATE_END = datetime.time(20, 0)
"""Latest New York time the market state still reads ``POST``."""

_GUARD_MS = 20 * 60_000
"""How far the clock must trail before a trades window may end.

The free plan refuses SIP windows reaching into the last ~15 minutes
(HTTP 403 ``subscription does not permit querying recent SIP data``);
20 minutes clear that cutoff on every plan.
"""

_LOOKBACK_DAYS = 10
"""Days scanned back for the newest session before ``today``."""


def _ny_ms(day: datetime.date, moment: datetime.time) -> int:
    """Converts a New York wall-clock moment to epoch milliseconds.

    Args:
        day: New York date.
        moment: New York time of day.

    Returns:
        UTC epoch milliseconds of the moment.
    """
    aware = datetime.datetime.combine(day, moment, tzinfo=_NY)
    return int(aware.timestamp()) * 1000


def _fmt_time(ts_ms: int) -> str:
    """Formats a timestamp the way TradingMCP's service published.

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Text such as ``2026-12-15 21:19 UTC``.
    """
    moment = datetime.datetime.fromtimestamp(ts_ms / 1000, datetime.UTC)
    return moment.strftime("%Y-%m-%d %H:%M UTC")


def _as_float(value: decimal.Decimal | None) -> float | None:
    """Converts a price for the JSON response.

    Args:
        value: Price, possibly ``None``.

    Returns:
        Float price, or ``None``.
    """
    return None if value is None else float(value)


def _change_pct(
    price: decimal.Decimal | None, reference: decimal.Decimal | None
) -> float | None:
    """Percentage change from ``reference`` to ``price``.

    Args:
        price: Newer price.
        reference: Reference close.

    Returns:
        Percentage rounded to two decimals, or ``None`` without both
        prices or with a zero reference.
    """
    if price is None or reference is None or reference == 0:
        return None
    return float(round((price - reference) / reference * 100, 2))


def _trading_day(
    now_ms: int, today: datetime.date
) -> tuple[datetime.date, sessions.Session]:
    """Picks the trading day the extended-hours blocks describe.

    ``today`` when it is a session day whose pre-market has started,
    else the newest earlier session day (a weekend, a holiday or the
    small hours before 04:00).

    Args:
        now_ms: Current time, epoch milliseconds.
        today: New York date of ``now_ms``.

    Returns:
        The trading day and its session.

    Raises:
        errors.MissingDataError: When the calendar knows no session
            within ``_LOOKBACK_DAYS`` (never happens in practice).
    """
    current = sessions.XNYS.session(today)
    if current is not None and now_ms >= _ny_ms(today, _PRE_MARKET_OPEN):
        return today, current
    for offset in range(1, _LOOKBACK_DAYS + 1):
        day = today - datetime.timedelta(days=offset)
        session = sessions.XNYS.session(day)
        if session is not None:
            return day, session
    raise errors.MissingDataError(
        f"XNYS knows no session within {_LOOKBACK_DAYS} days of {today}"
    )


async def _snapshot(
    source: rest.AlpacaSource, symbol: str
) -> Mapping[str, Any]:
    """Reads the stock snapshot row of a symbol.

    Args:
        source: Shared Alpaca state.
        symbol: Stock or ETF symbol.

    Returns:
        The ``{latestTrade, latestQuote, dailyBar, prevDailyBar}`` row,
        empty when Alpaca knows nothing about the symbol.
    """
    # Extended hours need the consolidated tape: the paid ``sip`` feed
    # when configured, the free 15-minute-delayed one otherwise. IEX
    # carries no pre-market or post-market prints.
    feed = (
        credentials.Feed.SIP.value
        if source.config.feed is credentials.Feed.SIP
        else credentials.Feed.DELAYED_SIP.value
    )
    payload = await source.get(
        "/v2/stocks/snapshots", {"symbols": symbol, "feed": feed}
    )
    body = payload
    if isinstance(body, Mapping) and "snapshots" in body:
        body = body["snapshots"]
    row = body.get(symbol) if isinstance(body, Mapping) else None
    return row if isinstance(row, Mapping) else {}


async def _daily_closes(
    source: rest.AlpacaSource, symbol: str, day: datetime.date
) -> list[decimal.Decimal]:
    """Reads the daily closes up to and including ``day``, newest last.

    Args:
        source: Shared Alpaca state.
        symbol: Stock or ETF symbol.
        day: Last session whose close is read.

    Returns:
        At most the last two session closes (``[previous, day]``).
    """
    start = day - datetime.timedelta(days=_LOOKBACK_DAYS)
    payload = await source.get(
        f"/v2/stocks/{symbol}/bars",
        {
            "timeframe": "1Day",
            "feed": source.config.rest_feed,
            "start": start.isoformat(),
            "end": day.isoformat(),
            "limit": 10,
            "sort": "asc",
        },
    )
    closes = [
        close
        for row in payload.get("bars") or []
        if (close := base.opt_dec(row.get("c"))) is not None
    ]
    return closes[-2:]


async def _last_trade(
    source: rest.AlpacaSource,
    symbol: str,
    start_ms: int,
    stop_ms: int,
) -> Mapping[str, Any] | None:
    """Reads the newest trade of ``[start, stop)`` from the tape.

    Args:
        source: Shared Alpaca state.
        symbol: Stock or ETF symbol.
        start_ms: Inclusive window start.
        stop_ms: Exclusive window end; an empty window reads nothing.

    Returns:
        The newest trade row, or ``None`` for an empty window.
    """
    if stop_ms <= start_ms:
        return None
    payload = await source.get(
        f"/v2/stocks/{symbol}/trades",
        {
            "feed": TRADES_FEED,
            "start": stamps.rfc3339(start_ms),
            "end": stamps.rfc3339(stop_ms - 1),
            "limit": 1,
            "sort": "desc",
        },
    )
    trades = payload.get("trades") or []
    return trades[0] if trades else None


def _market_state(
    now_ms: int,
    day: datetime.date,
    today: datetime.date,
    open_ms: int,
    close_ms: int,
) -> str:
    """Derives the market state from the New York clock.

    Args:
        now_ms: Current time, epoch milliseconds.
        day: Trading day the blocks describe.
        today: New York date of ``now_ms``.
        open_ms: Regular session open.
        close_ms: Regular session close.

    Returns:
        ``PRE``, ``REGULAR``, ``POST`` or ``CLOSED``.
    """
    if day != today:
        return "CLOSED"
    if now_ms < open_ms:
        return "PRE"
    if now_ms < close_ms:
        return "REGULAR"
    if now_ms <= _ny_ms(day, _POST_MARKET_STATE_END):
        return "POST"
    return "CLOSED"


def _window_trade(
    latest_ts: int | None,
    latest_price: decimal.Decimal | None,
    start_ms: int,
    stop_ms: int | None,
) -> Mapping[str, Any] | None:
    """Selects the snapshot's latest print when it falls in a window.

    Args:
        latest_ts: Latest print time, ``None`` without one.
        latest_price: Latest print price.
        start_ms: Inclusive window start.
        stop_ms: Exclusive window end, ``None`` when unbounded.

    Returns:
        A ``{p, t}`` row for the latest print inside the window, else
        ``None``.
    """
    if latest_ts is None or latest_ts < start_ms:
        return None
    if stop_ms is not None and latest_ts >= stop_ms:
        return None
    return {"p": latest_price, "t": stamps.rfc3339(latest_ts)}


async def extended_hours(
    source: rest.AlpacaSource, symbol: str
) -> dict[str, Any]:
    """Returns pre-market, regular and post-market prices of a symbol.

    Port of TradingMCP's ``get_extended_hours_price``.

    Args:
        source: Shared Alpaca state (data client and clock).
        symbol: US stock or ETF symbol (e.g. ``AAPL``).

    Returns:
        Dict with ``symbol``, ``currency``, ``exchange``,
        ``market_state``, ``previous_close`` and the ``pre_market``,
        ``regular`` and ``post_market`` blocks (``None`` when that
        session has no print yet) plus ``source``.

    Raises:
        errors.MissingDataError: When the calendar knows no session.
        errors.VenueUnavailableError: When Alpaca rejects or fails.
    """
    underlying = symbol.strip().upper()
    now_ms = source.clock.now_ms()
    today = stamps.ny_date(now_ms)
    day, session = _trading_day(now_ms, today)
    open_ms = session.open_ms
    close_ms = session.close_ms
    snapshot = await _snapshot(source, underlying)
    latest = snapshot.get("latestTrade") or {}
    daily = snapshot.get("dailyBar") or {}
    previous = snapshot.get("prevDailyBar") or {}
    previous_close = base.opt_dec(previous.get("c"))
    latest_price = base.opt_dec(latest.get("p"))
    latest_ts = stamps.rfc3339_ms(str(latest["t"])) if latest.get("t") else None
    regular_price = latest_price
    regular_as_of = latest_ts
    if day == today:
        if now_ms < open_ms:
            # Pre-market started but the session has not opened yet.
            regular_price = None
            regular_as_of = None
        elif now_ms >= close_ms:
            # The session is over: the daily bar carries the close.
            regular_price = base.opt_dec(daily.get("c"))
            regular_as_of = close_ms if regular_price is not None else None
    else:
        # The trading day is past: read the last two daily closes.
        closes = await _daily_closes(source, underlying, day)
        regular_price = closes[-1] if closes else None
        if closes:
            regular_as_of = close_ms
        previous_close = closes[-2] if len(closes) >= 2 else None
    # The newest consolidated print answers a window when it falls inside
    # one; otherwise a trades request reads the window, kept clear of the
    # recent SIP data the free plan refuses.
    pre_open_ms = _ny_ms(day, _PRE_MARKET_OPEN)
    post_open_ms = close_ms + us_trade_bars.CLOSING_WINDOW_MS
    guard_ms = now_ms - _GUARD_MS
    pre_trade = _window_trade(latest_ts, latest_price, pre_open_ms, open_ms)
    if pre_trade is None:
        pre_trade = await _last_trade(
            source, underlying, pre_open_ms, min(open_ms, guard_ms)
        )
    post_trade = _window_trade(latest_ts, latest_price, post_open_ms, None)
    if post_trade is None:
        post_trade = await _last_trade(
            source, underlying, post_open_ms, guard_ms
        )
    pre_block: dict[str, Any] | None = None
    if pre_trade is not None:
        pre_price = base.opt_dec(pre_trade.get("p"))
        pre_block = {
            "price": _as_float(pre_price),
            "as_of_utc": _fmt_time(stamps.rfc3339_ms(str(pre_trade["t"]))),
            "change_vs_previous_close_pct": _change_pct(
                pre_price, previous_close
            ),
            "reference_close": _as_float(previous_close),
        }
    regular_block: dict[str, Any] | None = None
    if regular_price is not None:
        regular_block = {
            "price": _as_float(regular_price),
            "as_of_utc": (
                _fmt_time(regular_as_of) if regular_as_of is not None else None
            ),
            "change_pct": _change_pct(regular_price, previous_close),
        }
    post_block: dict[str, Any] | None = None
    if post_trade is not None:
        post_price = base.opt_dec(post_trade.get("p"))
        post_block = {
            "price": _as_float(post_price),
            "as_of_utc": _fmt_time(stamps.rfc3339_ms(str(post_trade["t"]))),
            "change_vs_regular_close_pct": _change_pct(
                post_price, regular_price
            ),
        }
    return {
        "symbol": underlying,
        "currency": "USD",
        "exchange": None,
        "market_state": _market_state(now_ms, day, today, open_ms, close_ms),
        "previous_close": _as_float(previous_close),
        "pre_market": pre_block,
        "regular": regular_block,
        "post_market": post_block,
        "source": _SOURCE,
    }
