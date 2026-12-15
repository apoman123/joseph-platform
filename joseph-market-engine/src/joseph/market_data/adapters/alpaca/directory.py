# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Nasdaq Trader symbol directory parsing into US listings.

Instruments come from ``nasdaqlisted.txt`` and
``otherlisted.txt``: pipe-separated with a ``File Creation
Time`` footer, a ``Test Issue`` flag and an ``ETF`` flag. Class
shares are ``BRK.B``; preferreds, units, warrants and rights of
``otherlisted`` are skipped because their Alpaca form is
unverified.
"""

from __future__ import annotations

import decimal
import re

from joseph.domain import decimals
from joseph.domain import instruments

SYMDIR_URL = "https://www.nasdaqtrader.com"

NASDAQ_LISTED = "/dynamic/SymDir/nasdaqlisted.txt"

OTHER_LISTED = "/dynamic/SymDir/otherlisted.txt"

VENUES = (
    instruments.Venue.NASDAQ,
    instruments.Venue.NYSE,
    instruments.Venue.CBOE,
)
"""US exchange venues served from the directory and Alpaca."""

_EXCHANGES: dict[str, tuple[instruments.Venue, str]] = {
    "N": (instruments.Venue.NYSE, "NYSE"),
    "P": (instruments.Venue.NYSE, "NYSE Arca"),
    "A": (instruments.Venue.NYSE, "NYSE American"),
    "Z": (instruments.Venue.CBOE, "Cboe BZX"),
}
"""``otherlisted.txt`` exchange codes served: venue and listing exchange."""

_SYMBOL = re.compile(r"^[A-Z]{1,5}(\.[A-Z])?$")

_SKIPPED_CLASSES = frozenset("UWR")
"""Suffixes of units, warrants and rights, whose Alpaca form is unverified."""

BOND_ETFS = frozenset(
    {
        "TLT", "IEF", "SHY", "AGG", "BND", "LQD", "HYG", "TIP", "GOVT",
        "MBB", "EMB", "VCIT", "VCSH", "BIL", "SGOV", "JNK", "MUB",
    }
)  # fmt: skip

TICK_LADDER = (
    instruments.TickStep(decimal.Decimal("0"), decimal.Decimal("0.0001")),
    instruments.TickStep(decimal.Decimal("1"), decimal.Decimal("0.01")),
)
"""Reg NMS Rule 612 increments: 0.0001 below $1, else 0.01."""


def alpaca_symbol(raw: str) -> str | None:
    """Maps a directory symbol to Joseph's id form (also Alpaca's).

    Args:
        raw: Directory symbol (``AAPL``, ``BRK.B``, ``BRK-B``).

    Returns:
        ``AAPL`` or ``BRK.B``; ``None`` for preferreds, units, warrants,
        rights and other forms without a verified Alpaca symbol.
    """
    symbol = raw.strip().upper().replace("-", ".")
    if not _SYMBOL.match(symbol):
        return None
    if "." in symbol and symbol[-1] in _SKIPPED_CLASSES:
        return None
    return symbol


def bond_class(symbol: str, name: str, etf: bool) -> instruments.AssetClass:
    """Returns BOND for known bond ETFs and ETFs named Bond/Treasury.

    Args:
        symbol: Symbol.
        name: Security name.
        etf: ETF flag.

    Returns:
        ``BOND`` or ``EQUITY``.
    """
    if symbol in BOND_ETFS:
        return instruments.AssetClass.BOND
    if etf and re.search(r"\b(bond|treasury)\b", name, re.IGNORECASE):
        return instruments.AssetClass.BOND
    return instruments.AssetClass.EQUITY


def _instrument(
    venue: instruments.Venue,
    *,
    symbol: str,
    name: str,
    etf: bool,
    exchange: str,
    now_ms: int,
) -> instruments.Instrument:
    """Builds one US listing.

    Args:
        venue: ``nasdaq``, ``nyse`` or ``cboe``.
        symbol: Joseph/Alpaca symbol.
        name: Security name.
        etf: ETF flag.
        exchange: Listing exchange name.
        now_ms: Fetch time.

    Returns:
        Instrument.
    """
    market_type = (
        instruments.MarketType.ETF if etf else instruments.MarketType.STOCK
    )
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instruments.InstrumentId(venue, market_type, symbol),
            canonical_base=symbol,
            quote="USD",
            settlement="USD",
        ),
        display_symbol=symbol,
        tick_size=decimal.Decimal("0.01"),
        lot_size=decimals.ONE,
        min_qty=decimals.ONE,
        contract_multiplier=decimals.ONE,
        linear=True,
        status=instruments.InstrumentStatus.TRADING,
        asset_class=bond_class(symbol, name, etf),
        source="nasdaqtrader.symdir",
        as_of_ms=now_ms,
        listing_exchange=exchange,
        tick_ladder=TICK_LADDER,
        name=name.strip() or None,
    )


def _rows(text: str) -> list[dict[str, str]]:
    """Parses a pipe-separated directory file (footer dropped).

    Args:
        text: File body.

    Returns:
        Rows keyed by header.
    """
    lines = [line for line in text.splitlines() if line.strip()]
    if not lines:
        return []
    header = lines[0].split("|")
    return [
        dict(zip(header, line.split("|"), strict=False))
        for line in lines[1:]
        if not line.startswith("File Creation Time")
    ]


def parse_directory(
    nasdaq_text: str, other_text: str, now_ms: int
) -> dict[instruments.Venue, list[instruments.Instrument]]:
    """Builds Nasdaq, NYSE-group and Cboe BZX listings from the directory.

    Args:
        nasdaq_text: ``nasdaqlisted.txt``.
        other_text: ``otherlisted.txt``.
        now_ms: Fetch time.

    Returns:
        Instruments per venue (test issues and other exchanges skipped).
    """
    out: dict[instruments.Venue, list[instruments.Instrument]] = {
        venue: [] for venue in VENUES
    }
    for row in _rows(nasdaq_text):
        symbol = alpaca_symbol(row.get("Symbol", ""))
        if symbol is None or row.get("Test Issue") != "N":
            continue
        out[instruments.Venue.NASDAQ].append(
            _instrument(
                instruments.Venue.NASDAQ,
                symbol=symbol,
                name=row.get("Security Name", ""),
                etf=row.get("ETF") == "Y",
                exchange="Nasdaq",
                now_ms=now_ms,
            )
        )
    for row in _rows(other_text):
        listing = _EXCHANGES.get(row.get("Exchange", ""))
        symbol = alpaca_symbol(row.get("ACT Symbol", ""))
        if listing is None or symbol is None or row.get("Test Issue") != "N":
            continue
        venue, exchange = listing
        out[venue].append(
            _instrument(
                venue,
                symbol=symbol,
                name=row.get("Security Name", ""),
                etf=row.get("ETF") == "Y",
                exchange=exchange,
                now_ms=now_ms,
            )
        )
    return out
