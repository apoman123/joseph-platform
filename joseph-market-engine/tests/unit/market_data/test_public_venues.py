# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Keyless public venues: transport, identity, pagination and lifecycle.

Every fixture here is synthetic. Each response follows the shape that the
venue's public documentation gives (Bybit v5, OKX v5, Coinbase Exchange,
Kraken Spot REST, Deriv ``active_symbols``/``ticks_history``), filled with
made-up prices, sizes and times; none is a recording of real market data.
"""

from __future__ import annotations

import asyncio
import contextlib
import decimal
import json
from collections.abc import AsyncIterator
from typing import Any

import httpx
import pytest

from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.adapters import bybit
from joseph.market_data.adapters import coinbase
from joseph.market_data.adapters import deriv_ws
from joseph.market_data.adapters import factory
from joseph.market_data.adapters import http
from joseph.market_data.adapters import kraken
from joseph.market_data.adapters import okx
from joseph.market_data.adapters import public_venue
from joseph.market_data.adapters import ws
from joseph.market_data.app import registry

_START = 1_795_000_020_000
_NOW = _START + 600_000
_MINUTE = 60_000


def _bybit(request: httpx.Request) -> httpx.Response:
    """Answers Bybit v5 market endpoints.

    Args:
        request: Request to ``api.bybit.com``.

    Returns:
        A v5 ``retCode``/``result`` envelope.
    """
    path = request.url.path
    result: dict[str, Any] = {"list": []}
    if path == "/v5/market/instruments-info":
        category = request.url.params["category"]
        result = {"category": category, "list": [], "nextPageCursor": ""}
        if category == "linear":
            result["list"] = [
                {
                    "symbol": "PAXGUSDT",
                    "contractType": "LinearPerpetual",
                    "status": "Trading",
                    "baseCoin": "PAXG",
                    "quoteCoin": "USDT",
                    "settleCoin": "USDT",
                    "fundingInterval": 480,
                    "priceFilter": {"tickSize": "0.05"},
                    "lotSizeFilter": {
                        "qtyStep": "0.002",
                        "minOrderQty": "0.002",
                        "maxOrderQty": "300",
                    },
                    "leverageFilter": {"maxLeverage": "25.00"},
                }
            ]
    elif path == "/v5/market/tickers":
        result = {
            "category": request.url.params["category"],
            "list": [
                {
                    "symbol": "PAXGUSDT",
                    "lastPrice": "2650.5",
                    "bid1Price": "2650.4",
                    "ask1Price": "2650.6",
                    "volume24h": "11.5",
                    "turnover24h": "30480.75",
                    "price24hPcnt": "0.0125",
                    "markPrice": "2650.45",
                    "indexPrice": "2650.3",
                }
            ],
        }
    elif path == "/v5/market/kline":
        assert request.url.params["interval"] == "1"
        end = int(request.url.params["end"])
        # Newest first, at most the rows that start at or before ``end``.
        start = _START + _MINUTE if end >= _START + _MINUTE else _START
        result = {
            "category": request.url.params["category"],
            "symbol": request.url.params["symbol"],
            "list": [
                [str(start), "2649", "2652", "2648", "2650.5", "4", "10602"]
            ],
        }
    else:
        raise AssertionError(f"unexpected Bybit request {request.url}")
    return httpx.Response(
        200, json={"retCode": 0, "retMsg": "OK", "result": result}
    )


def _okx(request: httpx.Request) -> httpx.Response:
    """Answers OKX v5 public and market endpoints.

    Args:
        request: Request to ``www.okx.com``.

    Returns:
        A v5 ``code``/``data`` envelope.
    """
    path = request.url.path
    if path == "/api/v5/public/instruments":
        if request.url.params["instType"] == "SWAP":
            return httpx.Response(200, json={"code": "0", "data": []})
        assert request.url.params["instType"] == "SPOT"
        data: list[Any] = [
            {
                "instType": "SPOT",
                "instId": "PAXG-USDT",
                "baseCcy": "PAXG",
                "quoteCcy": "USDT",
                "state": "live",
                "tickSz": "0.1",
                "lotSz": "0.0001",
                "minSz": "0.001",
            }
        ]
    elif path == "/api/v5/market/ticker":
        data = [
            {
                "instId": "PAXG-USDT",
                "last": "2650.5",
                "bidPx": "2650.4",
                "askPx": "2650.6",
                "open24h": "2618",
                "vol24h": "4",
                "volCcy24h": "10602",
                "ts": str(_NOW),
            }
        ]
    elif path in ("/api/v5/market/candles", "/api/v5/market/history-candles"):
        assert request.url.params["bar"] == "1m"
        after = int(request.url.params["after"])
        # ``after`` returns bars that start strictly before it.
        start = _START + _MINUTE if after > _START + _MINUTE else _START
        data = [
            [
                str(start),
                "2649",
                "2652",
                "2648",
                "2650.5",
                "4",
                "4",
                "10602",
                "1",
            ]
        ]
    else:
        raise AssertionError(f"unexpected OKX request {request.url}")
    return httpx.Response(200, json={"code": "0", "msg": "", "data": data})


def _coinbase(request: httpx.Request) -> httpx.Response:
    """Answers Coinbase Exchange product endpoints.

    Args:
        request: Request to ``api.exchange.coinbase.com``.

    Returns:
        A bare JSON array or object, as Coinbase Exchange answers.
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
                    "base_increment": "0.00001",
                    "display_name": "PAXG-USD",
                    "min_market_funds": "1",
                    "status": "online",
                    "trading_disabled": False,
                }
            ],
        )
    if path == "/products/PAXG-USD/ticker":
        return httpx.Response(
            200,
            json={
                "trade_id": 9001,
                "price": "2650.5",
                "size": "0.01",
                "bid": "2650.4",
                "ask": "2650.6",
                "volume": "4",
                "time": "2026-11-18T12:00:00.000000Z",
            },
        )
    if path == "/products/PAXG-USD/candles":
        assert request.url.params["granularity"] == "60"
        # Rows are [time, low, high, open, close, volume], newest first.
        return httpx.Response(
            200,
            json=[
                [_START // 1000 + 60, 2649.5, 2653, 2650.5, 2652, 6],
                [_START // 1000, 2648, 2652, 2649, 2650.5, 4],
            ],
        )
    raise AssertionError(f"unexpected Coinbase request {request.url}")


def _kraken(request: httpx.Request) -> httpx.Response:
    """Answers Kraken public Spot endpoints.

    Args:
        request: Request to ``api.kraken.com``.

    Returns:
        An ``error``/``result`` envelope keyed by Kraken's own pair name.
    """
    path = request.url.path
    if path == "/0/public/AssetPairs":
        result: dict[str, Any] = {
            "PAXGUSD": {
                "altname": "PAXGUSD",
                "wsname": "PAXG/USD",
                "base": "PAXG",
                "quote": "ZUSD",
                "pair_decimals": 2,
                "lot_decimals": 8,
                "ordermin": "0.004",
                "costmin": "0.5",
                "tick_size": "0.01",
                "status": "online",
            }
        }
    elif path == "/0/public/Ticker":
        result = {
            "PAXGUSD": {
                "a": ["2650.6", "1", "1.000"],
                "b": ["2650.4", "2", "2.000"],
                "c": ["2650.5", "0.01"],
                "v": ["1.2", "4"],
                "o": "2631",
            }
        }
    elif path == "/0/public/OHLC":
        assert request.url.params["interval"] == "1"
        result = {
            "PAXGUSD": [
                [
                    _START // 1000,
                    "2649.0",
                    "2652.0",
                    "2648.0",
                    "2650.5",
                    "2650.1",
                    "4",
                    3,
                ]
            ],
            "last": _START // 1000,
        }
    else:
        raise AssertionError(f"unexpected Kraken request {request.url}")
    return httpx.Response(200, json={"error": [], "result": result})


_HANDLERS = {
    "api.bybit.com": _bybit,
    "www.okx.com": _okx,
    "api.exchange.coinbase.com": _coinbase,
    "api.kraken.com": _kraken,
}


def _route(request: httpx.Request) -> httpx.Response:
    """Dispatches a request to the fixture of its host.

    Args:
        request: Outgoing request.

    Returns:
        The venue fixture's response.

    Raises:
        AssertionError: For a host without a fixture.
    """
    handler = _HANDLERS.get(request.url.host)
    if handler is None:
        raise AssertionError(f"unexpected source {request.url}")
    return handler(request)


def _adapter(
    venue: instruments.Venue,
    client: httpx.AsyncClient,
    now_ms: int = _NOW,
    connect: ws.ConnectFn = ws.default_connect,
) -> public_venue.PublicVenueAdapter:
    """Builds the production adapter class of a public venue.

    Args:
        venue: Public venue.
        client: Mocked HTTP client.
        now_ms: Fixed clock time.
        connect: WebSocket connector.

    Returns:
        Adapter bound to the venue's documented REST origin.
    """
    adapter_class, url = factory.PUBLIC_VENUES[venue]
    return adapter_class(
        http.VenueHttp(venue, url, client=client),
        clock.ManualClock(now_ms),
        connect,
    )


def test_public_venue_origins_are_the_documented_ones() -> None:
    """Pins each venue to its official public REST origin."""
    assert {
        venue: url for venue, (_, url) in factory.PUBLIC_VENUES.items()
    } == {
        instruments.Venue.BYBIT: bybit.REST_URL,
        instruments.Venue.OKX: okx.REST_URL,
        instruments.Venue.COINBASE: coinbase.REST_URL,
        instruments.Venue.KRAKEN: kraken.REST_URL,
    }
    assert {url.split("/")[2] for _, url in factory.PUBLIC_VENUES.values()} == (
        set(_HANDLERS)
    )


@pytest.mark.asyncio
@pytest.mark.parametrize("venue", tuple(factory.PUBLIC_VENUES))
async def test_native_history_and_identity(venue: instruments.Venue) -> None:
    """Checks native envelopes, RWA identity and history bounds.

    Args:
        venue: Public source selected by pytest.
    """
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        adapter = _adapter(venue, client)
        listed = await adapter.list_instruments()
        assert len(listed) == 1
        asset = listed[0]
        assert asset.asset_class is instruments.AssetClass.RWA
        assert asset.key.canonical_base == "PAXG"
        assert asset.key.quote == (
            "USDT"
            if venue in (instruments.Venue.BYBIT, instruments.Venue.OKX)
            else "USD"
        )
        rows = await adapter.fetch_candles(
            asset.instrument_id,
            timeframes.Timeframe.M1,
            _START,
            _START + 2 * _MINUTE,
            2,
        )
        assert rows
        assert all(
            _START <= bar.start_ms < _START + 2 * _MINUTE for bar in rows
        )
        assert [bar.start_ms for bar in rows] == sorted(
            {bar.start_ms for bar in rows}
        )
        assert rows[0].base_volume == 4
        assert rows[0].trade_count == (
            3 if venue is instruments.Venue.KRAKEN else None
        )
        assert rows[0].feed_state is quality.FeedState.POLL
        assert rows[0].source == f"{venue.value}.rest"
        snapshot = await adapter.fetch_snapshot(asset.instrument_id)
        assert snapshot.last == decimal.Decimal("2650.5")
        assert snapshot.best_bid == decimal.Decimal("2650.4")
        assert snapshot.best_ask == decimal.Decimal("2650.6")
        if venue is instruments.Venue.KRAKEN:
            assert snapshot.change_24h_pct is None
        assert adapter.capabilities().market_data.native_ws_candles == (
            venue is instruments.Venue.BYBIT
        )
        wrong = instruments.InstrumentId(
            venue,
            instruments.MarketType.FUTURE,
            asset.instrument_id.venue_market_id,
        )
        with pytest.raises(errors.NotFoundError):
            await adapter.fetch_candles(
                wrong, timeframes.Timeframe.M1, _START, _NOW
            )
        await adapter.close()


@pytest.mark.asyncio
async def test_canonical_ids_and_percent_changes() -> None:
    """Keeps the documented canonical ids and 24-hour changes in percent."""
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        ids = {}
        changes = {}
        for venue in factory.PUBLIC_VENUES:
            adapter = _adapter(venue, client)
            listed = (await adapter.list_instruments())[0]
            ids[venue] = str(listed.instrument_id)
            changes[venue] = (
                await adapter.fetch_snapshot(listed.instrument_id)
            ).change_24h_pct
            await adapter.close()
    assert ids == {
        instruments.Venue.BYBIT: "bybit:perp:PAXGUSDT",
        instruments.Venue.OKX: "okx:spot:PAXG-USDT",
        instruments.Venue.COINBASE: "coinbase:spot:PAXG-USD",
        instruments.Venue.KRAKEN: "kraken:spot:PAXGUSD",
    }
    assert changes[instruments.Venue.BYBIT] == decimal.Decimal("1.25")
    assert changes[instruments.Venue.OKX] is not None
    expected = (
        (decimal.Decimal("2650.5") - decimal.Decimal(2618))
        / decimal.Decimal(2618)
        * 100
    )
    assert changes[instruments.Venue.OKX] == expected
    assert changes[instruments.Venue.COINBASE] is None


def test_bybit_categories_keep_distinct_ids() -> None:
    """Separates spot, linear and inverse listings of one symbol."""
    spot = bybit.parse_instrument(
        {
            "symbol": "BTCUSDT",
            "baseCoin": "BTC",
            "quoteCoin": "USDT",
            "status": "Trading",
            "priceFilter": {"tickSize": "0.01"},
            "lotSizeFilter": {"basePrecision": "0.000001"},
        },
        "spot",
        _NOW,
    )
    inverse = bybit.parse_instrument(
        {
            "symbol": "BTCUSD",
            "contractType": "InversePerpetual",
            "baseCoin": "BTC",
            "quoteCoin": "USD",
            "settleCoin": "BTC",
            "status": "Trading",
            "priceFilter": {"tickSize": "0.5"},
            "lotSizeFilter": {"qtyStep": "1"},
        },
        "inverse",
        _NOW,
    )
    dated = bybit.parse_instrument(
        {
            "symbol": "BTCUSDT-26DEC25",
            "contractType": "LinearFutures",
            "baseCoin": "BTC",
            "quoteCoin": "USDT",
            "status": "Trading",
            "priceFilter": {"tickSize": "0.5"},
            "lotSizeFilter": {"qtyStep": "0.001"},
        },
        "linear",
        _NOW,
    )
    assert spot is not None and inverse is not None and dated is not None
    assert str(spot.instrument_id) == "bybit:spot:S_BTCUSDT"
    assert str(inverse.instrument_id) == "bybit:perp:I_BTCUSD"
    assert not inverse.linear
    assert str(dated.instrument_id) == "bybit:future:BTCUSDT-26DEC25"
    assert bybit.market_of(spot.instrument_id) == bybit.Market(
        "spot", "BTCUSDT"
    )
    assert bybit.market_of(inverse.instrument_id) == bybit.Market(
        "inverse", "BTCUSD"
    )
    # Inverse ``volume`` is in contracts; the base volume is the turnover.
    assert bybit.volumes("inverse", "1000", "0.0105") == ("0.0105", "1000")
    assert bybit.volumes("linear", "2", "200") == ("2", "200")


def test_kraken_maps_exchange_codes_to_common_tickers() -> None:
    """Keeps Kraken's alternate name as the id and BTC as the base."""
    pair = kraken.parse_pair(
        {
            "altname": "XBTUSD",
            "wsname": "XBT/USD",
            "pair_decimals": 1,
            "lot_decimals": 8,
            "status": "online",
        },
        _NOW,
    )
    assert pair is not None
    assert str(pair.instrument_id) == "kraken:spot:XBTUSD"
    assert pair.key.canonical_base == "BTC"
    assert pair.asset_class is instruments.AssetClass.CRYPTO


class _DerivConnection:  # noqa: DOC302 - Document constructor mutation.
    """Answers public Deriv requests while recording reuse and subscriptions.

    Attributes:
        requests: Decoded outgoing public requests.
        pending: Next request whose matching response is to be returned.
    """

    def __init__(self) -> None:  # noqa: DOC303 - Document None after mutation.
        """Initializes in-memory requests and an empty pending response.

        Returns:
            None; opens no network resources.
        """
        self.requests: list[dict[str, Any]] = []
        self.pending: dict[str, Any] = {}

    async def send(self, message: str) -> None:
        """Records a public request for the next receive call.

        Args:
            message: JSON public-feed request.
        """
        self.pending = json.loads(message)
        self.requests.append(self.pending)

    async def recv(self) -> str:
        """Returns a documented response with the caller's request id.

        Returns:
            JSON ``active_symbols`` or ``candles`` response.
        """
        payload: dict[str, Any] = {
            "echo_req": self.pending,
            "req_id": self.pending.get("req_id"),
        }
        if "active_symbols" in self.pending:
            payload["msg_type"] = "active_symbols"
            payload["active_symbols"] = [
                {
                    "exchange_is_open": 1,
                    "is_trading_suspended": 0,
                    "market": "forex",
                    "pip_size": 0.00001,
                    "subgroup": "none",
                    "submarket": "minor_pairs",
                    "trade_count": 0,
                    "underlying_symbol": "frxEURGBP",
                    "underlying_symbol_name": "EUR/GBP",
                },
                {
                    "exchange_is_open": 1,
                    "is_trading_suspended": 0,
                    "market": "synthetic_index",
                    "pip_size": 0.01,
                    "subgroup": "synthetics",
                    "submarket": "random_index",
                    "trade_count": 0,
                    "underlying_symbol": "R_50",
                    "underlying_symbol_name": "Volatility 50 Index",
                },
            ]
        else:
            payload["msg_type"] = "candles"
            payload["candles"] = [
                {
                    "epoch": _START // 1000,
                    "open": 0.85612,
                    "high": 0.85641,
                    "low": 0.85597,
                    "close": 0.85633,
                }
            ]
        return json.dumps(payload)


@pytest.mark.asyncio
async def test_deriv_pool_identity_and_no_invented_volume() -> None:
    """Checks reusable request connections and truthful FX/volume metadata."""
    connections: list[_DerivConnection] = []
    closed: list[_DerivConnection] = []

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_DerivConnection]:
        """Creates and closes one recorded source connection.

        Args:
            url: Fixed Deriv public WebSocket endpoint.

        Yields:
            In-memory public request connection.
        """
        assert url == deriv_ws.WS_URL
        connection = _DerivConnection()
        connections.append(connection)
        try:
            yield connection
        finally:
            closed.append(connection)

    adapter = deriv_ws.DerivAdapter(clock.ManualClock(_NOW), connect)
    listed = await adapter.list_instruments()
    # Synthetic indices are not real markets and are not listed.
    assert [str(item.instrument_id) for item in listed] == [
        "deriv:spot:frxEURGBP"
    ]
    asset = listed[0]
    assert asset.key.quote == "GBP"
    assert asset.key.canonical_base == "EUR"
    assert asset.asset_class is instruments.AssetClass.RWA
    assert str(asset.tick_size) == "0.00001"
    for _ in range(5):
        rows = await adapter.fetch_candles(
            asset.instrument_id, timeframes.Timeframe.M1, _START, _NOW, 1
        )
        assert rows[0].base_volume == 0
        assert str(rows[0].close) == "0.85633"
        assert rows[0].source == "deriv.history"
    assert len(connections) <= deriv_ws.POOL_SIZE
    assert sum(len(connection.requests) for connection in connections) == 6
    history = connections[0].requests[-1]
    assert history["ticks_history"] == "frxEURGBP"
    assert history["style"] == "candles"
    assert history["granularity"] == 60
    await adapter.close()
    assert len(closed) == len(connections)


@pytest.mark.asyncio
async def test_deriv_answered_window_is_coverage() -> None:
    """Treats a quiet but answered closed window as covered, not a gap."""

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_DerivConnection]:
        """Opens one in-memory connection.

        Args:
            url: Deriv endpoint.

        Yields:
            Connection.
        """
        del url
        yield _DerivConnection()

    adapter = deriv_ws.DerivAdapter(clock.ManualClock(_NOW), connect)
    instrument = (await adapter.list_instruments())[0].instrument_id
    coverage = await adapter.fetch_candle_coverage(
        instrument, timeframes.Timeframe.M1, _START, _NOW
    )
    assert [bar.start_ms for bar in coverage.candles] == [_START]
    assert coverage.covered == ((_START, _NOW),)
    assert coverage.complete
    await adapter.close()


