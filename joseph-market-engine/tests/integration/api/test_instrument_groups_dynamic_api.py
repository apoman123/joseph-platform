# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The dynamic instrument-group routes over the API with faked sources.

DEMO builds no CoinGecko or licensed S&P 500 source, so this module
injects fakes into the container's heatmap sources before the app is
built: a protocol-faked CoinGecko market-cap source and the real
``LicensedSp500`` adapter over a synthetic constituent CSV. GET
``/v1/instrument-groups/{id}/instruments`` then resolves the dynamic
presets over the mock registry through the real Rust binding, stamped
with the pinned clock.
"""

from __future__ import annotations

import dataclasses
import decimal
import pathlib
from collections.abc import Iterator

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock as clock_lib
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import licensed_sp500
from joseph.market_data.app import heatmap
from joseph.platform import config

_NOW = 1_795_277_530_000
"""Capture time of the venue fixtures; the clock is pinned here."""

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_SOL = "mock:perp:SOLUSD"

_CAPS = {
    "BTC": decimal.Decimal(300),
    "ETH": decimal.Decimal(200),
    "SOL": decimal.Decimal(100),
    "DOGE": decimal.Decimal(999_999),
}
"""Fake CoinGecko caps; DOGE outranks all yet matches no instrument."""

_CONSTITUENTS = """Symbol,Name,Exchange,Sector
BTCUSD,Bitcoin Perp,nasdaq,Financials
ETHUSD,Ethereum Perp,nasdaq,Financials
SOLUSD,Solana Perp,nasdaq,Financials
AAPL,Apple,nasdaq,Technology
"""
"""Synthetic licensed constituent CSV; AAPL matches no mock instrument."""


def _auth(token: str) -> dict[str, str]:
    """Builds a bearer header.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


class _Coins:
    """Fake CoinGecko source answering with fixed caps."""

    def __init__(self, caps: dict[str, decimal.Decimal]) -> None:
        """Binds the market-cap table.

        Args:
            caps: Coin symbol to market cap.
        """
        self._caps = caps

    async def markets(
        self, *, category: str | None = None, pages: int = 1
    ) -> list[coingecko.Coin]:
        """Returns the fixed coin rows.

        Args:
            category: Ignored.
            pages: Ignored.

        Returns:
            One coin per configured symbol.
        """
        return [
            coingecko.Coin(
                id=symbol.lower(),
                symbol=symbol,
                name=symbol,
                price=None,
                market_cap=cap,
                fd_market_cap=None,
                volume=None,
                high_24h=None,
                low_24h=None,
                changes={},
                as_of_ms=None,
            )
            for symbol, cap in self._caps.items()
        ]

    async def close(self) -> None:
        """Closes the fake; it owns no client.

        Returns:
            None.
        """


@pytest.fixture
def dynamic_client(
    tokens: tuple[str, str], tmp_path: pathlib.Path
) -> Iterator[testclient.TestClient]:
    """Serves a DEMO app whose group service has dynamic sources.

    Args:
        tokens: Bearer tokens.
        tmp_path: Writes the synthetic constituent CSV.

    Yields:
        A client for the running app; it stops when the test ends.
    """
    token, _ = tokens
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(f"{token}:tenant-01:user-01"),
        database_url="sqlite://",
        demo_only=True,
    )
    csv = tmp_path / "sp500.csv"
    csv.write_text(_CONSTITUENTS, encoding="utf-8")
    container = bootstrap.build_container(
        settings, clock=clock_lib.ManualClock(_NOW)
    )
    container.heatmap_sources = heatmap.HeatmapSources(
        coins=_Coins(_CAPS),  # type: ignore[arg-type]  # fake stands in for CoinGecko
        sp500=licensed_sp500.LicensedSp500(csv),
    )
    app = bootstrap.create_application(container)
    with testclient.TestClient(app) as client:
        yield client


def test_top_n_resolves_to_exactly_n_over_the_api(
    dynamic_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The route hands the query N to the resolver."""
    token, _ = tokens
    response = dynamic_client.get(
        "/v1/instrument-groups/crypto-top-n/instruments?top_n=2",
        headers=_auth(token),
    )
    assert response.status_code == 200, response.text
    resolved = response.json()
    assert resolved["group_id"] == "crypto-top-n"
    assert resolved["members"] == [_BTC, _ETH]
    assert resolved["rule"]["kind"] == "top_n_by_market_cap"
    assert resolved["rule"]["effective_n"] == 2
    assert resolved["resolved_at_ms"] == _NOW


def test_sp500_resolves_against_the_constituents_over_the_api(
    dynamic_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The index route resolves the licensed CSV over the registry."""
    token, _ = tokens
    response = dynamic_client.get(
        "/v1/instrument-groups/sp500/instruments",
        headers=_auth(token),
    )
    assert response.status_code == 200, response.text
    resolved = response.json()
    assert resolved["group_id"] == "sp500"
    assert resolved["members"] == [_BTC, _ETH, _SOL]
    assert resolved["rule"]["kind"] == "index_constituents"
    assert resolved["resolved_at_ms"] == _NOW
