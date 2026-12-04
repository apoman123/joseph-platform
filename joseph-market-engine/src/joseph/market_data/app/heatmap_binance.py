# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The entitled Binance USDT spot overview board."""

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.market_data.app import heatmap_cache
from joseph.market_data.app import heatmap_catalog
from joseph.market_data.app import heatmap_models as models
from joseph.market_data.app import heatmap_parts as parts
from joseph.market_data.domain import heatmap_metrics
from joseph.market_data.domain import spot_overview

_RETURN_IDS = frozenset(spec.id for spec in heatmap_catalog.BINANCE_SPOT_COLORS)
"""Provider return keys shown; others could shadow the size metric."""


class BinanceSpotBoard:
    """Exposes a cached Binance board to authorized callers of Market."""

    def __init__(
        self,
        provider: parts.OverviewPort[spot_overview.SpotOverviewBoard],
        index: parts.InstrumentIndex,
        clock: clock_lib.Clock,
    ) -> None:
        """Creates the board cache over the given data providers.

        Args:
            provider: Read-only spot overview data source.
            index: Catalogue of enabled instruments for chart links.
            clock: Source-cache clock in UTC milliseconds.
        """
        self._provider = provider
        self._index = index
        self._board = heatmap_cache.SourceCache[
            spot_overview.SpotOverviewBoard
        ]("Binance spot board", clock, 30_000, failure_backoff_ms=30_000)

    async def build(self, limit: int, budget: parts.Budget) -> parts.Part:
        """Builds the Binance board from a fresh or last known snapshot.

        Args:
            limit: Maximum number of largest-by-volume tiles to return.
            budget: Request time budget shared by data and registry lookups.

        Returns:
            Tiles with provider provenance and per-symbol errors, or a
            pending response while the first load finishes.
        """
        part = parts.Part()
        board = await self._board.get(
            self._provider.snapshot, budget_s=budget.left()
        )
        part.note_cache(self._board.name, self._board)
        if board is None:
            return part
        rows = await self._index.rows(budget, (instruments.Venue.BINANCE,))
        chart_ids = {
            row.instrument_id.venue_market_id: str(row.instrument_id)
            for row in (rows or [])
            if row.instrument_id.market_type is instruments.MarketType.SPOT
            and row.status is instruments.InstrumentStatus.TRADING
            and row.key.quote == "USDT"
        }
        part.tiles = [
            models.HeatmapTile(
                key=row.symbol,
                symbol=row.base_asset,
                exchange="Binance",
                price=heatmap_metrics.to_text(row.price),
                spark=[heatmap_metrics.to_text(price) for price in row.spark],
                metrics=parts.texts(
                    {
                        **parts.select(row.returns, _RETURN_IDS),
                        heatmap_catalog.BINANCE_SPOT_SIZE: row.quote_volume_24h,
                    }
                ),
                instrument_id=chart_ids.get(row.symbol),
                chart_unavailable_reason=(
                    None
                    if row.symbol in chart_ids
                    else "Binance spot chart is unavailable for this pair"
                ),
                as_of_ms=row.as_of_ms,
                error=row.history_error,
            )
            for row in board.rows[:limit]
        ]
        part.universe_count = board.universe_count
        part.provenance.append(
            models.HeatmapProvenance(
                field="Membership, turnover and spot returns",
                source="Binance spot",
                as_of_ms=board.as_of_ms,
                note="Rolling 24h USDT turnover. 1D uses the UTC open.",
            )
        )
        return part

    async def close(self) -> None:
        """Cancels cached work before closing the provider.

        Returns:
            None.
        """
        await self._board.close()
        await self._provider.close()
