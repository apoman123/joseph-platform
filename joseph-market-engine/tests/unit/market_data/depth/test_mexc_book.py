# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""MEXC order-book parsers, REST seeding and resync."""

from __future__ import annotations

import asyncio
import contextlib
import decimal
import json
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pytest
import respx

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters.depth import mexc
from joseph.market_data.domain import local_book

_BTC = instruments.InstrumentId.parse("mexc:perp:BTC_USDT")


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the MEXC fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("mexc"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        size = decimal.Decimal(case["params"]["contract_size"])
        book_fixtures.replay(
            name,
            case,
            mexc.Decoder(mexc.symbol(instrument), size),
            lambda status, body, at, size=size: mexc.parse_snapshot(
                status, body, at, size
            ),
            local_book.SequenceRule.BRIDGED,
            mexc.LIVE_DEPTH,
        )


def test_maps_failures() -> None:
    """Maps codes, single-version pushes, details and malformed IDs."""
    one = decimal.Decimal(1)
    with pytest.raises(errors.ValidationFailedError):
        mexc.parse_snapshot(200, '{"success":false,"code":1002}', 0, one)
    with pytest.raises(errors.RateLimitedError):
        mexc.parse_snapshot(200, '{"success":false,"code":510}', 0, one)
    with pytest.raises(errors.VenueUnavailableError):
        mexc.parse_snapshot(200, '{"success":false,"code":9999}', 0, one)
    decoder = mexc.Decoder("BTC_USDT", one)
    (delta,) = decoder.frame(
        '{"symbol":"BTC_USDT","channel":"push.depth","ts":5,'
        '"data":{"asks":[],"bids":[[1.5,"2",1]],"version":7}}',
        9,
    )
    assert isinstance(delta, local_book.BookDelta)
    assert (delta.first, delta.last, delta.venue_ts_ms) == (7, 7, 5)
    assert decoder.frame('{"channel":"pong","data":1}', 0) == []
    detail = (
        '{"success":true,"code":0,"data":[{"symbol":"ETH_USDT",'
        '"contractSize":0.01,"futureType":1}]}'
    )
    assert mexc.parse_contract_size(200, detail, "ETH_USDT") == (
        decimal.Decimal("0.01")
    )
    with pytest.raises(errors.ValidationFailedError):
        mexc.parse_contract_size(200, detail, "BTC_USDT")
    for text in ("mexc:spot:BTC_USDT", "mexc:perp:BTCUSDT"):
        with pytest.raises(errors.ValidationFailedError):
            mexc.symbol(instruments.InstrumentId.parse(text))


class _Pushes:
    """Scripted connection replaying ``frames``, then staying open.

    Attributes:
        frames: Frames to return in order.
        sent: Frames sent.
    """

    def __init__(self, frames: list[str]) -> None:
        """Initializes the connection.

        Args:
            frames: Frames to return in order.
        """
        self.frames = list(frames)
        self.sent: list[str] = []

    async def send(self, message: str) -> None:
        """Records a sent frame.

        Args:
            message: Frame.
        """
        self.sent.append(message)

    async def recv(self) -> str:
        """Returns the next frame, then waits forever.

        Returns:
            Frame.
        """
        if self.frames:
            return self.frames.pop(0)
        await asyncio.Event().wait()
        raise AssertionError("unreachable")


def _push(begin: int, end: int, bid: str) -> str:
    """Builds a BTC_USDT depth push.

    Args:
        begin: First version.
        end: Last version.
        bid: Bid price set to 10 contracts.

    Returns:
        Frame text.
    """
    return json.dumps(
        {
            "symbol": "BTC_USDT",
            "channel": "push.depth",
            "ts": 1_000 + end,
            "data": {
                "asks": [],
                "bids": [[bid, 10, 1]],
                "begin": begin,
                "end": end,
                "version": end,
            },
        }
    )


@pytest.mark.asyncio
async def test_seeds_live_pushes_with_a_snapshot() -> None:
    """Fetches a snapshot after the first push and yields it first."""
    connection = _Pushes(
        [
            '{"channel":"rs.sub.depth","data":"success"}',
            _push(99, 101, "99.5"),
            _push(102, 102, "99.6"),
        ]
    )

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_Pushes]:
        """Yields the scripted connection.

        Args:
            url: WebSocket URL.

        Yields:
            Connection.
        """
        assert url == mexc.WS_URL
        yield connection

    detail = {
        "success": True,
        "code": 0,
        "data": {"symbol": "BTC_USDT", "contractSize": 0.0001},
    }
    depth = {
        "success": True,
        "code": 0,
        "data": {
            "asks": [[101.0, 5, 1]],
            "bids": [[99.0, 5, 1]],
            "version": 100,
            "timestamp": 900,
        },
    }
    async with httpx.AsyncClient() as client:
        rest = http.VenueHttp(
            instruments.Venue.MEXC, mexc.REST_URL, client=client
        )
        feed = mexc.MexcBookFeed(rest, clock.ManualClock(5), connect)
        with respx.mock(base_url=mexc.REST_URL) as router:
            router.get("/api/v1/contract/detail").respond(json=detail)
            book_route = router.get("/api/v1/contract/depth/BTC_USDT").respond(
                json=depth
            )
            updates = feed.connect(_BTC)
            received = [await anext(updates) for _ in range(3)]
            await updates.aclose()  # type: ignore[attr-defined]  # async generator
        assert book_route.calls.last.request.url.params["limit"] == "1000"
    assert json.loads(connection.sent[0]) == {
        "method": "sub.depth",
        "param": {"symbol": "BTC_USDT"},
    }
    snapshot, first, second = received
    assert isinstance(snapshot, local_book.BookSnapshot)
    assert snapshot.sequence == 100
    assert isinstance(first, local_book.BookDelta)
    assert (first.first, first.last) == (99, 101)
    assert isinstance(second, local_book.BookDelta)
    book = local_book.LocalBook(local_book.SequenceRule.BRIDGED, 1_000)
    for update in received:
        book.apply(update)
    view = book.view(_BTC, mexc.WS_SOURCE, 5, 5, 5_000).to_contract()
    assert view["bids"] == [
        ["99.6", "0.001"],
        ["99.5", "0.001"],
        ["99", "0.0005"],
    ]
