# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Reads the Rust feed helper's private Indian equity board."""

import re

import pydantic

from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_helper
from joseph.market_data.domain import nifty_overview

_BOARD = pydantic.TypeAdapter(nifty_overview.NiftyOverviewBoard)
_MAX_MEMBERS = 550
"""Most constituents accepted from the helper (NIFTY 500 plus changes)."""
_NSE_ID = re.compile(r"nse:(stock|etf):[A-Z0-9][A-Z0-9_-]{0,19}")
_SOURCES = frozenset({"upstox", "yahoo"})


class RustNiftyOverview:
    """Fetches NIFTY 500 observations from the private Market helper."""

    def __init__(self, client: http.VenueHttp) -> None:
        """Keeps the provided HTTP client until the service closes.

        Args:
            client: Rate-limited HTTP client for the Rust Market helper.

        Raises:
            ValueError: If the client does not target an HTTP(S) origin.
        """
        rust_helper.origin(client)
        self._client = client

    async def snapshot(self) -> nifty_overview.NiftyOverviewBoard:
        """Fetches and checks the NIFTY 500 board for the Market cache.

        Returns:
            Membership, INR prices, returns and explicit missing data, with
            the price source (Upstox, or Yahoo labelled delayed).

        Raises:
            errors.VenueUnavailableError: If the helper cannot serve a
                valid, bounded board with unique symbols and a known source.
            errors.RateLimitedError: If the source requests a pause.
        """
        response = await self._client.get("/internal/v1/overview/nifty500")
        try:
            board = _BOARD.validate_python(response)
        except pydantic.ValidationError as err:
            raise errors.VenueUnavailableError(
                "invalid Rust NIFTY 500 board payload"
            ) from err
        if (
            not 1 <= len(board.rows) <= _MAX_MEMBERS
            or len(board.rows) != board.universe_count
            or len({row.symbol for row in board.rows}) != len(board.rows)
            or board.as_of_ms < 0
            or board.source not in _SOURCES
            or (board.source == "yahoo" and not board.delayed)
            or any(
                (row.price is not None and row.price <= 0)
                or (row.market_cap is not None and row.market_cap <= 0)
                or (row.as_of_ms is not None and row.as_of_ms < 0)
                or (
                    row.instrument_id is not None
                    and not _NSE_ID.fullmatch(row.instrument_id)
                )
                for row in board.rows
            )
        ):
            raise errors.VenueUnavailableError("invalid Rust NIFTY 500 rows")
        return board

    async def close(self) -> None:
        """Closes the owned adapter HTTP resources.

        Returns:
            None.
        """
        await self._client.close()
