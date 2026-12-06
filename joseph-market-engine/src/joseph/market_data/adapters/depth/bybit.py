# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bybit v5 spot and USDT linear perpetual L2 order books.

Mirrors the Rust ``bybit_book`` module. The live book subscribes to
``orderbook.200.{symbol}``: the first push is a snapshot, each delta
carries the update ID ``u`` one above the previous, and a new snapshot (for
example after a venue restart) replaces the book. One-shot books use
``GET /v5/market/orderbook``, which returns at most 200 spot or 500 linear
levels per side. Joseph spot IDs carry the ``S_`` prefix (``S_BTCUSDT``).

* https://bybit-exchange.github.io/docs/v5/websocket/public/orderbook
* https://bybit-exchange.github.io/docs/v5/market/orderbook
"""

from __future__ import annotations

import dataclasses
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

REST_URL = "https://api.bybit.com"
"""Public REST origin."""
SPOT_WS_URL = "wss://stream.bybit.com/v5/public/spot"
"""Public spot WebSocket URL."""
LINEAR_WS_URL = "wss://stream.bybit.com/v5/public/linear"
"""Public linear contract WebSocket URL."""
LIVE_DEPTH = 200
"""Levels per side of the subscribed order-book topic."""
SPOT_SNAPSHOT_DEPTH = 200
"""Most spot levels one REST request returns."""
LINEAR_SNAPSHOT_DEPTH = 500
"""Most linear levels one REST request returns."""
PING = '{"op":"ping"}'
"""Application heartbeat recommended by Bybit."""
PING_EVERY_S = 20.0
"""Period between heartbeats."""
IDLE_S = 45.0
"""Longest silence tolerated; heartbeat replies keep a quiet topic alive."""
SPOT_PREFIX = "S_"
"""Prefix of Joseph Bybit spot IDs."""
REST_SOURCE = "bybit.rest"
WS_SOURCE = "bybit.ws"
_THROTTLED = frozenset({10006, 10018})
_INVALID = 10001
_SYMBOL = re.compile(r"[A-Z0-9]+")


def resolve_market(instrument: instruments.InstrumentId) -> tuple[bool, str]:
    """Resolves ``instrument`` to whether it is spot and its native symbol.

    Args:
        instrument: Bybit spot (``S_`` prefixed) or perpetual ID.

    Returns:
        ``(spot, symbol)``.

    Raises:
        errors.ValidationFailedError: For other venues, market types or
            symbol syntax.
    """
    invalid = errors.ValidationFailedError("invalid Bybit market ID")
    if instrument.venue is not instruments.Venue.BYBIT:
        raise invalid
    native = instrument.venue_market_id
    if instrument.market_type is instruments.MarketType.SPOT:
        if not native.startswith(SPOT_PREFIX):
            raise invalid
        spot, symbol = True, native[len(SPOT_PREFIX) :]
    elif instrument.market_type is instruments.MarketType.PERP:
        spot, symbol = False, native
    else:
        raise invalid
    if len(symbol) > 32 or not _SYMBOL.fullmatch(symbol):
        raise invalid
    return spot, symbol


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


def _is_u64(value: object) -> bool:
    """Returns whether ``value`` is a JSON unsigned 64-bit integer.

    Args:
        value: Parsed JSON value.

    Returns:
        Whether it is one.
    """
    return (
        isinstance(value, int)
        and not isinstance(value, bool)
        and 0 <= value < 2**64
    )


@dataclasses.dataclass(frozen=True, slots=True)
class _Payload:
    """Book payload of the REST reply and of topic pushes.

    Attributes:
        symbol: Native symbol (``s``).
        bids: Bid rows (``b``).
        asks: Ask rows (``a``).
        update_id: Update ID (``u``).
        ts: REST venue time in UTC milliseconds, if sent.
    """

    symbol: str
    bids: list[list[str]]
    asks: list[list[str]]
    update_id: int
    ts: int | None


def _string_pairs(rows: object) -> list[list[str]]:
    """Checks that ``rows`` is a list of ``[price, quantity]`` string pairs.

    Args:
        rows: Parsed JSON value.

    Returns:
        The rows.

    Raises:
        errors.VenueUnavailableError: For anything else.
    """
    if not isinstance(rows, list) or not all(
        isinstance(row, list)
        and len(row) == 2
        and all(isinstance(item, str) for item in row)
        for row in rows
    ):
        raise common.unavailable()
    return rows


def _payload(data: object) -> _Payload:
    """Checks and returns a book payload (``s``, ``b``, ``a``, ``u``, ``ts``).

    Args:
        data: Parsed JSON value.

    Returns:
        The payload.

    Raises:
        errors.VenueUnavailableError: For a malformed payload.
    """
    if not isinstance(data, dict):
        raise common.unavailable()
    symbol, timestamp = data.get("s"), data.get("ts")
    if not isinstance(symbol, str):
        raise common.unavailable()
    return _Payload(
        symbol=symbol,
        bids=_string_pairs(data.get("b")),
        asks=_string_pairs(data.get("a")),
        update_id=_u64(data.get("u")),
        ts=None if timestamp is None else _u64(timestamp),
    )


def parse_snapshot(
    status: int, body: str, symbol: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a REST order-book reply.

    Args:
        status: HTTP status.
        body: Response text.
        symbol: Native symbol.
        received_at_ms: Receipt time.

    Returns:
        Snapshot with its update ID and venue time.

    Raises:
        errors.JosephError: HTTP 403 and codes 10006 and 10018 (rate
            limited), code 10001 (validation) and malformed data
            (unavailable).
    """
    if status == 403:
        raise common.rate_limited("bybit")
    reply = common.loads(body)
    code = reply.get("retCode") if isinstance(reply, dict) else None
    if not isinstance(code, int) or isinstance(code, bool):
        raise common.unavailable()
    if code in _THROTTLED:
        raise common.rate_limited("bybit")
    if code == _INVALID:
        raise common.invalid()
    if code != 0 or status != 200:
        raise common.unavailable("bybit rejected the order book request")
    book = _payload(reply.get("result"))
    if book.symbol != symbol:
        raise common.unavailable()
    return local_book.BookSnapshot(
        bids=common.text_levels(book.bids),
        asks=common.text_levels(book.asks),
        sequence=book.update_id,
        venue_ts_ms=received_at_ms if book.ts is None else book.ts,
        received_at_ms=received_at_ms,
    )


