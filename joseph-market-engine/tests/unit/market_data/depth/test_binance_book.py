# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Binance order-book parsers, REST seeding and sequence rules."""

from __future__ import annotations

import contextlib
import json
from collections.abc import AsyncIterator
from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import binance
from joseph.market_data.domain import local_book


class _Clock:
    """Clock fixed at one time."""

    def now_ms(self) -> int:
        """Returns the fixed time.

        Returns:
            Milliseconds.
        """
        return 1_700_000_000_000


class _Rest:
    """Scripted ``get_reply`` client.

    Attributes:
        replies: Replies in request order.
        requests: Paths and parameters requested.
    """

    def __init__(self, replies: list[tuple[int, str]]) -> None:
        """Initializes the client.

        Args:
            replies: Replies in request order.
        """
        self.replies = replies
        self.requests: list[tuple[str, dict[str, Any] | None]] = []

    async def get_reply(
        self, path: str, params: dict[str, Any] | None = None
    ) -> tuple[int, str]:
        """Returns the next reply.

        Args:
            path: Request path.
            params: Query parameters.

        Returns:
            Status and body.
        """
        self.requests.append((path, params))
        return self.replies.pop(0)


class _Socket:
    """Scripted WebSocket connection.

    Attributes:
        frames: Frames to receive.
        sent: Frames sent.
    """

    def __init__(self, frames: list[str]) -> None:
        """Initializes the connection.

        Args:
            frames: Frames to receive.
        """
        self.frames = frames
        self.sent: list[str] = []

    async def send(self, message: str) -> None:
        """Records a sent frame.

        Args:
            message: Frame.
        """
        self.sent.append(message)

    async def recv(self) -> str:
        """Returns the next frame.

        Returns:
            Frame text.

        Raises:
            errors.VenueUnavailableError: Once the script ends.
        """
        if not self.frames:
            raise errors.VenueUnavailableError("closed")
        return self.frames.pop(0)


def _event(first: int, last: int, prev: int | None = None) -> str:
    """Builds a diff event of BTCUSDT.

    Args:
        first: ``U``.
        last: ``u``.
        prev: ``pu`` of USD-M events.

    Returns:
        Frame text.
    """
    event: dict[str, Any] = {
        "e": "depthUpdate",
        "E": 1,
        "s": "BTCUSDT",
        "U": first,
        "u": last,
        "b": [["100.0", "1"]],
        "a": [],
    }
    if prev is not None:
        event["pu"] = prev
    return json.dumps(event)


def _depth(last_update_id: int) -> tuple[int, str]:
    """Builds a depth reply.

    Args:
        last_update_id: ``lastUpdateId``.

    Returns:
        Status and body.
    """
    body = {
        "lastUpdateId": last_update_id,
        "bids": [["99", "1"]],
        "asks": [["101", "1"]],
    }
    return 200, json.dumps(body)


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Binance fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("binance"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        perp = binance.perpetual(instrument)
        book_fixtures.replay(
            name,
            case,
            binance.Decoder(instrument.venue_market_id, perp),
            binance.parse_snapshot,
            (
                local_book.SequenceRule.CHAINED
                if perp
                else local_book.SequenceRule.BRIDGED
            ),
            binance.LIVE_DEPTH,
        )


def test_validates_ids_and_capabilities() -> None:
    """Serves spot bridged and perpetuals chained; rejects bad symbols."""
    feed = binance.BinanceBookFeed(_Rest([]), _Rest([]), _Clock())  # type: ignore[arg-type]  # test double
    spot = feed.capabilities(
        instruments.InstrumentId.parse("binance:spot:BTCUSDT")
    )
    perp = feed.capabilities(
        instruments.InstrumentId.parse("binance:perp:BTCUSDT")
    )
    assert spot.rule is local_book.SequenceRule.BRIDGED
    assert perp.rule is local_book.SequenceRule.CHAINED
    assert (perp.live_depth, perp.snapshot_depth) == (1_000, 1_000)
    assert perp.live_source == "binance.ws"
    with pytest.raises(errors.ValidationFailedError):
        binance.perpetual(
            instruments.InstrumentId.parse("binance:spot:btcusdt")
        )
    with pytest.raises(errors.ValidationFailedError):
        binance.perpetual(instruments.InstrumentId.parse("bybit:perp:BTCUSDT"))


async def test_rounds_perpetual_limits_up() -> None:
    """Rounds USD-M REST limits up and asks spot for the exact depth."""
    spot_rest, perp_rest = _Rest([_depth(1)]), _Rest([_depth(2)])
    feed = binance.BinanceBookFeed(spot_rest, perp_rest, _Clock())  # type: ignore[arg-type]  # test double
    book = await feed.snapshot(
        instruments.InstrumentId.parse("binance:perp:BTCUSDT"), 30
    )
    await feed.snapshot(
        instruments.InstrumentId.parse("binance:spot:BTCUSDT"), 30
    )
    assert perp_rest.requests == [
        ("/fapi/v1/depth", {"symbol": "BTCUSDT", "limit": 50})
    ]
    assert spot_rest.requests == [
        ("/api/v3/depth", {"symbol": "BTCUSDT", "limit": 30})
    ]
    assert book.source == "binance.rest"
    assert book.venue_sequence == 2


def _connector(socket: _Socket, urls: list[str]) -> Any:
    """Returns a connector that opens ``socket`` and records URLs.

    Args:
        socket: Scripted connection.
        urls: Receives the opened URLs.

    Returns:
        Connector.
    """

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_Socket]:
        """Records ``url`` and yields the scripted connection.

        Args:
            url: WebSocket URL.

        Yields:
            The connection.
        """
        urls.append(url)
        yield socket

    return connect


