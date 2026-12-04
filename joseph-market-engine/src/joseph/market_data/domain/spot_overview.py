# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Provider-neutral transport models for the Binance spot overview."""

import dataclasses
import decimal


@dataclasses.dataclass(frozen=True, slots=True)
class SpotOverviewMember:
    """One eligible Binance spot market, using its USDT quote.

    Attributes:
        symbol: Exact listed venue symbol.
        base_asset: Canonical base asset label.
        price: Last trade price in USDT, positive and finite.
        quote_volume_24h: Rolling 24-hour quote turnover in USDT.
        as_of_ms: Exchange observation time in UTC epoch milliseconds.
        returns: Available period metric IDs mapped to decimal percentages.
        spark: Completed daily closing prices in chronological order.
        history_error: Optional per-market history failure reason.
    """

    symbol: str
    base_asset: str
    price: decimal.Decimal
    quote_volume_24h: decimal.Decimal
    as_of_ms: int
    returns: dict[str, decimal.Decimal]
    spark: list[decimal.Decimal]
    history_error: str | None


@dataclasses.dataclass(frozen=True, slots=True)
class SpotOverviewBoard:
    """One provider's ranked set of tradeable USDT spot markets.

    Attributes:
        universe_count: Eligible markets before the row limit.
        as_of_ms: Creation time in UTC epoch milliseconds.
        rows: The markets in descending 24-hour quote turnover order.
    """

    universe_count: int
    as_of_ms: int
    rows: list[SpotOverviewMember]
