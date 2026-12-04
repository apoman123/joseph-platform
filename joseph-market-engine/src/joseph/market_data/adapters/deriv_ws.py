# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Deriv public reference quotes over its market-data WebSocket.

Written from Deriv's API documentation (https://developers.deriv.com/):
``active_symbols`` lists the underlyings, ``ticks_history`` with
``style: candles`` returns OHLC history and, with ``subscribe: 1``, streams
``ohlc`` updates. Every call is a JSON request on the public, unauthenticated
WebSocket; responses echo the request's ``req_id``.

History and metadata requests share a small pool of reusable connections
(at most ``POOL_SIZE`` open at once); every live subscription has its own
connection. Deriv quotes are reference prices with no exchange volume:
every candle's volume is zero, and the capabilities say so. A quiet or
closed interval has no candle; an answered history window therefore proves
coverage instead of a gap. Synthetic indices are not real markets and are
not listed.

Canonical ids are spot ids of the Deriv symbol (``deriv:spot:frxEURGBP``).
"""

from __future__ import annotations

import asyncio
import contextlib
import dataclasses
import decimal
import json
from collections.abc import AsyncGenerator
from collections.abc import AsyncIterator
from collections.abc import Mapping
from typing import Any

import websockets

from joseph.domain import clock as clock_lib
from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import base
from joseph.market_data.adapters import ws
from joseph.market_data.domain import candles as candle_rules
from joseph.market_data.domain import capabilities
from joseph.market_data.domain import health

WS_URL = "wss://api.derivws.com/trading/v1/options/ws/public"
"""Public, unauthenticated market-data WebSocket."""
DOCS_URL = "https://developers.deriv.com/docs/data/ticks-history/"
"""Official API documentation."""
METADATA_SOURCE = "deriv.ws"
"""Provenance of instrument metadata (read over the WebSocket)."""
HISTORY_SOURCE = "deriv.history"
"""Provenance of candles answered by a history request."""
STREAM_SOURCE = "deriv.ws"
"""Provenance of candles pushed by a subscription."""
POOL_SIZE = 3
"""Most request connections open at once."""

_MAX_COUNT = 5000
"""Most candles one history request asks for."""
_MAX_PAGES = 4
"""Most history requests one fetch makes."""
_REPLY_TIMEOUT_S = 15.0
_INSTRUMENT_TTL_MS = 300_000
_PING = json.dumps({"ping": 1})
"""Keeps an idle subscription open (Deriv drops silent connections)."""
_MARKETS = {
    "forex": instruments.AssetClass.RWA,
    "commodities": instruments.AssetClass.RWA,
    "indices": instruments.AssetClass.RWA,
    "cryptocurrency": instruments.AssetClass.CRYPTO,
}
"""Listed Deriv markets and their asset class."""
_PAIR_PREFIXES = ("frx", "cry")
"""Symbol prefixes followed by a six-letter currency pair."""
_GRANULARITY = {
    timeframes.Timeframe.M1: 60,
    timeframes.Timeframe.M3: 180,
    timeframes.Timeframe.M5: 300,
    timeframes.Timeframe.M10: 600,
    timeframes.Timeframe.M15: 900,
    timeframes.Timeframe.M30: 1800,
    timeframes.Timeframe.H1: 3600,
    timeframes.Timeframe.H2: 7200,
    timeframes.Timeframe.H4: 14400,
    timeframes.Timeframe.H8: 28800,
    timeframes.Timeframe.D1: 86400,
}
"""Candle ``granularity`` seconds per timeframe."""


def decode(raw: str | bytes) -> Any:
    """Parses a Deriv frame with exact decimal prices.

    Args:
        raw: Frame text.

    Returns:
        Parsed JSON with floats as ``decimal.Decimal``.
    """
    return json.loads(raw, parse_float=decimal.Decimal)


def split_symbol(symbol: str, name: str) -> tuple[str, str]:
    """Derives base and quote of a Deriv underlying.

    Args:
        symbol: Deriv symbol (``frxEURGBP``).
        name: Display name (``EUR/GBP``).

    Returns:
        Base and quote; index points (``PTS``) quote a non-pair index.
    """
    if symbol.startswith(_PAIR_PREFIXES) and len(symbol) == 9:
        return symbol[3:6].upper(), symbol[6:].upper()
    if "/" in name:
        left, right = (part.strip() for part in name.split("/", 1))
        if len(left) == len(right) == 3 and (left + right).isalpha():
            return left.upper(), right.upper()
    return symbol.upper(), "PTS"


def parse_symbol(
    row: Mapping[str, Any], now_ms: int
) -> instruments.Instrument | None:
    """Converts one ``active_symbols`` entry.

    Accepts the current field names (``underlying_symbol``, ``pip_size``)
    and the earlier ones (``symbol``, ``pip``).

    Args:
        row: Entry.
        now_ms: Fetch time.

    Returns:
        Instrument, or ``None`` for markets that are not listed.
    """
    asset = _MARKETS.get(str(row.get("market")))
    if asset is None:
        return None
    symbol = str(row.get("underlying_symbol") or row["symbol"])
    name = str(
        row.get("underlying_symbol_name") or row.get("display_name") or symbol
    )
    base_coin, quote = split_symbol(symbol, name)
    pip = base.opt_dec(row.get("pip_size") or row.get("pip"))
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(
                instruments.Venue.DERIV, instruments.MarketType.SPOT, symbol
            ),
            canonical_base=base_coin,
            quote=quote,
            settlement=quote,
        ),
        display_symbol=name,
        tick_size=pip or decimal.Decimal("0.01"),
        lot_size=decimals.ONE,
        min_qty=decimals.ONE,
        contract_multiplier=decimals.ONE,
        linear=True,
        status=(
            instruments.InstrumentStatus.HALTED
            if row.get("is_trading_suspended")
            else instruments.InstrumentStatus.TRADING
        ),
        asset_class=asset,
        source=METADATA_SOURCE,
        as_of_ms=now_ms,
        name=name,
    )


@dataclasses.dataclass(slots=True)
class _Connection:
    """One open pooled connection.

    Attributes:
        socket: The WebSocket.
        stack: Exit stack that closes it.
        next_id: Next request id on this connection.
    """

    socket: ws.WsConnection
    stack: contextlib.AsyncExitStack
    next_id: int = 1


class RequestPool:
    """Bounded pool of reusable request/response connections."""

    def __init__(
        self, connect: ws.ConnectFn, url: str = WS_URL, size: int = POOL_SIZE
    ) -> None:
        """Initializes an empty pool.

        Args:
            connect: WebSocket connector.
            url: Endpoint.
            size: Most connections open at once.
        """
        self._connect = connect
        self._url = url
        self._slots = asyncio.Semaphore(size)
        self._idle: list[_Connection] = []
        self._closed = False

    async def request(self, payload: Mapping[str, Any]) -> Mapping[str, Any]:
        """Sends one request and waits for its response.

        Args:
            payload: Request fields (``req_id`` is assigned here).

        Returns:
            The response whose ``req_id`` matches.

        Raises:
            errors.VenueUnavailableError: If the pool is closed, the
                connection fails or no response arrives in time.
        """
        async with self._slots:
            if self._closed:
                raise errors.VenueUnavailableError("deriv pool is closed")
            connection = self._idle.pop() if self._idle else await self._open()
            healthy = False
            try:
                reply = await self._exchange(connection, payload)
                healthy = True
            except (OSError, websockets.WebSocketException) as err:
                raise errors.VenueUnavailableError(
                    f"deriv connection failed: {type(err).__name__}"
                ) from err
            except TimeoutError as err:
                raise errors.VenueUnavailableError(
                    "deriv did not answer in time"
                ) from err
            finally:
                if healthy and not self._closed:
                    self._idle.append(connection)
                else:
                    await connection.stack.aclose()
            return reply

    async def _open(self) -> _Connection:
        """Opens a new pooled connection.

        Returns:
            The connection.

        Raises:
            errors.VenueUnavailableError: If the connection cannot open.
        """
        stack = contextlib.AsyncExitStack()
        try:
            socket = await stack.enter_async_context(self._connect(self._url))
        except (OSError, TimeoutError, websockets.WebSocketException) as err:
            await stack.aclose()
            raise errors.VenueUnavailableError(
                f"deriv unreachable: {type(err).__name__}"
            ) from err
        return _Connection(socket, stack)

    async def _exchange(
        self, connection: _Connection, payload: Mapping[str, Any]
    ) -> Mapping[str, Any]:
        """Sends a request and skips unrelated frames until its answer.

        Args:
            connection: Open connection.
            payload: Request fields.

        Returns:
            The matching response.
        """
        req_id = connection.next_id
        connection.next_id += 1
        await connection.socket.send(json.dumps({**payload, "req_id": req_id}))
        async with asyncio.timeout(_REPLY_TIMEOUT_S):
            while True:
                reply = decode(await connection.socket.recv())
                if isinstance(reply, dict) and reply.get("req_id") == req_id:
                    return reply

    async def close(self) -> None:
        """Closes every idle connection; busy ones close when released."""
        self._closed = True
        idle, self._idle = self._idle, []
        for connection in idle:
            await connection.stack.aclose()


def check(reply: Mapping[str, Any]) -> Mapping[str, Any]:
    """Raises the error a Deriv response carries.

    Args:
        reply: Response.

    Returns:
        The response, when it carries no error.

    Raises:
        errors.NotFoundError: For an unknown symbol.
        errors.VenueUnavailableError: For any other error.
    """
    problem = reply.get("error")
    if not problem:
        return reply
    code = str(problem.get("code", ""))
    message = f"deriv {code}: {problem.get('message', '')}"
    if code == "InvalidSymbol":
        raise errors.NotFoundError(message)
    raise errors.VenueUnavailableError(message)


class DerivAdapter:
    """``MarketDataPort`` of Deriv's public reference quotes.

    Attributes:
        SPARSE_BARS: True: a quiet interval has no candle.
    """

    SPARSE_BARS = True

    def __init__(
        self,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = ws.default_connect,
        url: str = WS_URL,
    ) -> None:
        """Initializes the adapter without opening a connection.

        Args:
            clock: Time source.
            connect: WebSocket connector.
            url: Endpoint.
        """
        self._clock = clock
        self._connect = connect
        self._url = url
        self._pool = RequestPool(connect, url)
        self._instruments: dict[str, instruments.Instrument] = {}
        self._loaded_at_ms: int | None = None
        self._lock = asyncio.Lock()

    @property
    def venue(self) -> instruments.Venue:
        """The venue this adapter serves."""
        return instruments.Venue.DERIV

    def price_adjustment(
        self, timeframe: timeframes.Timeframe
    ) -> market.PriceAdjustment:
        """Reports raw prices (reference quotes have no corporate actions).

        Args:
            timeframe: Requested resolution.

        Returns:
            RAW.
        """
        del timeframe  # Unused.
        return market.PriceAdjustment.RAW

    def capabilities(self) -> capabilities.VenueCapabilities:
        """Returns what this adapter serves.

        Returns:
            Capabilities.
        """
        return capabilities.VenueCapabilities(
            venue=instruments.Venue.DERIV,
            display_name="Deriv",
            market_types=(instruments.MarketType.SPOT,),
            market_data=capabilities.MarketDataCapabilities(
                rest_history=True, native_ws_candles=True
            ),
            timeframes=tuple(_GRANULARITY),
            notes=(
                "Public reference quotes for FX, commodities, indices and "
                "crypto; no API key.",
                "Deriv reports no exchange volume: candle volume is zero.",
                "Quiet or closed intervals have no candle.",
                "History requests share a bounded pool of reusable "
                "WebSocket connections.",
            ),
            docs_url=DOCS_URL,
        )

    async def list_instruments(self) -> list[instruments.Instrument]:
        """Lists the listed underlyings, cached for five minutes.

        Returns:
            Instruments.
        """
        async with self._lock:
            now = self._clock.now_ms()
            if (
                self._loaded_at_ms is None
                or now - self._loaded_at_ms > _INSTRUMENT_TTL_MS
            ):
                reply = check(
                    await self._pool.request({"active_symbols": "brief"})
                )
                rows = [
                    parse_symbol(row, now)
                    for row in reply.get("active_symbols") or []
                ]
                self._instruments = {
                    row.instrument_id.venue_market_id: row
                    for row in rows
                    if row is not None
                }
                self._loaded_at_ms = now
            return list(self._instruments.values())

    async def _require(
        self, instrument: instruments.InstrumentId
    ) -> instruments.Instrument:
        """Resolves a listed Deriv instrument.

        Args:
            instrument: Canonical id.

        Returns:
            The instrument.

        Raises:
            errors.NotFoundError: If Deriv does not list it.
        """
        if not self._instruments:
            await self.list_instruments()
        found = self._instruments.get(instrument.venue_market_id)
        if found is None or found.instrument_id != instrument:
            raise errors.NotFoundError(f"unknown instrument {instrument}")
        return found

    def _require_timeframe(self, timeframe: timeframes.Timeframe) -> None:
        """Rejects resolutions Deriv does not serve.

        Args:
            timeframe: Requested resolution.

        Raises:
            errors.UnsupportedError: If unsupported.
        """
        if timeframe not in _GRANULARITY:
            raise errors.UnsupportedError(
                f"deriv does not provide {timeframe.value} candles"
            )

    def _candle(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        row: Mapping[str, Any],
        *,
        start_key: str,
        source: str,
        feed_state: quality.FeedState,
    ) -> market.Candle:
        """Builds a zero-volume candle from Deriv OHLC fields.

        Args:
            instrument: Instrument.
            timeframe: Resolution.
            row: ``candles`` entry or ``ohlc`` object.
            start_key: Field holding the bar start in seconds.
            source: Provenance label.
            feed_state: Provenance state.

        Returns:
            Candle; final once its interval has ended.
        """
        return base.make_candle(
            instrument_id=instrument,
            timeframe=timeframe,
            start_ms=int(row[start_key]) * 1000,
            open_=base.dec(row["open"]),
            high=base.dec(row["high"]),
            low=base.dec(row["low"]),
            close=base.dec(row["close"]),
            base_volume=decimals.ZERO,
            now_ms=self._clock.now_ms(),
            source=source,
            feed_state=feed_state,
        )

    async def fetch_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> candle_rules.CandleCoverage:
        """Fetches history candles with the spans Deriv answered.

        Args:
            instrument: Exact Deriv instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Candles and the closed spans whose every bar was answered.
        """
        self._require_timeframe(timeframe)
        await self._require(instrument)
        oldest = timeframe.floor(start_ms)
        if limit is not None:
            oldest = base.newest_window_start(
                timeframe, start_ms, end_ms, limit
            )
        granularity = _GRANULARITY[timeframe]
        rows: list[market.Candle] = []
        spans: list[candle_rules.Span] = []
        # Only closed bars can be proven; the open bar may still change.
        closed_end = min(end_ms, timeframe.floor(self._clock.now_ms()))
        cursor = end_ms
        # Each window holds at most _MAX_COUNT bars, so the answer is never
        # truncated and covers its whole window.
        reach = _MAX_COUNT * granularity * 1000
        for _ in range(_MAX_PAGES):
            if cursor <= oldest:
                break
            window_start = max(oldest, cursor - reach)
            reply = check(
                await self._pool.request(
                    {
                        "ticks_history": instrument.venue_market_id,
                        "style": "candles",
                        "granularity": granularity,
                        "start": window_start // 1000,
                        "end": str((cursor - 1) // 1000),
                        "count": _MAX_COUNT,
                    }
                )
            )
            rows.extend(
                self._candle(
                    instrument,
                    timeframe,
                    row,
                    start_key="epoch",
                    source=HISTORY_SOURCE,
                    feed_state=quality.FeedState.POLL,
                )
                for row in reply.get("candles") or []
            )
            if window_start < closed_end:
                spans.append((window_start, min(cursor, closed_end)))
            cursor = window_start
        complete = cursor <= oldest
        return base.candle_coverage(
            rows, start_ms, end_ms, limit, spans, complete=complete
        )

    async def fetch_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Candle]:
        """Fetches history candles.

        Args:
            instrument: Exact Deriv instrument.
            timeframe: Resolution.
            start_ms: Inclusive start, epoch milliseconds.
            end_ms: Exclusive end, epoch milliseconds.
            limit: Optional maximum bars (the newest are kept).

        Returns:
            Ascending candles.
        """
        coverage = await self.fetch_candle_coverage(
            instrument, timeframe, start_ms, end_ms, limit
        )
        return list(coverage.candles)

    async def fetch_snapshot(
        self, instrument: instruments.InstrumentId
    ) -> market.MarketSnapshot:
        """Reads the latest tick as a snapshot.

        Args:
            instrument: Exact Deriv instrument.

        Returns:
            Snapshot with the last quote only.

        Raises:
            errors.MissingDataError: If Deriv returns no tick.
        """
        await self._require(instrument)
        reply = check(
            await self._pool.request(
                {
                    "ticks_history": instrument.venue_market_id,
                    "style": "ticks",
                    "end": "latest",
                    "count": 1,
                }
            )
        )
        prices = (reply.get("history") or {}).get("prices") or []
        if not prices:
            raise errors.MissingDataError(f"deriv has no tick {instrument}")
        return market.MarketSnapshot(
            instrument_id=instrument,
            feed_state=quality.FeedState.POLL,
            source=HISTORY_SOURCE,
            as_of_ms=self._clock.now_ms(),
            last=base.dec(prices[-1]),
        )

    async def fetch_snapshots(self) -> list[market.MarketSnapshot]:
        """Rejects bulk snapshots.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always: Deriv has no bulk quote call.
        """
        raise errors.UnsupportedError("deriv has no bulk snapshots")

    async def fetch_order_book(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Rejects order-book reads.

        Args:
            instrument: Canonical id.
            depth: Requested levels.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always: reference quotes have no book.
        """
        del instrument, depth  # Unused.
        raise errors.UnsupportedError("deriv has no order book")

    async def fetch_open_interest(
        self, instrument: instruments.InstrumentId
    ) -> market.OpenInterest:
        """Rejects open-interest reads.

        Args:
            instrument: Canonical id.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always.
        """
        del instrument  # Unused.
        raise errors.UnsupportedError("deriv has no open interest")

    async def fetch_funding(
        self, instrument: instruments.InstrumentId
    ) -> market.Funding:
        """Rejects funding reads.

        Args:
            instrument: Canonical id.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always.
        """
        del instrument  # Unused.
        raise errors.UnsupportedError("deriv has no funding rate")

    def stream_candles(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncGenerator[market.Candle, None]:
        """Streams ``ohlc`` updates on a dedicated connection.

        Args:
            instrument: Exact Deriv instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Returns:
            Async iterator of live bars; closed bars are confirmed from
            history.
        """
        self._require_timeframe(timeframe)
        return self._stream(instrument, timeframe, tracker)

    def stream_candle_coverage(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[candle_rules.CandleCoverage]:
        """Streams candle updates without coverage claims.

        Args:
            instrument: Exact Deriv instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Returns:
            Async iterator of one-candle updates.
        """
        return _uncovered(self.stream_candles(instrument, timeframe, tracker))

    async def _stream(
        self,
        instrument: instruments.InstrumentId,
        timeframe: timeframes.Timeframe,
        tracker: health.FeedHealthTracker | None,
    ) -> AsyncGenerator[market.Candle, None]:
        """Runs the reconnecting subscription.

        Args:
            instrument: Exact Deriv instrument.
            timeframe: Resolution.
            tracker: Optional health tracker.

        Yields:
            Changed candles.
        """
        await self._require(instrument)
        granularity = _GRANULARITY[timeframe]

        def parse(raw: str | bytes, now_ms: int) -> list[market.Candle]:
            """Parses one subscription frame.

            Args:
                raw: Frame text.
                now_ms: Receipt time (the clock is read when building).

            Returns:
                The pushed bar; empty for history, pongs and other frames.

            Raises:
                ValueError: For an error frame (recorded and skipped).
            """
            del now_ms  # Unused.
            frame = decode(raw)
            if not isinstance(frame, dict):
                return []
            if frame.get("error"):
                raise ValueError(str(frame["error"].get("message")))
            ohlc = frame.get("ohlc")
            if not isinstance(ohlc, dict):
                return []
            return [
                self._candle(
                    instrument,
                    timeframe,
                    ohlc,
                    start_key="open_time",
                    source=STREAM_SOURCE,
                    feed_state=quality.FeedState.LIVE,
                )
            ]

        async def backfill(start_ms: int, end_ms: int) -> list[market.Candle]:
            """Reads missed or closed bars from history.

            Args:
                start_ms: Inclusive start.
                end_ms: Exclusive end.

            Returns:
                Candles.
            """
            return await self.fetch_candles(
                instrument, timeframe, start_ms, end_ms
            )

        subscribe = {
            "ticks_history": instrument.venue_market_id,
            "style": "candles",
            "granularity": granularity,
            "end": "latest",
            "count": 1,
            "subscribe": 1,
        }
        spec = ws.WsCandleSpec(
            url=self._url,
            subscribe=(json.dumps(subscribe),),
            parse=parse,
            timeframe=timeframe,
            venue_marks_final=False,
            ping_message=_PING,
            ping_interval_s=30.0,
        )
        stream = ws.stream_with_recovery(
            spec,
            backfill=backfill,
            clock=self._clock,
            connect=self._connect,
            tracker=tracker,
        )
        async with contextlib.aclosing(stream):
            async for candle in stream:
                yield candle

    def stream_trades(
        self,
        instrument: instruments.InstrumentId,
        tracker: health.FeedHealthTracker | None = None,
    ) -> AsyncIterator[market.Trade]:
        """Rejects trade streams.

        Args:
            instrument: Canonical id.
            tracker: Optional health tracker.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always: Deriv publishes no trades.
        """
        del instrument, tracker  # Unused.
        raise errors.UnsupportedError("deriv publishes no trades")

    async def fetch_trades(
        self,
        instrument: instruments.InstrumentId,
        start_ms: int,
        end_ms: int,
        limit: int | None = None,
    ) -> list[market.Trade]:
        """Rejects trade history.

        Args:
            instrument: Canonical id.
            start_ms: Inclusive start.
            end_ms: Exclusive end.
            limit: Optional maximum trades.

        Returns:
            Never returns.

        Raises:
            errors.UnsupportedError: Always: Deriv publishes no trades.
        """
        del instrument, start_ms, end_ms, limit  # Unused.
        raise errors.UnsupportedError("deriv publishes no trades")

    async def close(self) -> None:
        """Closes the pooled connections."""
        await self._pool.close()


async def _uncovered(
    candles: AsyncIterator[market.Candle],
) -> AsyncGenerator[candle_rules.CandleCoverage, None]:
    """Wraps a candle stream as updates that prove no coverage.

    Args:
        candles: Candle stream.

    Yields:
        One update per candle.
    """
    try:
        async for candle in candles:
            yield candle_rules.CandleCoverage((candle,))
    finally:
        close = getattr(candles, "aclose", None)
        if close is not None:
            await close()
