# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: MIT

r"""Records the Python Market's venue instrument listings for the Rust port.

Runs each venue adapter's ``list_instruments`` (the path the instrument
registry refreshes) against recorded venue responses, with no network and a
fixed clock, and writes the contract ``Instrument`` bodies to
``crates/market-feeds/fixtures/listings/{venue}.json``. The Rust listing
parsers must produce the same bodies from the same responses.

Inputs: the Binance USD-M, Hyperliquid, Bitget, Lighter and MEXC recordings
under ``joseph-market-engine/fixtures/venues`` and the Binance spot, Bybit,
OKX, Coinbase, Kraken and Deriv samples under ``crates/market-feeds/fixtures``.
Deriv lists over its WebSocket pool, so its recording answers the recorded
``active_symbols`` request instead of HTTP.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_listing_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_listing_goldens.py --check
"""

from __future__ import annotations

import argparse
import asyncio
import contextlib
import json
import pathlib
import sys
from collections.abc import AsyncIterator
from collections.abc import Callable
from typing import Any

import httpx

from joseph.domain import clock
from joseph.domain import instruments
from joseph.market_data.adapters import base
from joseph.market_data.adapters import binance
from joseph.market_data.adapters import bitget
from joseph.market_data.adapters import deriv_ws
from joseph.market_data.adapters import factory
from joseph.market_data.adapters import http
from joseph.market_data.adapters import hyperliquid
from joseph.market_data.adapters import lighter
from joseph.market_data.adapters import mexc

ROOT = pathlib.Path(__file__).resolve().parents[1]
PYTHON_VENUES = ROOT / "joseph-market-engine" / "fixtures" / "venues"
RUST_FIXTURES = ROOT / "crates" / "market-feeds" / "fixtures"
OUT = RUST_FIXTURES / "listings"
NOW_MS = 1_795_277_530_000
"""Fixed fetch time stamped on every instrument."""

Handler = Callable[[httpx.Request], httpx.Response]
"""Answers one mocked venue request."""


def _load(path: pathlib.Path) -> Any:
    """Reads a recorded JSON response.

    Args:
        path: Fixture file.

    Returns:
        Parsed JSON.
    """
    return json.loads(path.read_text())


def _binance(request: httpx.Request) -> httpx.Response:
    """Answers the Binance USD-M and spot listing endpoints.

    Args:
        request: Request to ``fapi.binance.com`` or the spot host.

    Returns:
        The recorded ``exchangeInfo`` or ``fundingInfo``, or the spot
        ``exchangeInfo`` sample.
    """
    if request.url.path == "/api/v3/exchangeInfo":
        return httpx.Response(
            200,
            json=_load(RUST_FIXTURES / "binance" / "spot_exchange_info.json"),
        )
    names = {
        "/fapi/v1/exchangeInfo": "exchange_info",
        "/fapi/v1/fundingInfo": "funding_info",
    }
    name = names[request.url.path]
    return httpx.Response(
        200, json=_load(PYTHON_VENUES / "binance" / f"{name}.json")
    )


def _bybit(request: httpx.Request) -> httpx.Response:
    """Answers Bybit ``instruments-info`` pages by category and cursor.

    Args:
        request: Request to ``api.bybit.com``.

    Returns:
        The sample page.
    """
    assert request.url.path == "/v5/market/instruments-info"  # noqa: S101 - fixture guard.
    category = request.url.params["category"]
    page = "_page2" if request.url.params.get("cursor") == "page2" else ""
    return httpx.Response(
        200,
        json=_load(
            RUST_FIXTURES / "bybit" / f"instruments_{category}{page}.json"
        ),
    )


def _okx(request: httpx.Request) -> httpx.Response:
    """Answers the OKX spot and swap instrument lists.

    Args:
        request: Request to ``www.okx.com``.

    Returns:
        The sample list of the requested ``instType``.
    """
    assert request.url.path == "/api/v5/public/instruments"  # noqa: S101 - fixture guard.
    kind = request.url.params["instType"].lower()
    return httpx.Response(
        200, json=_load(RUST_FIXTURES / "okx" / f"instruments_{kind}.json")
    )


