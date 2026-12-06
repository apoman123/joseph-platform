# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Hyperliquid perpetual L2 order books, main dex and HIP-3.

Mirrors the book part of the Rust ``hyperliquid`` module. The ``l2Book``
subscription pushes the top 20 levels per side as full snapshots; an older
snapshot is ignored. One-shot books use ``POST /info`` ``l2Book``. Joseph
IDs are the main-dex coin (``BTC``) or ``{dex}/{COIN}`` for a HIP-3 coin,
which the venue names ``{dex}:{COIN}``.

* https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/info-endpoint
* https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions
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

REST_URL = "https://api.hyperliquid.xyz"
"""HTTP origin serving ``POST /info``."""
WS_URL = "wss://api.hyperliquid.xyz/ws"
"""Public WebSocket URL."""
BOOK_LEVELS = 20
"""Levels per side that ``l2Book`` publishes."""
PING = '{"method":"ping"}'
"""Application heartbeat; the venue closes connections silent for 60 s."""
PING_EVERY_S = 30.0
"""Period between heartbeats."""
IDLE_S = 65.0
"""Longest silence tolerated."""
REST_SOURCE = "hyperliquid.rest"
WS_SOURCE = "hyperliquid.ws"
_NAME = re.compile(r"[A-Za-z0-9]{1,32}")
_DEX = re.compile(r"[a-z0-9]{1,16}")
_INVALID_STATUSES = frozenset({400, 422})


def coin(instrument: instruments.InstrumentId) -> str:
    """Returns the native coin of a Hyperliquid perpetual.

    Args:
        instrument: ``hyperliquid:perp:BTC`` or a HIP-3
            ``hyperliquid:perp:{dex}/{COIN}`` ID.

    Returns:
        ``BTC`` or ``{dex}:{COIN}``.

    Raises:
        errors.ValidationFailedError: For other venues or market types and
            names other than 1-32 ASCII letters and digits, optionally after
            a dex of 1-16 lowercase letters and digits and a slash.
    """
    native = instrument.venue_market_id
    dex, slash, name = native.partition("/")
    if not slash:
        dex, name = "", native
    if (
        instrument.venue is not instruments.Venue.HYPERLIQUID
        or instrument.market_type is not instruments.MarketType.PERP
        or not _NAME.fullmatch(name)
        or (slash and not _DEX.fullmatch(dex))
    ):
        raise errors.ValidationFailedError("invalid Hyperliquid market ID")
    return f"{dex}:{name}" if slash else name


def _book(data: object, coin_name: str) -> local_book.BookSnapshot | None:
    """Checks an ``l2Book`` payload and returns its snapshot.

    Args:
        data: Parsed JSON payload.
        coin_name: Expected native coin.

    Returns:
        The snapshot without receipt time, or ``None`` for another coin.

    Raises:
        errors.VenueUnavailableError: For a malformed payload or levels.
    """
    if not isinstance(data, dict):
        raise common.unavailable()
    name, time, levels = data.get("coin"), data.get("time"), data.get("levels")
    if (
        not isinstance(name, str)
        or not (
            time is None
            or (
                isinstance(time, int)
                and not isinstance(time, bool)
                and 0 <= time < 2**64
            )
        )
        or not isinstance(levels, list)
        or len(levels) != 2
    ):
        raise common.unavailable()
    sides = []
    for rows in levels:
        if not isinstance(rows, list) or not all(
            isinstance(row, dict)
            and isinstance(row.get("px"), str)
            and isinstance(row.get("sz"), str)
            for row in rows
        ):
            raise common.unavailable()
        sides.append([(row["px"], row["sz"]) for row in rows])
    if name != coin_name:
        return None
    return local_book.BookSnapshot(
        bids=common.text_levels(sides[0]),
        asks=common.text_levels(sides[1]),
        sequence=None,
        venue_ts_ms=-1 if time is None else time,
    )


def _received(
    snapshot: local_book.BookSnapshot, received_at_ms: int
) -> local_book.BookSnapshot:
    """Stamps ``snapshot`` with its receipt time.

    Args:
        snapshot: Snapshot from ``_book``.
        received_at_ms: Receipt time, also the venue time when absent.

    Returns:
        Snapshot.
    """
    return local_book.BookSnapshot(
        bids=snapshot.bids,
        asks=snapshot.asks,
        sequence=None,
        venue_ts_ms=(
            received_at_ms if snapshot.venue_ts_ms < 0 else snapshot.venue_ts_ms
        ),
        received_at_ms=received_at_ms,
    )


