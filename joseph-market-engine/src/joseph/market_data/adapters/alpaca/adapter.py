# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The ``AlpacaAdapter`` venue adapter for the US exchanges.

Alpaca publishes no bar for a minute (or day) without trades,
so every fetch and stream states the span it delivered
completely; history is built on the XNYS calendar from minute
and daily bars, seconds bars from REST trades and quotes, and
live bars from the shared stream.
"""

from __future__ import annotations

import asyncio
import bisect
import contextlib
import dataclasses
import datetime
import decimal
import logging
from collections.abc import AsyncGenerator
from collections.abc import AsyncIterator
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import alpaca
from joseph.market_data.adapters import base
from joseph.market_data.adapters.alpaca import bars
from joseph.market_data.adapters.alpaca import closing
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import credentials
from joseph.market_data.adapters.alpaca import rest
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.adapters.alpaca import tape
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import classification
from joseph.market_data.domain import health
from joseph.market_data.domain import heatmap_metrics
from joseph.market_data.domain import price_adjustments
from joseph.market_data.domain import session_bars
from joseph.market_data.domain import us_trade_bars

_LOG = logging.getLogger(__name__)


_DISPLAY_NAMES = {
    instruments.Venue.NASDAQ: "Nasdaq",
    instruments.Venue.NYSE: "NYSE",
    instruments.Venue.CBOE: "Cboe BZX",
}


def _window(
    timeframe: timeframes.Timeframe,
    start_ms: int,
    end_ms: int,
    limit: int | None,
) -> int:
    """Returns the grid-aligned fetch start honoring ``limit``.

    Args:
        timeframe: Resolution.
        start_ms: Requested start.
        end_ms: Requested end.
        limit: Optional maximum bars.

    Returns:
        Fetch start.
    """
    calendar = sessions.XNYS
    try:
        first = calendar.shift(timeframe, start_ms, 0)
        if limit is not None:
            newest = calendar.floor(timeframe, end_ms - 1)
            first = max(first, calendar.shift(timeframe, newest, -(limit - 1)))
    except ValueError:
        # Outside the XNYS session table there is no grid to align to.
        return start_ms
    return first


def _session_quote(row: Mapping[str, Any]) -> heatmap_metrics.SessionQuote:
    """Converts an Alpaca snapshot into a heatmap session quote.

    Args:
        row: ``{latestTrade, dailyBar, prevDailyBar, ...}``.

    Returns:
        Latest trade with the current and previous daily bars.
    """
    trade = row.get("latestTrade") or {}
    stamp = trade.get("t")
    today = row.get("dailyBar")
    previous = row.get("prevDailyBar")
    return heatmap_metrics.SessionQuote(
        last=base.opt_dec(trade.get("p")),
        last_ms=stamps.rfc3339_ms(str(stamp)) if stamp else None,
        today=bars.heatmap_bar(today) if today else None,
        previous=bars.heatmap_bar(previous) if previous else None,
    )


class AlpacaAdapter(base.BaseVenueAdapter):
    """``SparseBarsPort`` for one venue (``nasdaq``, ``nyse`` or ``cboe``).

    Alpaca publishes no bar for a minute (or day) without trades, so every
    fetch and stream states the span it delivered completely.

    Attributes:
        VENUE: The venue served (``nasdaq``, ``nyse`` or ``cboe``), set per
            instance.
        INSTRUMENT_TTL_MS: Instrument cache lifetime (6 hours, as the
            directory cache of ``AlpacaSource``).
        TRADE_BUY_VOLUME_METHOD: ``classified``: the tape has no aggressor
            side, so trades are classified with Lee-Ready.
        SPARSE_BARS: True: Alpaca publishes no bar without trades.
    """

    INSTRUMENT_TTL_MS = 6 * 3_600_000
    TRADE_BUY_VOLUME_METHOD = market.BuyVolumeMethod.CLASSIFIED
    SPARSE_BARS = True

    def __init__(
        self,
        venue: instruments.Venue,
        source: rest.AlpacaSource,
        clock: clock_lib.Clock,
        verified_at_ms: int | None = None,
    ) -> None:
        """Initializes the adapter.

        Args:
            venue: ``nasdaq``, ``nyse`` or ``cboe``.
            source: Shared Alpaca source.
            clock: Time source.
            verified_at_ms: When the public parts were verified live.
        """
        super().__init__(source.directory_http, clock)
        self.VENUE = venue
        self._source = source
        source.acquire()
        self._verified_at_ms = verified_at_ms

    @property
    def config(self) -> credentials.AlpacaConfig:
        """The Alpaca configuration shared through the source."""
        return self._source.config

    @property
    def source(self) -> rest.AlpacaSource:
        """The shared source state (credentials, clients and budgets)."""
        return self._source

    def price_adjustment(
        self,
        timeframe: timeframes.Timeframe,
    ) -> market.PriceAdjustment:
        """Reports a common split-normalized price basis at every interval.

        Args:
            timeframe: Native or derived stock/ETF candle interval.

        Returns:
            SPLIT for REST bars and trade-built seconds. Current quotes, orders
            and public tape quantities are not transformed.
        """
        del timeframe  # All supported intervals use the same price basis.
        return market.PriceAdjustment.SPLIT

    async def price_basis(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
    ) -> Mapping[int, decimal.Decimal]:
        """Reads the current split factors from paired raw/split daily bars.

        Args:
            instrument: Exact Alpaca stock or ETF identity.
            start_ms: Inclusive UTC start, epoch milliseconds.
            end_ms: Exclusive UTC end, epoch milliseconds.

        Returns:
            Session start mapped to the split factor of that session.
        """
        await self._ready(instrument)
        if end_ms <= start_ms:
            return {}
        return await self._source.daily_price_factors(
            instrument, start_ms, end_ms
        )

    async def adjust_historical_prices(
        self, bars: Sequence[market.Candle]
    ) -> list[market.Candle]:
        """Rebases raw archived constituents before serving adjusted history.

        Args:
            bars: Raw archived candles of one Alpaca stock or ETF.

        Returns:
            Split-normalized OHLCV matching REST bars; raw archives stay native.

        Raises:
            errors.VenueUnavailableError: If daily factor evidence is missing.
        """
        return await self._source.adjusted_prices(bars)

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns capabilities (data needs a configured key).

        Returns:
            Capabilities.
        """
        config = self.config
        name = _DISPLAY_NAMES[self.VENUE]
        if config.closing_prints:
            closing_note = (
                "Alpaca's minute after the close (16:00, 13:00 on early "
                "closes) also holds post-market trades, so each "
                "session's closing window is read once per symbol from "
                "REST trades (one request, cached) and its condition-6 "
                "prints fold into the session's last minute bar, hence "
                "into 1h/4h bars: their close is the official close, "
                "like the 1d bar's. At most "
                f"{constants.CLOSING_REQUESTS_PER_FETCH} such requests "
                f"per fetch (newest sessions first) and "
                f"{constants.CLOSING_REQUESTS_PER_MINUTE}"
                " per minute overall; until its prints are read a "
                "session's last minute stays open and is fetched again."
            )
        else:
            closing_note = (
                "the IEX feed has no closing cross for these "
                "listings, so the last minute of a session holds IEX "
                "trades only (sip and delayed_sip fold the official "
                "closing print in)."
            )
        return capabilities.VenueCapabilities(
            venue=self.VENUE,
            display_name=f"{name} (Alpaca {config.feed.value})",
            market_types=(
                instruments.MarketType.STOCK,
                instruments.MarketType.ETF,
            ),
            market_data=capabilities.MarketDataCapabilities(
                rest_history=True,
                native_ws_candles=True,
                native_ws_trades=True,
                trades_history=True,
                classified_delta=True,
            ),
            timeframes=constants._TF,
            trade_built_timeframes=timeframes.SECONDS,
            aggregated_timeframes=(
                *(tf for tf in constants._INTRADAY if tf is not constants._M1),
                *constants._PERIODIC,
            ),
            data_delay_ms=config.delay_ms or None,
            requires_credentials=True,
            credentials_configured=config.configured,
            notes=(
                "Instruments come from the Nasdaq Trader symbol directory "
                "(no key; verified live); prices, bars and trades need "
                "Alpaca keys (JOSEPH_ALPACA_KEY_ID, JOSEPH_ALPACA_SECRET_KEY)."
                " The Alpaca endpoints follow Alpaca's documentation and "
                "have not been verified live (no key on the build host).",
                f"Feed {config.feed.value}: "
                + {
                    credentials.Feed.IEX: (
                        "real time but IEX trades and quotes only "
                        "(a few percent of consolidated volume)."
                    ),
                    credentials.Feed.SIP: (
                        "real-time consolidated tape (paid plan)."
                    ),
                    credentials.Feed.DELAYED_SIP: (
                        "consolidated tape at least 15 minutes "
                        "late (free plan)."
                    ),
                }[config.feed],
                "Regular-session bars on the XNYS calendar: 1m from Alpaca "
                "minute bars, 3m-12h aggregated from them, 1d re-stamped "
                "from Alpaca daily bars (whose volume includes extended "
                "hours), 1w and 1M aggregated from 1d. Bars use split "
                "adjustment. Minutes without trades have no bar; inside a "
                "fetched or streamed span they are not reported as gaps.",
                "Live minute bars arrive after each minute closes (Alpaca "
                "bars/updatedBars); there is no in-progress minute.",
                "Seconds bars are built from trades with the CTA/UTP sale "
                "condition rules (odd lots update volume only); seconds "
                "history is built on demand from REST trades and quotes, "
                "bounded to the configured window. The official closing "
                "print (sale condition 6) stamped within 60 s after the "
                "close joins the session's last seconds bar, which settles "
                "only then; other after-close trades stay out.",
                "Closing prints in minute bars: " + closing_note,
                "The tape publishes no aggressor side: trades are classified "
                "with Lee-Ready against the prevailing NBBO (quote rule, "
                "tick test at the midpoint); taker_buy_method = classified. "
                "Public trades are delivered with an unknown aggressor.",
                "Trading halts and pauses from the statuses channel mark "
                "streamed instruments HALTED (status availability depends "
                "on the Alpaca plan and is unverified without a key).",
                "Free plan: 200 REST requests/min, one stream connection, "
                "30 streamed symbols; history from 2016. No order book, "
                "funding or open interest.",
                "Class shares (BRK.B) are served; preferreds, units, warrants "
                "and rights from otherlisted.txt, and listings on IEX, NYSE "
                "Texas and TXSE, are not. Cboe BZX listings (e.g. GOVT) are "
                "venue cboe.",
            ),
            docs_url=constants.DOCS_URL,
            verified_at_ms=self._verified_at_ms,
        )

    def instrument_id(self, venue_market_id: str) -> instruments.InstrumentId:
        """Builds the canonical id of a listed symbol.

        Args:
            venue_market_id: Symbol.

        Returns:
            Canonical id (``etf`` when listed as an ETF).
        """
        found = self._instruments.get(venue_market_id)
        if found is not None:
            return found.instrument_id
        return instruments.InstrumentId(
            self.VENUE, instruments.MarketType.STOCK, venue_market_id
        )

    async def _load_instruments(
        self,
    ) -> tuple[list[instruments.Instrument], dict[str, Mapping[str, Any]]]:
        """Loads this venue's directory listings.

        Returns:
            Instruments and empty metadata.
        """
        return await self._source.listings(self.VENUE), {}

    async def list_instruments(self) -> list[instruments.Instrument]:
        """Lists instruments, marking streamed halts.

        Returns:
            Instruments.
        """
        rows = await super().list_instruments()
        halted = self._source.stream.halted
        return [
            dataclasses.replace(row, status=instruments.InstrumentStatus.HALTED)
            if halted.get(row.instrument_id.venue_market_id)
            else row
            for row in rows
        ]

    async def _ready(
        self, instrument: instruments.InstrumentId
    ) -> instruments.Instrument:
        """Resolves an instrument and checks the key.

        Args:
            instrument: Instrument.

        Returns:
            Instrument metadata.

        Raises:
            errors.NotFoundError: If the venue does not list it.
            errors.VenueUnavailableError: Without Alpaca keys.
        """
        listed = await self._require(instrument)
        self._source.require_keys(self.VENUE)
        return listed

    def _settled_before(self) -> int:
        """Returns the time before which REST minute bars are final."""
        return (
            self._clock.now_ms()
            - self.config.delay_ms
            - constants._BAR_SETTLE_MS
        )

    async def _closes(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
        max_requests: int,
    ) -> tuple[dict[int, tuple[us_trade_bars.TapeTrade, ...]], tuple[int, ...]]:
        """Reads the closing prints of the sessions ending in a range.

        Args:
            instrument: Instrument.
            start_ms: Inclusive start (sessions whose last minute starts
                earlier are left out).
            end_ms: Exclusive end (bars before it were delivered).
            max_requests: Closing-window requests allowed.

        Returns:
            Prints per known close and the pending closes (window not
            passed yet, or unread within the budget); nothing on the IEX
            feed.
        """
        if not self.config.closing_prints or end_ms <= start_ms:
            return {}, ()
        closes = [
            session.close_ms
            for session in sessions.XNYS.sessions(start_ms, end_ms)
            if start_ms
            <= us_trade_bars.closing_slot(instrument, session.close_ms)[0]
            < end_ms
        ]
        horizon = (
            self._clock.now_ms()
            - self.config.delay_ms
            - us_trade_bars.CLOSING_WINDOW_MS
            - base.TRADE_PUBLISH_LAG_MS
        )
        due = [close for close in closes if close <= horizon]
        known: dict[int, tuple[us_trade_bars.TapeTrade, ...]] = {}
        if due:
            known = await self._source.closing_prints(
                instrument.venue_market_id, due, max_requests
            )
        return known, tuple(close for close in closes if close not in known)

    async def _minutes(
        self, instrument: instruments.InstrumentId, start_ms: int, end_ms: int
    ) -> closing._Fetched:
        """Fetches session minute bars of a range and their closing prints.

        Up to ``CLOSING_REQUESTS_PER_FETCH`` closing windows are read.
        Sessions ending before the first bar Alpaca returned read none
        (they had no trade in the range).

        Args:
            instrument: Instrument.
            start_ms: Inclusive start.
            end_ms: Exclusive end.

        Returns:
            Ascending candles without closing prints, proven up to the
            settled time (or the last bar read when the page cap cut the
            range), with the closing prints of the sessions ending in the
            proven part.
        """
        now = self._clock.now_ms()
        stop = min(end_ms, now - self.config.delay_ms)
        if stop <= start_ms:
            return closing._Fetched([], start_ms, complete=True)
        rows, complete = await self._source.concurrent_pages(
            f"/v2/stocks/{instrument.venue_market_id}/bars",
            {
                "timeframe": "1Min",
                "adjustment": "split",
                "feed": self.config.rest_feed,
                "limit": constants._PAGE_LIMIT,
                "sort": "asc",
            },
            "bars",
            start_ms,
            stop,
        )
        settled = self._settled_before()
        out = []
        # Extended-hours rows (about 60% of them) are skipped by a bisect
        # over the range's session spans before the full conversion.
        try:
            spans = [
                (s.open_ms, s.close_ms)
                for s in sessions.XNYS.sessions(start_ms - 86_400_000, stop)
            ]
        except ValueError:
            spans = []
        opens = [low for low, _ in spans]
        for row in rows:
            if spans:
                stamp = stamps.rfc3339_ms(str(row["t"]))
                at = bisect.bisect_right(opens, stamp) - 1
                if at < 0 or stamp >= spans[at][1]:
                    continue
            bar = bars.minute_bar(
                row,
                instrument,
                now,
                settled_before_ms=settled,
                source=f"{constants.SOURCE}.rest",
            )
            if bar is not None and start_ms <= bar.start_ms < end_ms:
                out.append(bar)
        proven = bars._proven(rows, min(stop, settled), complete)
        prints, pending = await self._closes(
            instrument,
            max(start_ms, stamps.rfc3339_ms(str(rows[0]["t"])))
            if rows
            else proven,
            min(end_ms, proven),
            constants.CLOSING_REQUESTS_PER_FETCH,
        )
        return closing._Fetched(out, proven, complete, prints, pending)

    async def _days(
        self, instrument: instruments.InstrumentId, start_ms: int, end_ms: int
    ) -> closing._Fetched:
        """Fetches session daily bars of a range.

        Args:
            instrument: Instrument.
            start_ms: Inclusive start.
            end_ms: Exclusive end.

        Returns:
            Ascending candles, proven up to the start of the New York day
            still open (its bar is not final).
        """
        now = self._clock.now_ms()
        stop = min(end_ms, now - self.config.delay_ms)
        if stop <= start_ms:
            return closing._Fetched([], start_ms, complete=True)
        rows, complete = await self._source.pages(
            f"/v2/stocks/{instrument.venue_market_id}/bars",
            {
                "timeframe": "1Day",
                # Daily bars are stamped at New York midnight, so the
                # start's New York date keeps the start's own day.
                "start": stamps.ny_date(start_ms).isoformat(),
                "end": stamps.rfc3339(stop - 1),
                "adjustment": "split",
                "feed": self.config.rest_feed,
                "limit": constants._PAGE_LIMIT,
                "sort": "asc",
            },
            "bars",
        )
        out = []
        for row in rows:
            bar = bars.daily_bar(
                row,
                instrument,
                now,
                delay_ms=self.config.delay_ms,
                source=f"{constants.SOURCE}.rest",
            )
            if bar is not None and start_ms <= bar.start_ms < end_ms:
                out.append(bar)
        day_open = datetime.datetime.combine(
            stamps.ny_date(now - self.config.delay_ms),
            datetime.time(0),
            tzinfo=stamps._NY,
        )
        settled = int(day_open.timestamp() * 1000)
        return closing._Fetched(
            out, bars._proven(rows, min(stop, settled), complete), complete
        )

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches session-aligned history.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            start_ms: Inclusive start.
            end_ms: Exclusive end.
            limit: Optional maximum bars (newest kept).

        Returns:
            Ascending candles on the XNYS calendar.

        Raises:
            errors.UnsupportedError: For a timeframe the venue does not serve.
            errors.NotFoundError: If the venue does not list the instrument.
            errors.VenueUnavailableError: Without Alpaca keys, or when
                Alpaca rejects them.
        """
        fetched = await self.fetch_candle_coverage(
            instrument, timeframe, start_ms, end_ms, limit
        )
        return list(fetched.candles)

    async def fetch_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> candle_rules.CandleCoverage:
        """Fetches session-aligned history with the span it covers.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            start_ms: Inclusive start.
            end_ms: Exclusive end.
            limit: Optional maximum bars (newest kept).

        Returns:
            Ascending candles on the XNYS calendar and the span in which
            every bar was delivered final (a slot there without a bar had
            no trades). Intraday bars carry the sessions' closing prints;
            the last minute of a session whose prints are pending is left
            out of the span and the bars over it are not final.

        Raises:
            errors.UnsupportedError: For a timeframe the venue does not serve.
            errors.NotFoundError: If the venue does not list the instrument.
            errors.VenueUnavailableError: Without Alpaca keys, or when
                Alpaca rejects them.
        """
        self._require_timeframe(timeframe)
        await self._ready(instrument)
        if end_ms <= start_ms:
            return candle_rules.CandleCoverage((), (), complete=True)
        if timeframe.is_seconds:
            return await self._seconds_history(
                instrument, timeframe, start_ms, end_ms, limit
            )
        first = _window(timeframe, start_ms, end_ms, limit)
        now = self._clock.now_ms()
        holes: list[candle_rules.Span] = []
        if timeframe in constants._INTRADAY:
            fetched = await self._minutes(instrument, first, end_ms)
            settled = self._settled_before()
            rows = fetched.minutes(
                instrument,
                now,
                settled,
                prints=await self._source.adjusted_closing_prices(
                    instrument, fetched.prints
                ),
            )
            holes = fetched.holes(instrument)
            if timeframe is not constants._M1:
                rows = bars.unsettled(
                    session_bars.aggregate(
                        rows, timeframe, now_ms=now, covered_to_ms=settled
                    ),
                    holes,
                )
        else:
            fetched = await self._days(instrument, first, end_ms)
            rows = fetched.rows
            if timeframe is not constants._D1:
                finals = [bar.end_ms for bar in rows if bar.is_final]
                rows = session_bars.aggregate(
                    rows,
                    timeframe,
                    now_ms=now,
                    covered_to_ms=max(finals, default=0),
                )
        return base.candle_coverage(
            rows,
            start_ms,
            end_ms,
            limit,
            candle_rules.subtract_spans([(first, fetched.proven_ms)], holes),
            complete=fetched.complete,
        )

    async def _tape(
        self, instrument: instruments.InstrumentId, start_ms: int, end_ms: int
    ) -> tuple[list[us_trade_bars.TapeTrade], int]:
        """Fetches and classifies trades of a range.

        Args:
            instrument: Instrument.
            start_ms: Inclusive start.
            end_ms: Exclusive end.

        Returns:
            Classified trades in ``[start, covered)`` and ``covered``, the
            end up to which both trades and quotes are complete.
        """
        symbol = instrument.venue_market_id
        common = {
            "feed": self.config.rest_feed,
            "limit": constants._PAGE_LIMIT,
            "sort": "asc",
        }
        trades = await self._source.paged(
            f"/v2/stocks/{symbol}/trades",
            {
                **common,
                "start": stamps.rfc3339(start_ms),
                "end": stamps.rfc3339(end_ms - 1),
            },
            "trades",
        )
        # Quotes from 10 s earlier give the first trades a prevailing quote.
        quotes = await self._source.paged(
            f"/v2/stocks/{symbol}/quotes",
            {
                **common,
                "start": stamps.rfc3339(start_ms - 10_000),
                "end": stamps.rfc3339(end_ms - 1),
            },
            "quotes",
        )
        covered = end_ms
        if len(trades) >= alpaca.MAX_PAGES * constants._PAGE_LIMIT and trades:
            covered = min(covered, stamps.rfc3339_ms(str(trades[-1]["t"])))
        if len(quotes) >= alpaca.MAX_PAGES * constants._PAGE_LIMIT and quotes:
            covered = min(covered, stamps.rfc3339_ms(str(quotes[-1]["t"])))
        book = tape.QuoteBook(capacity=len(quotes) + 1)
        for quote in quotes:
            book.add(quote)
        valid = [t for t in trades if not t.get("u")]
        classified = tape.classify(
            valid, book, classification.LeeReadyClassifier()
        )
        return [t for t in classified if t.ts_ms < covered], covered

    async def _seconds_history(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None,
    ) -> candle_rules.CandleCoverage:
        """Builds seconds bars from REST trades and quotes.

        A range ending at a session close also reads the closing window,
        so the session's last bar gets its closing print.

        Args:
            instrument: Instrument.
            timeframe: Seconds resolution.
            start_ms: Inclusive start.
            end_ms: Exclusive end.
            limit: Optional maximum bars (newest kept).

        Returns:
            Ascending seconds candles within the configured window and the
            span their trades settle completely.
        """
        now = self._clock.now_ms()
        stop = min(
            us_trade_bars.closing_window_end(instrument, end_ms),
            now - self.config.delay_ms - base.TRADE_PUBLISH_LAG_MS,
        )
        first = max(
            timeframe.floor(start_ms),
            timeframe.floor(stop - self.config.seconds_history_ms),
        )
        if stop <= first:
            return candle_rules.CandleCoverage((), (), complete=True)
        trades, covered = await self._tape(instrument, first, stop)
        bars = us_trade_bars.bars_from_trades(
            trades,
            instrument,
            timeframe,
            from_ms=first,
            to_ms=covered,
            source=f"{constants.SOURCE}.trades.rest",
            now_ms=now,
        )
        bars = await self._source.adjusted_prices(bars)
        settled = us_trade_bars.settled_until(instrument, timeframe, covered)
        return base.candle_coverage(
            bars,
            start_ms,
            end_ms,
            limit,
            [(first, settled)],
            complete=covered >= stop,
        )

    async def fetch_trades(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Trade]:
        """Fetches public trades (aggressor unknown).

        Args:
            instrument: Instrument.
            start_ms: Inclusive start.
            end_ms: Exclusive end.
            limit: Optional maximum trades (newest kept).

        Returns:
            Ascending trades within the configured window.

        Raises:
            errors.NotFoundError: If the venue does not list the instrument.
            errors.VenueUnavailableError: Without Alpaca keys, or when
                Alpaca rejects them.
        """
        await self._ready(instrument)
        now = self._clock.now_ms()
        stop = min(end_ms, now - self.config.delay_ms)
        first = max(start_ms, stop - self.config.seconds_history_ms)
        if stop <= first:
            return []
        rows = await self._source.paged(
            f"/v2/stocks/{instrument.venue_market_id}/trades",
            {
                "feed": self.config.rest_feed,
                "limit": constants._PAGE_LIMIT,
                "sort": "asc",
                "start": stamps.rfc3339(first),
                "end": stamps.rfc3339(stop - 1),
            },
            "trades",
        )
        trades = [
            tape.to_market_trade(
                tape.parse_trade(row, market.AggressorSide.UNKNOWN),
                instrument,
                now,
            )
            for row in rows
            if not row.get("u")
        ]
        if limit is not None:
            trades = trades[-limit:] if limit > 0 else []
        return trades

    async def _snapshots(
        self, symbols: Sequence[str]
    ) -> Mapping[str, Mapping[str, Any]]:
        """Fetches ``/v2/stocks/snapshots`` for symbols.

        Args:
            symbols: Alpaca symbols.

        Returns:
            Snapshot per symbol.
        """
        # Unlike the historical endpoints, snapshots accept ``delayed_sip``.
        feed = (
            credentials.Feed.DELAYED_SIP.value
            if self.config.feed is credentials.Feed.DELAYED_SIP
            else self.config.rest_feed
        )
        payload = await self._source.get(
            "/v2/stocks/snapshots",
            {"symbols": ",".join(symbols), "feed": feed},
        )
        # The body is keyed by symbol; a ``snapshots`` wrapper is unwrapped.
        if isinstance(payload, Mapping) and "snapshots" in payload:
            payload = payload["snapshots"]
        return payload if isinstance(payload, Mapping) else {}

    def _snapshot(
        self,
        instrument: instruments.InstrumentId,
        row: Mapping[str, Any],
    ) -> market.MarketSnapshot:
        """Converts an Alpaca snapshot.

        Args:
            instrument: Instrument.
            row: ``{latestTrade, latestQuote, dailyBar, prevDailyBar}``.

        Returns:
            Snapshot; volume/turnover are of the current New York day and
            the change is from the previous daily close.
        """
        trade = row.get("latestTrade") or {}
        quote = row.get("latestQuote") or {}
        day = row.get("dailyBar") or {}
        previous = row.get("prevDailyBar") or {}
        last = base.opt_dec(trade.get("p"))
        prev_close = base.opt_dec(previous.get("c"))
        volume = base.opt_dec(day.get("v"))
        vwap = base.opt_dec(day.get("vw"))
        stamp = trade.get("t") or quote.get("t")
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.LIVE,
            source=f"{constants.SOURCE}.rest",
            as_of_ms=stamps.rfc3339_ms(str(stamp))
            if stamp
            else self._clock.now_ms(),
            last=last,
            best_bid=base.opt_dec(quote.get("bp")) or None,
            best_ask=base.opt_dec(quote.get("ap")) or None,
            volume_24h_base=volume,
            turnover_24h_quote=(
                None if volume is None or vwap is None else volume * vwap
            ),
            change_24h_pct=(
                None
                if last is None or not prev_close
                else (last - prev_close) / prev_close * decimals.HUNDRED
            ),
        )

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Fetches the latest trade, quote and daily bar.

        Args:
            instrument: Instrument.

        Returns:
            Snapshot.

        Raises:
            errors.NotFoundError: If the venue does not list the instrument.
            errors.VenueUnavailableError: Without Alpaca keys, or when
                Alpaca rejects them.
            errors.MissingDataError: When Alpaca returns no snapshot.
        """
        await self._ready(instrument)
        rows = await self._snapshots([instrument.venue_market_id])
        row = rows.get(instrument.venue_market_id)
        if not row:
            raise errors.MissingDataError(
                f"alpaca has no snapshot for {instrument}"
            )
        return self._snapshot(instrument, row)

    async def fetch_snapshots(self) -> list[market.MarketSnapshot]:
        """Fetches snapshots of every listing (batches of 200 symbols).

        Returns:
            Snapshots (turnover = day volume x VWAP, an estimate).

        Raises:
            errors.VenueUnavailableError: Without Alpaca keys, or when
                Alpaca rejects them.
        """
        listed = await self.list_instruments()
        self._source.require_keys(self.VENUE)
        out = []
        symbols = [row.instrument_id.venue_market_id for row in listed]
        by_symbol = {row.instrument_id.venue_market_id: row for row in listed}
        for i in range(0, len(symbols), 200):
            rows = await self._snapshots(symbols[i : i + 200])
            for symbol, row in rows.items():
                if symbol in by_symbol and row:
                    out.append(
                        self._snapshot(by_symbol[symbol].instrument_id, row)
                    )
        return out

    async def fetch_snapshot_batch(
        self, instruments_: Sequence[instruments.InstrumentId]
    ) -> list[market.MarketSnapshot]:
        """Fetches selected stock quotes in batches of 200.

        Args:
            instruments_: Explicit canonical listings requested by the user.

        Returns:
            Only snapshots actually returned by Alpaca; missing symbols omitted.

        Raises:
            errors.JosephError: If credentials or provider requests fail.
        """
        self._source.require_keys(self.VENUE)
        out: list[market.MarketSnapshot] = []
        by_symbol = {
            instrument.venue_market_id: instrument
            for instrument in instruments_
        }
        symbols = list(by_symbol)
        for index in range(0, len(symbols), 200):
            rows = await self._snapshots(symbols[index : index + 200])
            out.extend(
                self._snapshot(by_symbol[symbol], row)
                for symbol, row in rows.items()
                if symbol in by_symbol and row
            )
        return out

    async def fetch_daily_bars_batch(
        self,
        instruments_: Sequence[instruments.InstrumentId],
        start: datetime.date,
    ) -> dict[instruments.InstrumentId, list[heatmap_metrics.DailyBar]]:
        """Reads split-adjusted daily bars of many symbols at once.

        Uses ``/v2/stocks/bars?symbols=...`` in groups of
        ``HEATMAP_SYMBOLS_PER_REQUEST`` symbols, following
        ``next_page_token``. Each page spends one request of the shared
        heatmap budget; when the budget is spent the remaining symbols are
        left out (the caller reports them missing), never waited for.

        Args:
            instruments_: Listings of this venue.
            start: First New York date to read.

        Returns:
            Bars per instrument, oldest first; instruments without bars, cut
            short by ``MAX_PAGES`` or beyond the budget are absent.

        Raises:
            errors.JosephError: Without keys or when Alpaca rejects the query.
        """
        self._source.require_keys(self.VENUE)
        by_symbol = {
            instrument.venue_market_id: instrument
            for instrument in instruments_
        }
        symbols = list(by_symbol)
        out: dict[instruments.InstrumentId, list[heatmap_metrics.DailyBar]] = {}
        for index in range(
            0, len(symbols), constants.HEATMAP_SYMBOLS_PER_REQUEST
        ):
            group = symbols[
                index : index + constants.HEATMAP_SYMBOLS_PER_REQUEST
            ]
            loaded, complete = await self._bars_group(group, start)
            if not complete:
                return out
            for symbol, symbol_bars in loaded.items():
                if symbol in by_symbol and symbol_bars:
                    out[by_symbol[symbol]] = symbol_bars
        return out

    async def _bars_group(
        self, symbols: Sequence[str], start: datetime.date
    ) -> tuple[dict[str, list[heatmap_metrics.DailyBar]], bool]:
        """Reads every page of one multi-symbol daily-bars request.

        Args:
            symbols: At most ``HEATMAP_SYMBOLS_PER_REQUEST`` Alpaca symbols.
            start: First New York date to read.

        Returns:
            Bars per symbol, and whether every page was read (False when the
            budget or ``MAX_PAGES`` stopped the reading).
        """
        token: str | None = None
        loaded: dict[str, list[heatmap_metrics.DailyBar]] = {}
        for _ in range(alpaca.MAX_PAGES):
            if not self._source.heatmap_budget.take():
                return loaded, False
            params: dict[str, Any] = {
                "symbols": ",".join(symbols),
                "timeframe": "1Day",
                "start": start.isoformat(),
                "adjustment": "split",
                "feed": self.config.rest_feed,
                "limit": constants._PAGE_LIMIT,
                "sort": "asc",
            }
            if token:
                params["page_token"] = token
            payload = await self._source.get("/v2/stocks/bars", params)
            for symbol, rows in (payload.get("bars") or {}).items():
                parsed = [bars.heatmap_bar(row) for row in rows or ()]
                loaded.setdefault(symbol, []).extend(
                    bar for bar in parsed if bar is not None
                )
            token = payload.get("next_page_token")
            if not token:
                return loaded, True
        return loaded, False

    async def fetch_session_quotes(
        self, instruments_: Sequence[instruments.InstrumentId]
    ) -> dict[instruments.InstrumentId, heatmap_metrics.SessionQuote]:
        """Reads latest trades with current and previous daily bars.

        Args:
            instruments_: Listings of this venue.

        Returns:
            Session quotes of the symbols Alpaca returned.

        Raises:
            errors.JosephError: Without keys or when Alpaca rejects the query.
        """
        self._source.require_keys(self.VENUE)
        by_symbol = {
            instrument.venue_market_id: instrument
            for instrument in instruments_
        }
        symbols = list(by_symbol)
        out: dict[instruments.InstrumentId, heatmap_metrics.SessionQuote] = {}
        for index in range(0, len(symbols), 200):
            rows = await self._snapshots(symbols[index : index + 200])
            for symbol, row in rows.items():
                if symbol in by_symbol and row:
                    out[by_symbol[symbol]] = _session_quote(row)
        return out

    async def fetch_order_book(  # noqa: DOC201 - always raises UnsupportedError; never returns
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Alpaca stock data has no order book.

        Args:
            instrument: Instrument.
            depth: Ignored.

        Raises:
            errors.UnsupportedError: Always.
        """
        del instrument, depth
        raise errors.UnsupportedError("alpaca publishes no stock order book")

    async def fetch_open_interest(  # noqa: DOC201 - always raises UnsupportedError; never returns
        self, instrument: instruments.InstrumentId
    ) -> market.OpenInterest:
        """Stocks have no open interest.

        Args:
            instrument: Instrument.

        Raises:
            errors.UnsupportedError: Always.
        """
        del instrument
        raise errors.UnsupportedError("stocks have no open interest")

    async def fetch_funding(  # noqa: DOC201 - always raises UnsupportedError; never returns
        self, instrument: instruments.InstrumentId
    ) -> market.Funding:
        """Stocks have no funding.

        Args:
            instrument: Instrument.

        Raises:
            errors.UnsupportedError: Always.
        """
        del instrument
        raise errors.UnsupportedError("stocks have no funding")

    # Streams -------------------------------------------------------------

    def stream_trades(
        self,
        instrument: instruments.InstrumentId,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Trade]:
        """Streams public trades (aggressor unknown).

        Args:
            instrument: Instrument.
            tracker: Optional health tracker.

        Returns:
            Async iterator of trades.
        """
        return self._trade_stream(instrument, tracker)

    async def _events(
        self,
        instrument: instruments.InstrumentId,
        channels: Iterable[str],
        tracker: health.FeedHealthTracker | None,
        timeout_s: float | None = None,
    ) -> AsyncGenerator[tuple[str, Any], None]:
        """Subscribes and yields stream events (``("tick", now)`` on idle).

        Args:
            instrument: Instrument.
            channels: Channels.
            tracker: Optional health tracker.
            timeout_s: Idle seconds after which a ``tick`` event is
                yielded; ``None`` waits without ticks.

        Yields:
            ``(kind, payload)`` events: ``msg``, ``frame`` and ``reset`` as
            described in ``AlpacaStream``, and ``("tick", now_ms)``.

        Raises:
            errors.VenueUnavailableError: When the stream gave up.
        """
        await self._ready(instrument)
        sub = await self._source.stream.subscribe(
            instrument.venue_market_id, channels
        )
        try:
            while True:
                try:
                    kind, payload = await asyncio.wait_for(
                        sub.queue.get(), timeout_s
                    )
                except TimeoutError:
                    yield "tick", self._clock.now_ms()
                    continue
                now = self._clock.now_ms()
                if kind == "error":
                    raise payload
                if tracker is not None:
                    if kind == "reset":
                        tracker.record_reconnect(now, "alpaca reconnect")
                        tracker.record_gap(now)
                    elif kind == "msg":
                        tracker.record_message(now)
                yield kind, payload
        finally:
            await self._source.stream.unsubscribe(sub)

    async def _trade_stream(
        self,
        instrument: instruments.InstrumentId,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[market.Trade, None]:
        """Yields trades from the shared stream.

        Args:
            instrument: Instrument.
            tracker: Optional health tracker.

        Yields:
            Trades.
        """
        events = self._events(instrument, ("trades",), tracker)
        async with contextlib.aclosing(events):
            async for kind, payload in events:
                if kind == "msg" and payload.get("T") == "t":
                    yield tape.to_market_trade(
                        tape.parse_trade(payload, market.AggressorSide.UNKNOWN),
                        instrument,
                        self._clock.now_ms(),
                    )

    def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Candle]:
        """Streams session bars over the shared Alpaca connection.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Returns:
            Async iterator of candle updates.
        """
        return base.candles_of(
            self.stream_candle_coverage(instrument, timeframe, tracker)
        )

    def stream_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[candle_rules.CandleCoverage]:
        """Streams session bars with the spans the connection proved.

        Minute (and aggregated intraday) streams prove the minutes between
        two ``b`` messages of one connection quiet; seconds streams prove
        every second after a segment's first trade up to the delivery time
        of the latest frame. Daily streams prove nothing (their bars are
        not final while streamed).

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Returns:
            Async iterator of candle updates with coverage.

        Raises:
            errors.UnsupportedError: For a timeframe the venue does not serve
                (at call time, before iteration).
        """
        self._require_timeframe(timeframe)
        if timeframe.is_seconds:
            return self._seconds_stream(instrument, timeframe, tracker)
        if timeframe in constants._INTRADAY:
            return self._minute_stream(instrument, timeframe, tracker)
        return self._daily_stream(instrument, timeframe, tracker)

    async def _seconds_stream(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
        grace_ms: int = 1_500,
    ) -> AsyncGenerator[candle_rules.CandleCoverage, None]:
        """Builds seconds bars from streamed trades and quotes.

        Coverage advances only on received frames (proof the connection is
        alive), never on idle ticks; a reconnect starts a new segment.

        Args:
            instrument: Instrument.
            timeframe: Seconds resolution.
            tracker: Optional health tracker.
            grace_ms: Delivery grace before a quiet bar is finalized.

        Yields:
            Live and final seconds candles with newly proven spans.
        """
        builder = us_trade_bars.SecondsBarBuilder(
            instrument, timeframe, source=f"{constants.SOURCE}.trades"
        )
        builder.start_segment(None)
        quotes = tape.QuoteBook()
        classifier = classification.LeeReadyClassifier()
        delay = self.config.delay_ms
        proven_to = 0
        events = self._events(instrument, ("trades", "quotes"), tracker, 1.0)
        async with contextlib.aclosing(events):
            async for kind, payload in events:
                now = self._clock.now_ms()
                candles: list[market.Candle] = []
                covered: tuple[candle_rules.Span, ...] = ()
                if kind == "reset":
                    builder.start_segment(None)
                    classifier.reset()
                elif kind == "msg" and payload.get("T") == "q":
                    quotes.add(payload)
                elif kind == "msg" and payload.get("T") == "t":
                    candles = builder.add(
                        tape.classify([payload], quotes, classifier), now
                    )
                elif kind in ("frame", "tick"):
                    candles = builder.finalize_through(
                        now - delay - grace_ms, now
                    )
                    span = builder.coverage(now - delay - grace_ms)
                    if (
                        kind == "frame"
                        and span is not None
                        and span[1] > proven_to
                    ):
                        covered, proven_to = (span,), span[1]
                if candles or covered:
                    candles = await self._source.adjusted_prices(candles)
                    yield candle_rules.CandleCoverage(tuple(candles), covered)

    async def _minute_stream(  # noqa: PLR0912, PLR0915 - explicit stream message state machine
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[candle_rules.CandleCoverage, None]:
        """Streams trade-driven previews and authoritative XNYS minute bars.

        The current aggregate is seeded from REST minute bars; it becomes
        final once a minute at or after its end arrives or a minute after
        its end has passed. Alpaca sends one ``b`` message per minute with
        trades, in order, so two ``b`` messages of one connection prove the
        minutes between them quiet (for every intraday timeframe); a
        reconnect starts the proof over.

        On a consolidated feed a session's last minute (and the aggregate
        over it) stays open until its closing window has passed and its
        closing prints were read over REST (once per session, within the
        shared budget, retried while unanswered); the prints then fold into
        it and its slot is proven. REST seeds refresh every price-adjustment
        epoch so cached constituents never cross a corporate-action basis.

        Args:
            instrument: Instrument.
            timeframe: Intraday resolution.
            tracker: Optional health tracker.

        Yields:
            Candle updates with newly proven spans.

        Raises:
            errors.JosephError: If a seed cannot establish its price basis.
            ValueError: If the exchange calendar cannot align the seed range.
        """
        calendar = sessions.XNYS
        minutes: dict[int, market.Candle] = {}
        emitted: dict[int, market.Candle] = {}
        previews: set[int] = set()
        delay = self.config.delay_ms
        closes = closing._LiveCloses(instrument, self._source)

        async def current(now_ms: int) -> list[market.Candle]:
            """Recomputes aggregates using price-normalized closing prints.

            Args:
                now_ms: Receipt timestamp in UTC epoch milliseconds.

            Returns:
                Changed aggregates with a consistent historical price basis.

            Raises:
                errors.VenueUnavailableError: If daily evidence is missing.
            """
            rows = [
                dataclasses.replace(bar, is_final=False)
                if bar.start_ms in previews
                else bar
                for bar in await closes.fold(minutes.values(), now_ms)
            ]
            if timeframe is not constants._M1:
                rows = bars.unsettled(
                    session_bars.aggregate(
                        rows,
                        timeframe,
                        now_ms=now_ms,
                        covered_to_ms=now_ms - delay - constants._BAR_SETTLE_MS,
                    ),
                    closes.holes(),
                )
            changed = []
            for bar in rows:
                if tape.changed_candle(emitted.get(bar.start_ms), bar):
                    emitted[bar.start_ms] = bar
                    changed.append(bar)
            return changed

        events = self._events(
            instrument,
            ("bars", "updatedBars", "statuses", "trades"),
            tracker,
            1.0,
        )
        chain = candle_rules.StreamCoverage()
        async with contextlib.aclosing(events):
            seed_epoch: int | None = None
            async for kind, payload in events:
                now = self._clock.now_ms()
                covered: tuple[candle_rules.Span, ...] = ()
                if kind == "reset":
                    chain.restart()
                epoch = now // price_adjustments.REFRESH_MS
                if seed_epoch != epoch or kind == "reset":
                    try:
                        start = calendar.floor(timeframe, now - delay)
                        seed = await self._minutes(instrument, start, now)
                        minutes = {bar.start_ms: bar for bar in seed.rows}
                        previews.clear()
                        closes = closing._LiveCloses(instrument, self._source)
                        closes.seed(seed)
                        seed_epoch = epoch
                    except (errors.JosephError, ValueError) as err:
                        _LOG.warning("alpaca seed failed: %s", err)
                        raise
                if kind == "msg" and payload.get("T") in ("b", "u"):
                    update = bars.minute_bar(
                        payload,
                        instrument,
                        now,
                        settled_before_ms=now + constants._M1.duration_ms,
                        source=f"{constants.SOURCE}.ws",
                    )
                    if update is not None:
                        update = (await self._source.adjusted_prices([update]))[
                            0
                        ]
                        minutes[update.start_ms] = update
                        previews.discard(update.start_ms)
                        closes.note(update.start_ms)
                    if payload.get("T") == "b":
                        minute = stamps.rfc3339_ms(str(payload["t"]))
                        span = chain.observe(
                            minute, minute + constants._M1.duration_ms
                        )
                        covered = closes.prove(span)
                if kind == "msg" and payload.get("T") == "t":
                    ts = stamps.rfc3339_ms(str(payload["t"]))
                    if calendar.is_open(ts):
                        start = calendar.floor(constants._M1, ts)
                        if start == calendar.floor(constants._M1, now - delay):
                            preview = tape.trade_preview(
                                payload,
                                instrument,
                                constants._M1,
                                minutes.get(start),
                                now,
                            )
                            if preview is not None:
                                minutes[start] = preview
                                previews.add(start)
                covered += await closes.learn(now)
                changed = await current(now)
                if changed or covered:
                    yield candle_rules.CandleCoverage(tuple(changed), covered)
                cutoff = (
                    now - 2 * timeframe.duration_ms - constants._D1.duration_ms
                )
                for start in [s for s in minutes if s < cutoff]:
                    del minutes[start]
                    previews.discard(start)
                for start in [s for s in emitted if s < cutoff]:
                    del emitted[start]
                closes.prune(cutoff)

    async def _daily_stream(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[candle_rules.CandleCoverage, None]:
        """Streams daily previews with refreshed weekly/monthly constituents.

        Each price-adjustment epoch replaces historical seed bars while keeping
        current-day native previews. Cached pre-action daily prices cannot be
        combined with a new session's post-action quotes.

        Args:
            instrument: Instrument.
            timeframe: ``1d``, ``1w`` or ``1M``.
            tracker: Optional health tracker.

        Yields:
            Candle updates (non-final until the New York day ended), with
            no coverage.

        Raises:
            errors.JosephError: If a seed cannot establish its price basis.
            ValueError: If the exchange calendar cannot align the seed range.
        """
        days: dict[int, market.Candle] = {}
        last: market.Candle | None = None
        events = self._events(
            instrument, ("dailyBars", "statuses", "trades"), tracker, 1.0
        )
        async with contextlib.aclosing(events):
            seed_epoch: int | None = None
            async for kind, payload in events:
                now = self._clock.now_ms()
                epoch = now // price_adjustments.REFRESH_MS
                if seed_epoch != epoch or kind == "reset":
                    try:
                        start = sessions.XNYS.floor(timeframe, now)
                        seed = await self._days(instrument, start, now + 1)
                        current_day = {
                            start: bar
                            for start, bar in days.items()
                            if stamps.ny_date(start) == stamps.ny_date(now)
                            and not bar.is_final
                        }
                        days = {bar.start_ms: bar for bar in seed.rows}
                        days.update(current_day)
                        seed_epoch = epoch
                    except (errors.JosephError, ValueError) as err:
                        _LOG.warning("alpaca seed failed: %s", err)
                        raise
                if kind == "msg" and payload.get("T") == "d":
                    update = bars.daily_bar(
                        payload,
                        instrument,
                        now,
                        delay_ms=self.config.delay_ms,
                        source=f"{constants.SOURCE}.ws",
                    )
                    if update is not None:
                        update = (await self._source.adjusted_prices([update]))[
                            0
                        ]
                        days[update.start_ms] = dataclasses.replace(
                            update, is_final=False
                        )
                if kind == "msg" and payload.get("T") == "t":
                    ts = stamps.rfc3339_ms(str(payload["t"]))
                    if sessions.XNYS.is_open(ts):
                        start = sessions.XNYS.floor(constants._D1, ts)
                        preview = tape.trade_preview(
                            payload,
                            instrument,
                            constants._D1,
                            days.get(start),
                            now,
                        )
                        if preview is not None:
                            days[start] = preview
                if not days:
                    continue
                if timeframe is constants._D1:
                    newest = days[max(days)]
                else:
                    finals = [b.end_ms for b in days.values() if b.is_final]
                    newest = session_bars.aggregate(
                        days.values(),
                        timeframe,
                        now_ms=now,
                        covered_to_ms=max(finals, default=0),
                    )[-1]
                if tape.changed_candle(last, newest):
                    last = newest
                    yield candle_rules.CandleCoverage((newest,))

    async def close(self) -> None:
        """Releases the shared source when every venue closed."""
        await self._source.close()
