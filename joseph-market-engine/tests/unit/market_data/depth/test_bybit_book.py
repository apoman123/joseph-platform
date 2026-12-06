# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bybit order-book parsers, live topic and resync."""

from __future__ import annotations

import contextlib
import functools
import json
from collections.abc import AsyncIterator
from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import bybit
from joseph.market_data.domain import local_book


class _Clock:
    """Clock fixed at one time."""

    def now_ms(self) -> int:
        """Returns the fixed time.

        Returns:
            Milliseconds.
        """
        return 1_700_000_000_000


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


def _rest(
    status: int, body: str, at: int, *, symbol: str
) -> local_book.BookSnapshot:
    """Parses a REST reply of ``symbol``.

    Args:
        status: HTTP status.
        body: Response text.
        at: Receipt time.
        symbol: Native symbol.

    Returns:
        Snapshot.
    """
    return bybit.parse_snapshot(status, body, symbol, at)


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Bybit fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("bybit"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        _, symbol = bybit.resolve_market(instrument)

        book_fixtures.replay(
            name,
            case,
            bybit.Decoder(bybit.topic(symbol)),
            functools.partial(_rest, symbol=symbol),
            local_book.SequenceRule.CONTIGUOUS,
            bybit.LIVE_DEPTH,
        )


@pytest.mark.parametrize(
    "text",
    [
        "bybit:spot:BTCUSDT",
        "bybit:spot:S_btcusdt",
        "bybit:perp:BTC-USDT",
        "okx:perp:BTCUSDT",
    ],
)
def test_rejects_malformed_ids(text: str) -> None:
    """Rejects spot IDs without ``S_`` and non-alphanumeric symbols.

    Args:
        text: Instrument ID.
    """
    with pytest.raises(errors.ValidationFailedError):
        bybit.resolve_market(instruments.InstrumentId.parse(text))


def test_reports_capabilities() -> None:
    """Keeps 200 live levels; REST serves 200 spot and 500 linear levels."""
    feed = bybit.BybitBookFeed(None, _Clock())  # type: ignore[arg-type]  # test double
    spot = feed.capabilities(
        instruments.InstrumentId.parse("bybit:spot:S_BTCUSDT")
    )
    perp = feed.capabilities(
        instruments.InstrumentId.parse("bybit:perp:BTCUSDT")
    )
    assert (spot.live_depth, spot.snapshot_depth) == (200, 200)
    assert (perp.live_depth, perp.snapshot_depth) == (200, 500)
    assert perp.rule is local_book.SequenceRule.CONTIGUOUS
    assert perp.live_source == "bybit.ws"


async def test_subscribes_to_the_spot_topic() -> None:
    """Opens the spot URL, subscribes to the topic and yields its pushes."""
    snapshot = json.dumps(
        {
            "topic": "orderbook.200.BTCUSDT",
            "type": "snapshot",
            "ts": 5,
            "data": {"s": "BTCUSDT", "b": [["1", "2"]], "a": [], "u": 7},
        }
    )
    socket = _Socket([snapshot])
    urls: list[str] = []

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

    feed = bybit.BybitBookFeed(None, _Clock(), connect)  # type: ignore[arg-type]  # test double
    updates = []
    with pytest.raises(errors.VenueUnavailableError):
        async for update in feed.connect(
            instruments.InstrumentId.parse("bybit:spot:S_BTCUSDT")
        ):
            updates.append(update)
    assert urls == ["wss://stream.bybit.com/v5/public/spot"]
    assert json.loads(socket.sent[0]) == {
        "op": "subscribe",
        "args": ["orderbook.200.BTCUSDT"],
    }
    assert isinstance(updates[0], local_book.BookSnapshot)
    assert updates[0].sequence == 7


def test_rejects_malformed_pushes() -> None:
    """Rejects unknown push types and malformed payloads of any topic."""
    topic = "orderbook.200.BTCUSDT"
    other = (
        '{"topic":"orderbook.200.BTCUSDT","type":"other","ts":1,'
        '"data":{"s":"BTCUSDT","b":[],"a":[],"u":1}}'
    )
    with pytest.raises(errors.VenueUnavailableError):
        bybit.parse_frame(other, topic, 0)
    malformed = '{"topic":"orderbook.200.ETHUSDT","data":{"s":"ETHUSDT"}}'
    with pytest.raises(errors.VenueUnavailableError):
        bybit.parse_frame(malformed, topic, 0)
