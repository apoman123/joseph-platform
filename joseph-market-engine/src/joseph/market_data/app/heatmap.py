# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Stock, ETF and crypto heatmaps over configured and keyless sources.

A snapshot never waits longer than a short budget: slow public sources keep
loading in the background and the response carries the cached or partial
data with ``pending`` set. Every metric that the answering sources cannot
supply is listed as unavailable with a reason; tiles never carry estimated
values (a derived value, such as Taiwan market capitalization, is labelled
in the provenance).
"""

from __future__ import annotations

import dataclasses

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import taiwan_open_data
from joseph.market_data.adapters import us_equities
from joseph.market_data.app import heatmap_binance
from joseph.market_data.app import heatmap_catalog as catalog_lib
from joseph.market_data.app import heatmap_crypto
from joseph.market_data.app import heatmap_models as models
from joseph.market_data.app import heatmap_nifty
from joseph.market_data.app import heatmap_parts as parts
from joseph.market_data.app import heatmap_tw
from joseph.market_data.app import heatmap_us
from joseph.market_data.app import ports
from joseph.market_data.app import universe
from joseph.market_data.domain import nifty_overview
from joseph.market_data.domain import sp500_overview
from joseph.market_data.domain import spot_overview

BUDGET_S = 4.0
"""Longest time a snapshot request waits for its sources."""
_DEFAULT_REASON = "not available from the selected sources"
_KINDS: tuple[models.HeatmapType, ...] = ("stocks", "etfs", "crypto")


@dataclasses.dataclass(frozen=True)
class HeatmapSources:
    """Configured sources, each omitted when disabled.

    Attributes:
        us: Nasdaq.com screener and index members.
        taiwan: TWSE and TPEx open data.
        coins: CoinGecko coin markets.
        binance_spot: Optional provider for entitled Binance spot boards.
        nifty: Optional provider for entitled NIFTY 500 boards.
        sp500: Optional authorized S&P 500 constituent file source.
        sp500_yahoo: Optional keyless, delayed S&P 500 board from the Rust
            helper (``JOSEPH_YAHOO_ENABLED``); Alpaca wins when configured.
    """

    us: us_equities.UsEquitySource | None = None
    taiwan: taiwan_open_data.TaiwanOpenData | None = None
    coins: coingecko.CoinGeckoSource | None = None
    binance_spot: parts.OverviewPort[spot_overview.SpotOverviewBoard] | None = (
        None
    )
    nifty: parts.OverviewPort[nifty_overview.NiftyOverviewBoard] | None = None
    sp500: ports.MembershipPort[us_equities.ScreenerRow] | None = None
    sp500_yahoo: (
        parts.OverviewPort[sp500_overview.Sp500OverviewBoard] | None
    ) = None

    async def close(self) -> None:
        """Closes the sources' owned clients."""
        for source in (self.us, self.taiwan, self.coins):
            if source is not None:
                await source.close()


