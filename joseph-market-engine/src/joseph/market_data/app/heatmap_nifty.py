# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Builds the tenant-entitled NIFTY 500 board over the Rust data port.

The Rust helper serves the board from Upstox and a licensed membership file
when they are configured, else from the public NIFTY 500 list and Yahoo's
delayed prices when ``JOSEPH_YAHOO_ENABLED`` is set. The provenance names the
source the board came from; the tenant entitlement is the same for both.
"""

from joseph.domain import clock as clock_lib
from joseph.market_data.app import heatmap_cache
from joseph.market_data.app import heatmap_catalog
from joseph.market_data.app import heatmap_models as models
from joseph.market_data.app import heatmap_parts as parts
from joseph.market_data.domain import heatmap_metrics
from joseph.market_data.domain import nifty_overview

_RETURN_IDS = frozenset(spec.id for spec in heatmap_catalog.STOCK_COLORS)
"""Provider return keys shown; others could shadow the size metric."""
_NO_CHART = "No NSE chart for this listing"
_YAHOO_CHART = (
    "NSE charts are served by the Rust Market service (Yahoo, delayed), "
    "not by this Market service"
)


class Nifty500Board:
    """Assembles a stock overview with explicit capitalization coverage."""

    def __init__(
        self,
        provider: parts.OverviewPort[nifty_overview.NiftyOverviewBoard],
        clock: clock_lib.Clock,
    ) -> None:
        """Starts with an empty board and owns its source cache.

        Args:
            provider: Data port for NIFTY 500 membership and Upstox prices.
            clock: UTC millisecond clock for source refresh.
        """
        self._provider = provider
        self._cache = heatmap_cache.SourceCache[
            nifty_overview.NiftyOverviewBoard
        ]("NIFTY 500 board", clock, 30_000, failure_backoff_ms=30_000)

    async def build(self, limit: int, budget: parts.Budget) -> parts.Part:
        """Builds available tiles from the freshest known entitled board.

        Args:
            limit: Maximum number of constituents to return.
            budget: Deadline for waiting on the first source result.

        Returns:
            A ranked tile collection, sizing policy and upstream provenance.
        """
        part = parts.Part()
        board = await self._cache.get(
            self._provider.snapshot, budget_s=budget.left()
        )
        part.note_cache(self._cache.name, self._cache)
        if board is None:
            return part

        equal, floor = parts.capitalization_floor(
            [row.market_cap for row in board.rows]
        )
        part.default_size = heatmap_catalog.MONO if equal else "market_cap"
        tiles = [
            models.HeatmapTile(
                key=row.symbol,
                symbol=row.symbol,
                name=row.name,
                group=row.industry or None,
                exchange="NSE",
                chart_unavailable_reason=(
                    _YAHOO_CHART if board.source == "yahoo" else _NO_CHART
                ),
                price=(
                    heatmap_metrics.to_text(row.price)
                    if row.price is not None
                    else None
                ),
                metrics=parts.texts(
                    {
                        **parts.select(row.returns, _RETURN_IDS),
                        "market_cap": row.market_cap,
                    }
                ),
                spark=[heatmap_metrics.to_text(price) for price in row.spark],
                layout_weight=(
                    heatmap_metrics.to_text(floor)
                    if floor is not None and row.market_cap is None
                    else None
                ),
                as_of_ms=row.as_of_ms,
                error=row.source_error,
            )
            for row in board.rows
        ]
        part.tiles = parts.rank(tiles, part.default_size)[:limit]
        part.universe_count = board.universe_count
        part.pending = board.pending and self._cache.error is None
        sizing = (
            "Equal weighted because most caps are unavailable"
            if equal
            else "Market cap, with minimum known weight if missing"
        )
        yahoo = board.source == "yahoo"
        part.provenance.extend(
            [
                models.HeatmapProvenance(
                    field="Membership and industry",
                    source=board.membership,
                    as_of_ms=board.as_of_ms,
                ),
                models.HeatmapProvenance(
                    field="Prices and performance",
                    source=(
                        "Yahoo Finance (delayed)"
                        if yahoo
                        else "Upstox NSE data"
                    ),
                    as_of_ms=board.as_of_ms,
                    note=(
                        f"Delayed, not real time; personal use only. {sizing}"
                        if yahoo
                        else sizing
                    ),
                ),
            ]
        )
        return part

    async def close(self) -> None:
        """Cancels a pending refresh and releases the board's source.

        Returns:
            None.
        """
        await self._cache.close()
        await self._provider.close()