async def test_seeds_the_live_book_with_a_fresh_snapshot(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Retries a snapshot older than the first event, then yields in order.

    Args:
        monkeypatch: Removes the retry delay.
    """
    monkeypatch.setattr(binance, "SNAPSHOT_RETRY_S", 0)
    socket = _Socket(
        ['{"result":null,"id":1}', _event(5, 8, 4), _event(9, 9, 8)]
    )
    perp_rest = _Rest([_depth(3), _depth(6)])
    urls: list[str] = []
    feed = binance.BinanceBookFeed(
        _Rest([]),  # type: ignore[arg-type]  # test double
        perp_rest,  # type: ignore[arg-type]  # test double
        _Clock(),
        _connector(socket, urls),
    )
    updates = []
    with pytest.raises(errors.VenueUnavailableError):
        async for update in feed.connect(
            instruments.InstrumentId.parse("binance:perp:BTCUSDT")
        ):
            updates.append(update)
    assert urls == ["wss://fstream.binance.com/public/ws/btcusdt@depth@100ms"]
    assert len(perp_rest.requests) == 2
    assert isinstance(updates[0], local_book.BookSnapshot)
    assert updates[0].sequence == 6
    assert [u.last for u in updates[1:]] == [8, 9]  # type: ignore[union-attr]  # deltas only


async def test_gives_up_on_a_lagging_snapshot(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Fails the connection when three snapshots stay behind the stream.

    Args:
        monkeypatch: Removes the retry delay.
    """
    monkeypatch.setattr(binance, "SNAPSHOT_RETRY_S", 0)
    socket = _Socket([_event(5, 8)])
    spot_rest = _Rest([_depth(1), _depth(2), _depth(3)])
    feed = binance.BinanceBookFeed(
        spot_rest,  # type: ignore[arg-type]  # test double
        _Rest([]),  # type: ignore[arg-type]  # test double
        _Clock(),
        _connector(socket, []),
    )
    with pytest.raises(errors.VenueUnavailableError, match="lags"):
        async for _ in feed.connect(
            instruments.InstrumentId.parse("binance:spot:BTCUSDT")
        ):
            pass
    assert len(spot_rest.requests) == 3


def test_maps_failures() -> None:
    """Maps invalid symbols, other failures and malformed events."""
    with pytest.raises(errors.ValidationFailedError):
        binance.parse_snapshot(400, '{"code":-1121,"msg":"Invalid symbol."}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        binance.parse_snapshot(400, "{}", 0)
    with pytest.raises(errors.VenueUnavailableError):
        binance.parse_snapshot(
            200, '{"lastUpdateId":1,"bids":[["x","1"]],"asks":[]}', 0
        )
    assert (
        binance.parse_frame('{"result":null,"id":1}', "BTCUSDT", False, 0)
        is None
    )
    with pytest.raises(errors.VenueUnavailableError):
        binance.parse_frame('{"code":1,"msg":"bad"}', "BTCUSDT", False, 0)
    with pytest.raises(errors.VenueUnavailableError):
        binance.parse_frame(
            '{"e":"depthUpdate","s":"BTCUSDT"}', "BTCUSDT", False, 0
        )
    other = _event(1, 2).replace('"100.0"', '"bad"')
    assert binance.parse_frame(other, "ETHUSDT", False, 0) is None
