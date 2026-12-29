# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Reads the Rust feed helper's keyless, delayed fundamentals (Yahoo).

Python never talks to Yahoo: the helper at ``JOSEPH_RUST_MARKET_URL``
reads Yahoo's delayed REST quotes and answers the frozen
``/v1/fundamentals`` contract. The adapter proxies one bounded symbol
batch and validates the reply against that contract, so a malformed,
undelayed or unlabelled board is unavailable rather than partial.
"""

from collections.abc import Sequence
from typing import Any

import pydantic

from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_helper

_SOURCE = "yahoo.rest.delayed"
"""Provenance label the frozen contract fixes for the delayed board."""
_MAX_ROWS = 50
"""Most fundamentals rows accepted from the helper (one per symbol)."""


class HistoryPoint(pydantic.BaseModel):
    """One point of a ``request.financial`` period history.

    Attributes:
        effective_ms: Publication time (or the conservative fallback)
            in UTC epoch milliseconds.
        value: The period's value.
    """

    effective_ms: int
    value: float


class FundamentalsRow(pydantic.BaseModel):
    """One instrument's delayed fundamentals.

    Attributes:
        instrument: Canonical Joseph instrument id of the row.
        currency: Quote currency the feed published, e.g. ``USD``.
        financial_currency: Reporting currency of the financials, or
            None when the feed states none.
        price: Latest delayed price in ``currency``, or None.
        market_cap: Market capitalization, or None.
        shares_outstanding: Shares outstanding, or None.
        float_shares: Floating shares, or None.
        trailing_pe: Trailing price-to-earnings ratio, or None.
        enterprise_value: Enterprise value, or None.
        ev_ebitda: Enterprise value over EBITDA, or None.
        ebitda: Earnings before interest, taxes, depreciation and
            amortization, or None.
        revenue: Latest annual revenue, or None.
        revenue_growth: Revenue growth as a fraction, or None.
        gross_margin: Gross margin as a fraction, or None.
        ebitda_margin: EBITDA margin as a fraction, or None.
        operating_margin: Operating margin as a fraction, or None.
        profit_margin: Profit margin as a fraction, or None.
        net_income: Latest annual net income, or None.
        as_of_ms: Observation time in UTC epoch milliseconds.
        error: Why the feed could not serve this symbol, or None.
        history: Period history points when the request named a
            financial id and period, else None.
    """

    instrument: str
    currency: str
    financial_currency: str | None = None
    price: float | None = None
    market_cap: float | None = None
    shares_outstanding: float | None = None
    float_shares: float | None = None
    trailing_pe: float | None = None
    enterprise_value: float | None = None
    ev_ebitda: float | None = None
    ebitda: float | None = None
    revenue: float | None = None
    revenue_growth: float | None = None
    gross_margin: float | None = None
    ebitda_margin: float | None = None
    operating_margin: float | None = None
    profit_margin: float | None = None
    net_income: float | None = None
    as_of_ms: int
    error: str | None = None
    history: list[HistoryPoint] | None = None


class FundamentalsBoard(pydantic.BaseModel):
    """The delayed fundamentals board of one bounded request.

    Attributes:
        fundamentals: One row per requested instrument; a symbol the
            feed cannot serve is a row carrying ``error``, never a
            missing row or an HTTP failure.
        as_of_ms: Board creation time in UTC epoch milliseconds.
        delayed: Whether the prices are delayed (always for Yahoo).
        source: Provenance label, fixed to ``yahoo.rest.delayed``.
    """

    fundamentals: list[FundamentalsRow]
    as_of_ms: int
    delayed: bool
    source: str


_BOARD = pydantic.TypeAdapter(FundamentalsBoard)


class RustFundamentals:
    """Fetches keyless, delayed fundamentals from the Rust Market helper."""

    def __init__(self, client: http.VenueHttp | None) -> None:
        """Keeps the provided HTTP client until the service closes.

        Args:
            client: Rate-limited HTTP client for the Rust Market helper,
                or None while ``JOSEPH_YAHOO_ENABLED`` leaves the
                fundamentals unconfigured; every fetch then raises
                ``VenueUnavailableError`` instead of calling anything.

        Raises:
            ValueError: If the client does not target an HTTP(S) origin.
        """
        if client is not None:
            rust_helper.origin(client)
        self._client = client

    async def fundamentals(
        self,
        symbols: Sequence[str],
        *,
        financial_id: str | None = None,
        period: str | None = None,
    ) -> FundamentalsBoard:
        """Fetches and checks the delayed fundamentals board.

        Args:
            symbols: Canonical instrument ids (1..50) to fetch; the
                route validates their syntax before the call.
            financial_id: Optional financial id whose period history
                the rows should carry (``request.financial``).
            period: The history period (``FQ``, ``FY`` or ``TTM``);
                goes together with ``financial_id``.

        Returns:
            Delayed rows, board time, delay flag and source label.

        Raises:
            errors.VenueUnavailableError: If the helper is unconfigured
                or cannot serve a valid, bounded, delayed board whose
                rows answer only the requested symbols.
            errors.RateLimitedError: If the helper requests a pause.
        """
        if self._client is None:
            raise errors.VenueUnavailableError(
                "Yahoo fundamentals are not configured: set "
                "JOSEPH_YAHOO_ENABLED with JOSEPH_RUST_MARKET_URL (the "
                "Rust helper reads Yahoo)",
                retryable=False,
            )
        params: dict[str, Any] = {"symbol": list(symbols)}
        if financial_id is not None:
            params["financial_id"] = financial_id
        if period is not None:
            params["period"] = period
        response = await self._client.get("/v1/fundamentals", params)
        try:
            board = _BOARD.validate_python(response)
        except pydantic.ValidationError as err:
            raise errors.VenueUnavailableError(
                "invalid Rust fundamentals payload"
            ) from err
        rows = board.fundamentals
        if (
            not 1 <= len(rows) <= _MAX_ROWS
            or len({row.instrument for row in rows}) != len(rows)
            or not {row.instrument for row in rows} <= set(symbols)
            or board.as_of_ms < 0
            or not board.delayed
            or board.source != _SOURCE
            or any(row.as_of_ms < 0 for row in rows)
        ):
            raise errors.VenueUnavailableError("invalid Rust fundamentals rows")
        return board

    async def close(self) -> None:
        """Closes the owned adapter HTTP resources.

        Returns:
            None.
        """
        if self._client is not None:
            await self._client.close()
