# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""OKX spot and USDT perpetual swap L2 order books.

Mirrors the Rust ``okx_book`` module. The live book subscribes to the public
``books`` channel (400 levels): the first push is a snapshot, and each
update's ``prevSeqId`` must equal the previous push's ``seqId`` (an
unchanged book repeats the ``seqId``, and a maintenance reset may lower it).
A nonzero ``checksum`` is the CRC-32 of the best 25 levels interleaved; OKX
now sends 0, which means none. One-shot books use
``GET /api/v5/market/books`` with at most 400 levels.

* https://www.okx.com/docs-v5/en/#order-book-trading-market-data-ws-order-book-channel
* https://www.okx.com/docs-v5/en/#order-book-trading-market-data-get-order-book
"""

from __future__ import annotations

import json
import re
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.depth import common
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

REST_URL = "https://www.okx.com"
"""Public REST origin."""
WS_URL = "wss://ws.okx.com:443/ws/v5/public"
"""Public WebSocket URL of the ``books`` channel."""
LIVE_DEPTH = 400
"""Levels per side of the ``books`` channel."""
SNAPSHOT_DEPTH = 400
"""Most levels per side one REST request returns."""
PING = "ping"
"""Application heartbeat; OKX closes a connection silent for 30 s."""
PING_EVERY_S = 25.0
"""Period between heartbeats."""
IDLE_S = 60.0
"""Longest silence tolerated."""
_UNKNOWN_INSTRUMENT = frozenset({"51001", "60018"})
_THROTTLED = frozenset({"50011", "60014"})
_PART = re.compile(r"[A-Z0-9]+")
REST_SOURCE = "okx.rest"
WS_SOURCE = "okx.ws"


def inst_id(instrument: instruments.InstrumentId) -> str:
    """Returns the OKX ``instId`` after checking its shape.

    Spot IDs are ``BASE-QUOTE``; perpetual IDs are ``BASE-USDT-SWAP``.

    Args:
        instrument: Instrument.

    Returns:
        Native instrument ID.

    Raises:
        errors.ValidationFailedError: For any other instrument.
    """
    native = instrument.venue_market_id
    parts = native.split("-")
    if instrument.venue is not instruments.Venue.OKX:
        shape = False
    elif instrument.market_type is instruments.MarketType.PERP:
        shape = len(parts) == 3 and parts[1:] == ["USDT", "SWAP"]  # noqa: PLR2004 - BASE-USDT-SWAP
    elif instrument.market_type is instruments.MarketType.SPOT:
        shape = len(parts) == 2  # noqa: PLR2004 - BASE-QUOTE
    else:
        shape = False
    if (
        shape
        and all(_PART.fullmatch(part) for part in parts)
        and len(native) <= 32  # noqa: PLR2004 - venue limit
    ):
        return native
    raise errors.ValidationFailedError("invalid OKX instrument ID")


def _failure(code: object) -> errors.JosephError:
    """Maps an OKX error code to a domain error.

    Args:
        code: OKX error code.

    Returns:
        Error.
    """
    if code in _UNKNOWN_INSTRUMENT:
        return common.invalid()
    if code in _THROTTLED:
        return common.rate_limited("okx")
    return common.unavailable("okx rejected the order book request")


def _rows(rows: object) -> tuple[local_book.Level, ...]:
    """Parses OKX ``[price, size, 0, orders]`` rows keeping their text.

    Args:
        rows: Rows.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(rows, list) or not all(
        isinstance(row, list) and all(isinstance(item, str) for item in row)
        for row in rows
    ):
        raise common.unavailable()
    return common.text_levels(rows)


