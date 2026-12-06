# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Level parsing and live book connections shared by the book feeds.

The Python twin of the Rust ``depth`` module. Venue modules turn each
WebSocket text frame into book updates with a ``Decoder``; ``WsBookFeed``
runs one over a connection.
"""

from __future__ import annotations

import abc
import asyncio
import contextlib
import dataclasses
import datetime
import decimal
import json
import re
from collections.abc import AsyncIterator
from collections.abc import Iterable
from collections.abc import Sequence
from typing import Any
from typing import Protocol

import websockets

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import ws
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

MAX_BOOK_MESSAGE_BYTES = 32 * 1024 * 1024
"""Largest WebSocket message: a Coinbase ``level2`` snapshot is ~4 MB."""

_DECIMAL_TEXT = re.compile(r"[0-9.\-]+")
_INTEGER_TEXT = re.compile(r"[0-9]+")


def unavailable(message: str = "malformed order book") -> errors.JosephError:
    """Returns the error of a malformed or failed venue reply.

    Args:
        message: Explanation.

    Returns:
        ``VenueUnavailableError``.
    """
    return errors.VenueUnavailableError(message)


def invalid(
    message: str = "instrument is not listed by the venue",
) -> errors.JosephError:
    """Returns the error of an instrument the venue rejects.

    Args:
        message: Explanation.

    Returns:
        ``ValidationFailedError``.
    """
    return errors.ValidationFailedError(message)


def rate_limited(venue: str) -> errors.JosephError:
    """Returns the error of a venue throttle.

    Args:
        venue: Venue name.

    Returns:
        ``RateLimitedError``.
    """
    return errors.RateLimitedError(f"{venue} rate limited the order book")


def loads(text: str | bytes) -> Any:
    """Parses JSON keeping every non-integer number as an exact decimal.

    Args:
        text: JSON text.

    Returns:
        Parsed value.

    Raises:
        errors.VenueUnavailableError: On invalid JSON.
    """
    try:
        return json.loads(text, parse_float=decimal.Decimal)
    except ValueError as err:
        raise unavailable("invalid JSON") from err


def text_decimal(raw: object) -> decimal.Decimal:
    """Parses decimal text (or a JSON number) keeping the venue's scale.

    Args:
        raw: Text such as ``"45917.0"``, or an int or Decimal.

    Returns:
        Decimal with the scale the venue sent.

    Raises:
        errors.VenueUnavailableError: For anything else.
    """
    if isinstance(raw, bool):
        raise unavailable()
    if isinstance(raw, int | decimal.Decimal):
        text = format(decimal.Decimal(raw), "f")
    elif isinstance(raw, str):
        text = raw
    else:
        raise unavailable()
    if not _DECIMAL_TEXT.fullmatch(text):
        raise unavailable()
    try:
        value = decimal.Decimal(text)
    except decimal.InvalidOperation as err:
        raise unavailable() from err
    if not value.is_finite():
        raise unavailable()
    return value


def integer(raw: object) -> int:
    """Parses an unsigned integer given as digits or a JSON integer.

    Args:
        raw: Text such as ``"1700000000000"`` or an int.

    Returns:
        Integer.

    Raises:
        errors.VenueUnavailableError: For anything else.
    """
    if isinstance(raw, int) and not isinstance(raw, bool) and raw >= 0:
        return raw
    if isinstance(raw, str) and _INTEGER_TEXT.fullmatch(raw):
        return int(raw)
    raise unavailable()


def level(
    price: decimal.Decimal, quantity: decimal.Decimal
) -> local_book.Level:
    """Returns a level, rejecting a nonpositive price or negative quantity.

    Args:
        price: Price.
        quantity: Base quantity.

    Returns:
        Level.

    Raises:
        errors.VenueUnavailableError: For an invalid level.
    """
    if price <= 0 or quantity < 0:
        raise unavailable()
    return (price, quantity)


def text_levels(
    rows: Iterable[Sequence[object]],
) -> tuple[local_book.Level, ...]:
    """Parses ``[price, quantity, ...]`` rows keeping the venue's scale.

    Args:
        rows: Rows whose first two items are decimal text or numbers.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For a malformed row.
    """
    parsed = []
    for row in rows:
        if (
            not isinstance(row, Sequence)
            or isinstance(row, str)
            or len(row) < 2
        ):
            raise unavailable()
        parsed.append(level(text_decimal(row[0]), text_decimal(row[1])))
    return tuple(parsed)


def rfc3339_ms(raw: object) -> int:
    """Converts an RFC 3339 UTC time to epoch milliseconds, flooring.

    Args:
        raw: Text such as ``2026-12-06T14:59:14.423133Z``.

    Returns:
        Milliseconds since the epoch.

    Raises:
        errors.VenueUnavailableError: For malformed text.
    """
    if not isinstance(raw, str):
        raise unavailable()
    match = re.fullmatch(
        r"(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(?:\.(\d{1,9}))?(Z|[+-]\d{2}:\d{2})",
        raw,
    )
    if match is None:
        raise unavailable()
    base, fraction, zone = match.groups()
    try:
        moment = datetime.datetime.fromisoformat(
            base + ("+00:00" if zone == "Z" else zone)
        )
    except ValueError as err:
        raise unavailable() from err
    millis = int((fraction or "").ljust(3, "0")[:3])
    return int(moment.timestamp()) * 1_000 + millis


class Decoder(Protocol):
    """Converts the text frames of one live book connection into updates."""

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Decodes one frame.

        Replies, pongs and other channels yield nothing; a rejected
        subscription, a malformed push or a broken connection sequence
        raises, which ends the connection.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Book updates.
        """
        ...


