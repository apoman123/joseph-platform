# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bitget order-book parsers, resync and REST requests."""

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
from joseph.market_data.adapters.depth import bitget
from joseph.market_data.domain import local_book


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Bitget fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("bitget"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        book_fixtures.replay(
            name,
            case,
            bitget.Decoder(*bitget.book_market(instrument)),
            bitget.parse_snapshot,
            local_book.SequenceRule.LINKED,
            bitget.LIVE_DEPTH,
        )


def test_maps_failures() -> None:
    """Maps unknown symbols, throttles, error events and bad IDs."""
    with pytest.raises(errors.ValidationFailedError):
        bitget.parse_snapshot(400, '{"code":"40034","data":null}', 0)
    with pytest.raises(errors.RateLimitedError):
        bitget.parse_snapshot(200, '{"code":"429","data":null}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        bitget.parse_snapshot(200, '{"code":"50001"}', 0)
    decoder = bitget.Decoder(True, "BTCUSDT")
    with pytest.raises(errors.ValidationFailedError):
        decoder.frame('{"event":"error","code":30001,"msg":"x"}', 0)
    assert decoder.frame("pong", 0) == []
    for text in ("okx:spot:BTCUSDT", "bitget:spot:BTC_USDT"):
        with pytest.raises(errors.ValidationFailedError):
            bitget.book_market(instruments.InstrumentId.parse(text))
    assert (bitget.perp_limit(30), bitget.perp_limit(500)) == (50, 100)


@pytest.mark.asyncio
async def test_requests_spot_and_futures_books() -> None:
    """Asks the spot and futures endpoints with their own limits."""
    reply = {
        "code": "00000",
        "data": {"asks": [["101", "1"]], "bids": [["100", "2"]], "ts": "5"},
    }
    async with httpx.AsyncClient() as client:
        rest = http.VenueHttp(
            instruments.Venue.BITGET, bitget.REST_URL, client=client
        )
        feed = bitget.BitgetBookFeed(rest, clock.ManualClock(9))
        with respx.mock(base_url=bitget.REST_URL) as router:
            spot = router.get("/api/v2/spot/market/orderbook").respond(
                json=reply
            )
            perp = router.get("/api/v2/mix/market/orderbook").respond(
                json=reply
            )
            book = await feed.snapshot(
                instruments.InstrumentId.parse("bitget:spot:BTCUSDT"), 20
            )
            await feed.snapshot(
                instruments.InstrumentId.parse("bitget:perp:BTCUSDT"), 20
            )
        assert spot.calls.last.request.url.params["limit"] == "20"
        assert spot.calls.last.request.url.params["type"] == "step0"
        assert perp.calls.last.request.url.params["limit"] == "50"
        assert perp.calls.last.request.url.params["productType"] == (
            "USDT-FUTURES"
        )
    assert book.source == "bitget.rest"
    assert book.to_contract()["bids"] == [["100", "2"]]
    channel = await feed._channel(
        instruments.InstrumentId.parse("bitget:perp:ETHUSDT")
    )
    assert json.loads(channel.subscribe[0])["args"] == [
        {"instType": "USDT-FUTURES", "channel": "books", "instId": "ETHUSDT"}
    ]
    capabilities = feed.capabilities(
        instruments.InstrumentId.parse("bitget:spot:BTCUSDT")
    )
    assert capabilities.snapshot_depth == bitget.SPOT_SNAPSHOT_DEPTH
