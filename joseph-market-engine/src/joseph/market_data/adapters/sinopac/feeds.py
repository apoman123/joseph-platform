# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Live tick and bid/ask state per code: feeds, segments and books."""

from __future__ import annotations

import asyncio
import bisect
import dataclasses
import datetime
import decimal
from typing import Any

from joseph.domain import decimals
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.market_data.adapters.sinopac import constants
from joseph.market_data.adapters.sinopac import parsing
from joseph.market_data.adapters.sinopac import times
from joseph.market_data.domain import candles as candle_rules


@dataclasses.dataclass(frozen=True, slots=True)
class Event:
    """A change of a ``Feed`` delivered to its listeners.

    Attributes:
        kind: ``trade``, ``proof`` (delivery proven up to ``proven_ms``),
            ``segment`` (a trade was missed: a new segment starts),
            ``quote``, ``book`` or ``down`` (the source failed).
        trade: The trade of a ``trade`` event.
        proven_ms: The proof time of a ``proof`` event.
        reason: Why the source failed (``down``).
    """

    kind: str
    trade: market.Trade | None = None
    proven_ms: int | None = None
    reason: str | None = None


@dataclasses.dataclass(slots=True)
class Segment:
    """A stretch of the tick stream in which no trade was missed.

    Attributes:
        from_ms: Every trade from this time on is held (the session open
            when the day volume before the first trade was zero, else just
            after the first trade, whose minute is then partial: trades
            sharing its millisecond may have been missed).
        proven_ms: Every trade before this time is held.
        base_lots: Day volume before the segment's first trade.
        first: Index of the segment's first trade in ``Feed.trades``.
    """

    from_ms: int
    proven_ms: int
    base_lots: int
    first: int


@dataclasses.dataclass(frozen=True, slots=True)
class LiveQuote:
    """Latest day statistics of a code from the tick stream.

    Attributes:
        ts_ms: Tick time.
        open: Day open.
        high: Day high.
        low: Day low.
        close: Last trade price.
        total_volume: Day volume in shares (converted from board lots).
        change: Change from the reference price, when published.
    """

    ts_ms: int
    open: decimal.Decimal
    high: decimal.Decimal
    low: decimal.Decimal
    close: decimal.Decimal
    total_volume: decimal.Decimal
    change: decimal.Decimal | None


def _optional_decimal(value: object) -> decimal.Decimal | None:
    """Parses an optional SDK number.

    Args:
        value: String, number or ``None``.

    Returns:
        Decimal, or ``None`` for missing or malformed input.
    """
    if value is None:
        return None
    try:
        return decimals.to_decimal(str(value))
    except (ValueError, decimal.InvalidOperation):
        return None


def _decimal_or(value: object, default: decimal.Decimal) -> decimal.Decimal:
    """Parses an SDK number with a fallback.

    Args:
        value: String, number or ``None``.
        default: Value for missing or malformed input.

    Returns:
        Decimal.
    """
    parsed = _optional_decimal(value)
    return default if parsed is None else parsed


