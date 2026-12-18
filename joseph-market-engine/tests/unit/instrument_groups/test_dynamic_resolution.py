# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests of dynamic group resolution and its resolution stamp.

Task 11 of the multi-instrument plan locks that crypto-top-N resolves
to exactly N instruments against the market-cap source and that
S&P 500 resolves against the constituent source, both stamped with
the resolution time. The registry runs on the DEMO ``mock`` venue
adapter, the CoinGecko source is a protocol fake and the S&P 500
source is the real ``LicensedSp500`` adapter over a synthetic
constituent CSV, so no test touches the network.
"""

from __future__ import annotations

import decimal
import pathlib

import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.instrument_groups import service
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import licensed_sp500
from joseph.market_data.adapters import mock
from joseph.market_data.adapters import us_equities
from joseph.market_data.app import ports
from joseph.market_data.app import registry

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


def _registry() -> registry.InstrumentRegistry:
    """Builds a registry over the DEMO mock venue.

    Returns:
        Registry listing the three mock perpetuals and the mock stock.
    """
    adapter = mock.MockAdapter(clock_lib.ManualClock(_NOW))
    return registry.InstrumentRegistry({instruments.Venue.MOCK: adapter})


def _service(
    *,
    coins: service.CoinMarkets | None = None,
    sp500: ports.MembershipPort[us_equities.ScreenerRow] | None = None,
) -> service.InstrumentGroupService:
    """Builds the service over the mock registry and a pinned clock.

    Args:
        coins: Fake CoinGecko source, or None.
        sp500: Licensed constituent source, or None.

    Returns:
        The wired service.
    """
    return service.InstrumentGroupService(
        _registry(),
        clock_lib.ManualClock(_NOW).now_ms,
        coins=coins,
        sp500=sp500,
    )


def _constituents(tmp_path: pathlib.Path) -> licensed_sp500.LicensedSp500:
    """Writes the synthetic CSV and builds the licensed source over it.

    Args:
        tmp_path: pytest's per-test directory for the CSV.

    Returns:
        The licensed S&P 500 source reading the synthetic file.
    """
    csv = tmp_path / "sp500.csv"
    csv.write_text(_CONSTITUENTS, encoding="utf-8")
    return licensed_sp500.LicensedSp500(csv)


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


@pytest.mark.parametrize("n", [1, 2, 3])
async def test_crypto_top_n_resolves_to_exactly_n(n: int) -> None:
    """Top-N returns exactly N instruments, largest cap first."""
    resolved = await _service(coins=_Coins(_CAPS)).resolve(
        "crypto-top-n", top_n=n
    )
    assert len(resolved.members) == n
    assert resolved.members == [_BTC, _ETH, _SOL][:n]
    assert resolved.rule["kind"] == "top_n_by_market_cap"
    assert resolved.rule["effective_n"] == n
    assert resolved.resolved_at_ms == _NOW


async def test_sp500_resolves_against_the_licensed_constituents(
    tmp_path: pathlib.Path,
) -> None:
    """The index group joins the licensed constituents onto the registry."""
    source = _constituents(tmp_path)
    resolved = await _service(sp500=source).resolve("sp500")
    assert resolved.members == [_BTC, _ETH, _SOL]
    assert resolved.rule["kind"] == "index_constituents"
    assert resolved.resolved_at_ms == _NOW


async def test_both_dynamic_resolutions_stamp_the_service_clock(
    tmp_path: pathlib.Path,
) -> None:
    """Both dynamic groups carry the pin clock's resolution stamp."""
    groups = _service(coins=_Coins(_CAPS), sp500=_constituents(tmp_path))
    top = await groups.resolve("crypto-top-n", top_n=1)
    index = await groups.resolve("sp500")
    for resolved in (top, index):
        assert isinstance(resolved.resolved_at_ms, int)
        assert 0 < resolved.resolved_at_ms == _NOW
