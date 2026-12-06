# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""MEXC USDT perpetual L2 order books.

Mirrors the Rust ``mexc_book`` module. The futures ``sub.depth`` channel
pushes increments only, each covering versions ``begin..=end``, so the live
book follows MEXC's documented procedure: buffer the first push, fetch
``GET /api/v1/contract/depth/{symbol}`` until its ``version`` reaches the
push, then apply the pushes under the bridged rule (pushes ending at or
before the version are old; a push starting after the version plus one is a
gap). Quantities are contracts and are converted to base units with the
contract's ``contractSize``.

* https://www.mexc.com/api-docs/futures/websocket-api
* https://www.mexc.com/api-docs/futures/websocket-api/incremental-order-book-maintenance-mechanism
"""

from __future__ import annotations

import asyncio
import decimal
import json
import re
from collections.abc import AsyncGenerator
from collections.abc import AsyncIterator
from collections.abc import Sequence
from typing import Any
from typing import cast

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.depth import common
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

REST_URL = "https://contract.mexc.com"
"""Public futures REST origin."""
WS_URL = "wss://contract.mexc.com/edge"
"""Futures WebSocket URL with JSON pushes."""
LIVE_DEPTH = 1_000
"""Levels per side requested for the snapshot that seeds a live book."""
SNAPSHOT_DEPTH = 1_000
"""Most levels per side one REST request returns."""
PING = '{"method":"ping"}'
"""Application heartbeat; MEXC closes a connection without pings."""
PING_EVERY_S = 15.0
"""Period between heartbeats."""
IDLE_S = 60.0
"""Longest silence tolerated."""
SNAPSHOT_TRIES = 3
"""Snapshot attempts before a live book gives up on a lagging snapshot."""
SNAPSHOT_RETRY_S = 0.25
"""Delay between snapshot attempts."""
REST_SOURCE = "mexc.rest"
WS_SOURCE = "mexc.ws"
_TOO_FREQUENT = 510
_UNKNOWN_CONTRACT = frozenset({1001, 1002})
_PERPETUAL = 1
_PART = re.compile(r"[A-Z0-9]+")


def symbol(instrument: instruments.InstrumentId) -> str:
    """Returns the native contract symbol, such as ``BTC_USDT``.

    Args:
        instrument: Instrument.

    Returns:
        Native symbol.

    Raises:
        errors.ValidationFailedError: For anything but a MEXC perpetual.
    """
    native = instrument.venue_market_id
    base, sep, quote = native.partition("_")
    if (
        instrument.venue is instruments.Venue.MEXC
        and instrument.market_type is instruments.MarketType.PERP
        and sep
        and len(native) <= 32
        and _PART.fullmatch(base)
        and _PART.fullmatch(quote)
    ):
        return native
    raise errors.ValidationFailedError("invalid MEXC contract ID")


def _int(value: object) -> int | None:
    """Returns a JSON integer, else ``None``.

    Args:
        value: JSON value.

    Returns:
        Integer or ``None``.
    """
    if isinstance(value, int) and not isinstance(value, bool):
        return value
    return None


def _uint(value: object) -> int:
    """Returns a nonnegative JSON integer.

    Args:
        value: JSON value.

    Returns:
        Integer.

    Raises:
        errors.VenueUnavailableError: For anything else.
    """
    number = _int(value)
    if number is None or number < 0:
        raise common.unavailable()
    return number


def _reply_data(status: int, body: str) -> object:
    """Returns the data of a contract API reply.

    Args:
        status: HTTP status.
        body: Response text.

    Returns:
        The ``data`` member.

    Raises:
        errors.JosephError: Code 510 (throttle), 1001 or 1002 (unknown
            contract, validation) and other failures.
    """
    reply = common.loads(body)
    if not isinstance(reply, dict):
        raise common.unavailable()
    code = _int(reply.get("code"))
    if code == 0 and reply.get("success") is True and status == 200:
        return reply.get("data")
    if code == _TOO_FREQUENT:
        raise common.rate_limited("mexc")
    if code in _UNKNOWN_CONTRACT:
        raise common.invalid()
    raise common.unavailable("mexc rejected the order book request")


def parse_contract_size(status: int, body: str, native: str) -> decimal.Decimal:
    """Returns the positive contract size of perpetual ``native``.

    Args:
        status: HTTP status of a ``contract/detail`` reply.
        body: Response text; the data may be one object or a list.
        native: Native symbol.

    Returns:
        Base units per contract.

    Raises:
        errors.JosephError: For an unlisted or delivery contract
            (validation) or a malformed reply.
    """
    data = _reply_data(status, body)
    rows: list[Any] = data if isinstance(data, list) else [data]
    if not all(isinstance(row, dict) for row in rows):
        raise common.unavailable()
    detail = next((row for row in rows if row.get("symbol") == native), None)
    if detail is None:
        raise common.invalid()
    if detail.get("futureType", _PERPETUAL) != _PERPETUAL:
        raise common.invalid("MEXC contract is not a perpetual")
    size = common.text_decimal(detail.get("contractSize"))
    if size <= 0:
        raise common.unavailable()
    return size


def _levels(
    rows: object, size: decimal.Decimal
) -> tuple[local_book.Level, ...]:
    """Parses ``[price, contracts, orders]`` rows into base-unit levels.

    Args:
        rows: Rows.
        size: Base units per contract.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(rows, list):
        raise common.unavailable()
    levels = []
    for row in rows:
        if (
            not isinstance(row, Sequence)
            or isinstance(row, str)
            or len(row) < 2
        ):
            raise common.unavailable()
        quantity = common.text_decimal(row[1]) * size
        levels.append(common.level(common.text_decimal(row[0]), quantity))
    return tuple(levels)


