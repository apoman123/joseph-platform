# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Coinbase spot L2 order books.

Mirrors the Rust ``coinbase_book`` module. The live book subscribes to the
Advanced Trade ``level2`` channel and the ``heartbeats`` channel, which
keeps a quiet connection open. The first ``l2_data`` event is a snapshot of
the whole aggregated book and updates carry absolute quantities in arrival
order. Every message of the connection, whatever its channel, carries a
``sequence_num`` one above the previous; a skipped number means a lost
message, so the decoder ends the connection and the book resyncs from a new
snapshot. One-shot books use the Exchange
``GET /products/{product_id}/book?level=2``.

* https://docs.cdp.coinbase.com/coinbase-app/advanced-trade-apis/websocket/websocket-channels
* https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductbook
"""

from __future__ import annotations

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

REST_URL = "https://api.exchange.coinbase.com"
"""Public Exchange REST origin."""
WS_URL = "wss://advanced-trade-ws.coinbase.com"
"""Public Advanced Trade market data WebSocket URL."""
LIVE_DEPTH = 1_000
"""Most levels per side kept from the full ``level2`` snapshot."""
SNAPSHOT_DEPTH = 1_000
"""Most levels per side kept from one REST book."""
IDLE_S = 30.0
"""Longest silence tolerated; heartbeats arrive every second."""
REST_SOURCE = "coinbase.rest"
WS_SOURCE = "coinbase.ws"
_PART = re.compile(r"[A-Z0-9]+")


def product(instrument: instruments.InstrumentId) -> str:
    """Returns the product ID of a Coinbase spot ``BASE-QUOTE`` instrument.

    Args:
        instrument: Instrument.

    Returns:
        Product ID such as ``BTC-USD``.

    Raises:
        errors.ValidationFailedError: For any other instrument.
    """
    native = instrument.venue_market_id
    base, dash, quote = native.partition("-")
    if (
        instrument.venue is instruments.Venue.COINBASE
        and instrument.market_type is instruments.MarketType.SPOT
        and len(native) <= 32
        and dash
        and _PART.fullmatch(base)
        and _PART.fullmatch(quote)
    ):
        return native
    raise errors.ValidationFailedError("invalid Coinbase product ID")


def _rows(rows: object) -> tuple[local_book.Level, ...]:
    """Parses Exchange ``[price, size, orders]`` rows keeping their text.

    Args:
        rows: Rows.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(rows, list) or not all(
        isinstance(row, list)
        and len(row) == 3
        and isinstance(row[0], str)
        and isinstance(row[1], str)
        for row in rows
    ):
        raise common.unavailable()
    return common.text_levels(rows)


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses an Exchange level-2 book reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.

    Returns:
        Snapshot carrying the Exchange sequence.

    Raises:
        errors.JosephError: Unknown product (validation) on HTTP 404, or
            a failed or malformed reply.
    """
    if status == 404:
        raise common.invalid()
    if status != 200:
        raise common.unavailable("coinbase rejected the order book request")
    book = common.loads(body)
    if not isinstance(book, dict):
        raise common.unavailable()
    sequence = book.get("sequence")
    if not isinstance(sequence, int) or isinstance(sequence, bool):
        raise common.unavailable()
    time = book.get("time")
    return local_book.BookSnapshot(
        bids=_rows(book.get("bids")),
        asks=_rows(book.get("asks")),
        sequence=common.integer(sequence),
        venue_ts_ms=received_at_ms if time is None else common.rfc3339_ms(time),
        received_at_ms=received_at_ms,
    )


def _text(value: object) -> str:
    """Returns ``value`` when it is a string.

    Args:
        value: JSON value.

    Returns:
        The string.

    Raises:
        errors.VenueUnavailableError: Otherwise.
    """
    if not isinstance(value, str):
        raise common.unavailable()
    return value


def _changes(changes: object) -> list[tuple[str, str, str, str]]:
    """Returns the side, time, price and quantity text of each change.

    Args:
        changes: ``updates`` of an ``l2_data`` event.

    Returns:
        ``(side, event_time, price_level, new_quantity)`` rows.

    Raises:
        errors.VenueUnavailableError: For malformed changes.
    """
    if not isinstance(changes, list):
        raise common.unavailable()
    rows = []
    for change in changes:
        if not isinstance(change, dict):
            raise common.unavailable()
        rows.append(
            (
                _text(change.get("side")),
                _text(change.get("event_time")),
                _text(change.get("price_level")),
                _text(change.get("new_quantity")),
            )
        )
    return rows


class Decoder:
    """Decodes the ``level2`` events of one product on one connection."""

    def __init__(self, product_id: str) -> None:
        """Initializes the decoder for a new connection.

        Args:
            product_id: Product ID.
        """
        self._product_id = product_id
        self._next: int | None = None

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts ``l2_data`` events of the product to book updates.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for heartbeats, subscription confirmations and
            other products.

        Raises:
            errors.JosephError: For an error message, a skipped
                ``sequence_num`` or a malformed event.
        """
        message = common.loads(raw)
        if not isinstance(message, dict):
            raise common.unavailable()
        if message.get("type") == "error":
            text = message.get("message")
            lowered = text.lower() if isinstance(text, str) else ""
            if "not found" in lowered or "invalid product" in lowered:
                raise common.invalid()
            raise common.unavailable("coinbase rejected the subscription")
        number = message.get("sequence_num")
        if (
            not isinstance(number, int)
            or isinstance(number, bool)
            or number < 0
        ):
            raise common.unavailable()
        expected, self._next = self._next, number + 1
        if expected is not None and expected != number:
            raise common.unavailable("coinbase skipped a message")
        if message.get("channel") != "l2_data":
            return []
        events = message.get("events", [])
        if not isinstance(events, list):
            raise common.unavailable()
        updates: list[local_book.BookUpdate] = []
        for event in events:
            update = self._event(
                event, message.get("timestamp"), received_at_ms
            )
            if update is not None:
                updates.append(update)
        return updates

    def _event(
        self, event: object, timestamp: object, received_at_ms: int
    ) -> local_book.BookUpdate | None:
        """Converts one ``l2_data`` event.

        Args:
            event: Event.
            timestamp: Message time, RFC 3339, if any.
            received_at_ms: Receipt time.

        Returns:
            Update, or ``None`` for another product.

        Raises:
            errors.VenueUnavailableError: For a malformed event.
        """
        if not isinstance(event, dict):
            raise common.unavailable()
        kind = _text(event.get("type"))
        product_id = _text(event.get("product_id"))
        rows = _changes(event.get("updates", []))
        if product_id != self._product_id:
            return None
        bids, asks = [], []
        newest: int | None = None
        for side, event_time, price, quantity in rows:
            moment = common.rfc3339_ms(event_time)
            newest = moment if newest is None else max(newest, moment)
            if side == "bid":
                bids.append((price, quantity))
            elif side == "offer":
                asks.append((price, quantity))
            else:
                raise common.unavailable()
        if newest is not None:
            venue_ts_ms = newest
        elif timestamp is not None:
            venue_ts_ms = common.rfc3339_ms(timestamp)
        else:
            venue_ts_ms = received_at_ms
        if kind == "snapshot":
            return local_book.BookSnapshot(
                bids=common.text_levels(bids),
                asks=common.text_levels(asks),
                sequence=None,
                venue_ts_ms=venue_ts_ms,
                received_at_ms=received_at_ms,
            )
        if kind == "update":
            return local_book.BookDelta(
                bids=common.text_levels(bids),
                asks=common.text_levels(asks),
                venue_ts_ms=venue_ts_ms,
                received_at_ms=received_at_ms,
            )
        raise common.unavailable()