@pytest.mark.asyncio
async def test_progressive_search_keeps_slow_provider_out_of_the_hot_path(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Proves symbol search returns ready sources while a provider is blocked.

    Args:
        monkeypatch: Scoped helper replacing only the slow metadata method.
    """
    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        fast = _adapter(instruments.Venue.COINBASE, client)
        slow = _adapter(instruments.Venue.OKX, client)
        release = asyncio.Event()
        original = slow.list_instruments

        async def delayed() -> list[instruments.Instrument]:
            """Waits for the test release before loading source metadata.

            Returns:
                Native metadata after release; never fabricates a result.
            """
            await release.wait()
            return await original()

        monkeypatch.setattr(slow, "list_instruments", delayed)
        catalog = registry.InstrumentRegistry(
            {fast.venue: fast, slow.venue: slow}
        )
        try:
            async with asyncio.timeout(2):
                initial = await catalog.search("PAXG", interactive=True)
            assert {item.instrument_id.venue for item in initial} == {
                fast.venue
            }
            release.set()
            await catalog.all_instruments()
            ready = await catalog.search("PAXG", interactive=True)
            assert {item.instrument_id.venue for item in ready} == {
                fast.venue,
                slow.venue,
            }
        finally:
            release.set()
            await catalog.close()
            await fast.close()
            await slow.close()


class _StreamingConnection(_DerivConnection):
    """Adds deterministic live updates to the reusable metadata fixture.

    Attributes:
        frames: Native candle frames waiting to be received.
        streaming: Whether the client sent a live source subscription.
    """

    def __init__(self, frames: list[dict[str, Any]]) -> None:
        """Initializes an unsubscribed connection with fixed live frames.

        Args:
            frames: Source-native JSON candle messages for this connection.
        """
        super().__init__()
        self.frames = list(frames)
        self.streaming = False

    async def send(self, message: str) -> None:
        """Records subscription frames before allowing live updates.

        Args:
            message: Native source subscribe or heartbeat JSON.
        """
        await super().send(message)
        if self.pending.get("op") == "subscribe" or self.pending.get(
            "subscribe"
        ):
            self.streaming = True

    async def recv(self) -> str:
        """Returns metadata before subscribing, then source-shaped updates.

        Returns:
            JSON metadata or a queued native candle frame.
        """
        if not self.streaming:
            return await super().recv()
        if not self.frames:
            await asyncio.Event().wait()
        return json.dumps(self.frames.pop(0))


def _live_frames(venue: instruments.Venue) -> list[dict[str, Any]]:
    """Builds two documented live updates of one open minute.

    Args:
        venue: Bybit or Deriv.

    Returns:
        Bybit ``kline`` pushes or Deriv ``ohlc`` messages.
    """
    frames: list[dict[str, Any]] = []
    for close in ("2650.5", "2651"):
        if venue is instruments.Venue.BYBIT:
            frames.append(
                {
                    "topic": "kline.1.PAXGUSDT",
                    "type": "snapshot",
                    "ts": _START + 5_000,
                    "data": [
                        {
                            "start": _START,
                            "end": _START + _MINUTE - 1,
                            "interval": "1",
                            "open": "2649",
                            "close": close,
                            "high": "2652",
                            "low": "2648",
                            "volume": "4",
                            "turnover": "10602",
                            "confirm": False,
                            "timestamp": _START + 5_000,
                        }
                    ],
                }
            )
        else:
            frames.append(
                {
                    "msg_type": "ohlc",
                    "ohlc": {
                        "open_time": _START // 1000,
                        "epoch": _START // 1000 + 5,
                        "granularity": 60,
                        "symbol": "frxEURGBP",
                        "open": "2649",
                        "high": "2652",
                        "low": "2648",
                        "close": close,
                    },
                    "subscription": {"id": "c0ffee"},
                }
            )
    return frames


@pytest.mark.asyncio
@pytest.mark.parametrize(
    "venue", [instruments.Venue.BYBIT, instruments.Venue.DERIV]
)
async def test_native_websocket_subscription_updates_and_cleanup(
    venue: instruments.Venue,
) -> None:
    """Proves live prices require source subscriptions and release connections.

    Args:
        venue: Native WebSocket source under test.
    """
    frames = _live_frames(venue)
    connections: list[_StreamingConnection] = []
    closed: list[_StreamingConnection] = []

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_StreamingConnection]:
        """Records a native source connection and its eventual closure.

        Args:
            url: Fixed source-native public WebSocket endpoint.

        Yields:
            Native protocol fixture, including source subscription requirements.
        """
        assert url in (
            deriv_ws.WS_URL,
            "wss://stream.bybit.com/v5/public/linear",
        )
        connection = _StreamingConnection(frames)
        connections.append(connection)
        try:
            yield connection
        finally:
            closed.append(connection)

    async with httpx.AsyncClient(
        transport=httpx.MockTransport(_route)
    ) as client:
        adapter: bybit.BybitAdapter | deriv_ws.DerivAdapter
        if venue is instruments.Venue.BYBIT:
            adapter = bybit.BybitAdapter(
                http.VenueHttp(venue, bybit.REST_URL, client=client),
                clock.ManualClock(_START + 10_000),
                connect,
            )
        else:
            adapter = deriv_ws.DerivAdapter(
                clock.ManualClock(_START + 10_000), connect
            )
        instrument = (await adapter.list_instruments())[0].instrument_id
        stream = adapter.stream_candles(instrument, timeframes.Timeframe.M1)
        try:
            async with asyncio.timeout(2):
                first, second = await anext(stream), await anext(stream)
            assert str(first.close) == "2650.5"
            assert str(second.close) == "2651"
            assert first.instrument_id == second.instrument_id == instrument
            assert (
                first.feed_state is second.feed_state is quality.FeedState.LIVE
            )
            assert not first.is_final and not second.is_final
            subscription = connections[-1].requests[0]
            if venue is instruments.Venue.BYBIT:
                assert subscription["args"] == ["kline.1.PAXGUSDT"]
                assert first.source == "bybit.ws"
            else:
                assert subscription["ticks_history"] == "frxEURGBP"
                assert subscription["subscribe"] == 1
                assert first.base_volume == 0
        finally:
            await stream.aclose()
            await adapter.close()
        assert len(closed) == len(connections)