class HeatmapService:
    """Builds heatmaps from the configured feeds and public sources.

    Attributes:
        universe: Shared instruments and quotes of the configured venues.
        sources: Public metadata and quote sources.
        budget_s: Longest wait per snapshot, in seconds.
    """

    def __init__(
        self,
        source: universe.UniverseService,
        sources: HeatmapSources | None = None,
        *,
        clock: clock_lib.Clock | None = None,
        budget_s: float = BUDGET_S,
        binance_overview_tenants: tuple[str, ...] = (),
        nifty_overview_tenants: tuple[str, ...] = (),
        sp500_overview_tenants: tuple[str, ...] = (),
    ) -> None:
        """Wires the builders.

        Args:
            source: Shared market universe and quote cache.
            sources: Public sources; None disables them.
            clock: Time source of the caches, default the system clock.
            budget_s: Longest wait per snapshot, in seconds.
            binance_overview_tenants: Tenant identifiers authorized to
                display the Binance board. Empty for no authorized tenants.
            nifty_overview_tenants: Tenant identifiers authorized to display
                the NIFTY 500 board. Empty for no authorized tenants.
            sp500_overview_tenants: Tenant identifiers authorized to display
                licensed S&P 500 metadata. Empty denies access when the
                licensed source is configured.
        """
        self.universe = source
        self.sources = sources or HeatmapSources()
        self.budget_s = budget_s
        market = source.market_data
        clock = clock or clock_lib.SystemClock()
        index = parts.InstrumentIndex(market.registry, clock)
        self._index = index
        self._us = heatmap_us.UsEquities(
            self.sources.us,
            market,
            index,
            clock,
            self.sources.sp500,
            yahoo=self.sources.sp500_yahoo,
        )
        self._tw = heatmap_tw.TaiwanEquities(
            self.sources.taiwan, source, index, clock
        )
        self._crypto = heatmap_crypto.CryptoCoins(
            self.sources.coins, index, clock
        )
        self._boards: dict[
            str,
            heatmap_binance.BinanceSpotBoard
            | heatmap_nifty.Nifty500Board
            | None,
        ] = dict.fromkeys(
            (catalog_lib.BINANCE_SPOT_DATASET, catalog_lib.NIFTY_500_DATASET)
        )
        # Tenants per protected data set id. A data set is protected only
        # while its licensed source is configured; without one it is
        # disabled (licensed boards) or served from public data (S&P 500).
        self._entitled: dict[str, frozenset[str]] = {}
        if self.sources.binance_spot is not None:
            self._boards[catalog_lib.BINANCE_SPOT_DATASET] = (
                heatmap_binance.BinanceSpotBoard(
                    self.sources.binance_spot, index, clock
                )
            )
            self._entitled[catalog_lib.BINANCE_SPOT_DATASET] = frozenset(
                binance_overview_tenants
            )
        if self.sources.nifty is not None:
            self._boards[catalog_lib.NIFTY_500_DATASET] = (
                heatmap_nifty.Nifty500Board(self.sources.nifty, clock)
            )
            self._entitled[catalog_lib.NIFTY_500_DATASET] = frozenset(
                nifty_overview_tenants
            )
        if self.sources.sp500 is not None:
            self._entitled["us_sp500"] = frozenset(sp500_overview_tenants)

    def _denied(
        self, spec: catalog_lib.DatasetSpec, tenant_id: str | None
    ) -> str | None:
        """Checks a tenant's entitlement to a data set.

        The catalogue and the snapshot both use this check, so a data set
        listed as available is never refused, and the reverse.

        Args:
            spec: Data set.
            tenant_id: Authenticated tenant ID, or None without one.

        Returns:
            Why the tenant may not display the data set, or None when it
            is not protected or the tenant is entitled.
        """
        tenants = self._entitled.get(spec.id)
        if tenants is None or tenant_id in tenants:
            return None
        return f"{spec.label} overview is unavailable for this tenant"

    def _reason(
        self, spec: catalog_lib.DatasetSpec, tenant_id: str | None = None
    ) -> str | None:
        """Explains why a data set cannot be served.

        Args:
            spec: Data set.
            tenant_id: Optional authenticated tenant ID.

        Returns:
            Reason, or None when it can be served.
        """
        if spec.id in self._boards and self._boards[spec.id] is None:
            return f"{spec.label} overview source is disabled"
        denied = self._denied(spec, tenant_id)
        if denied is not None or spec.id in self._boards:
            return denied
        if spec.type == "crypto":
            return self._crypto.unavailable(spec)
        if spec.currency == "TWD":
            return self._tw.unavailable(spec)
        return self._us.unavailable(spec)

    def _default(self, kind: models.HeatmapType, tenant_id: str | None) -> str:
        """Chooses the default data set of a family.

        Args:
            kind: Family.
            tenant_id: Authenticated tenant ID, or None without tenant context.

        Returns:
            The preferred data set when available, else the first available
            one. When none is available, the preferred one, or the first
            one the tenant may display if the preferred one is refused, so a
            request without a data set is not refused.
        """
        preferred = catalog_lib.DEFAULTS[kind]
        spec = catalog_lib.dataset(preferred)
        if spec is not None and self._reason(spec, tenant_id) is None:
            return preferred
        rows = [row for row in catalog_lib.DATASETS if row.type == kind]
        for row in rows:
            if self._reason(row, tenant_id) is None:
                return row.id
        if spec is not None and self._denied(spec, tenant_id) is None:
            return preferred
        for row in rows:
            if self._denied(row, tenant_id) is None:
                return row.id
        return preferred

    def catalog(self, *, tenant_id: str | None = None) -> models.HeatmapCatalog:
        """Lists every data set with its availability.

        Args:
            tenant_id: Optional authenticated tenant ID for entitlements.

        Returns:
            Data sets in menu order and the default per family.
        """
        datasets = []
        for row in catalog_lib.DATASETS:
            reason = self._reason(row, tenant_id)
            datasets.append(
                models.HeatmapDataset(
                    id=row.id,
                    type=row.type,
                    label=row.label,
                    section=row.section,
                    currency=row.currency,
                    default_limit=row.default_limit,
                    available=reason is None,
                    reason=reason,
                )
            )
        return models.HeatmapCatalog(
            datasets=datasets,
            defaults={kind: self._default(kind, tenant_id) for kind in _KINDS},
        )

    async def _build(
        self,
        spec: catalog_lib.DatasetSpec,
        limit: int,
        budget: parts.Budget,
    ) -> parts.Part:
        """Runs the builder of a data set.

        Args:
            spec: Data set.
            limit: Maximum tiles.
            budget: Request budget.

        Returns:
            Builder result.
        """
        board = self._boards.get(spec.id)
        if board is not None:
            return await board.build(limit, budget)
        if spec.type == "crypto":
            return await self._crypto.coins(spec, limit, budget)
        if spec.currency == "TWD":
            if spec.type == "etfs":
                return await self._tw.etfs(spec, limit, budget)
            return await self._tw.stocks(spec, limit, budget)
        if spec.type == "etfs":
            return await self._us.etfs(spec, limit, budget)
        return await self._us.stocks(spec, limit, budget)

    async def snapshot(
        self,
        kind: models.HeatmapType,
        *,
        dataset: str | None = None,
        limit: int | None = None,
        tenant_id: str | None = None,
    ) -> models.HeatmapSnapshot:
        """Builds a heatmap of one data set within the time budget.

        Args:
            kind: Family: stocks, etfs or crypto.
            dataset: Data set id of that family, default its preferred one.
            limit: Maximum tiles, default the data set's own size.
            tenant_id: Optional authenticated tenant ID for entitlements.

        Returns:
            Tiles (largest default size first), metric availability,
            coverage and provenance.

        Raises:
            errors.ValidationFailedError: For an unknown data set or one of
                another family.
            errors.ForbiddenError: If this tenant cannot display an
                entitlement-protected overview.
        """
        spec = catalog_lib.dataset(dataset or self._default(kind, tenant_id))
        if spec is None or spec.type != kind:
            raise errors.ValidationFailedError(
                f"unknown {kind} heatmap data set {dataset!r}"
            )
        size = min(limit or spec.default_limit, catalog_lib.MAX_LIMIT)
        binance = spec.id == catalog_lib.BINANCE_SPOT_DATASET
        denied = self._denied(spec, tenant_id)
        if denied is not None:
            raise errors.ForbiddenError(denied)
        if spec.id in self._boards:
            size = min(size, spec.default_limit)
        reason = self._reason(spec, tenant_id)
        part = parts.Part()
        if reason is not None:
            part.source_errors["dataset"] = reason
        else:
            part = await self._build(spec, size, parts.Budget(self.budget_s))
        default_size = (
            catalog_lib.BINANCE_SPOT_SIZE
            if binance
            else (part.default_size or catalog_lib.DEFAULT_SIZE[kind])
        )
        size_specs = (
            catalog_lib.BINANCE_SPOT_SIZES
            if binance
            else catalog_lib.sizes(kind)
        )
        color_specs = (
            catalog_lib.BINANCE_SPOT_COLORS
            if binance
            else catalog_lib.colors(kind)
        )
        tiles = parts.rank(part.tiles, default_size)
        unavailable = {}
        for spec_row in (*size_specs, *color_specs):
            if spec_row.id == catalog_lib.MONO:
                continue
            if not any(spec_row.id in tile.metrics for tile in tiles):
                unavailable[spec_row.id] = part.reasons.get(
                    spec_row.id, _DEFAULT_REASON
                )
        if kind == "etfs":
            unavailable["aum"] = (
                "fund assets under management are not available from free "
                "data sources"
            )
        grouping = catalog_lib.DEFAULT_GROUPING[kind]
        grouping_reasons: dict[str, str] = {}
        if grouping != "none" and not any(tile.group for tile in tiles):
            grouping_reasons[grouping] = "no tile carries a group"
        return models.HeatmapSnapshot(
            type=kind,
            dataset=spec.id,
            dataset_label=spec.label,
            currency=spec.currency,
            tiles=tiles,
            universe_count=part.universe_count,
            limit=size,
            priced_count=sum(1 for tile in tiles if tile.price is not None),
            size_metrics=catalog_lib.metric_rows(size_specs, unavailable),
            color_metrics=catalog_lib.metric_rows(color_specs, unavailable),
            groupings=catalog_lib.groupings(kind, grouping_reasons),
            default_size=default_size,
            default_color="change_1d",
            default_grouping=grouping,
            provenance=part.provenance,
            source_errors=part.source_errors,
            pending=part.pending,
            generated_at_ms=self.universe.market_data.now_ms(),
        )

    async def close(self) -> None:
        """Cancels background loads and closes the public sources."""
        await self._us.close()
        await self._tw.close()
        await self._crypto.close()
        for board in self._boards.values():
            if board is not None:
                await board.close()
        await self._index.close()
        await self.sources.close()
