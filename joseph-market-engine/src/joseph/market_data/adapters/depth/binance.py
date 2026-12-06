# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Binance spot and USD-M perpetual L2 order books.

Mirrors the Rust ``binance_book`` module. The live book follows Binance's
documented procedure: open the ``{symbol}@depth@100ms`` diff stream, buffer
its first event, fetch a REST snapshot no older than that event (up to three
tries 250 ms apart), then apply the snapshot, the buffered event and later
events under the spot rule (``U`` bridges the book ID) or the USD-M rule
(the first event straddles the snapshot, then ``pu`` chains). USD-M depth
streams are served from the ``/public`` WebSocket path. The spot book is
served although the Python candle adapter lists perpetuals only.

* https://developers.binance.com/docs/binance-spot-api-docs/web-socket-streams#how-to-manage-a-local-order-book-correctly
* https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/How-to-manage-a-local-order-book-correctly
"""

from __future__ import annotations

import asyncio
import re
from collections.abc import AsyncIterator
from typing import Any

import websockets

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.depth import common
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

SPOT_REST_URL = "https://data-api.binance.vision"
"""HTTP origin serving the spot ``/api/v3/depth`` path."""
SPOT_WS_URL = "wss://data-stream.binance.vision/ws"
"""Raw-stream WebSocket base for spot."""
PERP_REST_URL = "https://fapi.binance.com"
"""HTTP origin serving the USD-M ``/fapi/v1/depth`` path."""
PERP_WS_URL = "wss://fstream.binance.com/public/ws"
"""Raw-stream WebSocket base for USD-M depth."""
LIVE_DEPTH = 1_000
"""Levels requested for the snapshot that seeds a live book."""
PERP_LIMITS = (5, 10, 20, 50, 100, 500, 1_000)
"""``limit`` values that ``/fapi/v1/depth`` accepts."""
SNAPSHOT_TRIES = 3
"""Snapshot attempts before a live book gives up on a lagging snapshot."""
SNAPSHOT_RETRY_S = 0.25
"""Delay between snapshot attempts."""
IDLE_S = 60.0
"""Longest silence tolerated; venue pings count as traffic."""
REST_SOURCE = "binance.rest"
WS_SOURCE = "binance.ws"
_INVALID_SYMBOL = -1121
_SYMBOL = re.compile(r"[A-Z0-9_]*")


def perpetual(instrument: instruments.InstrumentId) -> bool:
    """Returns whether ``instrument`` is a perpetual after checking it.

    Args:
        instrument: Binance spot or perpetual ID with an uppercase native
            symbol of at most 32 letters, digits or underscores.

    Returns:
        True for a perpetual, False for spot.

    Raises:
        errors.ValidationFailedError: For any other instrument.
    """
    if instrument.venue is not instruments.Venue.BINANCE or (
        instrument.market_type
        not in (instruments.MarketType.SPOT, instruments.MarketType.PERP)
    ):
        raise errors.ValidationFailedError("invalid Binance market ID")
    symbol = instrument.venue_market_id
    if len(symbol) > 32 or not _SYMBOL.fullmatch(symbol):
        raise errors.ValidationFailedError("invalid Binance symbol")
    return instrument.market_type is instruments.MarketType.PERP


def _u64(value: object) -> int:
    """Returns a JSON unsigned 64-bit integer.

    Args:
        value: Parsed JSON value.

    Returns:
        Integer.

    Raises:
        errors.VenueUnavailableError: For anything else.
    """
    if isinstance(value, bool) or not isinstance(value, int):
        raise common.unavailable()
    if not 0 <= value < 2**64:
        raise common.unavailable()
    return value


def _optional_u64(value: object) -> int | None:
    """Returns an optional JSON unsigned integer (``null`` is ``None``).

    Args:
        value: Parsed JSON value or ``None``.

    Returns:
        Integer or ``None``.
    """
    return None if value is None else _u64(value)


def _check_pairs(rows: object) -> list[list[str]]:
    """Checks that ``rows`` is a list of ``[price, quantity]`` string pairs.

    Args:
        rows: Parsed JSON value.

    Returns:
        The rows.

    Raises:
        errors.VenueUnavailableError: For anything but string pairs.
    """
    if not isinstance(rows, list) or not all(
        isinstance(row, list)
        and len(row) == 2
        and all(isinstance(item, str) for item in row)
        for row in rows
    ):
        raise common.unavailable()
    return rows


def _pairs(rows: object) -> tuple[local_book.Level, ...]:
    """Parses ``[price, quantity]`` string pairs.

    Args:
        rows: Parsed JSON value.

    Returns:
        Levels.
    """
    return common.text_levels(_check_pairs(rows))


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a spot or USD-M depth reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.

    Returns:
        Snapshot with ``lastUpdateId`` and the USD-M transaction time.

    Raises:
        errors.JosephError: An invalid symbol (validation) or another
            failure or malformed level (unavailable).
    """
    if status != 200:
        try:
            reply = common.loads(body)
        except errors.JosephError:
            reply = None
        code = reply.get("code") if isinstance(reply, dict) else None
        if code == _INVALID_SYMBOL and not isinstance(code, bool):
            raise common.invalid()
        raise common.unavailable("binance rejected the order book request")
    reply = common.loads(body)
    if not isinstance(reply, dict):
        raise common.unavailable()
    if "lastUpdateId" not in reply:
        raise common.unavailable()
    sequence = _u64(reply["lastUpdateId"])
    transaction_ms = _optional_u64(reply.get("T"))
    return local_book.BookSnapshot(
        bids=_pairs(reply.get("bids")),
        asks=_pairs(reply.get("asks")),
        sequence=sequence,
        venue_ts_ms=(
            received_at_ms if transaction_ms is None else transaction_ms
        ),
        received_at_ms=received_at_ms,
    )


