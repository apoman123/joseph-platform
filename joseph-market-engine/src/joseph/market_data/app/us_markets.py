# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""US options and extended-hours endpoints over the Alpaca adapter.

Thin HTTP layer for the three adapter callables the platform ports from
TradingMCP: the option chain (``options.option_chain``), the
unusual-activity screen (``options.unusual_options_activity``) and the
extended-hours prices (``extended_hours.extended_hours``). The routes
spend the Alpaca API budget, so they mount behind the bearer
authentication like the other paid reads.

Endpoints::

    GET /v1/options/chain?symbol=SPY&expiry=YYYY-MM-DD
    GET /v1/options/unusual-activity?symbol=SPY&top_n=10&min_volume=100
    GET /v1/quotes/extended-hours?symbol=AAPL

The adapter functions raise the domain errors -- ``NotFoundError`` for
an unknown symbol or expiry (the message lists the available expiries),
``MissingDataError`` and ``VenueUnavailableError`` with a key hint on
HTTP 401/403 -- which ``joseph.api.errors`` renders as the contract
error responses. Without an enabled US exchange venue (DEMO mode, or
absent ``JOSEPH_ALPACA_KEY_ID``/``JOSEPH_ALPACA_SECRET_KEY``) the
service answers ``VenueUnavailableError`` (503) instead.
"""

from collections.abc import Callable
from typing import Annotated
from typing import Any

import fastapi

from joseph.domain import errors
from joseph.domain import identity
from joseph.market_data.adapters import http
from joseph.market_data.adapters.alpaca import extended_hours
from joseph.market_data.adapters.alpaca import options
from joseph.market_data.adapters.alpaca import rest

_SYMBOL_PATTERN = r"^[A-Za-z][A-Za-z0-9._-]{0,9}$"
"""Ticker-shaped symbol text: letters, digits, ``.`` ``_`` ``-``, at
most ten characters; the adapter upper-cases it."""

_EXPIRY_PATTERN = r"^\d{4}-\d{2}-\d{2}$"
"""An option expiration date in ``YYYY-MM-DD``."""


class UsMarketsService:
    """Alpaca reads of US options chains and extended-hours prices.

    Attributes:
        source: The shared Alpaca source (credentials, data client and
            clock), or ``None`` when no US exchange venue is enabled.
        contracts: Trading API client of the option contract master
            list, or ``None`` likewise.
    """

    def __init__(
        self,
        source: rest.AlpacaSource | None,
        contracts: http.VenueHttp | None,
    ) -> None:
        """Binds the Alpaca reads.

        Args:
            source: Shared Alpaca state, or ``None`` when the US
                exchange venues are not enabled.
            contracts: Contract master-list client, or ``None``
                likewise.
        """
        self.source = source
        self.contracts = contracts

    def _reads(self) -> tuple[rest.AlpacaSource, http.VenueHttp]:
        """Returns the bound reads or explains their absence.

        Returns:
            The Alpaca source and the contract master-list client.

        Raises:
            errors.VenueUnavailableError: When no US exchange venue is
                enabled (DEMO mode or absent Alpaca keys).
        """
        if self.source is None or self.contracts is None:
            raise errors.VenueUnavailableError(
                "US options and extended hours need an enabled US "
                "exchange venue (nasdaq, nyse or cboe) with Alpaca keys "
                "(JOSEPH_ALPACA_KEY_ID and JOSEPH_ALPACA_SECRET_KEY)",
                retryable=False,
            )
        return self.source, self.contracts

    async def option_chain(
        self, symbol: str, expiry: str | None
    ) -> dict[str, Any]:
        """Reads one expiry's calls and puts of an underlying.

        Args:
            symbol: Underlying symbol (e.g. ``SPY``).
            expiry: Requested expiration ``YYYY-MM-DD``; the nearest
                when ``None``.

        Returns:
            The chain dict of the adapter: contract rows, counts,
            ``available_expiries`` and the underlying price.

        Raises:
            errors.NotFoundError: For an underlying or expiry without
                contracts.
            errors.VenueUnavailableError: When Alpaca rejects or fails,
                or no US exchange venue is enabled.
        """
        source, contracts = self._reads()
        return await options.option_chain(source, contracts, symbol, expiry)

    async def unusual_activity(
        self,
        symbol: str,
        top_n: int,
        min_volume: int,
        expiries: int,
    ) -> dict[str, Any]:
        """Ranks contracts by today's volume over standing open interest.

        Args:
            symbol: Underlying symbol.
            top_n: Contracts returned, ratio descending.
            min_volume: Volume floor dropping illiquid noise.
            expiries: Soonest expirations scanned.

        Returns:
            The activity dict of the adapter: the ranked contracts and
            the aggregate call/put volumes.

        Raises:
            errors.NotFoundError: For an underlying without contracts.
            errors.MissingDataError: When no scanned expiry returned
                any contract.
            errors.VenueUnavailableError: When Alpaca rejects or fails,
                or no US exchange venue is enabled.
        """
        source, contracts = self._reads()
        return await options.unusual_options_activity(
            source,
            contracts,
            symbol,
            top_n=top_n,
            min_volume=min_volume,
            expiries=expiries,
        )

    async def extended_hours_quote(self, symbol: str) -> dict[str, Any]:
        """Reads the pre-market, regular and post-market prices.

        Args:
            symbol: US stock or ETF symbol (e.g. ``AAPL``).

        Returns:
            The quote dict of the adapter: the session blocks, the
            market state and the previous close.

        Raises:
            errors.MissingDataError: When the calendar knows no
                session.
            errors.VenueUnavailableError: When Alpaca rejects or fails,
                or no US exchange venue is enabled.
        """
        source, _contracts = self._reads()
        return await extended_hours.extended_hours(source, symbol)


def build_router(
    service: UsMarketsService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the US options and extended-hours routes.

    Args:
        service: The Alpaca reads behind the routes.
        get_principal: Application bearer authentication dependency.

    Returns:
        Router serving ``GET /v1/options/chain``,
        ``GET /v1/options/unusual-activity`` and
        ``GET /v1/quotes/extended-hours``.
    """
    router = fastapi.APIRouter(tags=["us-markets"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.get("/v1/options/chain")
    async def option_chain_route(
        principal: owner,
        symbol: Annotated[
            str, fastapi.Query(max_length=10, pattern=_SYMBOL_PATTERN)
        ],
        expiry: Annotated[
            str | None, fastapi.Query(max_length=10, pattern=_EXPIRY_PATTERN)
        ] = None,
    ) -> dict[str, Any]:
        """Returns one expiry's calls and puts of an underlying.

        Args:
            principal: Authenticated caller.
            symbol: Underlying symbol (e.g. ``SPY``).
            expiry: Requested expiration ``YYYY-MM-DD``; the nearest
                when absent.

        Returns:
            The chain dict with contract rows, counts, the available
            expiries and the underlying price.

        Raises:
            errors.NotFoundError: On an unknown symbol or expiry (404;
                the message lists the available expiries).
            errors.VenueUnavailableError: When Alpaca rejects or no US
                exchange venue is enabled (503).
        """
        del principal  # Unused.
        return await service.option_chain(symbol, expiry)

    @router.get("/v1/options/unusual-activity")
    async def unusual_activity_route(
        principal: owner,
        symbol: Annotated[
            str, fastapi.Query(max_length=10, pattern=_SYMBOL_PATTERN)
        ],
        top_n: Annotated[int, fastapi.Query(ge=1, le=50)] = 10,
        min_volume: Annotated[int, fastapi.Query(ge=0, le=1_000_000)] = 100,
        expiries: Annotated[int, fastapi.Query(ge=1, le=12)] = 4,
    ) -> dict[str, Any]:
        """Ranks contracts by today's volume over standing open interest.

        Args:
            principal: Authenticated caller.
            symbol: Underlying symbol.
            top_n: Contracts returned, ratio descending.
            min_volume: Volume floor dropping illiquid noise.
            expiries: Soonest expirations scanned.

        Returns:
            The activity dict with the ranked contracts and the
            aggregate call/put volumes.

        Raises:
            errors.NotFoundError: On an underlying without contracts
                (404).
            errors.MissingDataError: When no scanned expiry returned
                any contract (422).
            errors.VenueUnavailableError: When Alpaca rejects or no US
                exchange venue is enabled (503).
        """
        del principal  # Unused.
        return await service.unusual_activity(
            symbol, top_n, min_volume, expiries
        )

    @router.get("/v1/quotes/extended-hours")
    async def extended_hours_route(
        principal: owner,
        symbol: Annotated[
            str, fastapi.Query(max_length=10, pattern=_SYMBOL_PATTERN)
        ],
    ) -> dict[str, Any]:
        """Returns the pre-market, regular and post-market prices.

        Args:
            principal: Authenticated caller.
            symbol: US stock or ETF symbol (e.g. ``AAPL``).

        Returns:
            The quote dict with the session blocks, the market state
            and the previous close.

        Raises:
            errors.MissingDataError: When the calendar knows no session
                (422).
            errors.VenueUnavailableError: When Alpaca rejects or no US
                exchange venue is enabled (503).
        """
        del principal  # Unused.
        return await service.extended_hours_quote(symbol)

    return router
