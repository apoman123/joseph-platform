# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Writes the coin-name table that symbol search uses.

Venues list crypto pairs by ticker only (``BTCUSDT``), so searching
"bitcoin" needs a table from a coin's ticker to its name. The names come
from a venue's own listing metadata: Coinbase Exchange's public
``GET https://api.exchange.coinbase.com/currencies`` lists every asset it
trades with its ``id`` (ticker) and ``name``. Only ``crypto`` assets are
kept. Two short project-authored lists complete it:

* ``EXTRA_NAMES``: the common name of a coin whose Coinbase name differs
  ("Ether" is also searched as "Ethereum") or that Coinbase does not list.
* ``SIZE_ORDER``: the largest coins by market capitalisation, biggest
  first (stablecoins left out). Search ranks matches of a bigger coin
  first, and an ``EXCHANGE:`` prefix alone lists the exchange's biggest
  coins first. It is a coarse public ordering, revised by hand.

The table is ``joseph-market-engine/src/joseph/market_data/domain/
coin_names.json``; the Python registry reads it as package data and the
Rust ``joseph-market-core`` embeds the same file, so both Market services
rank alike. Rerun after a venue lists new coins (one request, no key)::

    python3 tools/coin_names.py --fetch
    python3 tools/coin_names.py --source currencies.json
    python3 tools/coin_names.py --check
"""

from __future__ import annotations

import argparse
import json
import pathlib
import sys
import urllib.request
from typing import Any

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = (
    ROOT
    / "joseph-market-engine"
    / "src"
    / "joseph"
    / "market_data"
    / "domain"
    / "coin_names.json"
)
URL = "https://api.exchange.coinbase.com/currencies"
"""Coinbase Exchange's public currency list (listing metadata)."""

SOURCE = (
    "Names: Coinbase Exchange public GET /currencies (crypto assets, id and "
    "name), plus project-authored extra names. size_order: project-authored "
    "coarse market-capitalisation order. Regenerate with tools/coin_names.py."
)

EXTRA_NAMES = {
    "ETC": ["Ethereum Classic"],
    "ETH": ["Ethereum"],
    "KAS": ["Kaspa"],
    "MNT": ["Mantle"],
    "POL": ["Polygon"],
    "TRX": ["Tron"],
    "XMR": ["Monero"],
}
"""Common names a search should also find, by ticker."""

SIZE_ORDER = [
    "BTC",
    "ETH",
    "XRP",
    "BNB",
    "SOL",
    "TRX",
    "DOGE",
    "ADA",
    "HYPE",
    "LINK",
    "BCH",
    "XLM",
    "SUI",
    "AVAX",
    "LTC",
    "HBAR",
    "TON",
    "SHIB",
    "DOT",
    "XMR",
    "UNI",
    "NEAR",
    "APT",
    "AAVE",
    "PEPE",
    "ICP",
    "ETC",
    "ONDO",
    "ENA",
    "TAO",
    "POL",
    "ARB",
    "ATOM",
    "FIL",
    "ALGO",
    "OP",
    "VET",
    "RENDER",
    "WLD",
    "INJ",
    "SEI",
    "TIA",
    "BONK",
    "JUP",
    "STX",
    "IMX",
    "GRT",
    "FET",
    "KAS",
    "CRO",
]
"""Largest coins by market capitalisation, biggest first."""


def build(currencies: list[dict[str, Any]]) -> dict[str, Any]:
    """Builds the table from Coinbase's currency list.

    Args:
        currencies: Decoded ``GET /currencies`` response.

    Returns:
        The JSON document: source note, size order and names by ticker.
    """
    names: dict[str, list[str]] = {}
    for row in currencies:
        details = row.get("details") or {}
        ticker = str(row.get("id", "")).strip().upper()
        name = str(row.get("name") or "").strip()
        if details.get("type") != "crypto" or not ticker or not name:
            continue
        names.setdefault(ticker, [])
        if name not in names[ticker]:
            names[ticker].append(name)
    for ticker, extra in EXTRA_NAMES.items():
        for name in extra:
            names.setdefault(ticker, [])
            if name not in names[ticker]:
                names[ticker].append(name)
    return {
        "source": SOURCE,
        "size_order": SIZE_ORDER,
        "names": {ticker: names[ticker] for ticker in sorted(names)},
    }


def render(document: dict[str, Any]) -> str:
    """Serializes the table the way it is committed.

    Args:
        document: Table from ``build``.

    Returns:
        Indented JSON text with a final newline.
    """
    return json.dumps(document, indent=1, ensure_ascii=False) + "\n"


def main() -> int:
    """Writes or checks the table.

    Returns:
        Process exit status: 1 when ``--check`` finds the extra names or
        size order changed without a rerun.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--source", type=pathlib.Path)
    group.add_argument("--fetch", action="store_true")
    group.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.check:
        current = json.loads(OUT.read_text(encoding="utf-8"))
        names = current["names"]
        stale = current["size_order"] != SIZE_ORDER or any(
            name not in names.get(ticker, [])
            for ticker, extra in EXTRA_NAMES.items()
            for name in extra
        )
        print("coin names are stale" if stale else "coin names are current")
        return 1 if stale else 0
    if args.fetch:
        request = urllib.request.Request(  # noqa: S310 - fixed https URL.
            URL, headers={"User-Agent": "joseph-coin-names"}
        )
        with urllib.request.urlopen(request, timeout=30) as response:  # noqa: S310 - fixed https URL.
            currencies = json.loads(response.read())
    else:
        currencies = json.loads(args.source.read_text(encoding="utf-8"))
    OUT.write_text(render(build(currencies)), encoding="utf-8")
    print(f"wrote {OUT.relative_to(ROOT)}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
