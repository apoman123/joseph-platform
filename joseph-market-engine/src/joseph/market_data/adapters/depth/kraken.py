# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Kraken spot L2 order books.

Mirrors the Rust ``kraken_book`` module. The live book subscribes to the
WebSocket v2 ``book`` channel at depth 100: a snapshot, then updates in
arrival order (they carry no sequence). Each message has a ``checksum``,
the CRC-32 of the best 10 asks and bids written as the venue sent them
(prices and quantities are JSON numbers whose text keeps trailing zeros);
the book is truncated to the subscribed depth after each update, because
Kraken sends no removal for levels that leave it. The Joseph ID is the REST
alternate name (``kraken:spot:XBTUSD``), resolved once to its v2 symbol
(``BTC/USD``) through ``AssetPairs``. One-shot books use
``GET /0/public/Depth`` with at most 500 levels.

* https://docs.kraken.com/api/docs/websocket-v2/book
* https://docs.kraken.com/api/docs/guides/spot-ws-book-v2
* https://docs.kraken.com/api/docs/rest-api/get-order-book
"""

from __future__ import annotations

import decimal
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

REST_URL = "https://api.kraken.com"
"""Public REST origin."""
WS_URL = "wss://ws.kraken.com/v2"
"""Public WebSocket v2 URL."""
LIVE_DEPTH = 100
"""Levels per side of the subscribed ``book`` channel."""
SNAPSHOT_DEPTH = 500
"""Most levels per side one REST request returns."""
IDLE_S = 30.0
"""Longest silence tolerated; Kraken sends a heartbeat every second."""
REST_SOURCE = "kraken.rest"
WS_SOURCE = "kraken.ws"
_PAIR = re.compile(r"[A-Z0-9.]{1,32}")
_RENAMES = {"XBT": "BTC", "XDG": "DOGE"}


def pair(instrument: instruments.InstrumentId) -> str:
    """Returns the REST alternate name of a Kraken spot instrument.

    Args:
        instrument: Instrument.

    Returns:
        Alternate name such as ``XBTUSD``.

    Raises:
        errors.ValidationFailedError: For any other instrument.
    """
    native = instrument.venue_market_id
    if (
        instrument.venue is instruments.Venue.KRAKEN
        and instrument.market_type is instruments.MarketType.SPOT
        and _PAIR.fullmatch(native)
    ):
        return native
    raise errors.ValidationFailedError("invalid Kraken pair")


def failure(messages: list[Any]) -> errors.JosephError:
    """Maps Kraken's ``error`` list as the Rust candle adapter does.

    Args:
        messages: Error strings.

    Returns:
        Throttle, unknown pair (validation) or unavailable error.
    """
    if not all(isinstance(message, str) for message in messages):
        return common.unavailable()
    texts = [str(message) for message in messages]
    if any(
        text.startswith(
            (
                "EAPI:Rate limit",
                "EGeneral:Too many requests",
                "EService:Throttled",
            )
        )
        for text in texts
    ):
        return common.rate_limited("kraken")
    if any(text.startswith("EQuery:Unknown asset pair") for text in texts):
        return common.invalid()
    return common.unavailable("kraken rejected the order book request")


def v2_symbol(wsname: str) -> str | None:
    """Converts a v1 ``wsname`` such as ``XBT/USD`` to ``BTC/USD``.

    Args:
        wsname: v1 WebSocket name.

    Returns:
        v2 symbol, or ``None`` without a ``/``.
    """
    base, slash, quote = wsname.partition("/")
    if not slash:
        return None
    return f"{_RENAMES.get(base, base)}/{_RENAMES.get(quote, quote)}"


def parse_pair(status: int, body: str, alt: str) -> str:
    """Returns the v2 symbol of ``alt`` from an ``AssetPairs`` reply.

    Args:
        status: HTTP status.
        body: Response text.
        alt: REST alternate name.

    Returns:
        v2 symbol.

    Raises:
        errors.JosephError: Kraken error, unknown pair or malformed reply.
    """
    reply = common.loads(body)
    if not isinstance(reply, dict) or not isinstance(reply.get("error"), list):
        raise common.unavailable()
    if reply["error"]:
        raise failure(reply["error"])
    result = reply.get("result")
    if status != 200 or not isinstance(result, dict):
        raise common.unavailable()
    for info in result.values():
        if isinstance(info, dict) and info.get("altname") == alt:
            wsname = info.get("wsname")
            symbol = v2_symbol(wsname) if isinstance(wsname, str) else None
            if symbol is not None:
                return symbol
    raise common.invalid()


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a ``/0/public/Depth`` reply.

    The venue time is the newest level time, or the receipt time of an
    empty book.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.

    Returns:
        Snapshot.

    Raises:
        errors.JosephError: Kraken error or malformed reply.
    """
    reply = common.loads(body)
    if not isinstance(reply, dict) or not isinstance(reply.get("error"), list):
        raise common.unavailable()
    if reply["error"]:
        raise failure(reply["error"])
    result = reply.get("result")
    if not isinstance(result, dict):
        raise common.unavailable()
    if status != 200 or len(result) != 1:
        raise common.unavailable()
    book = next(iter(result.values()))
    if not isinstance(book, dict):
        raise common.unavailable()
    sides = []
    times = []
    for name in ("bids", "asks"):
        rows = book.get(name)
        if not isinstance(rows, list):
            raise common.unavailable()
        for row in rows:
            if (
                not isinstance(row, list)
                or len(row) != 3
                or not isinstance(row[0], str)
                or not isinstance(row[1], str)
                or not isinstance(row[2], int)
                or isinstance(row[2], bool)
                or row[2] < 0
            ):
                raise common.unavailable()
            times.append(row[2])
        sides.append(common.text_levels(rows))
    return local_book.BookSnapshot(
        bids=sides[0],
        asks=sides[1],
        sequence=None,
        venue_ts_ms=max(times) * 1_000 if times else received_at_ms,
        received_at_ms=received_at_ms,
    )