def parse_frame(
    raw: str, topic: str, received_at_ms: int
) -> local_book.BookUpdate | None:
    """Parses one WebSocket text on ``topic`` into a book update.

    Args:
        raw: Frame text.
        topic: Subscribed topic such as ``orderbook.200.BTCUSDT``.
        received_at_ms: Receipt time.

    Returns:
        Snapshot or increment; ``None`` for replies, pongs, other topics.

    Raises:
        errors.VenueUnavailableError: For a rejected subscription or a
            malformed push.
    """
    frame = common.loads(raw)
    if not isinstance(frame, dict):
        raise common.unavailable()
    kind, timestamp = frame.get("type"), frame.get("ts")
    success = frame.get("success")
    data = frame.get("data")
    if (
        not (frame.get("topic") is None or isinstance(frame.get("topic"), str))
        or not (kind is None or isinstance(kind, str))
        or not (timestamp is None or _is_u64(timestamp))
        or not (success is None or isinstance(success, bool))
    ):
        raise common.unavailable()
    book = None if data is None else _payload(data)
    if success is False:
        raise common.unavailable("bybit rejected the subscription")
    if frame.get("topic") != topic:
        return None
    if book is None or timestamp is None:
        raise common.unavailable()
    bids = common.text_levels(book.bids)
    asks = common.text_levels(book.asks)
    if kind == "snapshot":
        return local_book.BookSnapshot(
            bids=bids,
            asks=asks,
            sequence=book.update_id,
            venue_ts_ms=timestamp,
            received_at_ms=received_at_ms,
        )
    if kind == "delta":
        return local_book.BookDelta(
            first=book.update_id,
            last=book.update_id,
            prev=None,
            bids=bids,
            asks=asks,
            venue_ts_ms=timestamp,
            received_at_ms=received_at_ms,
        )
    raise common.unavailable()


class Decoder:
    """Decodes the order-book topic of one symbol."""

    def __init__(self, topic: str) -> None:
        """Initializes the decoder.

        Args:
            topic: Subscribed topic.
        """
        self._topic = topic

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts one push into a book update.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            The update, or nothing.
        """
        update = parse_frame(raw, self._topic, received_at_ms)
        return [] if update is None else [update]


def topic(symbol: str) -> str:
    """Returns the order-book topic of ``symbol``.

    Args:
        symbol: Native symbol.

    Returns:
        Topic such as ``orderbook.200.BTCUSDT``.
    """
    return f"orderbook.{LIVE_DEPTH}.{symbol}"


class BybitBookFeed(common.WsBookFeed):
    """Bybit books from the REST book and the order-book topic."""

    def __init__(
        self,
        rest: http.VenueHttp,
        clock: clock_lib.Clock,
        connect: ws.ConnectFn = common.book_connect,
        spot_ws: str = SPOT_WS_URL,
        linear_ws: str = LINEAR_WS_URL,
    ) -> None:
        """Initializes the feed.

        Args:
            rest: Rate-limited HTTP client of the REST origin.
            clock: UTC receipt clock.
            connect: WebSocket connector.
            spot_ws: Public spot WebSocket URL.
            linear_ws: Public linear WebSocket URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._spot_ws = spot_ws
        self._linear_ws = linear_ws

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot and linear books with contiguous update IDs.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        spot, _ = resolve_market(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.CONTIGUOUS,
            live_depth=LIVE_DEPTH,
            snapshot_depth=(
                SPOT_SNAPSHOT_DEPTH if spot else LINEAR_SNAPSHOT_DEPTH
            ),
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
        spot, symbol = resolve_market(instrument)
        status, body = await self._rest.get_reply(
            "/v5/market/orderbook",
            {
                "category": "spot" if spot else "linear",
                "symbol": symbol,
                "limit": depth,
            },
        )
        snapshot = parse_snapshot(status, body, symbol, self._clock.now_ms())
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the order-book subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        spot, symbol = resolve_market(instrument)
        subscribe = {"op": "subscribe", "args": [topic(symbol)]}
        return common.Channel(
            url=self._spot_ws if spot else self._linear_ws,
            subscribe=(json.dumps(subscribe),),
            keepalive=(PING, PING_EVERY_S),
            idle_s=IDLE_S,
        )

    async def _decoder(self, instrument: instruments.InstrumentId) -> Decoder:
        """Returns a decoder of ``instrument``'s topic.

        Args:
            instrument: Instrument.

        Returns:
            Decoder.
        """
        _, symbol = resolve_market(instrument)
        return Decoder(topic(symbol))
