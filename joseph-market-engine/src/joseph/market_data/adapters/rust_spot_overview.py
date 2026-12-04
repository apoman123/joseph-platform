# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Reads the Rust provider's private Binance spot overview."""

import pydantic

from joseph.domain import errors
from joseph.market_data.adapters import http
from joseph.market_data.adapters import rust_helper
from joseph.market_data.domain import spot_overview

_BOARD = pydantic.TypeAdapter(spot_overview.SpotOverviewBoard)


class RustSpotOverview:
    """Fetches the ranked board over the private Market service transport."""

    def __init__(self, client: http.VenueHttp) -> None:
        """Keeps the provided HTTP client until the service closes.

        Args:
            client: Rate-limited HTTP client for the Rust Market helper.

        Raises:
            ValueError: If the client does not target an HTTP(S) origin.
        """
        rust_helper.origin(client)
        self._client = client

    async def snapshot(self) -> spot_overview.SpotOverviewBoard:
        """Decodes a board from the Rust provider.

        Returns:
            Spot markets and available returns with exact decimal values.

        Raises:
            errors.VenueUnavailableError: If the provider fails or returns
                malformed, inconsistent, or out-of-range board metadata.
            errors.RateLimitedError: If the provider requests a pause.
        """
        response = await self._client.get("/internal/v1/overview/binance-spot")
        try:
            board = _BOARD.validate_python(response)
        except pydantic.ValidationError as err:
            raise errors.VenueUnavailableError(
                "invalid Rust Binance board payload"
            ) from err
        if (
            not 1 <= len(board.rows) <= 150
            or len(board.rows) > board.universe_count
            or len({row.symbol for row in board.rows}) != len(board.rows)
            or any(
                row.price <= 0
                or row.quote_volume_24h <= 0
                or row.as_of_ms < 0
                or not 1 <= len(row.base_asset) <= 64
                or not row.base_asset.isalnum()
                or row.symbol != f"{row.base_asset}USDT"
                for row in board.rows
            )
            or board.as_of_ms < 0
        ):
            raise errors.VenueUnavailableError(
                "invalid Rust Binance board rows"
            )
        return board

    async def close(self) -> None:
        """Closes the owned adapter HTTP resources.

        Returns:
            None.
        """
        await self._client.close()
