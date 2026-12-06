# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Hyperliquid order-book parsers, HIP-3 coins and REST books."""

from __future__ import annotations

import functools
import json
from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import hyperliquid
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
    """Scripted ``post_reply`` client.

    Attributes:
        reply: Reply to every request.
        requests: Bodies posted.
    """

    def __init__(self, reply: tuple[int, str]) -> None:
        """Initializes the client.

        Args:
            reply: Reply to every request.
        """
        self.reply = reply
        self.requests: list[tuple[str, dict[str, Any]]] = []

    async def post_reply(
        self, path: str, body: dict[str, Any]
    ) -> tuple[int, str]:
        """Returns the reply.

        Args:
            path: Request path.
            body: JSON body.

        Returns:
            Status and body.
        """
        self.requests.append((path, body))
        return self.reply


def _rest(
    status: int, body: str, at: int, *, coin: str
) -> local_book.BookSnapshot:
    """Parses a REST reply of ``coin``.

    Args:
        status: HTTP status.
        body: Response text.
        at: Receipt time.
        coin: Native coin.

    Returns:
        Snapshot.
    """
    return hyperliquid.parse_book_reply(status, body, coin, at)


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Hyperliquid fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("hyperliquid"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        coin = hyperliquid.coin(instrument)

        book_fixtures.replay(
            name,
            case,
            hyperliquid.Decoder(coin),
            functools.partial(_rest, coin=coin),
            local_book.SequenceRule.SNAPSHOTS_ONLY,
            hyperliquid.BOOK_LEVELS,
        )


@pytest.mark.parametrize(
    ("text", "coin"),
    [
        ("hyperliquid:perp:BTC", "BTC"),
        ("hyperliquid:perp:xyz/TSLA", "xyz:TSLA"),
        ("hyperliquid:perp:kBONK", "kBONK"),
    ],
)
def test_maps_coins(text: str, coin: str) -> None:
    """Maps main-dex and HIP-3 IDs to native coins.

    Args:
        text: Instrument ID.
        coin: Expected coin.
    """
    assert hyperliquid.coin(instruments.InstrumentId.parse(text)) == coin


@pytest.mark.parametrize(
    "text",
    [
        "hyperliquid:perp:XYZ/TSLA",
        "hyperliquid:perp:xyz/TS-LA",
        "hyperliquid:spot:BTC",
    ],
)
def test_rejects_malformed_coins(text: str) -> None:
    """Rejects uppercase dexes, punctuation and spot IDs.

    Args:
        text: Instrument ID.
    """
    with pytest.raises(errors.ValidationFailedError):
        hyperliquid.coin(instruments.InstrumentId.parse(text))


async def test_fetches_rest_books() -> None:
    """Posts ``l2Book`` for the native coin and keeps ``depth`` levels."""
    body = {
        "coin": "xyz:TSLA",
        "time": 5,
        "levels": [
            [
                {"px": "431", "sz": "2", "n": 1},
                {"px": "430", "sz": "1", "n": 1},
            ],
            [{"px": "432", "sz": "3", "n": 1}],
        ],
    }
    rest = _Rest((200, json.dumps(body)))
    feed = hyperliquid.HyperliquidBookFeed(rest, _Clock())  # type: ignore[arg-type]  # test double
    instrument = instruments.InstrumentId.parse("hyperliquid:perp:xyz/TSLA")
    book = await feed.snapshot(instrument, 1)
    assert rest.requests == [("/info", {"type": "l2Book", "coin": "xyz:TSLA"})]
    assert book.to_contract()["bids"] == [["431", "2"]]
    assert book.source == "hyperliquid.rest"
    caps = feed.capabilities(instrument)
    assert (caps.live_depth, caps.snapshot_depth) == (20, 20)


def test_maps_failures() -> None:
    """Maps HTTP 400/422 to validation and other replies to unavailable."""
    with pytest.raises(errors.ValidationFailedError):
        hyperliquid.parse_book_reply(400, "", "BTC", 0)
    with pytest.raises(errors.VenueUnavailableError):
        hyperliquid.parse_book_reply(404, "", "BTC", 0)
    with pytest.raises(errors.VenueUnavailableError):
        hyperliquid.parse_book_reply(200, "null", "BTC", 0)
    with pytest.raises(errors.VenueUnavailableError):
        hyperliquid.parse_book_frame('{"channel":"error","data":"x"}', "BTC", 0)
    assert hyperliquid.parse_book_frame('{"channel":"pong"}', "BTC", 0) is None
