# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Records the Python symbol-search ranking as goldens for the Rust service.

Ranks a fixed, project-authored catalogue (crypto pairs on several venues,
US and Taiwan listings, a Treasury rate and a DEMO perpetual) for a set of
queries with ``joseph.market_data.domain.search`` and writes the catalogue,
the queries and the ranked ids and highlights to
``crates/market-engine/fixtures/v1/search-cases.json``. The Rust test
``crates/market-core/tests/search_goldens.rs`` must reproduce every case.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_search_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_search_goldens.py --check
"""

from __future__ import annotations

import argparse
import dataclasses
import json
import pathlib
import sys
from typing import Any

from joseph.market_data.domain import search

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = ROOT / "crates" / "market-engine" / "fixtures" / "v1" / "search-cases.json"

VENUE_ORDER = [
    "binance",
    "okx",
    "hyperliquid",
    "bitget",
    "nasdaq",
    "nyse",
    "cboe",
    "twse",
    "tpex",
    "treasury",
    "mock",
]
"""Configured venue order of the recorded searches."""


def _pair(
    venue: str,
    kind: str,
    native: str,
    base: str,
    quote: str,
    status: str = "TRADING",
    asset_class: str = "CRYPTO",
) -> dict[str, str]:
    """Builds a crypto catalogue row.

    Args:
        venue: Venue value.
        kind: Market type value.
        native: Native id.
        base: Base asset.
        quote: Quote asset.
        status: Contract status.
        asset_class: Contract asset class.

    Returns:
        Row fields as recorded.
    """
    return {
        "instrument_id": f"{venue}:{kind}:{native}",
        "venue": venue,
        "market_type": kind,
        "venue_market_id": native,
        "canonical_base": base,
        "quote": quote,
        "display_symbol": native,
        "name": "",
        "local_name": "",
        "status": status,
        "asset_class": asset_class,
        "listing_exchange": "",
    }


def _listing(  # noqa: PLR0913 - One field each.
    venue: str,
    kind: str,
    native: str,
    name: str,
    quote: str = "USD",
    local_name: str = "",
    asset_class: str = "EQUITY",
    listing_exchange: str = "",
) -> dict[str, str]:
    """Builds an exchange-listed catalogue row.

    Args:
        venue: Venue value.
        kind: Market type value.
        native: Native id.
        name: English name.
        quote: Quote currency.
        local_name: Name in the listing market's language.
        asset_class: Contract asset class.
        listing_exchange: Listing exchange.

    Returns:
        Row fields as recorded.
    """
    return {
        "instrument_id": f"{venue}:{kind}:{native}",
        "venue": venue,
        "market_type": kind,
        "venue_market_id": native,
        "canonical_base": native,
        "quote": quote,
        "display_symbol": native,
        "name": name,
        "local_name": local_name,
        "status": "TRADING",
        "asset_class": asset_class,
        "listing_exchange": listing_exchange,
    }


CATALOGUE = [
    _pair("binance", "perp", "BTCUSDT", "BTC", "USDT"),
    _pair("binance", "spot", "BTCUSDT", "BTC", "USDT"),
    _pair("binance", "spot", "BTCUSDC", "BTC", "USDC"),
    _pair("binance", "spot", "BTCEUR", "BTC", "EUR"),
    _pair("binance", "perp", "BTCDOMUSDT", "BTCDOM", "USDT"),
    _pair("binance", "spot", "WBTCUSDT", "WBTC", "USDT"),
    _pair("binance", "perp", "ETHUSDT", "ETH", "USDT"),
    _pair("binance", "spot", "ETHBTC", "ETH", "BTC"),
    _pair("binance", "perp", "SOLUSDT", "SOL", "USDT"),
    _pair("binance", "perp", "BCHUSDT", "BCH", "USDT"),
    _pair("binance", "perp", "ETCUSDT", "ETC", "USDT"),
    _pair("binance", "perp", "DOGEUSDT", "DOGE", "USDT"),
    _pair("binance", "perp", "1000PEPEUSDT", "1000PEPE", "USDT"),
    _pair("binance", "perp", "LINKUSDT", "LINK", "USDT"),
    _pair("binance", "spot", "LUNAUSDT", "LUNA", "USDT", status="DELISTED"),
    _pair("binance", "perp", "XAUUSDT", "XAU", "USDT", asset_class="RWA"),
    _pair("okx", "spot", "BTC-USDT", "BTC", "USDT"),
    _pair("okx", "perp", "BTC-USDT-SWAP", "BTC", "USDT"),
    _pair("okx", "spot", "ETH-USDT", "ETH", "USDT"),
    _pair("okx", "spot", "SUI-USDT", "SUI", "USDT"),
    _pair("hyperliquid", "perp", "BTC", "BTC", "USDC"),
    _pair("hyperliquid", "perp", "ETH", "ETH", "USDC"),
    _pair("hyperliquid", "perp", "HYPE", "HYPE", "USDC"),
    _pair("hyperliquid", "perp", "kPEPE", "kPEPE", "USDC"),
    _pair(
        "hyperliquid", "perp", "xyz/TSLA", "TSLA", "USDC", asset_class="RWA"
    ),
    _pair("bitget", "perp", "SOLUSDT", "SOL", "USDT"),
    _pair("bitget", "perp", "PEPEUSDT", "PEPE", "USDT"),
    _listing(
        "nasdaq", "stock", "AAPL", "Apple Inc.", listing_exchange="NASDAQ"
    ),
    _listing(
        "nasdaq", "stock", "TSLA", "Tesla, Inc.", listing_exchange="NASDAQ"
    ),
    _listing(
        "nasdaq",
        "etf",
        "QQQ",
        "Invesco QQQ Trust, Series 1",
        listing_exchange="NASDAQ",
    ),
    _listing(
        "nyse",
        "stock",
        "ITUB",
        "Itaú Unibanco Holding S.A.",
        listing_exchange="NYSE",
    ),
    _listing(
        "nyse",
        "stock",
        "RS",
        "Reliance, Inc.",
        listing_exchange="NYSE",
    ),
    _listing(
        "nyse",
        "stock",
        "BRK.B",
        "Berkshire Hathaway Inc. Class B",
        listing_exchange="NYSE",
    ),
    _listing(
        "nyse",
        "stock",
        "KB",
        "KB Financial Group Inc.",
        listing_exchange="NYSE",
    ),
    _listing(
        "cboe",
        "etf",
        "SPLG",
        "SPDR Portfolio S&P 500 ETF",
        listing_exchange="NYSE ARCA",
    ),
    _listing(
        "twse",
        "stock",
        "2330",
        "TSMC",
        quote="TWD",
        local_name="台積電",
        listing_exchange="TWSE",
    ),
    _listing(
        "tpex",
        "etf",
        "00679B",
        "Yuanta U.S. Treasury 20+ Year Bond ETF",
        quote="TWD",
        local_name="元大美債20年",
        asset_class="BOND",
        listing_exchange="TPEx",
    ),
    _listing(
        "treasury",
        "rate",
        "UST10Y",
        "10-Year Treasury Par Yield",
        quote="PCT",
        asset_class="BOND",
    ),
    _pair("mock", "perp", "BTCUSD", "BTC", "USD"),
]
"""The recorded catalogue, in load order."""

CASES: list[dict[str, Any]] = [
    {"q": ""},
    {"q": "btc"},
    {"q": "  BTC "},
    {"q": "btc", "limit": 3},
    {"q": "btc", "market_type": "spot"},
    {"q": "bt"},
    {"q": "bitcoin"},
    {"q": "bitc"},
    {"q": "Bitcoin Cash"},
    {"q": "bitcon"},
    {"q": "eth"},
    {"q": "ethereum"},
    {"q": "ether"},
    {"q": "ethereum classic"},
    {"q": "usdt btc"},
    {"q": "btc/usdt"},
    {"q": "BTC-USDT"},
    {"q": "btc usdt swap"},
    {"q": "binance:"},
    {"q": "binance:btc"},
    {"q": "OKX: eth"},
    {"q": "binance:perp:BTCUSDT"},
    {"q": "binance:spot:"},
    {"q": "nasdaq:"},
    {"q": "nowhere:btc"},
    {"q": "apple"},
    {"q": "apple nasdaq"},
    {"q": "tesla"},
    {"q": "teslaa"},
    {"q": "tsla"},
    {"q": "xyz:tsla"},
    {"q": "itau"},
    {"q": "ITAÚ UNIBANCO"},
    {"q": "unibanco"},
    {"q": "relaince"},
    {"q": "relian"},
    {"q": "brk b"},
    {"q": "brk.b"},
    {"q": "s&p 500"},
    {"q": "sp500"},
    {"q": "台積電"},
    {"q": "2330"},
    {"q": "treasury 20"},
    {"q": "10-year"},
    {"q": "pepe"},
    {"q": "hype"},
    {"q": "hyperliquid"},
    {"q": "luna"},
    {"q": "sol"},
    {"q": "sol", "prefer": ["bitget:perp:SOLUSDT"]},
    {"q": "btc", "prefer": ["binance:perp:BTCDOMUSDT", "okx:spot:BTC-USDT"]},
    {"q": "", "prefer": ["nyse:stock:KB"]},
    {"q": "kb"},
    {"q": "gold"},
    {"q": "dom"},
    {"q": "perp btc"},
    {"q": "spot"},
    {"q": "x"},
    {"q": "chainlink"},
    {"q": "link"},
]
"""Recorded queries; ``prefer``, ``market_type`` and ``limit`` optional."""


def _row(fields: dict[str, str]) -> search.SearchRow:
    """Builds a search row from recorded fields.

    Args:
        fields: Row fields.

    Returns:
        The row.
    """
    return search.SearchRow(**fields)


def record() -> dict[str, Any]:
    """Ranks every case.

    Returns:
        The goldens document.
    """
    rows = [_row(fields) for fields in CATALOGUE]
    cases = []
    for case in CASES:
        result = search.search(
            rows,
            search.parse_query(case["q"]),
            venue_order=VENUE_ORDER,
            market_type=case.get("market_type"),
            prefer=case.get("prefer", []),
            limit=case.get("limit", 500),
        )
        cases.append(
            {
                **case,
                "ids": [rows[index].instrument_id for index in result.indices],
                "highlights": result.highlights,
            }
        )
    for fields in CATALOGUE:
        assert set(fields) == {
            field.name for field in dataclasses.fields(search.SearchRow)
        }
    return {
        "venue_order": VENUE_ORDER,
        "catalogue": CATALOGUE,
        "cases": cases,
    }


def main() -> int:
    """Writes or checks the goldens.

    Returns:
        Process exit status: 1 when ``--check`` finds them stale.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    text = json.dumps(record(), indent=1, ensure_ascii=False) + "\n"
    if args.check:
        current = OUT.read_text(encoding="utf-8") if OUT.exists() else ""
        if current != text:
            print(f"{OUT.relative_to(ROOT)} is stale; rerun the tool")
            return 1
        print("search goldens are current")
        return 0
    OUT.write_text(text, encoding="utf-8")
    print(f"wrote {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
