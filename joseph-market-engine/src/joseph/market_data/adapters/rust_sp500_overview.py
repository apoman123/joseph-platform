# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Reads the Rust feed helper's keyless, delayed S&P 500 board (Yahoo)."""

import re

import pydantic

from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_helper
from joseph.market_data.domain import sp500_overview

_BOARD = pydantic.TypeAdapter(sp500_overview.Sp500OverviewBoard)
_MAX_MEMBERS = 550
"""Most constituents accepted from the helper (S&P 500 plus changes)."""
_US_ID = re.compile(r"(nasdaq|nyse|cboe):(stock|etf):[A-Z]{1,5}(\.[A-Z])?")


class RustSp500Overview:
    """Fetches S&P 500 observations from the private Market helper."""

    def __init__(self, client: http.VenueHttp) -> None:
        """Keeps the provided HTTP client until the service closes.

        Args:
            client: Rate-limited HTTP client for the Rust Market helper.

        Raises:
            ValueError: If the client does not target an HTTP(S) origin.
        """
        rust_helper.origin(client)
        self._client = client

    async def snapshot(self) -> sp500_overview.Sp500OverviewBoard:
        """Fetches and checks the S&P 500 board for the Market cache.

        Returns:
            Membership, delayed USD prices, returns and missing data.

        Raises:
            errors.VenueUnavailableError: If the helper cannot serve a
                valid, bounded, delayed board with unique symbols.
            errors.RateLimitedError: If the source requests a pause.
        """
        response = await self._client.get("/internal/v1/overview/sp500")
        try:
            board = _BOARD.validate_python(response)
        except pydantic.ValidationError as err:
            raise errors.VenueUnavailableError(
                "invalid Rust S&P 500 board payload"
            ) from err
        if (
            not 1 <= len(board.rows) <= _MAX_MEMBERS
            or len(board.rows) != board.universe_count
            or len({row.symbol for row in board.rows}) != len(board.rows)
            or board.as_of_ms < 0
            or not board.delayed
            or any(
                (row.price is not None and row.price <= 0)
                or (row.market_cap is not None and row.market_cap <= 0)
                or (row.as_of_ms is not None and row.as_of_ms < 0)
                or (
                    row.instrument_id is not None
                    and not _US_ID.fullmatch(row.instrument_id)
                )
                for row in board.rows
            )
        ):
            raise errors.VenueUnavailableError("invalid Rust S&P 500 rows")
        return board

    async def close(self) -> None:
        """Closes the owned adapter HTTP resources.

        Returns:
            None.
        """
        await self._client.close()