def _shape(rows: object) -> list[tuple[object, object]]:
    """Checks pushed ``{"price", "qty"}`` levels hold JSON numbers.

    Args:
        rows: Pushed levels.

    Returns:
        Raw ``(price, qty)`` values.

    Raises:
        errors.VenueUnavailableError: For malformed levels.
    """
    if not isinstance(rows, list):
        raise common.unavailable()
    values = []
    for row in rows:
        if not isinstance(row, dict):
            raise common.unavailable()
        price, qty = row.get("price"), row.get("qty")
        for value in (price, qty):
            if isinstance(value, bool) or not isinstance(
                value, int | decimal.Decimal
            ):
                raise common.unavailable()
        values.append((price, qty))
    return values


def _levels(
    values: list[tuple[object, object]],
) -> tuple[local_book.Level, ...]:
    """Parses pushed levels keeping the venue's number text.

    Args:
        values: Raw ``(price, qty)`` values.

    Returns:
        Levels.
    """
    return tuple(
        common.level(common.text_decimal(price), common.text_decimal(qty))
        for price, qty in values
    )


def _unknown_pair(text: str) -> bool:
    """Returns whether a failed subscription's text names an unknown pair.

    Args:
        text: Error text.

    Returns:
        Whether the pair is unknown.
    """
    lowered = text.lower()
    return "currency pair not supported" in lowered or "unknown" in lowered