def parse_frame(
    raw: str, symbol: str, perp: bool, received_at_ms: int
) -> local_book.BookDelta | None:
    """Parses one raw-stream event of ``symbol`` into an increment.

    Args:
        raw: Frame text.
        symbol: Native symbol.
        perp: Whether USD-M events (which must carry ``pu``) are expected.
        received_at_ms: Receipt time.

    Returns:
        Increment, or ``None`` for replies, other events and symbols.

    Raises:
        errors.VenueUnavailableError: For an error or malformed event.
    """
    value = common.loads(raw)
    if isinstance(value, dict) and "code" in value:
        raise common.unavailable("binance rejected the depth stream")
    if not isinstance(value, dict) or value.get("e") != "depthUpdate":
        return None
    event: dict[str, Any] = value
    for key in ("E", "s", "U", "u", "b", "a"):
        if key not in event:
            raise common.unavailable()
    if not isinstance(event["s"], str):
        raise common.unavailable()
    event_ms = _u64(event["E"])
    transaction_ms = _optional_u64(event.get("T"))
    first, last = _u64(event["U"]), _u64(event["u"])
    prev = _optional_u64(event.get("pu"))
    bids, asks = _check_pairs(event["b"]), _check_pairs(event["a"])
    if event["s"] != symbol:
        return None
    if perp and prev is None:
        raise common.unavailable("USD-M depth event without pu")
    return local_book.BookDelta(
        first=first,
        last=last,
        prev=prev,
        bids=common.text_levels(bids),
        asks=common.text_levels(asks),
        venue_ts_ms=event_ms if transaction_ms is None else transaction_ms,
        received_at_ms=received_at_ms,
    )


