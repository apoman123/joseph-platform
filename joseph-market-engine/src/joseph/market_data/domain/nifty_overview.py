# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Domain observations of the entitled NIFTY 500 board."""

import dataclasses
import decimal


@dataclasses.dataclass(frozen=True, slots=True)
class NiftyOverviewMember:
    """One NSE constituent with its available INR price and derived analytics.

    Attributes:
        symbol: Exact NSE listing symbol.
        name: Issuer name in the membership data.
        industry: Group name from the membership data.
        price: Latest Upstox trade price, in INR, or None.
        market_cap: INR capitalization from authorized shares and price.
        as_of_ms: UTC observation time in milliseconds, or None.
        returns: Available heatmap metric IDs and exact return percentages.
        spark: Optional recent daily closes, oldest first.
        source_error: Optional reason for missing price or history.
        instrument_id: Joseph instrument ID of the listing
            (``nse:stock:RELIANCE``) when the source can chart it.
    """

    symbol: str
    name: str
    industry: str
    price: decimal.Decimal | None
    market_cap: decimal.Decimal | None
    as_of_ms: int | None
    returns: dict[str, decimal.Decimal]
    spark: list[decimal.Decimal]
    source_error: str | None
    instrument_id: str | None = None


@dataclasses.dataclass(frozen=True, slots=True)
class NiftyOverviewBoard:
    """NIFTY 500 membership and the latest configured observations.

    Attributes:
        as_of_ms: Snapshot creation time in UTC epoch milliseconds.
        universe_count: Members in the configured source.
        rows: Membership rows with available metrics.
        pending: Whether additional daily bars will load under the budget.
        source: Price source: ``upstox`` (credentialed) or ``yahoo``
            (keyless and delayed).
        delayed: Whether the prices are delayed; never shown as real time.
        membership: Where the membership and industries came from.
    """

    as_of_ms: int
    universe_count: int
    rows: list[NiftyOverviewMember]
    pending: bool
    source: str = "upstox"
    delayed: bool = False
    membership: str = "Licensed NIFTY 500 constituent file"
