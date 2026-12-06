# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Lighter order-book parsers, market lookup and resync."""

from __future__ import annotations

import json
from typing import Any

import httpx
import pytest
import respx

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import http
from joseph.market_data.adapters.depth import lighter
from joseph.market_data.domain import local_book

_BTC = instruments.InstrumentId.parse("lighter:perp:BTC")


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Lighter fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("lighter"):
        book_fixtures.replay(
            name,
            case,
            lighter.Decoder(case["params"]["market_id"]),
            lighter.parse_snapshot,
            local_book.SequenceRule.LINKED,
            lighter.LIVE_DEPTH,
        )


def test_parses_markets_and_failures() -> None:
    """Reads perpetual indexes and maps throttles and bad IDs."""
    markets = lighter.parse_markets(
        200,
        '{"code":200,"order_books":['
        '{"symbol":"ETH","market_id":0,"market_type":"perp"},'
        '{"symbol":"ETH/USDC","market_id":2048,"market_type":"spot"}]}',
    )
    assert markets == {"ETH": 0}
    with pytest.raises(errors.RateLimitedError):
        lighter.parse_markets(405, "{}")
    with pytest.raises(errors.VenueUnavailableError):
        lighter.parse_snapshot(200, '{"code":500,"message":"x"}', 0)
    for text in ("lighter:spot:BTC", "lighter:perp:BTC_USD"):
        with pytest.raises(errors.ValidationFailedError):
            lighter.symbol(instruments.InstrumentId.parse(text))


@pytest.mark.asyncio
async def test_resolves_markets_and_fetches_books() -> None:
    """Loads the catalog once, rejects unlisted symbols and aggregates."""
    catalog = {
        "code": 200,
        "order_books": [
            {"symbol": "BTC", "market_id": 1, "market_type": "perp"}
        ],
    }
    orders = {
        "code": 200,
        "asks": [
            {"price": "10.5", "remaining_base_amount": "1.0"},
            {"price": "10.5", "remaining_base_amount": "0.5"},
        ],
        "bids": [{"price": "10.0", "remaining_base_amount": "2"}],
    }
    now = clock.ManualClock(1_000)
    async with httpx.AsyncClient() as client:
        rest = http.VenueHttp(
            instruments.Venue.LIGHTER, lighter.REST_URL, client=client
        )
        feed = lighter.LighterBookFeed(rest, now)
        with respx.mock(base_url=lighter.REST_URL) as router:
            books = router.get("/orderBooks").respond(json=catalog)
            book_route = router.get("/orderBookOrders").respond(json=orders)
            book = await feed.snapshot(_BTC, 500)
            channel = await feed._channel(_BTC)
            with pytest.raises(errors.ValidationFailedError):
                await feed.market_id("DOGE")
            assert books.call_count == 1
            now.current_ms += lighter.MISS_RELOAD_MS
            with pytest.raises(errors.ValidationFailedError):
                await feed.market_id("DOGE")
            assert books.call_count == 2
        params = book_route.calls.last.request.url.params
        assert (params["market_id"], params["limit"]) == ("1", "250")
    assert book.to_contract()["asks"] == [["10.5", "1.5"]]
    assert book.snapshot_ts_ms == 1_000
    assert json.loads(channel.subscribe[0]) == {
        "type": "subscribe",
        "channel": "order_book/1",
    }
    assert channel.url == lighter.WS_URL