class Decoder:
    """Decodes the diff events of one symbol."""

    def __init__(self, symbol: str, perp: bool) -> None:
        """Initializes the decoder.

        Args:
            symbol: Native symbol.
            perp: Whether the stream is a USD-M stream.
        """
        self._symbol = symbol
        self._perp = perp

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts one diff event into an increment.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            The increment, or nothing.
        """
        delta = parse_frame(raw, self._symbol, self._perp, received_at_ms)
        return [] if delta is None else [delta]


class BinanceBookFeed(common.WsBookFeed):
    """Binance books from depth snapshots and diff streams."""

    def __init__(
        self,
        spot_rest: http.VenueHttp,
        perp_rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        *,
        spot_ws: str = SPOT_WS_URL,
        perp_ws: str = PERP_WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            spot_rest: HTTP client of the spot REST origin.
            perp_rest: HTTP client of the USD-M REST origin.
            clock: UTC receipt clock.
            connect: WebSocket connector.
            spot_ws: Spot raw-stream WebSocket base.
            perp_ws: USD-M raw-stream WebSocket base.
        """
        super().__init__(clock, connect)
        self._spot_rest = spot_rest
        self._perp_rest = perp_rest
        self._spot_ws = spot_ws
        self._perp_ws = perp_ws

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot books bridged and USD-M books chained.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        perp = perpetual(instrument)
        return order_books.BookCapabilities(
            rule=(
                local_book.SequenceRule.CHAINED
                if perp
                else local_book.SequenceRule.BRIDGED
            ),
            live_depth=LIVE_DEPTH,
            snapshot_depth=local_book.MAX_DEPTH,
            live_source=WS_SOURCE,
        )

    async def _depth(
        self, symbol: str, perp: bool, limit: int
    ) -> local_book.BookSnapshot:
        """Fetches a depth snapshot.

        Args:
            symbol: Native symbol.
            perp: Whether to use the USD-M endpoint.
            limit: Levels per side.

        Returns:
            Snapshot.
        """
        rest, path = (
            (self._perp_rest, "/fapi/v1/depth")
            if perp
            else (self._spot_rest, "/api/v3/depth")
        )
        status, body = await rest.get_reply(
            path, {"symbol": symbol, "limit": limit}
        )
        return parse_snapshot(status, body, self._clock.now_ms())

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the REST book.

        USD-M limits round up to an accepted value; spot asks for ``depth``.

        Args:
            instrument: Instrument.
            depth: Levels per side.

        Returns:
            Order book.
        """
        perp = perpetual(instrument)
        limit = (
            next((value for value in PERP_LIMITS if value >= depth), 1_000)
            if perp
            else depth
        )
        snapshot = await self._depth(instrument.venue_market_id, perp, limit)
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the diff stream of ``instrument`` (no subscription).

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        base = self._perp_ws if perpetual(instrument) else self._spot_ws
        symbol = instrument.venue_market_id.lower()
        return common.Channel(
            url=f"{base.rstrip('/')}/{symbol}@depth@100ms",
            subscribe=(),
            keepalive=None,
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder of ``instrument``'s diff events.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        return Decoder(instrument.venue_market_id, perpetual(instrument))

    async def connect(
        self, instrument: instruments.InstrumentId
    ) -> AsyncIterator[local_book.BookUpdate]:
        """Opens the diff stream and seeds it with a REST snapshot.

        Args:
            instrument: Instrument.

        Yields:
            The snapshot, the first buffered event and later events.

        Raises:
            errors.VenueUnavailableError: When the stream ends, goes silent
                or the snapshot stays older than the first event.
        """
        perp = perpetual(instrument)
        symbol = instrument.venue_market_id
        channel = await self._channel(instrument)
        decoder = await self._decoder(instrument)
        try:
            async with self._connect(channel.url) as connection:

                async def deltas() -> AsyncIterator[local_book.BookDelta]:
                    """Yields the diff events of the connection.

                    Yields:
                        Increments, in arrival order.

                    Raises:
                        errors.VenueUnavailableError: When the venue goes
                            silent.
                    """
                    while True:
                        try:
                            raw = await asyncio.wait_for(
                                connection.recv(), channel.idle_s
                            )
                        except TimeoutError as err:
                            raise common.unavailable(
                                "order book went silent"
                            ) from err
                        if isinstance(raw, bytes):
                            continue
                        for update in decoder.frame(raw, self._clock.now_ms()):
                            if isinstance(update, local_book.BookDelta):
                                yield update

                events = deltas()
                first = await anext(events)
                snapshot = await self._depth(symbol, perp, LIVE_DEPTH)
                for _ in range(1, SNAPSHOT_TRIES):
                    if (
                        snapshot.sequence is not None
                        and snapshot.sequence >= first.first
                    ):
                        break
                    await asyncio.sleep(SNAPSHOT_RETRY_S)
                    snapshot = await self._depth(symbol, perp, LIVE_DEPTH)
                if snapshot.sequence is None or snapshot.sequence < first.first:
                    raise common.unavailable("depth snapshot lags the stream")
                yield snapshot
                yield first
                async for delta in events:
                    yield delta
        except websockets.ConnectionClosed as err:
            raise common.unavailable("order book connection closed") from err
        except websockets.InvalidStatus as err:
            if err.response.status_code in (418, 429):
                raise common.rate_limited("binance") from err
            raise common.unavailable("order book connection refused") from err
