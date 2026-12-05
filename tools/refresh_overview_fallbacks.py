# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Refreshes the shipped S&P 500 and NIFTY 500 constituent fallbacks.

The Rust Yahoo overview boards read the public constituent lists at run
time and fall back to the copies this script writes to
``crates/market-feeds/data/yahoo/`` when a list cannot be fetched:

* ``sp500.csv``: ``datasets/s-and-p-500-companies`` (Open Data Commons
  Public Domain Dedication and License 1.0), columns ``Symbol``,
  ``Security``, ``GICS Sector`` and ``GICS Sub-Industry``, with an
  ``Exchange`` column (``NASDAQ``, ``NYSE``, ``AMEX`` or ``BATS``) added
  from the Nasdaq Trader symbol directory. Members the directory does not
  list are written with an empty exchange.
* ``nifty500.csv``: NSE Indices' NIFTY 500 list as published, columns
  ``Company Name``, ``Industry``, ``Symbol``, ``Series`` and ``ISIN Code``.

Usage, from the repository root (needs network access)::

    python3 tools/refresh_overview_fallbacks.py
"""

from __future__ import annotations

import csv
import io
import pathlib
import urllib.request

_OUT = (
    pathlib.Path(__file__).resolve().parents[1]
    / "crates/market-feeds/data/yahoo"
)
_SP500 = (
    "https://cdn.jsdelivr.net/gh/datasets/s-and-p-500-companies@main/"
    "data/constituents.csv"
)
_NIFTY500 = "https://niftyindices.com/IndexConstituent/ind_nifty500list.csv"
_NASDAQ_LISTED = "https://www.nasdaqtrader.com/dynamic/SymDir/nasdaqlisted.txt"
_OTHER_LISTED = "https://www.nasdaqtrader.com/dynamic/SymDir/otherlisted.txt"
_OTHER_EXCHANGES = {"N": "NYSE", "A": "AMEX", "P": "NYSE", "Z": "BATS"}
_AGENT = "Mozilla/5.0 (compatible; joseph-fallback-tool/1.0)"


def _text(url: str) -> str:
    """Downloads a UTF-8 text file.

    Args:
        url: Public HTTPS URL.

    Returns:
        The decoded body.

    Raises:
        ValueError: If the URL is not HTTPS.
    """
    if not url.startswith("https://"):
        raise ValueError(f"refusing a non-HTTPS URL: {url}")
    request = urllib.request.Request(  # noqa: S310 - HTTPS checked above
        url, headers={"User-Agent": _AGENT}
    )
    with urllib.request.urlopen(request, timeout=30) as response:  # noqa: S310
        return response.read().decode("utf-8-sig")


def _exchanges() -> dict[str, str]:
    """Reads the listing exchange of every US symbol.

    Returns:
        Exchange name by symbol in the constituent list's dotted form.
    """
    out = {}
    for line in _text(_NASDAQ_LISTED).splitlines()[1:]:
        fields = line.split("|")
        if len(fields) > 1 and not line.startswith("File Creation"):
            out[fields[0].replace("$", ".")] = "NASDAQ"
    for line in _text(_OTHER_LISTED).splitlines()[1:]:
        fields = line.split("|")
        if len(fields) > 2 and fields[2] in _OTHER_EXCHANGES:
            out.setdefault(fields[0], _OTHER_EXCHANGES[fields[2]])
    return out


def main() -> None:
    """Writes both fallback files."""
    exchanges = _exchanges()
    rows = list(csv.DictReader(io.StringIO(_text(_SP500))))
    columns = ["Symbol", "Security", "GICS Sector", "GICS Sub-Industry"]
    out = io.StringIO()
    writer = csv.writer(out, lineterminator="\n")
    writer.writerow([*columns, "Exchange"])
    for row in rows:
        writer.writerow(
            [*(row[name] for name in columns), exchanges.get(row["Symbol"], "")]
        )
    _OUT.mkdir(parents=True, exist_ok=True)
    (_OUT / "sp500.csv").write_text(out.getvalue(), encoding="utf-8")
    nifty = _text(_NIFTY500).replace("\r\n", "\n")
    (_OUT / "nifty500.csv").write_text(nifty, encoding="utf-8")


if __name__ == "__main__":
    main()