def _coinbase(request: httpx.Request) -> httpx.Response:
    """Answers the Coinbase Exchange product list.

    Args:
        request: Request to ``api.exchange.coinbase.com``.

    Returns:
        The sample products.
    """
    assert request.url.path == "/products"  # noqa: S101 - fixture guard.
    return httpx.Response(
        200, json=_load(RUST_FIXTURES / "coinbase" / "products.json")
    )


def _kraken(request: httpx.Request) -> httpx.Response:
    """Answers the Kraken asset pairs.

    Args:
        request: Request to ``api.kraken.com``.

    Returns:
        The sample pairs.
    """
    assert request.url.path == "/0/public/AssetPairs"  # noqa: S101 - fixture guard.
    return httpx.Response(
        200, json=_load(RUST_FIXTURES / "kraken" / "asset_pairs_all.json")
    )


def _hyperliquid(request: httpx.Request) -> httpx.Response:
    """Answers Hyperliquid ``POST /info`` metadata requests.

    Args:
        request: Request to ``api.hyperliquid.xyz``.

    Returns:
        The recorded reply of the request type (and dex).
    """
    body = json.loads(request.content)
    kind = str(body["type"])
    names = {
        "perpDexs": "perp_dexs",
        "perpCategories": "perp_categories",
        "spotMeta": "spot_meta",
    }
    if kind == "metaAndAssetCtxs":
        dex = body.get("dex")
        name = f"meta_and_asset_ctxs_{dex}" if dex else "meta_and_asset_ctxs"
    else:
        name = names[kind]
    return httpx.Response(
        200, json=_load(PYTHON_VENUES / "hyperliquid" / f"{name}.json")
    )


def _bitget(request: httpx.Request) -> httpx.Response:
    """Answers the Bitget USDT-FUTURES contract list.

    Args:
        request: Request to ``api.bitget.com``.

    Returns:
        The recorded ``contracts`` reply.
    """
    assert request.url.path == "/api/v2/mix/market/contracts"  # noqa: S101 - fixture guard.
    return httpx.Response(
        200, json=_load(PYTHON_VENUES / "bitget" / "contracts.json")
    )


def _lighter(request: httpx.Request) -> httpx.Response:
    """Answers the Lighter order-book metadata list.

    Args:
        request: Request to ``mainnet.zklighter.elliot.ai``.

    Returns:
        The recorded ``orderBooks`` reply.
    """
    assert request.url.path == "/api/v1/orderBooks"  # noqa: S101 - fixture guard.
    return httpx.Response(
        200, json=_load(PYTHON_VENUES / "lighter" / "order_books.json")
    )


def _mexc(request: httpx.Request) -> httpx.Response:
    """Answers the MEXC futures contract detail list.

    Args:
        request: Request to ``contract.mexc.com``.

    Returns:
        The recorded ``detail`` reply.
    """
    assert request.url.path == "/api/v1/contract/detail"  # noqa: S101 - fixture guard.
    return httpx.Response(
        200, json=_load(PYTHON_VENUES / "mexc" / "detail.json")
    )


def _deriv(request: httpx.Request) -> httpx.Response:
    """Refuses HTTP requests: Deriv lists over its WebSocket pool.

    Args:
        request: Any request; Deriv answers none over HTTP here.

    Returns:
        Never; the listing path opens no HTTP connection.

    Raises:
        AssertionError: Always; the wiring must not reach HTTP.
    """
    del request  # Unused: Deriv lists over its WebSocket pool.
    raise AssertionError("deriv lists over WebSocket, not HTTP")


class _DerivRecording:
    """Answers the recorded Deriv ``active_symbols`` listing request.

    Attributes:
        pending: Last request the pool sent on the socket.
        reply: Recorded ``active_symbols`` reply body.
    """

    def __init__(self) -> None:
        """Loads the recording and starts with no pending request."""
        self.pending: dict[str, Any] = {}
        self.reply: dict[str, Any] = _load(
            RUST_FIXTURES / "deriv" / "active_symbols.json"
        )

    async def send(self, message: str) -> None:
        """Records the request the pool sends.

        Args:
            message: JSON request with its ``req_id``.

        Returns:
            None.
        """
        self.pending = json.loads(message)

    async def recv(self) -> str:
        """Answers with the recorded reply carrying the request id.

        Returns:
            JSON ``active_symbols`` reply.
        """
        payload = dict(self.reply)
        payload["echo_req"] = self.pending
        payload["req_id"] = self.pending.get("req_id")
        payload["msg_type"] = "active_symbols"
        return json.dumps(payload)


