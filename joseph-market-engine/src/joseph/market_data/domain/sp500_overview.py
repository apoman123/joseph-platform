# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Domain observations of the keyless, delayed S&P 500 board."""

import dataclasses
import decimal


@dataclasses.dataclass(frozen=True, slots=True)
class Sp500OverviewMember:
    """One S&P 500 constituent with its delayed USD price and returns.

    Attributes:
        symbol: Ticker in exchange form (``BRK.B``).
        name: Company name from the constituent list.
        sector: GICS sector from the constituent list.
        industry: GICS sub-industry from the constituent list.
        exchange: Listing exchange label, or None when unknown.
        instrument_id: Joseph instrument ID (``nasdaq:stock:AAPL``), or None.
        price: Latest regular-session price in USD, or None.
        market_cap: USD capitalization from shares and price, or None.
        as_of_ms: Start of the price's session in UTC ms, or None.
        returns: Available heatmap metric IDs and exact return percentages.
        spark: Recent daily closes, oldest first.
        source_error: Optional reason for missing price or history.
    """

    symbol: str
    name: str
    sector: str
    industry: str
    exchange: str | None
    instrument_id: str | None
    price: decimal.Decimal | None
    market_cap: decimal.Decimal | None
    as_of_ms: int | None
    returns: dict[str, decimal.Decimal]
    spark: list[decimal.Decimal]
    source_error: str | None


@dataclasses.dataclass(frozen=True, slots=True)
class Sp500OverviewBoard:
    """S&P 500 membership with Yahoo's delayed prices.

    Attributes:
        as_of_ms: Snapshot creation time in UTC epoch milliseconds.
        universe_count: Members in the constituent list.
        rows: Membership rows with available metrics.
        pending: Whether more daily histories will load.
        source: Price source, ``yahoo``.
        delayed: Whether the prices are delayed (always for Yahoo).
        membership: Where the membership and sectors came from.
    """

    as_of_ms: int
    universe_count: int
    rows: list[Sp500OverviewMember]
    pending: bool
    source: str
    delayed: bool
    membership: str
