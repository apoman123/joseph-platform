# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Closing-print fetch results and live-session tracking.

The closing cross is stamped in the minute after the session,
so a session's last minute bar stays open until its closing
window has passed and its condition-6 prints were read: a REST
fetch delivers them in a ``_Fetched`` result, the live stream
tracks them in ``_LiveCloses``.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Iterable
from collections.abc import Mapping

from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.market_data.adapters import base
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import rest
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import us_trade_bars


@dataclasses.dataclass(frozen=True, slots=True)
class _Fetched:
    """Bars of one REST range and how far they are complete.

    Attributes:
        rows: Ascending session bars (minute bars without closing prints).
        proven_ms: Bars starting before this time were all delivered and
            are final (a slot without a bar there had no trades).
        complete: False when ``MAX_PAGES`` cut the range short.
        prints: Closing prints per close of the sessions ending in the
            range (minute fetches on a consolidated feed).
        pending: Closes of sessions ending in the range whose closing
            prints are not known yet.
    """

    rows: list[market.Candle]
    proven_ms: int
    complete: bool
    prints: Mapping[int, tuple[us_trade_bars.TapeTrade, ...]] = (
        dataclasses.field(default_factory=dict)
    )
    pending: tuple[int, ...] = ()

    def holes(
        self, instrument: instruments.InstrumentId
    ) -> list[candle_rules.Span]:
        """Returns the last minutes of the pending sessions.

        Args:
            instrument: Instrument.

        Returns:
            Slots kept out of coverage until their prints are known.
        """
        return [us_trade_bars.closing_slot(instrument, c) for c in self.pending]

    def minutes(
        self,
        instrument: instruments.InstrumentId,
        now_ms: int,
        settled: int,
        *,
        prints: Mapping[int, tuple[us_trade_bars.TapeTrade, ...]] | None = None,
    ) -> list[market.Candle]:
        """Returns the minute bars with the known closing prints folded in.

        Args:
            instrument: Instrument.
            now_ms: Receipt time.
            settled: Bars ending by then are final.
            prints: Optional price-normalized copies of the raw closing tape;
                defaults to native prints for consumers using raw bars.

        Returns:
            Ascending minute bars (pending sessions' last minutes open).
        """
        return us_trade_bars.with_closing_prints(
            self.rows,
            instrument,
            prints=self.prints if prints is None else prints,
            pending=self.pending,
            now_ms=now_ms,
            settled_before_ms=settled,
            source=f"{constants.SOURCE}.rest",
        )


class _LiveCloses:
    """Closing prints of the sessions a live minute stream holds.

    On a consolidated feed every session with a streamed or seeded minute
    is tracked: its last minute stays open, and out of the proven spans,
    until its closing window has passed and its prints were read (shared
    cache and budget; an unanswered window is retried). The IEX feed tracks
    nothing.
    """

    def __init__(
        self, instrument: instruments.InstrumentId, source: rest.AlpacaSource
    ) -> None:
        """Initializes an empty tracker.

        Args:
            instrument: Streamed instrument.
            source: Shared Alpaca source.
        """
        self._instrument = instrument
        self._source = source
        self._enabled = source.config.closing_prints
        self._delay = source.config.delay_ms
        self._closes: set[int] = set()
        self._prints: dict[int, tuple[us_trade_bars.TapeTrade, ...]] = {}
        self._retry_at: dict[int, int] = {}
        self._withheld: set[int] = set()

    def note(self, start_ms: int) -> None:
        """Tracks the session of a stored session minute.

        Args:
            start_ms: Minute start.
        """
        if self._enabled:
            self._closes.add(
                sessions.XNYS.session_at_or_before(start_ms).close_ms
            )

    def seed(self, fetched: _Fetched) -> None:
        """Takes over the sessions and prints of a REST seed.

        Args:
            fetched: Seed fetch.
        """
        for bar in fetched.rows:
            self.note(bar.start_ms)
        if self._enabled:
            self._prints.update(fetched.prints)
            self._closes.update(fetched.prints.keys(), fetched.pending)

    def pending(self) -> set[int]:
        """Returns the tracked closes whose prints are not known yet."""
        return self._closes - self._prints.keys()

    def holes(self) -> list[candle_rules.Span]:
        """Returns the last minutes of sessions awaiting their prints.

        Returns:
            Slots kept open.
        """
        return [
            us_trade_bars.closing_slot(self._instrument, close)
            for close in sorted(self.pending())
        ]

    def prove(
        self, span: candle_rules.Span | None
    ) -> tuple[candle_rules.Span, ...]:
        """Removes the open slots from a span the connection proved.

        Args:
            span: Proven span, if any.

        Returns:
            The span minus the slots awaiting prints (those are proven once
            their prints are read).
        """
        if span is None:
            return ()
        holes = self.holes()
        self._withheld.update(
            close for low, close in holes if low < span[1] and span[0] < close
        )
        return tuple(candle_rules.subtract_spans([span], holes))

    async def learn(self, now_ms: int) -> tuple[candle_rules.Span, ...]:
        """Reads the closing prints of sessions whose window has passed.

        Args:
            now_ms: Receipt time.

        Returns:
            Withheld slots now complete.
        """
        horizon = (
            now_ms
            - self._delay
            - us_trade_bars.CLOSING_WINDOW_MS
            - base.TRADE_PUBLISH_LAG_MS
        )
        due = [
            close
            for close in self.pending()
            if close <= horizon and self._retry_at.get(close, 0) <= now_ms
        ]
        if not due:
            return ()
        known = await self._source.closing_prints(
            self._instrument.venue_market_id,
            due,
            constants.CLOSING_REQUESTS_PER_FETCH,
        )
        self._prints.update(known)
        for close in due:
            if close not in known:
                self._retry_at[close] = now_ms + constants._CLOSING_RETRY_MS
        proven = sorted(self._withheld & known.keys())
        self._withheld.difference_update(proven)
        return tuple(
            us_trade_bars.closing_slot(self._instrument, close)
            for close in proven
        )

    async def fold(
        self, bars: Iterable[market.Candle], now_ms: int
    ) -> list[market.Candle]:
        """Folds the known prints into the streamed minutes.

        Args:
            bars: Streamed minute bars.
            now_ms: Receipt time.

        Returns:
            Ascending minute bars (pending last minutes not final).

        Raises:
            errors.VenueUnavailableError: If historical factor evidence is
                unavailable; raw cached prints are never mixed with REST prices.
        """
        return us_trade_bars.with_closing_prints(
            bars,
            self._instrument,
            prints=await self._source.adjusted_closing_prices(
                self._instrument, self._prints
            ),
            pending=self.pending(),
            now_ms=now_ms,
            settled_before_ms=now_ms - self._delay,
            source=f"{constants.SOURCE}.ws",
        )

    def prune(self, cutoff_ms: int) -> None:
        """Forgets sessions that closed before a time.

        Args:
            cutoff_ms: Oldest close kept.
        """
        for close in [c for c in self._closes if c < cutoff_ms]:
            self._closes.discard(close)
            self._prints.pop(close, None)
            self._retry_at.pop(close, None)
            self._withheld.discard(close)