def parse_book_reply(
    status: int, body: str, coin_name: str, received_at_ms: int
) -> local_book.BookSnapshot:
    """Parses a REST ``l2Book`` reply.

    Args:
        status: HTTP status.
        body: Response text.
        coin_name: Native coin.
        received_at_ms: Receipt time.

    Returns:
        Snapshot.

    Raises:
        errors.JosephError: HTTP 400 and 422 (validation); other failures,
            another coin and malformed levels (unavailable).
    """
    if status in _INVALID_STATUSES:
        raise common.invalid()
    if status != 200:
        raise common.unavailable("hyperliquid rejected the order book request")
    snapshot = _book(common.loads(body), coin_name)
    if snapshot is None:
        raise common.unavailable()
    return _received(snapshot, received_at_ms)


def parse_book_frame(
    raw: str, coin_name: str, received_at_ms: int
) -> local_book.BookSnapshot | None:
    """Parses one WebSocket text into a book snapshot.

    Args:
        raw: Frame text.
        coin_name: Native coin.
        received_at_ms: Receipt time.

    Returns:
        Snapshot; ``None`` for replies, pongs, other channels and coins.

    Raises:
        errors.VenueUnavailableError: For an error channel or a malformed
            push.
    """
    frame = common.loads(raw)
    if not isinstance(frame, dict):
        raise common.unavailable()
    channel = frame.get("channel")
    if not (channel is None or isinstance(channel, str)):
        raise common.unavailable()
    if channel == "error":
        raise common.unavailable("hyperliquid rejected the subscription")
    if channel != "l2Book":
        return None
    data = frame.get("data")
    if data is None:
        raise common.unavailable()
    snapshot = _book(data, coin_name)
    return None if snapshot is None else _received(snapshot, received_at_ms)


class Decoder:
    """Decodes the ``l2Book`` pushes of one coin."""

    def __init__(self, coin_name: str) -> None:
        """Initializes the decoder.

        Args:
            coin_name: Native coin.
        """
        self._coin = coin_name

    def frame(
        self, raw: str, received_at_ms: int
    ) -> list[local_book.BookUpdate]:
        """Converts one push into a snapshot.

        Args:
            raw: Frame text.
            received_at_ms: Receipt time.

        Returns:
            The snapshot, or nothing.
        """
        snapshot = parse_book_frame(raw, self._coin, received_at_ms)
        return [] if snapshot is None else [snapshot]


class HyperliquidBookFeed(common.WsBookFeed):
    """Hyperliquid books from ``l2Book`` replies and pushes."""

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
        """Serves 20-level snapshot books of main-dex and HIP-3 perpetuals.

        Args:
            instrument: Instrument.

        Returns:
            Capabilities.
        """
        coin(instrument)
        return order_books.BookCapabilities(
            rule=local_book.SequenceRule.SNAPSHOTS_ONLY,
            live_depth=BOOK_LEVELS,
            snapshot_depth=BOOK_LEVELS,
            live_source=WS_SOURCE,
        )

    async def snapshot(
        self, instrument: instruments.InstrumentId, depth: int
    ) -> market.OrderBook:
        """Fetches the REST ``l2Book``.

        Args:
            instrument: Instrument.
            depth: Levels per side to keep.

        Returns:
            Order book.
        """
        coin_name = coin(instrument)
        status, body = await self._rest.post_reply(
            "/info", {"type": "l2Book", "coin": coin_name}
        )
        snapshot = parse_book_reply(
            status, body, coin_name, self._clock.now_ms()
        )
        return local_book.rest_book(instrument, REST_SOURCE, snapshot, depth)

    async def _channel(
        self, instrument: instruments.InstrumentId
    ) -> common.Channel:
        """Returns the ``l2Book`` subscription of ``instrument``.

        Args:
            instrument: Instrument.

        Returns:
            Channel.
        """
        subscribe = {
            "method": "subscribe",
            "subscription": {"type": "l2Book", "coin": coin(instrument)},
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
        return Decoder(coin(instrument))