def _checksum(book: dict[str, Any]) -> local_book.Checksum | None:
    """Returns the checksum to verify, if OKX sent a nonzero one.

    Args:
        book: Push payload.

    Returns:
        Checksum or ``None``.

    Raises:
        errors.VenueUnavailableError: For a malformed checksum.
    """
    value = book.get("checksum")
    if value is None or value == 0:
        return None
    if not isinstance(value, int) or not -(2**31) <= value < 2**31:
        raise common.unavailable()
    return local_book.Checksum(local_book.ChecksumKind.INTERLEAVED_25, value)


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a REST book reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.

    Returns:
        Snapshot (REST books carry no sequence ID).

    Raises:
        errors.JosephError: Unknown instrument (validation), throttle or
            malformed reply.
    """
    reply = common.loads(body)
    if not isinstance(reply, dict):
        raise common.unavailable()
    if reply.get("code") != "0":
        raise _failure(reply.get("code"))
    if status != 200:  # noqa: PLR2004 - HTTP OK
        raise common.unavailable()
    data = reply.get("data")
    if not isinstance(data, list) or not data or not isinstance(data[0], dict):
        raise common.unavailable()
    book = data[0]
    return local_book.BookSnapshot(
        bids=_rows(book.get("bids")),
        asks=_rows(book.get("asks")),
        sequence=None,
        venue_ts_ms=common.integer(book.get("ts")),
        received_at_ms=received_at_ms,
    )


class Decoder:
    """Decodes the ``books`` pushes of one instrument."""

    def __init__(self, native: str) -> None:
        """Initializes the decoder.

        Args:
            native: Native instrument ID.
        """
        self._native = native

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts a ``books`` push to a snapshot or an increment.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for ``pong``, replies, notices and other channels.

        Raises:
            errors.JosephError: For an error event or a malformed push.
        """
        if raw == "pong":
            return []
        message = common.loads(raw)
        if not isinstance(message, dict):
            raise common.unavailable()
        if message.get("event") == "error":
            raise _failure(message.get("code"))
        arg = message.get("arg")
        if (
            "event" in message
            or not isinstance(arg, dict)
            or arg.get("channel") != "books"
            or arg.get("instId") != self._native
        ):
            return []
        action = message.get("action")
        rows = message.get("data")
        if not isinstance(rows, list):
            raise common.unavailable()
        updates: list[local_book.BookUpdate] = []
        for book in rows:
            if not isinstance(book, dict):
                raise common.unavailable()
            bids, asks = _rows(book.get("bids")), _rows(book.get("asks"))
            seq = book.get("seqId")
            if not isinstance(seq, int) or isinstance(seq, bool) or seq < 0:
                raise common.unavailable()
            venue_ts_ms = common.integer(book.get("ts"))
            checksum = _checksum(book)
            if action == "snapshot":
                updates.append(
                    local_book.BookSnapshot(
                        bids=bids,
                        asks=asks,
                        sequence=seq,
                        venue_ts_ms=venue_ts_ms,
                        received_at_ms=received_at_ms,
                        checksum=checksum,
                    )
                )
            elif action == "update":
                prev = book.get("prevSeqId")
                updates.append(
                    local_book.BookDelta(
                        first=seq,
                        last=seq,
                        prev=prev
                        if isinstance(prev, int) and prev >= 0
                        else None,
                        bids=bids,
                        asks=asks,
                        venue_ts_ms=venue_ts_ms,
                        received_at_ms=received_at_ms,
                        checksum=checksum,
                    )
                )
            else:
                raise common.unavailable()
        return updates


class OkxBookFeed(common.WsBookFeed):
    """OKX books from the REST book and the ``books`` channel."""

    def __init__(
        self,
        rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        ws_url: str = WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            rest: Rate-limited HTTP client of the REST origin.
            clock: UTC receipt clock.
            connect: WebSocket connector.
            ws_url: Public WebSocket URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot and USDT swap books whose increments name the previous ID.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        inst_id(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.LINKED,
            live_depth=LIVE_DEPTH,
            snapshot_depth=SNAPSHOT_DEPTH,
            live_source=WS_SOURCE,
        )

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
        native = inst_id(instrument)
        status, body = await self._rest.get_reply(
            "/api/v5/market/books", {"instId": native, "sz": depth}
        )
        snapshot = parse_snapshot(status, body, self._clock.now_ms())
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``books`` subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        subscribe = {
            "op": "subscribe",
            "args": [{"channel": "books", "instId": inst_id(instrument)}],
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
        return Decoder(inst_id(instrument))