class CoinbaseBookFeed(common.WsBookFeed):
    """Coinbase books from the Exchange book and the ``level2`` channel."""

    def __init__(
        self,
        rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        ws_url: str = WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            rest: Rate-limited HTTP client of the Exchange REST origin.
            clock: UTC receipt clock.
            connect: WebSocket connector.
            ws_url: Advanced Trade WebSocket URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot books of unsequenced updates on a numbered connection.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        product(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.UNSEQUENCED,
            live_depth=LIVE_DEPTH,
            snapshot_depth=SNAPSHOT_DEPTH,
            live_source=WS_SOURCE,
        )

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the Exchange level-2 book.

        Args:
            instrument: Instrument.
            depth: Levels per side.

        Returns:
            Order book.
        """
        status, body = await self._rest.get_reply(
            f"/products/{product(instrument)}/book", {"level": 2}
        )
        snapshot = parse_snapshot(status, body, self._clock.now_ms())
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``level2`` and ``heartbeats`` subscriptions.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        level2 = {
            "type": "subscribe",
            "product_ids": [product(instrument)],
            "channel": "level2",
        }
        heartbeats = {"type": "subscribe", "channel": "heartbeats"}
        return common.Channel(
            url=self._ws_url,
            subscribe=(json.dumps(level2), json.dumps(heartbeats)),
            keepalive=None,
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder for one connection of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        return Decoder(product(instrument))
