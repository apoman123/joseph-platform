# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Polled venues keep a bar open until the venue's data has settled.

Coinbase Exchange's REST candles lag the minute, so a bar read at its
boundary still misses trades. Coinbase and Kraken bars are final only
``public_venue.POLL_SETTLE_MS`` after they end, in history and in the polled
stream, and a settling bar is not reported as a gap. The fixtures are
synthetic.
"""

from __future__ import annotations

import asyncio
from typing import Any

import httpx
import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import bybit
from joseph.market_data.adapters import coinbase
from joseph.market_data.adapters import http
from joseph.market_data.adapters import kraken
from joseph.market_data.adapters import public_venue
from joseph.market_data.app import candle_store
from joseph.market_data.app import feed_router
from joseph.market_data.app import registry
from joseph.market_data.app import service
from joseph.market_data.domain import candles as candle_rules

_START = 1_795_000_020_000
_MINUTE = 60_000
_M1 = timeframes.Timeframe.M1
_PAXG = instruments.InstrumentId.parse("coinbase:spot:PAXG-USD")
_KRAKEN = instruments.InstrumentId.parse("kraken:spot:PAXGUSD")
_SETTLE = 15_000


def _route(request: httpx.Request) -> httpx.Response:
    """Answers Coinbase and Kraken candle and listing requests.

    Coinbase serves bars at ``_START`` and ``_START + 1 min``; Kraken one
    bar at ``_START``.

    Args:
        request: Request to a public venue.

    Returns:
        The venue's documented envelope.
    """
    path = request.url.path
    if path == "/products":
        return httpx.Response(
            200,
            json=[
                {
                    "id": "PAXG-USD",
                    "base_currency": "PAXG",
                    "quote_currency": "USD",
                    "quote_increment": "0.01",
                    "base_increment": "0.0001",
                    "base_min_size": "0.0001",
                    "status": "online",
                }
            ],
        )
    if path == "/products/PAXG-USD/candles":
        return httpx.Response(
            200,
            json=[
                [_START // 1000 + 60, 2649.5, 2653, 2650.5, 2652, 6],
                [_START // 1000, 2648, 2652, 2649, 2650.5, 4],
            ],
        )
    if path == "/0/public/OHLC":
        row: list[Any] = [_START // 1000, "1", "2", "1", "2", "1.5", "4", 3]
        return httpx.Response(
            200, json={"error": [], "result": {"PAXGUSD": [row], "last": 0}}
        )
    if path == "/0/public/AssetPairs":
        pair = {
            "altname": "PAXGUSD",
            "wsname": "PAXG/USD",
            "base": "PAXG",
            "quote": "ZUSD",
            "pair_decimals": 2,
            "lot_decimals": 8,
            "ordermin": "0.004",
            "tick_size": "0.01",
            "status": "online",
        }
        return httpx.Response(
            200, json={"error": [], "result": {"PAXGUSD": pair}}
        )
    raise AssertionError(f"unexpected request {request.url}")


async def _finals(
    adapter: public_venue.PublicVenueAdapter,
    instrument: instruments.InstrumentId,
) -> dict[int, bool]:
    """Reads two minutes of bars and maps each start to its finality.

    Args:
        adapter: Venue adapter.
        instrument: Instrument to read.

    Returns:
        ``{start_ms: is_final}``.
    """
    rows = await adapter.fetch_candles(
        instrument, _M1, _START, _START + 2 * _MINUTE
    )
    return {bar.start_ms - _START: bar.is_final for bar in rows}


@pytest.mark.asyncio
async def test_rest_bars_turn_final_once_settled() -> None:
    """A bar 5 s past its end is open; 16 s past its end it is final."""
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        clock = clock_lib.ManualClock(_START + 2 * _MINUTE + 5_000)
        cb = coinbase.CoinbaseAdapter(
            http.VenueHttp(
                instruments.Venue.COINBASE, coinbase.REST_URL, client=client
            ),
            clock,
        )
        kraken_clock = clock_lib.ManualClock(_START + _MINUTE + 5_000)
        kr = kraken.KrakenAdapter(
            http.VenueHttp(
                instruments.Venue.KRAKEN, kraken.REST_URL, client=client
            ),
            kraken_clock,
        )
        assert await _finals(cb, _PAXG) == {0: True, _MINUTE: False}
        clock.advance(11_000)
        assert await _finals(cb, _PAXG) == {0: True, _MINUTE: True}
        assert await _finals(kr, _KRAKEN) == {0: False}
        kraken_clock.advance(_SETTLE - 4_000)
        assert await _finals(kr, _KRAKEN) == {0: True}
        assert cb.capabilities().settle_ms == _SETTLE
        assert kr.capabilities().settle_ms == _SETTLE
        assert bybit.BybitAdapter.SETTLE_MS == 0
        await cb.close()
        await kr.close()


@pytest.mark.asyncio
async def test_polled_stream_finalizes_after_the_settle() -> None:
    """The REST-polled stream emits a bar's final only once it settled."""
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        clock = clock_lib.ManualClock(_START + _MINUTE + 30_000)
        adapter = coinbase.CoinbaseAdapter(
            http.VenueHttp(
                instruments.Venue.COINBASE, coinbase.REST_URL, client=client
            ),
            clock,
        )
        emitted: list[tuple[int, market.Candle]] = []
        done = asyncio.Event()

        async def on_candle(
            session: feed_router.FeedSession,
            candle: market.Candle,
            action: candle_rules.MergeAction,
        ) -> None:
            """Records each emitted bar with the clock time.

            Args:
                session: Session.
                candle: Emitted candle.
                action: Merge action.
            """
            del session, action
            emitted.append((clock.now_ms(), candle))

        async def sleep(seconds: float) -> None:
            """Advances the clock by the poll interval.

            Args:
                seconds: Requested delay.
            """
            clock.advance(int(seconds * 1000))
            if clock.now_ms() > _START + 2 * _MINUTE + 30_000:
                done.set()
            await asyncio.sleep(0)

        router = feed_router.FeedRouter(
            {adapter.venue: adapter},
            candle_store.CandleStore(),
            clock,
            on_candle=on_candle,
            sleep=sleep,
        )
        await router.acquire(_PAXG, _M1, quality.FeedMode.REST_POLL)
        await asyncio.wait_for(done.wait(), 5)
        await router.release(_PAXG, _M1, quality.FeedMode.REST_POLL)
        end = _START + 2 * _MINUTE
        finals = [
            at
            for at, bar in emitted
            if bar.start_ms == _START + _MINUTE and bar.is_final
        ]
        assert finals
        assert finals[0] >= end + _SETTLE
        early = [
            bar.is_final
            for at, bar in emitted
            if bar.start_ms == _START + _MINUTE and at < end + _SETTLE
        ]
        assert early
        assert not any(early)
        await router.close()
        await adapter.close()


@pytest.mark.asyncio
async def test_settling_bar_is_not_a_gap() -> None:
    """A batch read while the newest bar settles reports no gap."""
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        clock = clock_lib.ManualClock(_START + 2 * _MINUTE + 5_000)
        adapter = coinbase.CoinbaseAdapter(
            http.VenueHttp(
                instruments.Venue.COINBASE, coinbase.REST_URL, client=client
            ),
            clock,
        )
        adapters = {adapter.venue: adapter}
        store = candle_store.CandleStore()
        svc = service.MarketDataService(
            adapters,
            registry.InstrumentRegistry(adapters),
            store,
            feed_router.FeedRouter(adapters, store, clock),
            clock,
        )
        batch = await svc.get_batch(
            _PAXG, _M1, from_ms=_START, to_ms=_START + 2 * _MINUTE
        )
        assert [bar.is_final for bar in batch.candles] == [True, False]
        assert batch.gaps == ()
        await adapter.close()
