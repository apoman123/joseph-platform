# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Reads the Rust feed helper's private Indian equity board."""

import httpx
import pydantic

from joseph.domain import errors
from joseph.market_data.domain import nifty_overview

_BOARD = pydantic.TypeAdapter(nifty_overview.NiftyOverviewBoard)


class RustNiftyOverview:
    """Fetches NIFTY 500 observations from the private Market helper."""

    def __init__(
        self,
        origin: str,
        timeout_s: float,
        client: httpx.AsyncClient | None = None,
    ) -> None:
        """Initializes the authenticated application's private helper transport.

        Args:
            origin: Private Rust HTTP origin.
            timeout_s: Timeout in seconds for an owned client.
            client: Optional shared HTTP client for tests.
        """
        self._url = origin.rstrip("/") + "/internal/v1/overview/nifty500"
        self._owned = client is None
        self._client = client or httpx.AsyncClient(timeout=timeout_s)

    async def snapshot(self) -> nifty_overview.NiftyOverviewBoard:
        """Fetches and checks the NIFTY 500 board for the Market cache.

        Returns:
            Membership, INR prices, returns and explicit missing data.

        Raises:
            errors.VenueUnavailableError: If the helper cannot serve a
                valid, bounded board with unique symbols.
            errors.RateLimitedError: If the source requests a pause.
        """
        try:
            response = await self._client.get(self._url)
            if response.status_code in (418, 429):
                raise errors.RateLimitedError("NIFTY 500 overview rate limited")
            response.raise_for_status()
            board = _BOARD.validate_json(response.content)
        except (httpx.HTTPError, pydantic.ValidationError) as err:
            raise errors.VenueUnavailableError(
                "invalid Rust NIFTY 500 board payload"
            ) from err
        if (
            not 1 <= len(board.rows) <= 550
            or len(board.rows) != board.universe_count
            or len({row.symbol for row in board.rows}) != len(board.rows)
            or board.as_of_ms < 0
            or any(
                (row.price is not None and row.price <= 0)
                or (row.market_cap is not None and row.market_cap <= 0)
                or (row.as_of_ms is not None and row.as_of_ms < 0)
                for row in board.rows
            )
        ):
            raise errors.VenueUnavailableError("invalid Rust NIFTY 500 rows")
        return board

    async def close(self) -> None:
        """Closes the transport's owned HTTP client.

        Returns:
            None.
        """
        if self._owned:
            await self._client.aclose()
