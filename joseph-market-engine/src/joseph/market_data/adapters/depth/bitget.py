# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bitget spot and USDT perpetual L2 order books.

Mirrors the Rust ``bitget_book`` module. The live book subscribes to the
public v2 ``books`` channel (every level): the first push is a snapshot with
``pseq`` 0, and each update's ``pseq`` must equal the previous push's
``seq``. Bitget removed the ``checksum`` field from its depth channels in
2026, so the book relies on ``seq``/``pseq``; a stray checksum is ignored.
One-shot books use ``GET /api/v2/spot/market/orderbook`` (at most 150
levels) and ``GET /api/v2/mix/market/orderbook`` (at most 100).

* https://www.bitget.com/api-doc/spot/websocket/public/Depth-Channel
* https://www.bitget.com/api-doc/contract/websocket/public/Order-Book-Channel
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

REST_URL = "https://api.bitget.com"
"""Public REST origin."""
WS_URL = "wss://ws.bitget.com/v2/ws/public"
"""Public v2 WebSocket URL of the ``books`` channel."""
LIVE_DEPTH = 1_000
"""Levels per side kept from the full-depth ``books`` channel."""
SPOT_SNAPSHOT_DEPTH = 150
"""Most spot levels one REST request returns."""
PERP_SNAPSHOT_DEPTH = 100
"""Most futures levels one REST request returns."""
PERP_LIMITS = (1, 5, 15, 50, 100)
"""``limit`` values the futures order-book endpoint accepts."""
PING = "ping"
"""Application heartbeat; Bitget closes a connection without pings."""
PING_EVERY_S = 25.0
"""Period between heartbeats."""
IDLE_S = 60.0
"""Longest silence tolerated."""
REST_SOURCE = "bitget.rest"
WS_SOURCE = "bitget.ws"
_UNKNOWN_INSTRUMENT = frozenset({"40034", "40019", "30001"})
_THROTTLED = "429"
_SYMBOL = re.compile(r"[A-Z0-9]{1,32}")


def book_market(instrument: instruments.InstrumentId) -> tuple[bool, str]:
    """Returns whether ``instrument`` is spot and its native symbol.

    Args:
        instrument: Instrument.

    Returns:
        ``(spot, symbol)``, such as ``(True, "BTCUSDT")``.

    Raises:
        errors.ValidationFailedError: For other venues, market types or
            symbols.
    """
    symbol = instrument.venue_market_id
    if (
        instrument.venue is instruments.Venue.BITGET
        and instrument.market_type
        in (instruments.MarketType.SPOT, instruments.MarketType.PERP)
        and _SYMBOL.fullmatch(symbol)
    ):
        return instrument.market_type is instruments.MarketType.SPOT, symbol
    raise errors.ValidationFailedError("invalid Bitget market ID")


def inst_type(spot: bool) -> str:
    """Returns the WebSocket ``instType`` of a spot or futures book.

    Args:
        spot: Whether the book is spot.

    Returns:
        ``SPOT`` or ``USDT-FUTURES``.
    """
    return "SPOT" if spot else "USDT-FUTURES"


def perp_limit(depth: int) -> int:
    """Returns the smallest futures ``limit`` the endpoint accepts.

    Args:
        depth: Levels per side wanted.

    Returns:
        Limit.
    """
    return next(
        (limit for limit in PERP_LIMITS if limit >= depth), PERP_SNAPSHOT_DEPTH
    )


def _code(value: object) -> str:
    """Returns an error code given as text or a number.

    Args:
        value: Code.

    Returns:
        Code text, empty when absent.
    """
    if isinstance(value, bool):
        return ""
    if isinstance(value, str | int):
        return str(value)
    return ""


def _failure(code: str) -> errors.JosephError:
    """Maps a Bitget error code to a domain error.

    Args:
        code: Bitget error code.

    Returns:
        Error.
    """
    if code in _UNKNOWN_INSTRUMENT:
        return common.invalid()
    if code == _THROTTLED:
        return common.rate_limited("bitget")
    return common.unavailable("bitget rejected the order book request")


def _levels(rows: object) -> tuple[local_book.Level, ...]:
    """Parses ``[price, size]`` rows given as text or numbers.

    Args:
        rows: Rows.

    Returns:
        Levels.

    Raises:
        errors.VenueUnavailableError: For malformed rows.
    """
    if not isinstance(rows, list):
        raise common.unavailable()
    return common.text_levels(rows)