class Feed:
    """Live Shioaji state of one code for the current trading day.

    The stream's cumulative day volume (``total_volume``) proves continuity:
    a tick whose volume before it equals the previous tick's day volume
    follows it without a missed trade, even across a reconnect. A jump
    starts a new ``Segment``. Bid/ask updates prove delivery up to
    ``_BOOK_GRACE_MS`` before their time, except after a disconnect until a
    tick proves continuity again.

    Attributes:
        code: Security code.
        exchange: Shioaji contract group (``TSE`` or ``OTC``).
        instrument_id: Instrument.
        day: Trading date of the state.
        trades: Today's trades, ascending.
        times: Their times (for bisection).
        cumulative: Day volume in lots through each trade.
        segments: Continuity segments of today, ascending.
        quote: Latest day statistics.
        book: Latest five-level book.
        listeners: Queues of the streams reading this feed.
        used_ms: Last time a request used the feed.
        suspect: Whether a disconnect happened since the last tick.
        seeded: Whether today's tick history was merged (or attempted).
    """

    def __init__(
        self, code: str, exchange: str, instrument_id: instruments.InstrumentId
    ) -> None:
        """Initializes an empty feed.

        Args:
            code: Security code.
            exchange: ``TSE`` or ``OTC``.
            instrument_id: Instrument.
        """
        self.code = code
        self.exchange = exchange
        self.instrument_id = instrument_id
        self.day: datetime.date | None = None
        self.trades: list[market.Trade] = []
        self.times: list[int] = []
        self.cumulative: list[int] = []
        self.segments: list[Segment] = []
        self.quote: LiveQuote | None = None
        self.book: market.OrderBook | None = None
        self.listeners: list[asyncio.Queue[Event]] = []
        self.used_ms = 0
        self.suspect = False
        self.seeded = False

    def _new_day(self, day: datetime.date) -> None:
        """Forgets the previous day.

        Args:
            day: New trading date.
        """
        self.day = day
        self.trades.clear()
        self.times.clear()
        self.cumulative.clear()
        self.segments.clear()
        self.quote = None
        self.book = None
        self.suspect = False
        self.seeded = False

    def apply_tick(self, tick: Any, received_ms: int) -> list[Event]:
        """Applies one ``TickSTKv1``.

        Args:
            tick: Tick (trial matches and odd lots are ignored).
            received_ms: Receipt time.

        Returns:
            Events for listeners.
        """
        if bool(getattr(tick, "simtrade", False)) or bool(
            getattr(tick, "intraday_odd", False)
        ):
            return []
        try:
            ts = times.local_ms(tick.datetime)
            total = int(tick.total_volume)
            lots = int(tick.volume)
            price = decimals.to_decimal(str(tick.close))
        except (
            ValueError,
            TypeError,
            AttributeError,
            decimal.InvalidOperation,
        ):
            return []
        day = times.taipei_day(ts)
        if self.day != day:
            self._new_day(day)
        self.quote = LiveQuote(
            ts_ms=ts,
            open=_decimal_or(getattr(tick, "open", None), price),
            high=_decimal_or(getattr(tick, "high", None), price),
            low=_decimal_or(getattr(tick, "low", None), price),
            close=price,
            total_volume=decimal.Decimal(total) * constants.LOT,
            change=_optional_decimal(getattr(tick, "price_chg", None)),
        )
        events = [Event("quote")]
        session = times._session_of(ts)
        last = self.cumulative[-1] if self.cumulative else None
        # Only in-session ticks with a rising day volume are new trades; a
        # day volume that does not rise is a repeat (for example after a
        # reconnect).
        if session is None or lots <= 0 or (last is not None and total <= last):
            return events
        base = total - lots
        # The day volume before this tick must equal the last tick's, or a
        # trade was missed in between.
        if not self.segments or base != last:
            self.segments.append(
                Segment(
                    from_ms=session.open_ms if base == 0 else ts + 1,
                    proven_ms=ts,
                    base_lots=base,
                    first=len(self.trades),
                )
            )
            events.append(Event("segment"))
        self.suspect = False
        trade = parsing._trade(
            self.instrument_id,
            trade_id=parsing.trade_id(self.code, day, total),
            ts_ms=ts,
            received_ms=received_ms,
            price=price,
            lots=lots,
            side=parsing.tick_side(getattr(tick, "tick_type", 0)),
        )
        self.trades.append(trade)
        self.times.append(ts)
        self.cumulative.append(total)
        segment = self.segments[-1]
        segment.proven_ms = max(segment.proven_ms, ts)
        events.append(Event("trade", trade=trade))
        events.append(Event("proof", proven_ms=segment.proven_ms))
        return events

    def apply_book(self, bidask: Any, received_ms: int) -> list[Event]:
        """Applies one ``BidAskSTKv1``.

        Args:
            bidask: Bid/ask update (trial matches and odd lots ignored).
            received_ms: Receipt time.

        Returns:
            Events for listeners.
        """
        if bool(getattr(bidask, "simtrade", False)) or bool(
            getattr(bidask, "intraday_odd", False)
        ):
            return []
        try:
            book = parsing.parse_book(bidask, self.instrument_id, received_ms)
        except (ValueError, TypeError, AttributeError):
            return []
        day = times.taipei_day(book.snapshot_ts_ms)
        if self.day != day:
            self._new_day(day)
        self.book = book
        events = [Event("book")]
        if self.segments and not self.suspect:
            segment = self.segments[-1]
            proof = book.snapshot_ts_ms - constants._BOOK_GRACE_MS
            if proof > segment.proven_ms:
                segment.proven_ms = proof
                events.append(Event("proof", proven_ms=proof))
        return events

    def segment_trades(self, index: int) -> list[market.Trade]:
        """Returns the trades of one segment.

        Args:
            index: Segment index.

        Returns:
            Ascending trades.
        """
        first = self.segments[index].first
        stop = (
            self.segments[index + 1].first
            if index + 1 < len(self.segments)
            else len(self.trades)
        )
        return self.trades[first:stop]

    def coverage(self) -> list[candle_rules.Span]:
        """Returns today's spans in which every trade is held.

        Returns:
            ``(from, proven)`` per segment.
        """
        return [
            (segment.from_ms, segment.proven_ms)
            for segment in self.segments
            if segment.proven_ms > segment.from_ms
        ]

    def minute_bars(self, now_ms: int) -> list[market.Candle]:
        """Builds today's one-minute bars from the held trades.

        Older segments contribute their final bars only (their open bar
        lost trades to the break); the newest also its live bar.

        Args:
            now_ms: Receipt time.

        Returns:
            Ascending candles.
        """
        out: list[market.Candle] = []
        for index, segment in enumerate(self.segments):
            out.extend(
                parsing.minute_bars(
                    self.segment_trades(index),
                    self.instrument_id,
                    from_ms=segment.from_ms,
                    proven_ms=segment.proven_ms,
                    now_ms=now_ms,
                    final_only=index < len(self.segments) - 1,
                )
            )
        return out

    def minute_bar(self, start_ms: int, now_ms: int) -> market.Candle | None:
        """Builds one minute of the newest segment.

        Args:
            start_ms: Minute start.
            now_ms: Receipt time.

        Returns:
            Candle, or ``None`` without trades or for a partial minute.
        """
        if not self.segments:
            return None
        segment = self.segments[-1]
        lo = bisect.bisect_left(self.times, start_ms, lo=segment.first)
        hi = bisect.bisect_left(
            self.times, times.settled_ms(start_ms, constants._M1), lo=lo
        )
        bars = parsing.minute_bars(
            self.trades[lo:hi],
            self.instrument_id,
            from_ms=segment.from_ms,
            proven_ms=segment.proven_ms,
            now_ms=now_ms,
        )
        return bars[0] if bars else None

    def seed(self, history: parsing.DayTicks) -> bool:
        """Extends the first segment back to the open with the tick history.

        The history joins only when it holds the trade that brought the day
        volume to the segment's base, so the union provably misses nothing.

        Args:
            history: Today's tick history.

        Returns:
            True when today is now held from the session open.
        """
        self.seeded = True
        if not self.segments or self.day is None:
            return False
        first = self.segments[0]
        session = sessions.XTAI.session(self.day)
        if first.base_lots == 0:
            return True
        if session is None or first.base_lots not in history.cumulative:
            return False
        cut = history.cumulative.index(first.base_lots) + 1
        prefix = list(history.trades[:cut])
        self.trades[:0] = prefix
        self.times[:0] = [t.venue_event_ts_ms for t in prefix]
        self.cumulative[:0] = list(history.cumulative[:cut])
        for segment in self.segments[1:]:
            segment.first += len(prefix)
        first.from_ms = session.open_ms
        first.base_lots = 0
        return True
