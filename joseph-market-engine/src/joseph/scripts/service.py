# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Authoring, library pin resolution.

Authoring, library pin resolution and closed-candle Python script execution.
"""

from __future__ import annotations

import asyncio
import collections
from typing import Any

from joseph.market_data.app import service as market_service
from joseph.scripts import analytics as analytics_lib
from joseph.scripts import authoring
from joseph.scripts import batches
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import delta
from joseph.scripts import execution_cache
from joseph.scripts import fetching
from joseph.scripts import processes as process_pool
from joseph.scripts import repository
from joseph.scripts import resolution
from joseph.scripts import runner
from joseph.scripts import runs
from joseph.scripts import script_bars
from joseph.scripts import strategy

ANCHOR_SLACK = fetching.ANCHOR_SLACK
SourceBars = script_bars.SourceBars
ResolvedScript = resolution.ResolvedScript
auto_intrabar_tf = resolution.auto_intrabar_tf
magnifier_timeframe = resolution.magnifier_timeframe
magnifier_on = resolution.magnifier_on
currency_feed = strategy.currency_feed
slice_intrabars = script_bars.slice_intrabars
auto_period_tf = resolution.auto_period_tf
request_tf = resolution.request_tf
period_bounds = script_bars.period_bounds
bar_record = script_bars.bar_record
source_bars = script_bars.source_bars
require_write = authoring.require_write
apply_declarations = authoring.apply_declarations
candidate_script = authoring.candidate_script
imported_script = authoring.imported_script


class ScriptService(batches.BatchOperations):
    """Coordinates private script versions and an isolated simulation runtime.

    Attributes:
        repository: Tenant-scoped immutable source repository.
        runner: Network-isolated user-code executor.
        market_data: Authoritative backend candle service, including provenance.
        catalog: Built-in and installed plugin scripts, run in process.
        execution_cache: Tenant-isolated exact results and opaque snapshots.
        processes: Worker processes for complete catalog evaluations.
        delivered: Results recently sent per tenant, for batch patches.
        catalog_cache: Exact catalog results and in-process snapshots of
            INCREMENTAL catalog indicators, keyed by script and source hash.
        fundamentals: Provider of ``request.financial`` period history,
            or None when the Yahoo switch is off.
    """

    def __init__(
        self,
        store: repository.ScriptRepository,
        runtime: runner.DockerRunner,
        market_data: market_service.MarketDataService,
        catalog: catalog_lib.ScriptCatalog | None = None,
        *,
        processes: int = 0,
        runs: runs.BacktestRuns | None = None,
        analytics: analytics_lib.MetricsProvider | None = None,
        fundamentals: Any | None = None,
    ) -> None:
        """Connects authoring, data and execution.

        Connects authoring, data and execution without giving scripts
        credentials.

        Args:
            store: Tenant-isolated immutable script source store.
            runtime: Explicitly configured isolated runtime.
            market_data: Backend data source used to fetch real closed bars.
            catalog: Built-in and plugin scripts; the built-ins only when
                omitted.
            processes: Worker processes for complete catalog runs, zero
                through thirty-two; zero (the default) runs them on threads.
            runs: Backtest run history; required for ``persist`` runs,
                left out when the service has no database.
            analytics: The metrics contract provider; strategy runs
                attach its bundle when the request sets
                ``include_analytics``. Left out (the default) until the
                Rust metrics crate lands (Q6).
            fundamentals: Provider of ``request.financial`` period
                history (the Rust fundamentals proxy), or None when
                the Yahoo switch is off; runs then read ``na``.
        """
        self.fundamentals = fundamentals
        self.repository = store
        self.runner = runtime
        self.market_data = market_data
        self._runs = runs
        self._analytics = analytics
        self.catalog = catalog or catalog_lib.build(
            catalog_lib.CatalogConfig(packages=catalog_lib.NO_PACKAGES)
        )
        self.execution_cache = execution_cache.ExecutionCache()
        # Catalog results are tenant-independent; their raw in-process
        # checkpoints (about 0.4-1.5 MB per 5000-bar study) never leave
        # host memory.
        self.catalog_cache = execution_cache.ExecutionCache(
            max_bytes=128_000_000,
            checkpoint_bytes=192_000_000,
            max_checkpoints=256,
        )
        self.processes = process_pool.CatalogProcesses(processes)
        self.delivered = delta.Delivered()
        self._slots = asyncio.Semaphore(max(4, processes))
        self._anchors: collections.OrderedDict[tuple[str, str, int], int] = (
            collections.OrderedDict()
        )
        self._converted: collections.OrderedDict[
            tuple[int, bool, int | None],
            tuple[market_service.CandleBatchResult, SourceBars],
        ] = collections.OrderedDict()

    def start(self) -> None:
        """Starts the catalog worker processes in the background.

        Returns:
            None at once; each worker preloads the catalog's modules.
        """
        self.processes.start(
            tuple(entry.cls for entry in self.catalog.entries())
        )

    async def close(self) -> None:
        """Stops the catalog worker processes.

        Returns:
            None; later catalog runs use threads.
        """
        await asyncio.to_thread(self.processes.close)
