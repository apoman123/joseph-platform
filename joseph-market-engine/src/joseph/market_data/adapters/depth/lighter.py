# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Lighter perpetual L2 order books.

Mirrors the Rust ``lighter_book`` module. Joseph IDs use the order-book
symbol (``lighter:perp:BTC``); the numeric market index comes from
``GET /api/v1/orderBooks``. The live book subscribes to
``order_book/{index}`` on the read-only public stream: the
``subscribed/order_book`` message is the full book, and each
``update/order_book`` batch's ``begin_nonce`` must equal the previous
message's ``nonce`` (Lighter's continuity check; ``offset`` may skip). A
size of zero removes a price. One-shot books aggregate the resting orders
of ``GET /api/v1/orderBookOrders`` (at most 250 per side) per price.

* https://docs.lighter.xyz/api/websocket
* https://docs.lighter.xyz/api
"""

from __future__ import annotations

import asyncio
import decimal
import json
import re

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.market_data.adapters import http
from joseph.market_data.adapters import ws
from joseph.market_data.adapters.depth import common
from joseph.market_data.app import order_books
from joseph.market_data.domain import local_book

REST_URL = "https://mainnet.zklighter.elliot.ai/api/v1"
"""Public REST base (the client paths start below ``/api/v1``)."""
WS_URL = "wss://mainnet.zklighter.elliot.ai/stream?readonly=true"
"""Read-only public stream, served to every region."""
LIVE_DEPTH = 1_000
"""Levels per side kept from the full-depth channel."""
SNAPSHOT_DEPTH = 250
"""Most orders per side one REST request returns."""
PING = '{"type":"ping"}'
"""Application heartbeat; Lighter closes a connection silent for 2 min."""
PING_EVERY_S = 60.0
"""Period between heartbeats."""
IDLE_S = 120.0
"""Longest silence tolerated."""
CATALOG_TTL_MS = 3_600_000
"""Age after which the market catalog is reloaded."""
MISS_RELOAD_MS = 60_000
"""Shortest interval between reloads for an unknown symbol."""
REST_SOURCE = "lighter.rest"
WS_SOURCE = "lighter.ws"
_SYMBOL = re.compile(r"[A-Za-z0-9]{1,32}")
_THROTTLE_STATUS = 405
_THROTTLE_CODE = 429
_OK = 200


def symbol(instrument: instruments.InstrumentId) -> str:
    """Returns the order-book symbol of a Lighter perpetual.

    Args:
        instrument: Instrument.

    Returns:
        Symbol such as ``BTC``.

    Raises:
        errors.ValidationFailedError: For anything else.
    """
    native = instrument.venue_market_id
    if (
        instrument.venue is instruments.Venue.LIGHTER
        and instrument.market_type is instruments.MarketType.PERP
        and _SYMBOL.fullmatch(native)
        and native.isascii()
    ):
        return native
    raise errors.ValidationFailedError("invalid Lighter market ID")


def _uint(value: object) -> int | None:
    """Returns a nonnegative JSON integer, else ``None``.

    Args:
        value: JSON value.

    Returns:
        Integer or ``None``.
    """
    if isinstance(value, int) and not isinstance(value, bool) and value >= 0:
        return value
    return None


def _check(status: int, reply: object) -> dict[str, object]:
    """Rejects HTTP status and envelope code failures.

    HTTP 405 is Lighter's documented alternative throttle status and, like a
    429 result code, is a throttle.

    Args:
        status: HTTP status.
        reply: Parsed body.

    Returns:
        The reply object.

    Raises:
        errors.JosephError: Throttle or other failure.
    """
    code = reply.get("code") if isinstance(reply, dict) else None
    code = (
        code if isinstance(code, int) and not isinstance(code, bool) else None
    )
    if status == _THROTTLE_STATUS or code == _THROTTLE_CODE:
        raise common.rate_limited("lighter")
    if status != _OK or code != _OK or not isinstance(reply, dict):
        raise common.unavailable("lighter rejected the order book request")
    return reply


def parse_markets(status: int, body: str) -> dict[str, int]:
    """Parses an ``orderBooks`` reply into perpetual market indexes.

    Args:
        status: HTTP status.
        body: Response text.

    Returns:
        Market index by symbol.

    Raises:
        errors.VenueUnavailableError: For a malformed reply.
    """
    reply = _check(status, common.loads(body))
    books = reply.get("order_books")
    if not isinstance(books, list):
        raise common.unavailable()
    markets: dict[str, int] = {}
    for book in books:
        if not isinstance(book, dict) or book.get("market_type") != "perp":
            continue
        name, market_id = book.get("symbol"), _uint(book.get("market_id"))
        if not isinstance(name, str) or market_id is None:
            raise common.unavailable()
        markets[name] = market_id
    return markets


def _aggregate(orders: object) -> tuple[local_book.Level, ...]:
    """Sums ``remaining_base_amount`` per price, in first-seen order.

    Args:
        orders: ``orderBookOrders`` rows.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(orders, list):
        raise common.unavailable()
    levels: dict[decimal.Decimal, decimal.Decimal] = {}
    for order in orders:
        if not isinstance(order, dict):
            raise common.unavailable()
        price, amount = order.get("price"), order.get("remaining_base_amount")
        if not isinstance(price, str) or not isinstance(amount, str):
            raise common.unavailable()
        key = common.text_decimal(price)
        levels[key] = levels.get(key, decimal.Decimal(0)) + (
            common.text_decimal(amount)
        )
    return tuple(
        common.level(price, amount) for price, amount in levels.items()
    )


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses an ``orderBookOrders`` reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time, also the venue time.

    Returns:
        Snapshot without a sequence.
    """
    reply = _check(status, common.loads(body))
    return local_book.BookSnapshot(
        bids=_aggregate(reply.get("bids")),
        asks=_aggregate(reply.get("asks")),
        sequence=None,
        venue_ts_ms=received_at_ms,
        received_at_ms=received_at_ms,
    )


def _levels(rows: object) -> tuple[local_book.Level, ...]:
    """Parses ``{price, size}`` levels keeping the venue's text.

    Args:
        rows: Rows.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(rows, list):
        raise common.unavailable()
    levels = []
    for row in rows:
        price = row.get("price") if isinstance(row, dict) else None
        size = row.get("size") if isinstance(row, dict) else None
        if not isinstance(price, str) or not isinstance(size, str):
            raise common.unavailable()
        levels.append(
            common.level(common.text_decimal(price), common.text_decimal(size))
        )
    return tuple(levels)