class Decoder:
    """Decodes the ``book`` pushes of one v2 symbol."""

    def __init__(self, symbol: str) -> None:
        """Initializes the decoder.

        Args:
            symbol: v2 symbol such as ``BTC/USD``.
        """
        self._symbol = symbol

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts a ``book`` push to snapshots or increments.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for heartbeats, status pushes, acknowledgements
            and other symbols.

        Raises:
            errors.JosephError: For a failed subscription or a malformed
                push.
        """
        message = common.loads(raw)
        if not isinstance(message, dict):
            return []
        if message.get("success") is False:
            text = message.get("error")
            if _unknown_pair(text if isinstance(text, str) else ""):
                raise common.invalid()
            raise common.unavailable("kraken rejected the subscription")
        if message.get("channel") != "book":
            return []
        kind = message.get("type")
        rows = message.get("data")
        if not isinstance(rows, list):
            raise common.unavailable()
        updates: list[local_book.BookUpdate] = []
        for book in rows:
            update = self._book(book, kind, received_at_ms)
            if update is not None:
                updates.append(update)
        return updates

    def _book(
        self, book: object, kind: object, received_at_ms: int
    ) -> local_book.BookUpdate | None:
        """Converts one symbol's book of a push.

        Args:
            book: Symbol entry of ``data``.
            kind: ``snapshot`` or ``update``.
            received_at_ms: Receipt time.

        Returns:
            Update, or ``None`` for another symbol.

        Raises:
            errors.VenueUnavailableError: For a malformed entry.
        """
        if not isinstance(book, dict) or not isinstance(
            book.get("symbol"), str
        ):
            raise common.unavailable()
        checksum = book.get("checksum")
        if (
            not isinstance(checksum, int)
            or isinstance(checksum, bool)
            or not 0 <= checksum < 2**32
        ):
            raise common.unavailable()
        bids = _shape(book.get("bids", []))
        asks = _shape(book.get("asks", []))
        if book["symbol"] != self._symbol:
            return None
        timestamp = book.get("timestamp")
        venue_ts_ms = (
            received_at_ms
            if timestamp is None
            else common.rfc3339_ms(timestamp)
        )
        check = local_book.Checksum(local_book.ChecksumKind.KRAKEN_10, checksum)
        if kind == "snapshot":
            return local_book.BookSnapshot(
                bids=_levels(bids),
                asks=_levels(asks),
                sequence=None,
                venue_ts_ms=venue_ts_ms,
                received_at_ms=received_at_ms,
                checksum=check,
            )
        if kind == "update":
            return local_book.BookDelta(
                bids=_levels(bids),
                asks=_levels(asks),
                venue_ts_ms=venue_ts_ms,
                received_at_ms=received_at_ms,
                checksum=check,
            )
        raise common.unavailable()


class KrakenBookFeed(common.WsBookFeed):
    """Kraken books from the REST depth and the v2 ``book`` channel."""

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
            ws_url: Public WebSocket v2 URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url
        self._symbols: dict[str, str] = {}

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot books of unsequenced, checksummed updates.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        pair(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.UNSEQUENCED,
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
        status, body = await self._rest.get_reply(
            "/0/public/Depth", {"pair": pair(instrument), "count": depth}
        )
        snapshot = parse_snapshot(status, body, self._clock.now_ms())
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _symbol(self, alt: str) -> str:
        """Returns the v2 symbol of ``alt``, resolving it once.

        Args:
            alt: REST alternate name.

        Returns:
            v2 symbol.
        """
        symbol = self._symbols.get(alt)
        if symbol is None:
            status, body = await self._rest.get_reply(
                "/0/public/AssetPairs", {"pair": alt}
            )
            symbol = parse_pair(status, body, alt)
            self._symbols[alt] = symbol
        return symbol

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``book`` subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        symbol = await self._symbol(pair(instrument))
        subscribe = {
            "method": "subscribe",
            "params": {
                "channel": "book",
                "symbol": [symbol],
                "depth": LIVE_DEPTH,
            },
        }
        return common.Channel(
            url=self._ws_url,
            subscribe=(json.dumps(subscribe),),
            keepalive=None,
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder of ``instrument``'s pushes.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        return Decoder(await self._symbol(pair(instrument)))