@contextlib.asynccontextmanager
async def _deriv_connect(url: str) -> AsyncIterator[_DerivRecording]:
    """Opens the recorded Deriv WebSocket socket.

    Args:
        url: Deriv public WebSocket endpoint.

    Yields:
        The socket answering the recorded listing request.

    Raises:
        AssertionError: For any endpoint but the production one.
    """
    assert url == deriv_ws.WS_URL  # noqa: S101 - fixture guard.
    yield _DerivRecording()


def _adapter(  # noqa: PLR0911 - explicit venue dispatch remains legible.
    venue: instruments.Venue, handler: Handler
) -> base.BaseVenueAdapter | deriv_ws.DerivAdapter:
    """Builds the production adapter of a venue over a mocked transport.

    Args:
        venue: Venue.
        handler: Mocked venue.

    Returns:
        The adapter at the fixed clock.
    """
    fixed = clock.ManualClock(NOW_MS)
    if venue is instruments.Venue.DERIV:
        del handler  # Deriv lists over its WebSocket pool, not HTTP.
        return deriv_ws.DerivAdapter(fixed, _deriv_connect)
    client = httpx.AsyncClient(transport=httpx.MockTransport(handler))
    if venue is instruments.Venue.BINANCE:
        return binance.BinanceAdapter(
            http.VenueHttp(venue, binance.REST_URL, client=client),
            fixed,
            spot_http=http.VenueHttp(
                venue, binance.SPOT_REST_URL, client=client
            ),
        )
    if venue is instruments.Venue.HYPERLIQUID:
        return hyperliquid.HyperliquidAdapter(
            http.VenueHttp(venue, hyperliquid.REST_URL, client=client), fixed
        )
    if venue is instruments.Venue.BITGET:
        return bitget.BitgetAdapter(
            http.VenueHttp(venue, bitget.REST_URL, client=client), fixed
        )
    if venue is instruments.Venue.LIGHTER:
        return lighter.LighterAdapter(
            http.VenueHttp(venue, lighter.REST_URL, client=client), fixed
        )
    if venue is instruments.Venue.MEXC:
        return mexc.MexcAdapter(
            http.VenueHttp(venue, mexc.REST_URL, client=client), fixed
        )
    adapter_class, url = factory.PUBLIC_VENUES[venue]
    return adapter_class(http.VenueHttp(venue, url, client=client), fixed)


VENUES: dict[instruments.Venue, Handler] = {
    instruments.Venue.BINANCE: _binance,
    instruments.Venue.BYBIT: _bybit,
    instruments.Venue.OKX: _okx,
    instruments.Venue.COINBASE: _coinbase,
    instruments.Venue.KRAKEN: _kraken,
    instruments.Venue.HYPERLIQUID: _hyperliquid,
    instruments.Venue.BITGET: _bitget,
    instruments.Venue.DERIV: _deriv,
    instruments.Venue.LIGHTER: _lighter,
    instruments.Venue.MEXC: _mexc,
}
"""Mocked venue of each listed venue."""


async def build() -> dict[str, object]:
    """Lists every venue's instruments with its Python adapter.

    Returns:
        File name to its contract ``Instrument`` bodies, in listing order.
    """
    documents: dict[str, object] = {}
    for venue, handler in VENUES.items():
        adapter = _adapter(venue, handler)
        try:
            rows = await adapter.list_instruments()
        finally:
            await adapter.close()
        documents[f"{venue.value}.json"] = {
            "as_of_ms": NOW_MS,
            "instruments": [row.to_contract() for row in rows],
        }
    return documents


def main() -> int:
    """Writes the goldens, or with ``--check`` compares them.

    Returns:
        Process exit status: 1 when ``--check`` finds a difference.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    OUT.mkdir(parents=True, exist_ok=True)
    stale = []
    for name, document in asyncio.run(build()).items():
        text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
        path = OUT / name
        if args.check:
            if not path.exists() or path.read_text() != text:
                stale.append(name)
        else:
            path.write_text(text)
    if stale:
        print("stale goldens: " + ", ".join(stale), file=sys.stderr)  # noqa: T201 - CLI script output
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