class Decoder:
    """Decodes the ``order_book`` messages of one market."""

    def __init__(self, market_id: int) -> None:
        """Initializes the decoder.

        Args:
            market_id: Market index.
        """
        self._channel = f"order_book:{market_id}"

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts a book message to a snapshot or an increment.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for connection notices, pongs and other channels.

        Raises:
            errors.VenueUnavailableError: For an error message or a
                malformed book.
        """
        message = common.loads(raw)
        if not isinstance(message, dict):
            return []
        if "error" in message:
            raise common.unavailable("lighter rejected the subscription")
        kind = message.get("type")
        if (
            kind not in ("subscribed/order_book", "update/order_book")
            or message.get("channel") != self._channel
        ):
            return []
        book = message.get("order_book")
        if not isinstance(book, dict):
            raise common.unavailable()
        bids, asks = _levels(book.get("bids")), _levels(book.get("asks"))
        nonce, venue_ts_ms = (
            _uint(book.get("nonce")),
            _uint(message.get("timestamp")),
        )
        if nonce is None or venue_ts_ms is None:
            raise common.unavailable()
        if kind == "subscribed/order_book":
            return [
                local_book.BookSnapshot(
                    bids=bids,
                    asks=asks,
                    sequence=nonce,
                    venue_ts_ms=venue_ts_ms,
                    received_at_ms=received_at_ms,
                )
            ]
        return [
            local_book.BookDelta(
                first=nonce,
                last=nonce,
                prev=_uint(book.get("begin_nonce")),
                bids=bids,
                asks=asks,
                venue_ts_ms=venue_ts_ms,
                received_at_ms=received_at_ms,
            )
        ]


class LighterBookFeed(common.WsBookFeed):
    """Lighter books from resting orders and the ``order_book`` channel."""

    def __init__(
        self,
        rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        ws_url: str = WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            rest: Rate-limited HTTP client of ``REST_URL`` (``/api/v1``).
            clock: UTC receipt clock.
            connect: WebSocket connector.
            ws_url: Read-only public stream URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url
        self._markets: dict[str, int] = {}
        self._loaded_ms: int | None = None
        self._lock = asyncio.Lock()

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves perpetual books whose batches name the previous nonce.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        symbol(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.LINKED,
            live_depth=LIVE_DEPTH,
            snapshot_depth=SNAPSHOT_DEPTH,
            live_source=WS_SOURCE,
        )

    async def market_id(self, native: str) -> int:
        """Returns the market index of ``native``.

        The catalog loads when absent or an hour old, and reloads for an
        unknown symbol at most once a minute.

        Args:
            native: Order-book symbol.

        Returns:
            Market index.

        Raises:
            errors.ValidationFailedError: For an unlisted symbol.
        """
        async with self._lock:
            now = self._clock.now_ms()
            age = None if self._loaded_ms is None else now - self._loaded_ms
            if (
                age is None
                or age >= CATALOG_TTL_MS
                or (native not in self._markets and age >= MISS_RELOAD_MS)
            ):
                status, body = await self._rest.get_reply("/orderBooks")
                self._markets = parse_markets(status, body)
                self._loaded_ms = now
            market_id = self._markets.get(native)
        if market_id is None:
            raise common.invalid()
        return market_id

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the REST book from resting orders.

        Args:
            instrument: Instrument.
            depth: Orders per side, clamped to 1..250.

        Returns:
            Order book.
        """
        market_id = await self.market_id(symbol(instrument))
        status, body = await self._rest.get_reply(
            "/orderBookOrders",
            {
                "market_id": market_id,
                "limit": min(max(depth, 1), SNAPSHOT_DEPTH),
            },
        )
        snapshot = parse_snapshot(status, body, self._clock.now_ms())
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``order_book`` subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        market_id = await self.market_id(symbol(instrument))
        subscribe = {"type": "subscribe", "channel": f"order_book/{market_id}"}
        return common.Channel(
            url=self._ws_url,
            subscribe=(json.dumps(subscribe),),
            keepalive=(PING, PING_EVERY_S),
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder of ``instrument``'s messages.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        return Decoder(await self.market_id(symbol(instrument)))
