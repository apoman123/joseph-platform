# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared Alpaca REST state: clients, paging, listings, budgets.

``AlpacaSource`` owns the one API key, the data and directory
HTTP clients, the shared stream connection and the
closing-print and heatmap budgets; the US exchange adapters
share one instance.
"""

from __future__ import annotations

import asyncio
import collections
import dataclasses
import decimal
import itertools
import logging
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.market_data.adapters import alpaca
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.alpaca import bars
from joseph.market_data.adapters.alpaca import constants
from joseph.market_data.adapters.alpaca import credentials
from joseph.market_data.adapters.alpaca import directory
from joseph.market_data.adapters.alpaca import stamps
from joseph.market_data.adapters.alpaca import stream
from joseph.market_data.adapters.alpaca import tape
from joseph.market_data.domain import price_adjustments
from joseph.market_data.domain import us_trade_bars

_LOG = logging.getLogger(__name__)


class RequestBudget:
    """Requests allowed per rolling minute (a hard cap, never a wait).

    Attributes:
        per_minute: Requests allowed in any 60 s.
    """

    def __init__(self, clock: clock_lib.Clock, per_minute: int) -> None:
        """Initializes an unused budget.

        Args:
            clock: Time source.
            per_minute: Requests allowed in any 60 s.
        """
        self.per_minute = per_minute
        self._clock = clock
        self._sent: collections.deque[int] = collections.deque()

    def take(self) -> bool:
        """Spends one request if the last minute leaves room.

        Returns:
            True when the request may be sent.
        """
        now = self._clock.now_ms()
        while self._sent and self._sent[0] <= now - 60_000:
            self._sent.popleft()
        if len(self._sent) >= self.per_minute:
            return False
        self._sent.append(now)
        return True


class AlpacaSource:  # noqa: DOC302 - Document constructor mutation.
    """State shared by the US exchange adapters (one key, one budget).

    Attributes:
        config: Credentials and feed.
        data: Client for ``DATA_URL``.
        directory_http: Client for ``SYMDIR_URL``.
        clock: Time source.
        stream: The shared stream connection.
        closing_budget: Budget of closing-window requests.
        heatmap_budget: Budget of multi-symbol heatmap bar requests.
        _normalizer: Source-local daily price-factor cache for historical tape.
    """

    def __init__(  # noqa: DOC303 - Document None after mutation.
        self,
        config: credentials.AlpacaConfig,
        data_http: http.VenueHttp,
        directory_http: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
    ) -> None:
        """Initializes the source.

        Args:
            config: Credentials and feed.
            data_http: Client for ``DATA_URL`` (200 requests/min budget).
            directory_http: Client for ``SYMDIR_URL``.
            clock: Time source.
            connect: WebSocket connector.

        Returns:
            None; clients, stream and daily-factor cache are initialized.
        """
        self.config = config
        self.data = data_http
        self.directory_http = directory_http
        self.clock = clock
        self.stream = stream.AlpacaStream(config, clock, connect)
        self.closing_budget = RequestBudget(
            clock, constants.CLOSING_REQUESTS_PER_MINUTE
        )
        self.heatmap_budget = RequestBudget(
            clock, constants.HEATMAP_REQUESTS_PER_MINUTE
        )
        self._closing: dict[
            tuple[str, int], tuple[us_trade_bars.TapeTrade, ...]
        ] = {}
        self._directory: dict[
            instruments.Venue, list[instruments.Instrument]
        ] = {}
        self._directory_ms: int | None = None
        self._lock = asyncio.Lock()
        self._normalizer = price_adjustments.DailyPriceNormalizer(clock)
        self._users = 0

    async def daily_price_factors(
        self, instrument: instruments.InstrumentId, start_ms: int, end_ms: int
    ) -> Mapping[int, decimal.Decimal]:
        """Reads matching raw and split-adjusted daily bars from the same feed.

        Args:
            instrument: Exact Alpaca stock or ETF identity.
            start_ms: Inclusive UTC session start requiring a factor.
            end_ms: Exclusive UTC session end requiring a factor.

        Returns:
            Session start milliseconds mapped to split price factors.

        Raises:
            errors.VenueUnavailableError: If paired daily evidence disagrees.
        """
        paired = []
        for adjustment in ("raw", "split"):
            rows = await self.paged(
                f"/v2/stocks/{instrument.venue_market_id}/bars",
                {
                    "timeframe": "1Day",
                    "start": stamps.ny_date(start_ms).isoformat(),
                    "end": stamps.rfc3339(end_ms - 1),
                    "adjustment": adjustment,
                    "feed": self.config.rest_feed,
                    "limit": constants._PAGE_LIMIT,
                    "sort": "asc",
                },
                "bars",
            )
            parsed = []
            for row in rows:
                bar = bars.daily_bar(
                    row,
                    instrument,
                    self.clock.now_ms(),
                    delay_ms=self.config.delay_ms,
                    source=constants.SOURCE,
                )
                if bar is not None:
                    parsed.append(bar)
            paired.append(parsed)
        return price_adjustments.daily_factors(*paired)

    async def adjusted_prices(
        self, bars: Sequence[market.Candle]
    ) -> list[market.Candle]:
        """Normalizes constituents to Alpaca's split-adjusted OHLCV basis.

        Args:
            bars: Raw constituents of one instrument, before aggregation.

        Returns:
            Split-normalized candles, with shares inverse-scaled to match REST
            bars. Current-session values and public tape endpoints stay native.

        Raises:
            errors.VenueUnavailableError: When historical adjustment evidence
                is missing. Raw trades and order prices are never modified.
        """
        if not bars:
            return []

        async def load(start: int, end: int) -> Mapping[int, decimal.Decimal]:
            """Loads daily evidence for this constituent series.

            Args:
                start: Inclusive UTC session start, milliseconds.
                end: Exclusive UTC session end, milliseconds.

            Returns:
                Confirmed daily split ratios.
            """
            return await self.daily_price_factors(
                bars[0].instrument_id, start, end
            )

        return await self._normalizer.adjust(bars, load, split_volume=True)

    async def adjusted_closing_prices(
        self,
        instrument: instruments.InstrumentId,
        prints: Mapping[int, tuple[us_trade_bars.TapeTrade, ...]],
    ) -> dict[int, tuple[us_trade_bars.TapeTrade, ...]]:
        """Matches closing prints to split-adjusted REST prices and shares.

        Args:
            instrument: Exact stock/ETF identity.
            prints: Session close UTC milliseconds mapped to native tape trades.

        Returns:
            Copies with prices scaled by the split ratio and shares scaled by
            its inverse, matching REST bars. The raw cached tape is unchanged.

        Raises:
            errors.VenueUnavailableError: If past-session evidence is missing.
        """
        if not any(prints.values()):
            return dict(prints)

        async def load(start: int, end: int) -> Mapping[int, decimal.Decimal]:
            """Loads confirmed factors for sessions containing closing prints.

            Args:
                start: Inclusive UTC session start, milliseconds.
                end: Exclusive UTC session end, milliseconds.

            Returns:
                Confirmed daily split ratios.
            """
            return await self.daily_price_factors(instrument, start, end)

        starts = {
            sessions.XNYS.floor(constants._D1, close - 1)
            for close, trades in prints.items()
            if trades
        }
        ratios = await self._normalizer.ratios(instrument, starts, load)
        return {
            close: tuple(
                dataclasses.replace(
                    trade,
                    price=trade.price
                    * ratios[sessions.XNYS.floor(constants._D1, close - 1)],
                    size=trade.size
                    / ratios[sessions.XNYS.floor(constants._D1, close - 1)],
                )
                for trade in trades
            )
            for close, trades in prints.items()
        }

    def acquire(self) -> None:
        """Registers one more adapter using the source."""
        self._users += 1

    async def listings(
        self, venue: instruments.Venue
    ) -> list[instruments.Instrument]:
        """Returns the directory listings of a venue (cached 6 hours).

        Args:
            venue: ``nasdaq``, ``nyse`` or ``cboe``.

        Returns:
            Instruments.
        """
        async with self._lock:
            now = self.clock.now_ms()
            if (
                self._directory_ms is None
                or now - self._directory_ms > 6 * 3_600_000
            ):
                nasdaq_text, other_text = await asyncio.gather(
                    self.directory_http.get_text(directory.NASDAQ_LISTED),
                    self.directory_http.get_text(directory.OTHER_LISTED),
                )
                self._directory = directory.parse_directory(
                    nasdaq_text, other_text, now
                )
                self._directory_ms = now
            return list(self._directory.get(venue, []))

    def require_keys(self, venue: instruments.Venue) -> None:
        """Fails clearly when no Alpaca key is configured.

        Args:
            venue: Requesting venue.

        Raises:
            errors.VenueUnavailableError: Without credentials.
        """
        if not self.config.configured:
            raise errors.VenueUnavailableError(
                f"{venue.value} market data comes from Alpaca: configure "
                "Alpaca keys (JOSEPH_ALPACA_KEY_ID and "
                "JOSEPH_ALPACA_SECRET_KEY)",
                retryable=False,
            )

    async def get(self, path: str, params: dict[str, Any]) -> Any:
        """Sends an authenticated data request.

        Args:
            path: Path under ``DATA_URL``.
            params: Query parameters.

        Returns:
            Parsed JSON.

        Raises:
            errors.VenueUnavailableError: With a key hint on HTTP 401/403.
        """
        try:
            return await self.data.get(
                path, params, headers=self.config.headers()
            )
        except http.HttpStatusError as err:
            if err.status_code in (401, 403):
                raise errors.VenueUnavailableError(
                    f"alpaca rejected {path} with HTTP {err.status_code}: "
                    "check the Alpaca keys and that the subscription covers "
                    f"feed {self.config.feed.value}",
                    retryable=False,
                ) from err
            raise

    async def pages(
        self,
        path: str,
        params: dict[str, Any],
        key: str,
        max_pages: int | None = None,
    ) -> tuple[list[Mapping[str, Any]], bool]:
        """Follows ``next_page_token`` up to ``MAX_PAGES``.

        Args:
            path: Path.
            params: Query parameters.
            key: Result array (``bars``, ``trades``, ``quotes``).
            max_pages: Page cap (``MAX_PAGES`` when omitted).

        Returns:
            Rows of every page read (oldest first with ``sort=asc``) and
            whether the last page was reached (False when the page cap
            cut the range short).
        """
        rows: list[Mapping[str, Any]] = []
        token: str | None = None
        for _ in range(alpaca.MAX_PAGES if max_pages is None else max_pages):
            query = dict(params)
            if token:
                query["page_token"] = token
            payload = await self.get(path, query)
            rows.extend(payload.get(key) or [])
            token = payload.get("next_page_token")
            if not token:
                return rows, True
        return rows, False

    async def concurrent_pages(
        self,
        path: str,
        params: dict[str, Any],
        key: str,
        start_ms: int,
        stop_ms: int,
    ) -> tuple[list[Mapping[str, Any]], bool]:
        """Reads ``[start_ms, stop_ms)`` like ``pages``, later pages at once.

        The first page is read as usual. When more follow, the time it
        spanned sizes the rest: the remainder is split at minute boundaries
        into ranges of about one page each, which are read concurrently
        (within the rate limit) instead of one ``next_page_token`` after
        another. Rows have one timestamp per bar, so the ranges hold exactly
        the bars of the whole range. At most ``MAX_PAGES`` pages are read
        in total; as with ``pages`` the oldest rows are kept when the cap
        cuts the range short.

        Args:
            path: Path.
            params: Query parameters without ``start``/``end``.
            key: Result array (``bars``).
            start_ms: Inclusive start, epoch milliseconds.
            stop_ms: Exclusive end, epoch milliseconds.

        Returns:
            Rows oldest first and whether every page was read.
        """
        payload = await self.get(
            path,
            {
                **params,
                "start": stamps.rfc3339(start_ms),
                "end": stamps.rfc3339(stop_ms - 1),
            },
        )
        rows: list[Mapping[str, Any]] = list(payload.get(key) or [])
        if not payload.get("next_page_token") or not rows:
            return rows, not payload.get("next_page_token")
        resume = stamps.rfc3339_ms(str(rows[-1]["t"])) + 1
        # Ranges of about 4/5 of the first page's span, each allowed two
        # pages, so uneven density rarely truncates one; a longer remainder
        # is left to the caller's next round (``complete`` is then False).
        width = max(60_000, (resume - start_ms) * 4 // 5 // 60_000 * 60_000)
        budget = alpaca.MAX_PAGES - 1
        count = min(budget // 2, -(-(stop_ms - resume) // width))
        bounds = [resume + i * width for i in range(count)]
        bounds = [b - b % 60_000 if i else b for i, b in enumerate(bounds)]
        last = min(stop_ms, resume + count * width)
        last = last if last == stop_ms else last - last % 60_000
        bounds.append(last)
        per_range = max(1, budget // count) if count else 1
        results = await asyncio.gather(
            *(
                self.pages(
                    path,
                    {
                        **params,
                        "start": stamps.rfc3339(low),
                        "end": stamps.rfc3339(high - 1),
                    },
                    key,
                    per_range,
                )
                for low, high in itertools.pairwise(bounds)
                if low < high
            )
        )
        for chunk, complete in results:
            rows.extend(chunk)
            if not complete:
                return rows, False
        return rows, last == stop_ms

    async def paged(
        self, path: str, params: dict[str, Any], key: str
    ) -> list[Mapping[str, Any]]:
        """Follows ``next_page_token`` like ``pages``, without the flag.

        Args:
            path: Path.
            params: Query parameters.
            key: Result array (``bars``, ``trades``, ``quotes``).

        Returns:
            Rows of every page read (at most ``MAX_PAGES``).
        """
        rows, _ = await self.pages(path, params, key)
        return rows

    async def closing_prints(
        self, symbol: str, closes: Iterable[int], max_requests: int
    ) -> dict[int, tuple[us_trade_bars.TapeTrade, ...]]:
        """Returns the closing prints of sessions, read once and cached.

        Each uncached session costs one request for the trades of its
        closing window (``[close, close + 60 s)``, up to 10,000 trades,
        oldest first). Sessions are chosen newest first while
        ``max_requests`` and the shared per-minute budget allow, and their
        windows are read concurrently (within the rate limit); a failed
        request leaves its session unknown.

        Args:
            symbol: Alpaca symbol.
            closes: Closes of sessions whose closing window has passed.
            max_requests: Requests this call may send.

        Returns:
            Prints per known close (empty when the session printed none);
            closes left unread are absent.
        """
        known: dict[int, tuple[us_trade_bars.TapeTrade, ...]] = {}
        wanted: list[int] = []
        for close in sorted(set(closes), reverse=True):
            cached = self._closing.get((symbol, close))
            if cached is not None:
                known[close] = cached
            elif len(wanted) < max_requests and self.closing_budget.take():
                wanted.append(close)
        read = await asyncio.gather(
            *(self._closing_window(symbol, close) for close in wanted)
        )
        for close, prints in zip(wanted, read, strict=True):
            if prints is None:
                continue
            if len(self._closing) >= constants._CLOSING_CACHE_SESSIONS:
                del self._closing[next(iter(self._closing))]
            self._closing[(symbol, close)] = prints
            known[close] = prints
        return known

    async def _closing_window(
        self, symbol: str, close: int
    ) -> tuple[us_trade_bars.TapeTrade, ...] | None:
        """Reads one session's closing prints.

        Args:
            symbol: Alpaca symbol.
            close: Session close, epoch milliseconds.

        Returns:
            The closing prints, or None when the request failed.
        """
        try:
            payload = await self.get(
                f"/v2/stocks/{symbol}/trades",
                {
                    "feed": self.config.rest_feed,
                    "limit": constants._PAGE_LIMIT,
                    "sort": "asc",
                    "start": stamps.rfc3339(close),
                    "end": stamps.rfc3339(
                        close + us_trade_bars.CLOSING_WINDOW_MS - 1
                    ),
                },
            )
        except errors.JosephError as err:
            _LOG.warning(
                "alpaca closing prints of %s unavailable: %s",
                symbol,
                err.message,
            )
            return None
        # ``u`` marks a trade update (canceled or corrected print).
        trades = [
            tape.parse_trade(row, market.AggressorSide.UNKNOWN)
            for row in payload.get("trades") or ()
            if not row.get("u")
        ]
        return us_trade_bars.closing_prints(trades, close)

    async def close(self) -> None:
        """Closes shared resources once every adapter closed."""
        self._users -= 1
        if self._users <= 0:
            await self.stream.close()
            await self.data.close()
            await self.directory_http.close()
