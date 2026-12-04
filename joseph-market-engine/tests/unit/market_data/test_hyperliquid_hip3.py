# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for Hyperliquid HIP-3 (builder-deployed dex) perpetuals.

The ``perp_dexs``, ``meta_and_asset_ctxs_{xyz,flx}``, ``perp_categories`` and
``spot_meta`` fixtures are synthetic, shaped like the official info endpoint
examples; ``meta_and_asset_ctxs`` is the captured main dex.
"""

from __future__ import annotations

import asyncio
import contextlib
import decimal
import json
import pathlib
from collections.abc import AsyncGenerator
from collections.abc import AsyncIterator
from typing import Any
from typing import cast

import httpx
import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import timeframes
from joseph.market_data.adapters import http
from joseph.market_data.adapters import hyperliquid

_D = decimal.Decimal
_FIXTURES = (
    pathlib.Path(__file__).resolve().parents[3]
    / "fixtures"
    / "venues"
    / "hyperliquid"
)
_T0 = 1_795_277_340_000
_TSLA = instruments.InstrumentId.parse("hyperliquid:perp:xyz/TSLA")
_AssetClass = instruments.AssetClass


def _fixture(name: str) -> Any:
    """Loads a Hyperliquid fixture.

    Args:
        name: File name without extension.

    Returns:
        Parsed JSON.
    """
    return json.loads((_FIXTURES / f"{name}.json").read_text(encoding="utf-8"))


class _Venue:
    """Serves the info endpoint from fixtures and records request bodies.

    Attributes:
        bodies: JSON bodies received, in order.
        down: Request kinds (``type`` or ``dex``) answered with HTTP 422.
    """

    def __init__(self) -> None:
        """Initializes a venue with every request answered."""
        self.bodies: list[dict[str, Any]] = []
        self.down: set[str] = set()

    def __call__(self, request: httpx.Request) -> httpx.Response:
        """Answers one ``POST /info``.

        Args:
            request: Request.

        Returns:
            The fixture for the request, or 422 for a request marked down.
        """
        body = json.loads(request.content)
        self.bodies.append(body)
        kind = str(body["type"])
        if kind in self.down or body.get("dex") in self.down:
            return httpx.Response(422, json={"error": "down"})
        names = {
            "perpDexs": "perp_dexs",
            "perpCategories": "perp_categories",
            "spotMeta": "spot_meta",
            "l2Book": "l2_book",
        }
        if kind == "metaAndAssetCtxs":
            dex = body.get("dex")
            name = (
                f"meta_and_asset_ctxs_{dex}" if dex else "meta_and_asset_ctxs"
            )
            return httpx.Response(200, json=_fixture(name))
        if kind == "candleSnapshot":
            return httpx.Response(200, json=[])
        return httpx.Response(200, json=_fixture(names[kind]))

    def coins(self, kind: str) -> list[str]:
        """Returns the coins sent with requests of one kind.

        Args:
            kind: Request ``type``.

        Returns:
            ``coin`` (or ``req.coin``) of each matching request.
        """
        return [
            str(body.get("coin") or body.get("req", {}).get("coin"))
            for body in self.bodies
            if body["type"] == kind
        ]


def _adapter(
    venue: _Venue, clock: clock_lib.Clock
) -> hyperliquid.HyperliquidAdapter:
    """Builds an adapter answered by ``venue``.

    Args:
        venue: Fake info endpoint.
        clock: Adapter clock.

    Returns:
        The adapter.
    """
    client = httpx.AsyncClient(transport=httpx.MockTransport(venue))
    return hyperliquid.HyperliquidAdapter(
        http.VenueHttp(
            instruments.Venue.HYPERLIQUID, hyperliquid.REST_URL, client=client
        ),
        clock,
    )


@pytest.mark.parametrize(
    ("market_id", "coin", "dex"),
    [
        ("BTC", "BTC", ""),
        ("kPEPE", "kPEPE", ""),
        ("xyz/TSLA", "xyz:TSLA", "xyz"),
    ],
)
def test_ids_map_to_native_names_both_ways(
    market_id: str, coin: str, dex: str
) -> None:
    """Main-dex ids are unchanged; HIP-3 ids swap ``/`` for ``:``."""
    assert hyperliquid.native_coin(market_id) == coin
    assert hyperliquid.venue_market_id(coin) == market_id
    assert hyperliquid.dex_of(market_id) == dex
    instrument_id = instruments.InstrumentId.parse(
        f"hyperliquid:perp:{market_id}"
    )
    assert instrument_id.venue_market_id == market_id


@pytest.mark.parametrize(
    ("text", "expected"),
    [
        ("HYPERLIQUID:xyz:TSLA", "hyperliquid:perp:xyz/TSLA"),
        (" hyperliquid:XYZ:TSLA ", "hyperliquid:perp:xyz/TSLA"),
        ("HYPERLIQUID:BTC", None),
        ("hyperliquid:perp:BTC", None),
        ("HYPERLIQUID:PERP:BTC", None),
        ("BINANCE:xyz:TSLA", None),
        ("HYPERLIQUID:xyz:TS-LA", None),
        ("xyz:TSLA", None),
    ],
)
def test_opentern_alias_resolves_to_the_hip3_id(
    text: str, expected: str | None
) -> None:
    """Only ``HYPERLIQUID:{dex}:{COIN}`` is an alias."""
    resolved = instruments.resolve_alias(text)
    assert (str(resolved) if resolved else None) == expected


@pytest.mark.parametrize(
    ("category", "expected"),
    [
        ("stocks", _AssetClass.EQUITY),
        ("stock", _AssetClass.EQUITY),
        ("preipo", _AssetClass.EQUITY),
        ("indices", _AssetClass.RWA),
        ("commodities", _AssetClass.RWA),
        ("FX", _AssetClass.RWA),
        ("rates", _AssetClass.RWA),
        ("crypto", _AssetClass.CRYPTO),
        ("ai", _AssetClass.UNKNOWN),
        (None, _AssetClass.UNKNOWN),
    ],
)
def test_categories_map_to_asset_classes(
    category: str | None, expected: instruments.AssetClass
) -> None:
    """Venue categories become classes; anything else stays unknown."""
    assert hyperliquid.category_class(category) is expected


def test_perp_dexs_skip_the_main_dex_and_unusable_names() -> None:
    """``null`` is the main dex; names an id cannot carry are skipped."""
    assert hyperliquid.parse_perp_dexs(_fixture("perp_dexs")) == ["xyz", "flx"]
    assert hyperliquid.parse_perp_dexs(
        [None, {"name": "Bad Dex"}, {"name": ""}, {}, "xyz", {"name": "km"}]
    ) == ["km"]
    assert hyperliquid.parse_perp_dexs({"name": "xyz"}) == []


async def test_catalog_lists_builder_dexes_beside_the_main_dex() -> None:
    """HIP-3 perps get ``{dex}/{COIN}`` ids, classes and collateral."""
    venue = _Venue()
    adapter = _adapter(venue, clock_lib.ManualClock(_T0))
    rows = {str(r.instrument_id): r for r in await adapter.list_instruments()}
    btc = rows["hyperliquid:perp:BTC"]
    assert btc.asset_class is _AssetClass.CRYPTO
    assert btc.key.settlement == "USDC"
    assert btc.display_symbol == "BTC-PERP"
    tsla = rows["hyperliquid:perp:xyz/TSLA"]
    assert tsla.key.canonical_base == "TSLA"
    assert tsla.key.settlement == "USDC"
    assert tsla.display_symbol == "xyz:TSLA-PERP"
    assert tsla.asset_class is _AssetClass.EQUITY
    assert tsla.lot_size == _D("0.001")
    assert tsla.tick_size == _D("0.01")
    assert tsla.max_leverage == _D(10)
    assert rows["hyperliquid:perp:xyz/XYZ100"].asset_class is _AssetClass.RWA
    gold = rows["hyperliquid:perp:flx/GOLD"]
    assert gold.asset_class is _AssetClass.RWA
    assert gold.key.settlement == "USDH"
    assert rows["hyperliquid:perp:flx/NEWCOIN"].asset_class is (
        _AssetClass.UNKNOWN
    )
    for row in rows.values():
        assert instruments.InstrumentId.parse(str(row.instrument_id))
    contexts = [b for b in venue.bodies if b["type"] == "metaAndAssetCtxs"]
    assert contexts == [
        {"type": "metaAndAssetCtxs"},
        {"type": "metaAndAssetCtxs", "dex": "xyz"},
        {"type": "metaAndAssetCtxs", "dex": "flx"},
    ]


async def test_main_dex_survives_builder_dex_outages() -> None:
    """A failing dex keeps its last listing; a failing list keeps the main."""
    venue = _Venue()
    clock = clock_lib.ManualClock(_T0)
    venue.down = {"perpDexs"}
    adapter = _adapter(venue, clock)
    ids = {str(r.instrument_id) for r in await adapter.list_instruments()}
    assert "hyperliquid:perp:BTC" in ids
    assert not any("/" in i for i in ids)
    venue.down = {"perpCategories", "spotMeta"}
    clock.advance(hyperliquid.HyperliquidAdapter.INSTRUMENT_TTL_MS + 1)
    rows = {str(r.instrument_id): r for r in await adapter.list_instruments()}
    assert rows["hyperliquid:perp:xyz/TSLA"].asset_class is (
        _AssetClass.UNKNOWN
    )
    assert rows["hyperliquid:perp:flx/GOLD"].key.settlement == "UNKNOWN"
    venue.down = {"flx"}
    clock.advance(hyperliquid.HyperliquidAdapter.INSTRUMENT_TTL_MS + 1)
    rows = {str(r.instrument_id): r for r in await adapter.list_instruments()}
    assert rows["hyperliquid:perp:flx/GOLD"].key.settlement == "UNKNOWN"
    assert rows["hyperliquid:perp:xyz/TSLA"].asset_class is _AssetClass.EQUITY
    snapshots = {str(s.instrument_id) for s in await adapter.fetch_snapshots()}
    assert "hyperliquid:perp:BTC" in snapshots
    assert "hyperliquid:perp:xyz/TSLA" in snapshots
    assert "hyperliquid:perp:flx/GOLD" not in snapshots


async def test_requests_use_the_native_dex_coin() -> None:
    """Candles, books and funding read ``xyz:TSLA`` from the ``xyz`` dex."""
    venue = _Venue()
    adapter = _adapter(venue, clock_lib.ManualClock(_T0))
    await adapter.fetch_candles(
        _TSLA, timeframes.Timeframe.M5, _T0 - 600_000, _T0
    )
    assert venue.coins("candleSnapshot") == ["xyz:TSLA"]
    funding = await adapter.fetch_funding(_TSLA)
    assert funding.rate == _D("0.0000125")
    snapshot = await adapter.fetch_snapshot(_TSLA)
    assert snapshot.mark == _D("431.42")
    assert snapshot.index == _D("431.3")
    assert venue.coins("l2Book") == ["xyz:TSLA"]
    interest = await adapter.fetch_open_interest(_TSLA)
    assert interest.base_quantity == _D("25480.611")
    btc = await adapter.fetch_funding(
        instruments.InstrumentId.parse("hyperliquid:perp:BTC")
    )
    assert btc.rate == _D("-0.0000057114")
    snapshots = {
        str(s.instrument_id): s for s in await adapter.fetch_snapshots()
    }
    assert snapshots["hyperliquid:perp:flx/GOLD"].mark == _D("4168.1")
    assert snapshots["hyperliquid:perp:BTC"].mark == _D("59782.0")


def test_frames_match_the_native_dex_coin() -> None:
    """WebSocket rows carry ``xyz:TSLA``, never the ``/`` id."""
    row = {
        "t": _T0,
        "T": _T0 + 59_999,
        "s": "xyz:TSLA",
        "i": "1m",
        "o": "431",
        "c": "432",
        "h": "433",
        "l": "430",
        "v": "12.5",
        "n": 4,
    }
    frame = json.dumps({"channel": "candle", "data": row})
    (bar,) = hyperliquid.parse_candle_frame(
        frame, _TSLA, timeframes.Timeframe.M1, _T0
    )
    assert bar.close == _D("432") and bar.instrument_id == _TSLA
    trades = json.dumps(
        {
            "channel": "trades",
            "data": [
                {
                    "coin": "xyz:TSLA",
                    "side": "B",
                    "px": "431.5",
                    "sz": "2",
                    "time": _T0,
                    "tid": 7,
                }
            ],
        }
    )
    (trade,) = hyperliquid.parse_trades_frame(trades, _TSLA, _T0)
    assert trade.price == _D("431.5")


class _Recorder:
    """WebSocket connection that records sends and plays one candle.

    Attributes:
        sent: Frames the client sent.
        frames: Frames left to deliver.
    """

    def __init__(self, frames: list[str]) -> None:
        """Initializes the connection.

        Args:
            frames: Frames to deliver, in order.
        """
        self.sent: list[str] = []
        self.frames = list(frames)

    async def send(self, message: str) -> None:
        """Records a sent frame.

        Args:
            message: Frame payload.
        """
        self.sent.append(message)

    async def recv(self) -> str:
        """Returns the next frame, or idles for an hour once none are left.

        Returns:
            The next frame; an empty string only after the idle wait.
        """
        if self.frames:
            return self.frames.pop(0)
        await asyncio.sleep(3600)
        return ""


async def test_candle_stream_subscribes_with_the_native_dex_coin() -> None:
    """The ``candle`` subscription names ``xyz:TSLA``."""
    frame = json.dumps(
        {
            "channel": "candle",
            "data": {
                "t": _T0,
                "T": _T0 + 59_999,
                "s": "xyz:TSLA",
                "i": "1m",
                "o": "431",
                "c": "432",
                "h": "433",
                "l": "430",
                "v": "12.5",
                "n": 4,
            },
        }
    )
    connection = _Recorder([frame])

    @contextlib.asynccontextmanager
    async def connect(url: str) -> AsyncIterator[_Recorder]:
        """Opens the recording connection.

        Args:
            url: Ignored.

        Yields:
            The connection.
        """
        del url
        yield connection

    venue = _Venue()
    client = httpx.AsyncClient(transport=httpx.MockTransport(venue))
    adapter = hyperliquid.HyperliquidAdapter(
        http.VenueHttp(
            instruments.Venue.HYPERLIQUID, hyperliquid.REST_URL, client=client
        ),
        clock_lib.ManualClock(_T0 + 1_000),
        connect=connect,
    )
    stream = cast(
        AsyncGenerator[market.Candle],
        adapter.stream_candles(_TSLA, timeframes.Timeframe.M1),
    )
    candle = await asyncio.wait_for(anext(stream), 5)
    await stream.aclose()
    assert candle.close == _D("432")
    subscription = json.loads(connection.sent[0])["subscription"]
    assert subscription == {
        "type": "candle",
        "coin": "xyz:TSLA",
        "interval": "1m",
    }
