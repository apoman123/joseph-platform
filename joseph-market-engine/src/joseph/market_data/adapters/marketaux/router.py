# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Public licensed-news routes (``/v1/news``).

Routes follow the market router's public convention (no bearer token);
the daily budget and the token-bucket rate limiter bound exposure, and
a caller that needs authentication can mount the router with
``dependencies=[fastapi.Depends(deps.get_principal)]``. Domain errors
are rendered by ``joseph.api.errors`` at the application level, so a
missing token answers 503 without this module importing the API layer.
"""

from __future__ import annotations

from typing import Annotated

import fastapi

from joseph.market_data.adapters.marketaux import client
from joseph.market_data.adapters.marketaux import models

_SYMBOL_PATTERN = r"^[A-Za-z0-9.:^_-]+$"
"""Ticker-shaped query text (letters, digits, ``. : ^ _ -``)."""


def build_router(marketaux: client.MarketauxClient) -> fastapi.APIRouter:
    """Builds the licensed news and sentiment router.

    Args:
        marketaux: The client serving both routes.

    Returns:
        Router with ``GET /v1/news`` and ``GET /v1/news/sentiment``.
    """
    router = fastapi.APIRouter(prefix="/v1/news", tags=["news"])

    @router.get("")
    async def news(
        symbol: Annotated[
            str | None,
            fastapi.Query(max_length=16, pattern=_SYMBOL_PATTERN),
        ] = None,
        category: models.NewsCategory = "stocks",
        limit: Annotated[int, fastapi.Query(ge=1, le=50)] = 10,
    ) -> models.NewsSummary:
        """Loads the licensed news feed.

        Args:
            symbol: Ticker filter; absent for the category feed.
            category: ``crypto``, ``stocks`` or ``all``.
            limit: Articles to return (1..50).

        Returns:
            News items, count, provenance and freshness note.

        Raises:
            MarketauxNotConfiguredError: Without an API token (503).
        """
        return await marketaux.news(
            symbol=symbol, category=category, limit=limit
        )

    @router.get("/sentiment")
    async def sentiment(
        symbol: Annotated[
            str, fastapi.Query(max_length=16, pattern=_SYMBOL_PATTERN)
        ],
        category: models.NewsCategory = "all",
    ) -> models.SentimentReport:
        """Builds the news-driven sentiment verdict for one symbol.

        Args:
            symbol: Ticker to analyze.
            category: ``crypto``, ``stocks`` or ``all``.

        Returns:
            Mean score, label, counts, top articles and freshness note.

        Raises:
            MarketauxNotConfiguredError: Without an API token (503).
        """
        return await marketaux.sentiment(symbol=symbol, category=category)

    return router
