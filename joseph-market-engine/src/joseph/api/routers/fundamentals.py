# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Public delayed fundamentals routes (``/v1/fundamentals``).

The route proxies the Rust Market helper's keyless, delayed Yahoo board
(Python never talks to Yahoo), so it spends the Yahoo budget and mounts
behind the bearer authentication like the news routes. The frozen
contract answers one row per requested symbol: a symbol the feed cannot
serve is a row carrying ``error``, never an HTTP failure.
"""

from __future__ import annotations

from typing import Annotated

import fastapi

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import rust_fundamentals

_MAX_SYMBOLS = 50
"""Largest fundamentals batch one request may name (the contract bound)."""


def build_router(
    client: rust_fundamentals.RustFundamentals,
) -> fastapi.APIRouter:
    """Builds the delayed fundamentals router.

    Args:
        client: The Rust helper client serving the board.

    Returns:
        Router with ``GET /v1/fundamentals``.
    """
    router = fastapi.APIRouter(prefix="/v1/fundamentals", tags=["fundamentals"])

    @router.get("", response_model_exclude_unset=True)
    async def fundamentals(
        symbol: Annotated[
            list[str],
            fastapi.Query(min_length=1, max_length=_MAX_SYMBOLS),
        ],
        financial_id: str | None = None,
        period: str | None = None,
    ) -> rust_fundamentals.FundamentalsBoard:
        """Returns keyless, delayed Yahoo fundamentals for up to 50 symbols.

        Every number is optional: a value the feed does not publish stays
        ``null``, growth and margins are fractions, and a symbol the feed
        cannot serve answers a row carrying ``error`` instead of failing
        the request. ``delayed`` and ``source`` are always set.

        Args:
            symbol: Repeated canonical instrument ids (1..50).
            financial_id: Optional financial id whose period history
                the rows should carry.
            period: History period (``FQ``, ``FY`` or ``TTM``); goes
                together with ``financial_id``.

        Returns:
            Fundamentals rows with the board time, delay flag and source
            label.

        Raises:
            errors.ValidationFailedError: On a malformed instrument id
                (422).
            errors.VenueUnavailableError: Without the configured Rust
                Yahoo helper (503), or on an invalid helper payload.
            errors.RateLimitedError: When the helper throttles the batch
                (429).
        """
        for text in symbol:
            try:
                instruments.InstrumentId.parse(text)
            except ValueError as err:
                raise errors.ValidationFailedError(str(err)) from err
        if (financial_id is None) != (period is None):
            raise errors.ValidationFailedError(
                "financial_id and period go together"
            )
        if period is not None and period not in ("FQ", "FY", "TTM"):
            raise errors.ValidationFailedError(
                f"period {period!r} is not FQ, FY or TTM"
            )
        return await client.fundamentals(
            symbol, financial_id=financial_id, period=period
        )

    return router
