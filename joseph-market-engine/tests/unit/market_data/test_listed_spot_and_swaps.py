# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Binance spot pairs and OKX USDT swaps are listed, so search finds them.

Both stream in the Rust Market; the Python adapters list them and serve
their bars from the matching endpoints. Every response is a local fixture.
"""

from __future__ import annotations

import decimal
from typing import Any

import httpx
import pytest

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.market_data.adapters import binance
from joseph.market_data.adapters import http
from joseph.market_data.adapters import okx

_NOW = 1_795_277_520_000
_MINUTE = 60_000
_START = _NOW - 10 * _MINUTE

_SPOT_INFO = {
    "symbols": [
        {
            "symbol": "BTCUSDT",
            "status": "TRADING",
            "baseAsset": "BTC",
            "quoteAsset": "USDT",
            "filters": [
                {"filterType": "PRICE_FILTER", "tickSize": "0.01000000"},
                {
                    "filterType": "LOT_SIZE",
                    "minQty": "0.00001000",
                    "maxQty": "9000.00000000",
                    "stepSize": "0.00001000",
                },
                {"filterType": "NOTIONAL", "minNotional": "5.00000000"},
            ],
        },
        {
            "symbol": "OLDUSDT",
            "status": "BREAK",
            "baseAsset": "OLD",
            "quoteAsset": "USDT",
            "filters": [],
        },
    ]
}
_PERP_INFO = {
    "symbols": [
        {
            "symbol": "BTCUSDT",
            "contractType": "PERPETUAL",
            "status": "TRADING",
            "baseAsset": "BTC",
            "quoteAsset": "USDT",
            "marginAsset": "USDT",
            "underlyingType": "COIN",
            "filters": [{"filterType": "PRICE_FILTER", "tickSize": "0.10"}],
        }
    ]
}


def _kline(start: int, close: str) -> list[Any]:
    """Builds a REST kline row.

    Args:
        start: Bar start, UTC epoch milliseconds.
        close: Close price.

    Returns:
        ``[openTime, o, h, l, c, v, closeTime, quoteVol, trades, takerBase]``.
    """
    end = start + _MINUTE - 1
    return [start, close, close, close, close, "2", end, "200", 7, "1"]


class _Binance:
    """Answers the futures and spot hosts, recording the paths asked.

    Attributes:
        paths: ``host path`` of every request, in order.
    """

    def __init__(self) -> None:
        """Starts with no requests."""
        self.paths: list[str] = []

    def __call__(self, request: httpx.Request) -> httpx.Response:
        """Answers one request.

        Args:
            request: Request to a Binance host.

        Returns:
            The fixture response.

        Raises:
            AssertionError: For an unexpected request.
        """
        host, path = request.url.host, request.url.path
        self.paths.append(f"{host} {path}")
        spot = host == "data-api.binance.vision"
        if path.endswith("/exchangeInfo"):
            return httpx.Response(200, json=_SPOT_INFO if spot else _PERP_INFO)
        if path == "/fapi/v1/fundingInfo":
            return httpx.Response(200, json=[])
        if path in ("/api/v3/klines", "/fapi/v1/klines"):
            close = "100" if spot else "101"
            return httpx.Response(200, json=[_kline(_START, close)])
        if path == "/api/v3/ticker/24hr":
            return httpx.Response(
                200,
                json={
                    "lastPrice": "100.5",
                    "volume": "12",
                    "quoteVolume": "1206",
                    "priceChangePercent": "1.5",
                },
            )
        if path == "/api/v3/ticker/bookTicker":
            return httpx.Response(
                200, json={"bidPrice": "100.4", "askPrice": "100.6"}
            )
        raise AssertionError(f"unexpected Binance request {request.url}")


def _binance(client: httpx.AsyncClient) -> binance.BinanceAdapter:
    """Builds the Binance adapter with a spot client.

    Args:
        client: Mocked HTTP client.

    Returns:
        Adapter.
    """
    venue = instruments.Venue.BINANCE
    return binance.BinanceAdapter(
        http.VenueHttp(venue, binance.REST_URL, client=client),
        clock.ManualClock(_NOW),
        spot_http=http.VenueHttp(venue, binance.SPOT_REST_URL, client=client),
    )


@pytest.mark.asyncio
async def test_binance_lists_spot_pairs_beside_perpetuals() -> None:
    """Lists spot pairs and reads their bars from the spot host."""
    answers = _Binance()
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(answers)
    ) as client:
        adapter = _binance(client)
        listed = {
            str(row.instrument_id): row
            for row in await adapter.list_instruments()
        }
        assert list(listed) == [
            "binance:perp:BTCUSDT",
            "binance:spot:BTCUSDT",
            "binance:spot:OLDUSDT",
        ]
        spot = listed["binance:spot:BTCUSDT"]
        assert spot.tick_size == decimal.Decimal("0.01")
        assert spot.min_notional == decimal.Decimal(5)
        assert spot.funding_interval_hours is None
        assert listed["binance:spot:OLDUSDT"].status is (
            instruments.InstrumentStatus.DELISTED
        )
        assert (
            instruments.MarketType.SPOT in adapter.capabilities().market_types
        )

        spot_bars = await adapter.fetch_candles(
            spot.instrument_id, timeframes.Timeframe.M1, _START, _NOW
        )
        perp_bars = await adapter.fetch_candles(
            listed["binance:perp:BTCUSDT"].instrument_id,
            timeframes.Timeframe.M1,
            _START,
            _NOW,
        )
        assert [bar.close for bar in spot_bars] == [decimal.Decimal(100)]
        assert [bar.close for bar in perp_bars] == [decimal.Decimal(101)]
        assert "data-api.binance.vision /api/v3/klines" in answers.paths

        snapshot = await adapter.fetch_snapshot(spot.instrument_id)
        assert snapshot.last == decimal.Decimal("100.5")
        assert snapshot.best_ask == decimal.Decimal("100.6")
        assert snapshot.turnover_24h_quote == decimal.Decimal(1206)
        assert snapshot.funding is None
        with pytest.raises(errors.UnsupportedError):
            await adapter.fetch_funding(spot.instrument_id)
        with pytest.raises(errors.UnsupportedError):
            await adapter.fetch_candles(
                spot.instrument_id, timeframes.Timeframe.S1, _START, _NOW
            )
        await adapter.close()


def _okx(request: httpx.Request) -> httpx.Response:
    """Answers OKX instrument lists, candles and tickers.

    Args:
        request: Request to ``www.okx.com``.

    Returns:
        A v5 envelope.
    """
    path = request.url.path
    if path == "/api/v5/public/instruments":
        if request.url.params["instType"] == "SPOT":
            data: list[Any] = []
        else:
            data = [
                {
                    "instId": "BTC-USDT-SWAP",
                    "uly": "BTC-USDT",
                    "settleCcy": "USDT",
                    "ctVal": "0.01",
                    "ctMult": "1",
                    "ctValCcy": "BTC",
                    "lever": "100",
                    "tickSz": "0.1",
                    "lotSz": "0.01",
                    "minSz": "0.01",
                    "ctType": "linear",
                    "state": "live",
                },
                {
                    "instId": "BTC-USD-SWAP",
                    "settleCcy": "BTC",
                    "ctVal": "100",
                    "ctValCcy": "USD",
                    "ctType": "inverse",
                    "state": "live",
                },
            ]
    elif path in ("/api/v5/market/candles", "/api/v5/market/history-candles"):
        # A swap counts ``vol`` in contracts and ``volCcy`` in BTC.
        data = [
            [str(_START), "100", "101", "99", "100.5", "300", "3", "301", "1"]
        ]
    elif path == "/api/v5/market/ticker":
        data = [
            {
                "last": "100",
                "bidPx": "99.9",
                "askPx": "100.1",
                "open24h": "80",
                "vol24h": "1234",
                "volCcy24h": "12.34",
            }
        ]
    else:
        raise AssertionError(f"unexpected OKX request {request.url}")
    return httpx.Response(200, json={"code": "0", "data": data})


@pytest.mark.asyncio
async def test_okx_lists_usdt_swaps_in_base_units() -> None:
    """Lists USDT swaps (not inverse) and reads volumes in the base coin."""
    async with httpx.AsyncClient(transport=httpx.MockTransport(_okx)) as client:
        adapter = okx.OkxAdapter(
            http.VenueHttp(instruments.Venue.OKX, okx.REST_URL, client=client),
            clock.ManualClock(_NOW),
        )
        listed = await adapter.list_instruments()
        assert [str(row.instrument_id) for row in listed] == [
            "okx:perp:BTC-USDT-SWAP"
        ]
        swap = listed[0]
        assert swap.lot_size == decimal.Decimal("0.0001")
        assert swap.min_qty == decimal.Decimal("0.0001")
        assert swap.max_leverage == decimal.Decimal(100)
        assert swap.key.settlement == "USDT"
        bars = await adapter.fetch_candles(
            swap.instrument_id, timeframes.Timeframe.M1, _START, _NOW, 1
        )
        assert bars[0].base_volume == decimal.Decimal(3)
        snapshot = await adapter.fetch_snapshot(swap.instrument_id)
        assert snapshot.volume_24h_base == decimal.Decimal("12.34")
        assert snapshot.turnover_24h_quote is None
        await adapter.close()


def _spot_down(request: httpx.Request) -> httpx.Response:
    """Fails the Binance spot host and answers the futures host.

    Args:
        request: Request to a Binance host.

    Returns:
        HTTP 500 for spot, else the futures fixture.
    """
    if request.url.host == "data-api.binance.vision":
        return httpx.Response(500, json={"msg": "down"})
    return _Binance()(request)


@pytest.mark.asyncio
async def test_failed_spot_listing_keeps_the_perpetuals() -> None:
    """A spot host failure never hides the perpetuals."""
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_spot_down)
    ) as client:
        adapter = _binance(client)
        listed = await adapter.list_instruments()
        assert [str(row.instrument_id) for row in listed] == [
            "binance:perp:BTCUSDT"
        ]
        await adapter.close()