@dataclasses.dataclass(frozen=True, slots=True)
class Channel:
    """Connection parameters of one live book.

    Attributes:
        url: WebSocket URL.
        subscribe: Texts sent after the handshake, in order.
        keepalive: Optional heartbeat text and its period in seconds.
        idle_s: Longest silence tolerated before reconnecting.
    """

    url: str
    subscribe: tuple[str, ...]
    keepalive: tuple[str, float] | None
    idle_s: float


def book_connect(
    url: str,
) -> contextlib.AbstractAsyncContextManager[ws.WsConnection]:
    """Opens a WebSocket that accepts full order-book snapshots.

    Args:
        url: WebSocket URL.

    Returns:
        Async context manager yielding the connection.
    """
    return websockets.connect(
        url,
        open_timeout=10,
        ping_interval=20,
        ping_timeout=20,
        max_size=MAX_BOOK_MESSAGE_BYTES,
    )


class WsBookFeed(abc.ABC):
    """Base of the venue book feeds: one WebSocket connection per book."""

    def __init__(
        self,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = book_connect,
    ) -> None:
        """Initializes the feed.

        Args:
            clock: UTC receipt clock.
            connect: WebSocket connector.
        """
        self._clock = clock
        self._connect = connect

    @abc.abstractmethod
    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Returns the book capabilities of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """

    @abc.abstractmethod
    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches a one-shot REST book.

        Args:
            instrument: Instrument.
            depth: Levels per side.

        Returns:
            Order book.
        """

    @abc.abstractmethod
    async def _channel(self, instrument: instruments.InstrumentId) -> Channel:
        """Returns the live connection parameters of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """

    @abc.abstractmethod
    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder for one connection of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """

    async def connect(
        self, instrument: instruments.InstrumentId
    ) -> AsyncIterator[local_book.BookUpdate]:
        """Opens the live book of ``instrument`` and yields its updates.

        Args:
            instrument: Instrument.

        Yields:
            Book updates until the connection ends.

        Raises:
            errors.VenueUnavailableError: When the venue goes silent or
                closes the connection.
        """
        self.capabilities(instrument)
        channel = await self._channel(instrument)
        decoder = await self._decoder(instrument)
        try:
            async with self._connect(channel.url) as connection:
                for text in channel.subscribe:
                    await connection.send(text)
                pinger = (
                    asyncio.create_task(_ping(connection, *channel.keepalive))
                    if channel.keepalive
                    else None
                )
                try:
                    while True:
                        try:
                            raw = await asyncio.wait_for(
                                connection.recv(), channel.idle_s
                            )
                        except TimeoutError as err:
                            raise unavailable("order book went silent") from err
                        if isinstance(raw, bytes):
                            continue
                        for update in decoder.frame(raw, self._clock.now_ms()):
                            yield update
                finally:
                    if pinger is not None:
                        pinger.cancel()
                        with contextlib.suppress(BaseException):
                            await pinger
        except websockets.ConnectionClosed as err:
            raise unavailable("order book connection closed") from err
        except websockets.InvalidStatus as err:
            if err.response.status_code in (418, 429):
                raise rate_limited(str(instrument.venue.value)) from err
            raise unavailable("order book connection refused") from err


async def _ping(
    connection: ws.WsConnection, text: str, period_s: float
) -> None:
    """Sends ``text`` every ``period_s`` seconds.

    Args:
        connection: Open connection.
        text: Heartbeat text.
        period_s: Period in seconds.
    """
    while True:
        await asyncio.sleep(period_s)
        await connection.send(text)