def parse_snapshot(
    status: int, body: str, received_at_ms: int, size: decimal.Decimal
) -> local_book.BookSnapshot:
    """Parses a contract depth reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.
        size: Base units per contract.

    Returns:
        Snapshot numbered by its ``version``.

    Raises:
        errors.VenueUnavailableError: For a malformed book.
    """
    data = _reply_data(status, body)
    if not isinstance(data, dict):
        raise common.unavailable()
    timestamp = data.get("timestamp")
    venue_ts_ms = _int(timestamp)
    return local_book.BookSnapshot(
        bids=_levels(data.get("bids"), size),
        asks=_levels(data.get("asks"), size),
        sequence=_uint(data.get("version")),
        venue_ts_ms=(
            venue_ts_ms
            if venue_ts_ms is not None and venue_ts_ms >= 0
            else received_at_ms
        ),
        received_at_ms=received_at_ms,
    )


class Decoder:
    """Decodes the ``push.depth`` messages of one contract."""

    def __init__(self, native: str, size: decimal.Decimal) -> None:
        """Initializes the decoder.

        Args:
            native: Native contract symbol.
            size: Base units per contract.
        """
        self._native = native
        self._size = size

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts a ``push.depth`` message to an increment.

        The increment covers versions ``begin..=end``, or its single
        ``version`` when those are absent.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for pongs, acknowledgements and other symbols.

        Raises:
            errors.JosephError: ``rs.error`` (validation) or a malformed
                push.
        """
        message = common.loads(raw)
        if not isinstance(message, dict):
            return []
        channel = message.get("channel")
        if channel == "rs.error":
            raise common.invalid()
        if channel != "push.depth" or message.get("symbol") != self._native:
            return []
        data = message.get("data")
        if not isinstance(data, dict):
            raise common.unavailable()
        version = _uint(data.get("version"))
        begin, end = data.get("begin"), data.get("end")
        return [
            local_book.BookDelta(
                first=version if begin is None else _uint(begin),
                last=version if end is None else _uint(end),
                prev=None,
                bids=_levels(data.get("bids"), self._size),
                asks=_levels(data.get("asks"), self._size),
                venue_ts_ms=_uint(message.get("ts")),
                received_at_ms=received_at_ms,
            )
        ]


class MexcBookFeed(common.WsBookFeed):
    """MEXC books from depth snapshots and the ``sub.depth`` channel."""

    def __init__(
        self,
        rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        ws_url: str = WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            rest: Rate-limited HTTP client of ``REST_URL``.
            clock: UTC receipt clock.
            connect: WebSocket connector.
            ws_url: Futures WebSocket URL with JSON pushes.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url
        self._sizes: dict[str, decimal.Decimal] = {}

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves USDT perpetual books under the bridged rule.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        symbol(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.BRIDGED,
            live_depth=LIVE_DEPTH,
            snapshot_depth=SNAPSHOT_DEPTH,
            live_source=WS_SOURCE,
        )

    async def _contract_size(self, native: str) -> decimal.Decimal:
        """Returns the base units per contract, loading them once.

        Args:
            native: Native symbol.

        Returns:
            Contract size.
        """
        size = self._sizes.get(native)
        if size is None:
            status, body = await self._rest.get_reply(
                "/api/v1/contract/detail", {"symbol": native}
            )
            size = parse_contract_size(status, body, native)
            self._sizes[native] = size
        return size

    async def _fetch(
        self, native: str, size: decimal.Decimal, limit: int
    ) -> local_book.BookSnapshot:
        """Fetches a depth snapshot.

        Args:
            native: Native symbol.
            size: Base units per contract.
            limit: Levels per side.

        Returns:
            Snapshot.
        """
        status, body = await self._rest.get_reply(
            f"/api/v1/contract/depth/{native}", {"limit": limit}
        )
        return parse_snapshot(status, body, self._clock.now_ms(), size)

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the REST book.

        Args:
            instrument: Instrument.
            depth: Levels per side.

        Returns:
            Order book.
        """
        native = symbol(instrument)
        size = await self._contract_size(native)
        snapshot = await self._fetch(native, size, depth)
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def connect(
        self, instrument: instruments.InstrumentId
    ) -> AsyncIterator[local_book.BookUpdate]:
        """Opens the depth pushes and seeds them with a snapshot.

        Args:
            instrument: Instrument.

        Yields:
            A snapshot that reaches the first push, then the pushes.

        Raises:
            errors.VenueUnavailableError: When the connection ends before
                a push or no snapshot reaches it.
        """
        native = symbol(instrument)
        size = await self._contract_size(native)
        pushes = cast(
            AsyncGenerator[local_book.BookUpdate, None],
            super().connect(instrument),
        )
        try:
            first: local_book.BookDelta | None = None
            async for update in pushes:
                if isinstance(update, local_book.BookDelta):
                    first = update
                    break
            if first is None:
                raise common.unavailable("order book connection closed")
            snapshot = await self._fetch(native, size, LIVE_DEPTH)
            for _ in range(1, SNAPSHOT_TRIES):
                if _reaches(snapshot, first):
                    break
                await asyncio.sleep(SNAPSHOT_RETRY_S)
                snapshot = await self._fetch(native, size, LIVE_DEPTH)
            if not _reaches(snapshot, first):
                raise common.unavailable("depth snapshot lags the pushes")
            yield snapshot
            yield first
            async for update in pushes:
                yield update
        finally:
            await pushes.aclose()

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``sub.depth`` subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        subscribe = {
            "method": "sub.depth",
            "param": {"symbol": symbol(instrument)},
        }
        return common.Channel(
            url=self._ws_url,
            subscribe=(json.dumps(subscribe),),
            keepalive=(PING, PING_EVERY_S),
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder of ``instrument``'s pushes.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        native = symbol(instrument)
        return Decoder(native, await self._contract_size(native))


def _reaches(
    snapshot: local_book.BookSnapshot, first: local_book.BookDelta
) -> bool:
    """Returns whether ``snapshot`` reaches the first push.

    Args:
        snapshot: Depth snapshot.
        first: First buffered push.

    Returns:
        Whether its version plus one reaches the push's first version.
    """
    return (
        snapshot.sequence is not None and snapshot.sequence + 1 >= first.first
    )