def parse_snapshot(
    status: int, body: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a REST book reply.

    Args:
        status: HTTP status.
        body: Response text.
        received_at_ms: Receipt time.

    Returns:
        Snapshot (REST books carry no sequence ID; a missing ``ts`` falls
        back to the receipt time).

    Raises:
        errors.JosephError: Unknown symbol (validation), throttle or
            malformed reply.
    """
    reply = common.loads(body)
    if not isinstance(reply, dict):
        raise common.unavailable()
    code = _code(reply.get("code"))
    if code != "00000":
        raise _failure(code)
    if status != 200:
        raise common.unavailable()
    data = reply.get("data")
    if not isinstance(data, dict):
        raise common.unavailable()
    ts = data.get("ts")
    venue_ts_ms = received_at_ms if ts is None else common.integer(ts)
    return local_book.BookSnapshot(
        bids=_levels(data.get("bids")),
        asks=_levels(data.get("asks")),
        sequence=None,
        venue_ts_ms=venue_ts_ms,
        received_at_ms=received_at_ms,
    )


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


class Decoder:
    """Decodes the ``books`` pushes of one instrument."""

    def __init__(self, spot: bool, symbol: str) -> None:
        """Initializes the decoder.

        Args:
            spot: Whether the book is spot.
            symbol: Native symbol.
        """
        self._inst_type = inst_type(spot)
        self._symbol = symbol

    def _wanted(self, message: dict[str, Any]) -> bool:
        """Returns whether ``message`` is a ``books`` push of this book.

        Args:
            message: Parsed frame.

        Returns:
            Whether to decode it.
        """
        arg = message.get("arg")
        return (
            "event" not in message
            and isinstance(arg, dict)
            and arg.get("channel") == "books"
            and arg.get("instType") == self._inst_type
            and arg.get("instId") == self._symbol
        )

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts a ``books`` push to a snapshot or an increment.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            Updates; none for ``pong``, replies and other channels.

        Raises:
            errors.JosephError: For an error event or a malformed push.
        """
        if raw == "pong":
            return []
        message = common.loads(raw)
        if not isinstance(message, dict):
            return []
        if message.get("event") == "error":
            raise _failure(_code(message.get("code")))
        if not self._wanted(message):
            return []
        action = message.get("action")
        rows = message.get("data")
        if not isinstance(rows, list):
            raise common.unavailable()
        updates: list[local_book.BookUpdate] = []
        for book in rows:
            if not isinstance(book, dict):
                raise common.unavailable()
            bids, asks = _levels(book.get("bids")), _levels(book.get("asks"))
            seq = _uint(book.get("seq"))
            ts = book.get("ts")
            if seq is None or not isinstance(ts, str):
                raise common.unavailable()
            venue_ts_ms = common.integer(ts)
            if action == "snapshot":
                updates.append(
                    local_book.BookSnapshot(
                        bids=bids,
                        asks=asks,
                        sequence=seq,
                        venue_ts_ms=venue_ts_ms,
                        received_at_ms=received_at_ms,
                    )
                )
            elif action == "update":
                updates.append(
                    local_book.BookDelta(
                        first=seq,
                        last=seq,
                        prev=_uint(book.get("pseq")),
                        bids=bids,
                        asks=asks,
                        venue_ts_ms=venue_ts_ms,
                        received_at_ms=received_at_ms,
                    )
                )
            else:
                raise common.unavailable()
        return updates


class BitgetBookFeed(common.WsBookFeed):
    """Bitget books from the REST book and the ``books`` channel."""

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
            ws_url: Public WebSocket URL.
        """
        super().__init__(clock, connect)
        self._rest = rest
        self._ws_url = ws_url

    def capabilities(
        self, instrument: instruments.InstrumentId
    ) -> order_books.BookCapabilities:
        """Serves spot and futures books whose increments name ``pseq``.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        spot, _ = book_market(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.LINKED,
            live_depth=LIVE_DEPTH,
            snapshot_depth=SPOT_SNAPSHOT_DEPTH if spot else PERP_SNAPSHOT_DEPTH,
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
        spot, symbol = book_market(instrument)
        if spot:
            path = "/api/v2/spot/market/orderbook"
            params: dict[str, Any] = {
                "symbol": symbol,
                "type": "step0",
                "limit": depth,
            }
        else:
            path = "/api/v2/mix/market/orderbook"
            params = {
                "symbol": symbol,
                "productType": "USDT-FUTURES",
                "limit": perp_limit(depth),
            }
        status, body = await self._rest.get_reply(path, params)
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
        spot, symbol = book_market(instrument)
        subscribe = {
            "op": "subscribe",
            "args": [
                {
                    "instType": inst_type(spot),
                    "channel": "books",
                    "instId": symbol,
                }
            ],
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
        return Decoder(*book_market(instrument))
