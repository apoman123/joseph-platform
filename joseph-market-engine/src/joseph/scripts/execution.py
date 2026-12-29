# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Resolved-script execution and run orchestration.

``ExecutionOperations.execute`` dispatches a resolved script to the
isolated runtime or the Pine host, ``run`` orchestrates one full
run, and the helpers fetch the extra series, magnifier bars, Pine
series and benchmark context a run needs.
"""

from __future__ import annotations

import asyncio
import bisect
import dataclasses
import json
from collections.abc import Mapping
from collections.abc import Sequence
from typing import TYPE_CHECKING
from typing import Any

import pydantic

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.market_data.adapters import http
from joseph.market_data.app import service as market_service
from joseph.scripts import analytics as analytics_lib
from joseph.scripts import authoring
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import execution_cache
from joseph.scripts import fetching
from joseph.scripts import models
from joseph.scripts import pine
from joseph.scripts import processes as process_pool
from joseph.scripts import resolution
from joseph.scripts import run_checks
from joseph.scripts import runner
from joseph.scripts import runs
from joseph.scripts import script_bars
from joseph.scripts import strategy
from joseph.scripts import worker


def _attach_analytics(
    *,
    ops: ExecutionOperations,
    result: models.ScriptResult,
    script: resolution.ResolvedScript,
    request: models.ScriptRun,
    benchmark: dict[str, Any] | None,
    bars_count: int,
) -> None:
    """Attaches the metrics contract bundle to a strategy result.

    Nothing happens unless the request asked for analytics, the run is
    a strategy and the service was wired with a metrics provider. A
    provider that raises is a wiring bug, not this function's to
    swallow: the run fails loudly instead of shipping a wrong bundle.

    Args:
        ops: The operations host carrying the provider.
        result: The finished run result; mutated in place.
        script: The resolved script that ran.
        request: The run request; reads ``include_analytics``.
        benchmark: The aligned benchmark context, or None.
        bars_count: Bars the run evaluated.
    """
    provider = ops._analytics
    if (
        not request.include_analytics
        or script.kind != "strategy"
        or provider is None
    ):
        return
    equity = result.equity_curve
    end_ms = equity[-1].time_ms if equity else 0
    periods_per_year: int | None = None
    if end_ms > 0:
        periods_per_year = analytics_lib.calendar_periods_per_year(
            request.instrument_id, request.tf, end_ms
        )
    result.analytics = provider.bundle(
        analytics_lib.input_from_result(
            result,
            script_id=script.script_id,
            instrument_id=request.instrument_id,
            tf_seconds=request.tf.duration_ms // 1000,
            bars_count=bars_count,
            benchmark=benchmark,
            periods_per_year=periods_per_year,
        )
    )


class ExecutionOperations(
    fetching.FetchingOperations,
    resolution.ResolutionOperations,
    authoring.AuthoringOperations,
):
    """Runs resolved scripts and assembles their run results."""

    if TYPE_CHECKING:
        _runs: runs.BacktestRuns | None
        _analytics: analytics_lib.MetricsProvider | None
        _slots: asyncio.Semaphore
        catalog: catalog_lib.ScriptCatalog
        catalog_cache: execution_cache.ExecutionCache
        execution_cache: execution_cache.ExecutionCache
        market_data: market_service.MarketDataService
        processes: process_pool.CatalogProcesses
        runner: runner.DockerRunner

    async def execute(
        self,
        tenant_id: str,
        script: resolution.ResolvedScript,
        data: Mapping[str, Any],
        *,
        cache: bool = True,
    ) -> dict[str, Any]:
        """Executes a resolved script on prepared bars and inputs.

        Catalog classes run in process on a worker thread (they are trusted
        platform or operator-installed code); tenant source runs only in the
        isolated runner. Catalog results are cached by exact input, so polls
        over unchanged bars cost nothing; INCREMENTAL catalog indicators
        resume from an in-memory snapshot taken before the last bar, so a
        changed provisional bar or newly appended bars replay only those
        bars.

        Args:
            tenant_id: Owner of tenant library pins.
            script: Resolved script.
            data: Bundle fields besides the source: bars, inputs, kind,
                instrument and simulation settings (or ``symbols`` for scans).
            cache: Whether a catalog result may be served from and stored in
                the result cache; scans of changing quotes pass False.

        Returns:
            The raw worker result mapping.

        Raises:
            errors.NotFoundError: If tenant source is missing.
            errors.UnsupportedError: If tenant source must run while the
                isolated runtime is disabled.
            errors.ValidationFailedError: If the script fails.
        """
        if script.entry is None:
            if script.tenant is None:
                raise errors.NotFoundError("script source is unavailable")
            if script.tenant.language == "rust":
                raise errors.UnsupportedError(
                    "Rust scripts are compiled and executed by the Rust "
                    "engine; this service cannot run them."
                )
            if script.tenant.language == "pine":
                return await self._execute_pine(tenant_id, script, data)
            if not self.runner.enabled:
                raise errors.UnsupportedError(
                    "enable JOSEPH_SCRIPT_RUNTIME=docker and build the "
                    "runner image; see README"
                )
            bundle = self.bundle(tenant_id, script.tenant)
            bundle.update(data)
            # The script dump's "periods" are the declared period names;
            # the run bundle's are the computed per-bar bounds the worker
            # and the execution cache read. A script without declared
            # periods must not leave the dump's names list as the table.
            bundle["periods"] = data.get("periods") or {}
            # Asks the worker for the run's console (old workers ignore it).
            bundle["_console"] = True
            if cache:
                return await self.execution_cache.run(
                    tenant_id, bundle, self.runner.run
                )
            return await self.runner.run(bundle)
        payload = {**data, "kind": script.kind}
        if not cache:
            return await self._run_class(script, payload)

        async def run_in_process(bundle: Mapping[str, Any]) -> dict[str, Any]:
            """Runs the catalog class with raw in-process checkpoints.

            Args:
                bundle: Payload plus the cache's private checkpoint fields.

            Returns:
                The raw worker result, including private checkpoint fields.
            """
            prepared = {**bundle, "_checkpoint_enabled": "raw"}
            if not isinstance(prepared.get("_checkpoint"), bytes):
                prepared.pop("_checkpoint", None)
            return await self._run_class(script, prepared)

        return await self.catalog_cache.run(
            f"catalog:{script.script_id}:{script.source_hash}",
            payload,
            run_in_process,
        )

    async def _run_class(
        self, script: resolution.ResolvedScript, payload: dict[str, Any]
    ) -> dict[str, Any]:
        """Runs a catalog class within the slot bound.

        Complete evaluations of importable classes run in a worker process
        when the pool is enabled, so studies of a cold chart evaluate in
        parallel; resumed evaluations replay a few bars and stay on a
        thread, where they skip pickling the bars and snapshot.

        Args:
            script: Resolved catalog script.
            payload: Bundle with the script kind.

        Returns:
            The raw worker result mapping.

        Raises:
            errors.ValidationFailedError: If the script fails.
        """
        if script.entry is None:
            raise errors.ValidationFailedError("script is not in the catalog")
        cls = script.entry.cls
        async with self._slots:
            try:
                if "_checkpoint" not in payload and self.processes.accepts(cls):
                    result = await self.processes.run(cls, payload)
                    if result is not None:
                        return result
                return await asyncio.to_thread(worker.run_class, cls, payload)
            except Exception as exc:  # noqa: BLE001 - Script failures become bounded validation errors.
                raise errors.ValidationFailedError(
                    f"{script.script_id} failed: {type(exc).__name__}: "
                    f"{str(exc)[:300]}"
                ) from None

    async def _request_bars(
        self,
        declared: models.SeriesRequest,
        request: models.ScriptRun,
        bars: list[dict[str, Any]],
        inputs: Mapping[str, Any],
    ) -> list[dict[str, Any]]:
        """Fetches the closed bars of one declared request.

        Intrabar requests cover only the newest chart bars that need them:
        from ``window_from_ms`` when given, skipping bars that already
        carry the ``unless`` field, at most ``limit`` lower bars.

        Args:
            declared: Declared request.
            request: Run request.
            bars: Chart bars of the run.
            inputs: Effective run inputs.

        Returns:
            Closed bars in order; empty when nothing is needed.
        """
        tf = resolution.request_tf(declared, request.tf, inputs)
        if tf is None:
            return []
        from_ms = None
        skip = bool(declared.unless) and (
            not declared.unless_input
            or inputs.get(declared.unless_input) is True
        )
        if declared.intrabars:
            needed = [
                bar
                for bar in bars
                if (
                    request.window_from_ms is None
                    or bar["end_ms"] > request.window_from_ms
                )
                and (not skip or bar.get(declared.unless) is None)
            ]
            if not needed:
                return []
            from_ms = int(needed[0]["time_ms"])
        with http.background():
            extra = await self.market_data.get_batch(
                declared.instrument_id or request.instrument_id,
                tf,
                from_ms=from_ms,
                to_ms=int(bars[-1]["end_ms"]),
                limit=declared.limit,
            )
        return [
            script_bars.bar_record(bar) for bar in extra.candles if bar.is_final
        ]

    async def _magnifier_intrabars(
        self,
        request: models.ScriptRun,
        bars: list[dict[str, Any]],
    ) -> list[list[dict[str, Any]]]:
        """Fetches the bar magnifier's lower-timeframe bars of a run.

        Like intrabar requests, the fetch covers only the displayed
        window and at most five thousand lower bars; when the window
        holds more, the oldest chart bars keep empty rows. A chart
        without a fetchable lower timeframe returns no rows at all.

        Args:
            request: Run request.
            bars: Chart bars of the run.

        Returns:
            One list of lower bars per chart bar, in order.
        """
        tf = resolution.magnifier_timeframe(request.tf)
        if tf is None:
            return []
        needed = [
            bar
            for bar in bars
            if request.window_from_ms is None
            or bar["end_ms"] > request.window_from_ms
        ]
        if not needed:
            return []
        with http.background():
            extra = await self.market_data.get_batch(
                request.instrument_id,
                tf,
                from_ms=int(needed[0]["time_ms"]),
                to_ms=int(bars[-1]["end_ms"]),
                limit=5000,
            )
        lower = [
            script_bars.bar_record(bar) for bar in extra.candles if bar.is_final
        ]
        return script_bars.slice_intrabars(lower, bars)

    async def _attach_magnifier(
        self,
        data: dict[str, Any],
        script: resolution.ResolvedScript,
        request: models.ScriptRun,
        bars: list[dict[str, Any]],
    ) -> None:
        """Adds the bar magnifier's rows to a strategy run's bundle.

        Pine strategies resolve the magnifier inside their own engine;
        other runs fetch it only when ``use_bar_magnifier`` is declared
        and a lower timeframe exists.

        Args:
            data: The run bundle, updated in place.
            script: The resolved script.
            request: Run request.
            bars: Chart bars of the run.

        Returns:
            None.
        """
        if (
            script.kind != "strategy"
            or strategy._is_pine(script)
            or not resolution.magnifier_on(script, request)
        ):
            return
        intrabars = await self._magnifier_intrabars(request, bars)
        if intrabars:
            data["intrabars"] = intrabars

    async def _pine_series(
        self, fetch: Mapping[str, Any], bars: list[dict[str, Any]]
    ) -> dict[str, Any] | None:
        """Loads one series a Pine script reads through ``request.*``.

        Args:
            fetch: The engine's description of the series.
            bars: The chart bars of the run.

        Returns:
            The series (symbol, timeframe and closed bars up to the chart's
            last bar) and the instrument, or None when Joseph cannot serve
            it.
        """
        instrument_id, tf = fetch.get("instrument_id"), fetch.get("tf")
        if not instrument_id or not tf:
            return None
        try:
            parsed = instruments.InstrumentId.parse(str(instrument_id))
            timeframe = timeframes.Timeframe(str(tf))
            instrument = await self.market_data.registry.get(parsed)
            with http.background():
                batch = await self.market_data.get_batch(
                    str(instrument_id),
                    timeframe,
                    to_ms=int(bars[-1]["end_ms"]),
                    limit=5000,
                )
        except (errors.JosephError, ValueError):
            return None
        return {
            "series": {
                "symbol": fetch["symbol"],
                "timeframe": fetch["timeframe"],
                "bars": [
                    script_bars.bar_record(bar)
                    for bar in batch.candles
                    if bar.is_final
                ],
            },
            "instrument": instrument.to_contract(),
        }

    async def _load_pine_series(
        self,
        bundle: dict[str, Any],
        fetches: list[Mapping[str, Any]],
    ) -> None:
        """Adds the series a Pine run needs to its bundle.

        Args:
            bundle: The run bundle; its ``series`` and ``symbols`` grow.
            fetches: Series the engine described.
        """
        loaded = {
            (row["symbol"], json.dumps(row["timeframe"], sort_keys=True))
            for row in bundle["series"]
        }
        for fetch in fetches:
            key = (
                fetch["symbol"],
                json.dumps(fetch["timeframe"], sort_keys=True),
            )
            if key in loaded:
                continue
            loaded.add(key)
            found = await self._pine_series(fetch, bundle["bars"])
            if found is None:
                continue
            bundle["series"].append(found["series"])
            bundle["symbols"][fetch["symbol"]] = found["instrument"]

    async def _load_pine_financials(
        self, bundle: dict[str, Any], fetches: list[Mapping[str, Any]]
    ) -> None:
        """Adds ``request.financial`` period histories to a run bundle.

        Args:
            bundle: The run bundle; its ``financials`` grow.
            fetches: Financial requests the declaration described.

        A fetch whose provider, symbol or history is unavailable is
        skipped, so the run reads ``na`` instead of failing.
        """
        provider = getattr(self, "fundamentals", None)
        if provider is None:
            return
        chart_id = str(bundle.get("instrument", {}).get("instrument_id") or "")
        # financial_id/period -> {instrument_id: symbol}.
        wanted: dict[tuple[str, str], dict[str, str]] = {}
        for fetch in fetches:
            instrument_id = fetch.get("instrument_id") or (
                chart_id if fetch.get("symbol") == "syminfo.tickerid" else None
            )
            if (
                not instrument_id
                or not fetch.get("financial_id")
                or not fetch.get("period")
            ):
                continue
            wanted.setdefault(
                (str(fetch["financial_id"]), str(fetch["period"])), {}
            )[str(instrument_id)] = str(fetch["symbol"])
        for (financial_id, period), by_instrument in wanted.items():
            try:
                board = await provider.fundamentals(
                    list(by_instrument),
                    financial_id=financial_id,
                    period=period,
                )
            except (errors.JosephError, ValueError):
                continue
            for row in board.fundamentals:
                if not row.history:
                    continue
                bundle.setdefault("financials", []).append(
                    {
                        "symbol": by_instrument[row.instrument],
                        "financial_id": financial_id,
                        "period": period,
                        "points": [
                            [point.effective_ms, point.value]
                            for point in row.history
                        ],
                    }
                )

    async def _execute_pine(
        self,
        tenant_id: str,
        script: resolution.ResolvedScript,
        data: Mapping[str, Any],
    ) -> dict[str, Any]:
        """Runs a Pine version in process on a worker thread.

        The series its declaration reads are loaded first; series it asked
        for at run time (dynamic symbols or timeframes) are loaded for one
        more pass. A scan bundle (``symbols``) runs once per symbol.

        Args:
            tenant_id: Owner of the version and its libraries.
            script: The resolved Pine version.
            data: Run bundle fields: bars, instrument, timeframe, inputs
                and kind, or ``symbols`` for a scan.

        Returns:
            The worker-shaped result, or ``{"results": [...]}`` for a scan.

        Raises:
            errors.NotFoundError: If the version's source is unavailable.
            errors.ScriptError: If the script fails to compile or run.
        """
        version = script.tenant
        if version is None:
            raise errors.NotFoundError("script source is unavailable")
        libraries = self.pine_libraries(tenant_id, version)
        if "symbols" in data:
            results = []
            for row in data["symbols"]:
                if not row.get("bars"):
                    results.append(
                        {
                            "instrument_id": row["instrument_id"],
                            "matched": False,
                            "error": "Pine filters need history bars",
                            "unavailable": True,
                        }
                    )
                    continue
                try:
                    single = await self._execute_pine(
                        tenant_id,
                        script,
                        {
                            "kind": script.kind,
                            "inputs": data.get("inputs", {}),
                            "timeframe": data["timeframe"],
                            "bars": row["bars"],
                            "instrument": row["instrument"],
                        },
                    )
                    results.append(
                        {
                            "instrument_id": row["instrument_id"],
                            "matched": bool(single.get("matched")),
                            "error": None,
                        }
                    )
                except errors.JosephError as exc:
                    results.append(
                        {
                            "instrument_id": row["instrument_id"],
                            "matched": False,
                            "error": exc.message[:300],
                        }
                    )
            return {"results": results}
        bundle: dict[str, Any] = {
            "source": version.source,
            "script_id": version.script_id,
            "kind": script.kind,
            "libraries": libraries,
            "instrument": data["instrument"],
            "timeframe": data["timeframe"],
            "bars": data["bars"],
            "inputs": dict(data.get("inputs", {})),
            "series": [],
            "symbols": {},
        }
        if "strategy_properties" in data:
            bundle["strategy_properties"] = data["strategy_properties"]
        if "currency_rates" in data:
            bundle["currency_rates"] = data["currency_rates"]
        if "benchmark" in data:
            bundle["benchmark"] = data["benchmark"]
        if data.get("provisional_alerts"):
            bundle["provisional_alerts"] = True
        if data.get("sim_start_ms") is not None:
            bundle["sim_start_ms"] = data["sim_start_ms"]
        # Compiled for this chart, so syminfo.tickerid names its symbol.
        declaration = pine.declaration_of(
            version, libraries, data["instrument"]
        )
        await self._load_pine_financials(
            bundle, list(declaration.get("financial_requests") or [])
        )
        await self._load_pine_series(bundle, list(declaration["requests"]))
        outcome = await pine.run(bundle)
        wanted = outcome.get("wanted") or []
        if outcome.get("error") is None and wanted:
            await self._load_pine_series(bundle, wanted)
            outcome = await pine.run(bundle)
        if outcome.get("error") is not None:
            raise pine.failure(outcome)
        return dict(outcome["result"])

    async def _benchmark_context(
        self,
        request: models.ScriptRun,
        bars: Sequence[Mapping[str, Any]],
    ) -> dict[str, Any] | None:
        """Fetches the benchmark symbol and aligns its closes to the bars.

        The last benchmark close at or before each bar time, carrying the
        benchmark's first close forward when a run bar precedes its first
        bar. None when the run names no benchmark.

        Args:
            request: Run settings naming the benchmark.
            bars: The run's bars, oldest first.

        Returns:
            ``{"instrument": …, "closes": […]}`` aligned one per bar, or
            None.

        Raises:
            errors.MissingDataError: If the benchmark has no bars in the
                run's window.
        """
        if request.benchmark_instrument is None:
            return None
        benchmark = request.model_copy(
            update={
                "instrument_id": request.benchmark_instrument,
                "include_open": False,
            }
        )
        batch = await self.fetch(benchmark)
        converted = script_bars.source_bars(batch, benchmark)
        if not converted.bars:
            raise errors.MissingDataError(
                f"no {request.benchmark_instrument} bars are available "
                "for the benchmark"
            )
        times = [int(bar["time_ms"]) for bar in converted.bars]
        closes = [float(bar["close"]) for bar in converted.bars]
        aligned = [
            closes[max(bisect.bisect_right(times, int(bar["time_ms"])) - 1, 0)]
            for bar in bars
        ]
        return {
            "instrument": request.benchmark_instrument,
            "closes": aligned,
        }

    async def _attach_benchmark(
        self,
        data: dict[str, Any],
        script: resolution.ResolvedScript,
        request: models.ScriptRun,
        bars: list[dict[str, Any]],
    ) -> dict[str, Any] | None:
        """Fetches a strategy run's benchmark and gives it to the Pine host.

        The benchmark symbol's closes are aligned one per bar of the run,
        so the report compares the strategy against it (alpha, beta,
        information ratio). The Pine host reads them from its bundle; the
        SDK path passes them to the host's replay instead.

        Args:
            data: The bundle the Pine host would receive.
            script: The resolved script being run.
            request: The run request.
            bars: The run's bars, oldest first.

        Returns:
            The aligned benchmark context, or None when the run names no
            benchmark or is not a strategy.
        """
        benchmark = (
            await self._benchmark_context(request, bars)
            if script.kind == "strategy"
            else None
        )
        if benchmark is not None and strategy._is_pine(script):
            data["benchmark"] = benchmark
        return benchmark

    async def _warmup_batch(
        self,
        request: models.ScriptRun,
        batch: market_service.CandleBatchResult,
        script: resolution.ResolvedScript,
        *,
        supplied: bool,
    ) -> market_service.CandleBatchResult:
        """Prepends indicator-warmup bars before a strategy window.

        TradingView's backtest date range computes indicators (EMA, …) over
        the history before the window and starts the trade simulation at the
        window start. Fetch the warmup bars and prepend them; the broker
        drops order commands before sim_start_ms, so indicators warm up
        without trading. Returns the batch unchanged when warmup does not
        apply — a caller-supplied batch, a non-strategy script, or no window
        start — or when the warmup fetch yields no bars.

        Args:
            request: Run request.
            batch: Fetched window candles.
            script: Resolved script.
            supplied: Whether the caller supplied the batch.

        Returns:
            The batch with warmup bars prepended; unchanged when warmup
            does not apply or yields no bars.
        """
        if supplied or script.kind != "strategy" or request.from_ms is None:
            return batch
        # 500 bars converge EMA(20)'s seed to ~1e-22, far beyond any
        # indicator here; TradingView warms on its full history.
        warmup_bars = 500
        with http.background():
            warmup = await self.market_data.get_batch(
                request.instrument_id,
                request.tf,
                from_ms=request.from_ms - warmup_bars * request.tf.duration_ms,
                to_ms=request.from_ms,
                limit=warmup_bars,
            )
        if not warmup.candles:
            return batch
        return dataclasses.replace(
            batch,
            candles=warmup.candles + batch.candles,
            gaps=warmup.gaps + batch.gaps,
        )

    async def _execute_windowed(
        self,
        principal: identity.Principal,
        script: resolution.ResolvedScript,
        data: dict[str, Any],
        from_ms: int | None,
    ) -> dict[str, Any]:
        """Runs the script and scopes the per-bar outputs to the window.

        Warmup bars run through the engine so indicators converge, but they
        are not part of the requested window. The equity curve and plot
        series carry one point per bar and are capped at 5,000 by the
        ScriptResult contract, so the warmup+window series are trimmed to
        the window here or output validation fails. A ``None`` ``from_ms``
        (no window start) leaves the outputs untouched.

        Args:
            principal: Caller identity.
            script: Resolved script.
            data: Execution bundle.
            from_ms: Window start in epoch milliseconds, or None.

        Returns:
            The result with equity-curve and plot points trimmed to the
            window; unchanged when ``from_ms`` is None.
        """
        result = dict(await self.execute(principal.tenant_id, script, data))
        if from_ms is None:
            return result
        curve = result.get("equity_curve")
        if isinstance(curve, list):
            result["equity_curve"] = [
                point for point in curve if point.get("time_ms", 0) >= from_ms
            ]
        for series in result.get("plots") or []:
            points = series.get("points")
            if isinstance(points, list):
                series["points"] = [
                    point
                    for point in points
                    if point.get("time_ms", 0) >= from_ms
                ]
        return result

    async def run(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
        *,
        source: market_service.CandleBatchResult | None = None,
        provisional_alerts: bool = False,
    ) -> models.ScriptResult:
        """Runs an indicator or simulates a strategy.

        Runs an indicator or simulates a strategy using only closed source bars.

        Args:
            principal: Authenticated tenant owner.
            script_id: Owned script slug.
            request: Version, instrument, resolution, inputs and simulation
                costs.
            source: Candles already fetched for this request (batched
                runs); fetched here when None.
            provisional_alerts: Live alert jobs only: an alert script may
                read the provisional bar too, and alerts raised on it are
                kept (``ctx.alert`` otherwise drops them).

        Returns:
            Validated plot series, provenance and optional simulated
            performance.

        Raises:
            errors.NotFoundError: If an owned version or instrument is absent.
            errors.UnsupportedError: If a library is run standalone or runtime
                off.
            errors.MissingDataError: If no closed source candles are available.
            errors.ValidationFailedError: On invalid data, user-code failure or
                resource limits; malformed worker output is never trusted.
        """
        if catalog_lib.is_catalog_id(script_id):
            # Retired catalog ids and inputs run as their alias target.
            script_id, inputs = self.catalog.canonical(
                script_id, request.inputs
            )
            if inputs != request.inputs:
                request = request.model_copy(update={"inputs": inputs})
        script = self.resolve(principal.tenant_id, script_id, request.version)
        if script.kind == "library":
            raise errors.UnsupportedError(
                "libraries export reusable code; run an importing "
                "indicator or strategy"
            )
        if not self.runnable(script):
            raise errors.UnsupportedError(
                "enable JOSEPH_SCRIPT_RUNTIME=docker and build the "
                "runner image; see README"
            )
        run_checks._check_provisional(script.kind, request, provisional_alerts)
        run_checks._check_backtest_settings(script.kind, request)
        run_checks._check_persist(script, request, self._runs)
        batch = await self._warmup_batch(
            request,
            source or await self.fetch(request),
            script,
            supplied=source is not None,
        )
        prepared = (
            self._source_bars(batch, request)
            if source is not None
            else script_bars.source_bars(batch, request)
        )
        bars = prepared.bars
        if not bars:
            raise errors.MissingDataError(
                "no closed candles are available for this script run"
            )
        instrument = await self.market_data.registry.get(
            instruments.InstrumentId.parse(request.instrument_id)
        )
        data: dict[str, Any] = {
            "kind": script.kind,
            "instrument": instrument.to_contract(),
        }
        if script.kind == "filter":
            snapshot = await self.market_data.get_snapshot(
                instrument.instrument_id
            )
            data["snapshot"] = snapshot.to_contract(
                self.market_data.now_ms(), 60000
            )
        inputs = {**script.defaults, **request.inputs}
        additional = {}
        for alias, declared in script.requests.items():
            additional[alias] = await self._request_bars(
                declared, request, bars, inputs
            )
        if script.periods:
            data["periods"] = script_bars.period_bounds(
                request.instrument_id, bars, script.periods
            )
        data.update(
            {
                "bars": bars,
                "instrument_id": request.instrument_id,
                "timeframe": request.tf.value,
                "extra_series": additional,
                "inputs": inputs,
                "initial_equity": request.initial_equity,
                "commission_bps": request.commission_bps,
                "slippage_bps": request.slippage_bps,
                "overlay": script.overlay,
                "sim_start_ms": request.from_ms,
            }
        )
        data.update(
            strategy._strategy_overrides(script, request, data["instrument"])
        )
        strategy._attach_currency_feed(data, script, request, bars)
        await self._attach_magnifier(data, script, request, bars)
        # The benchmark symbol: the report compares the strategy against
        # it (alpha, beta, information ratio); see `_attach_benchmark`.
        benchmark = await self._attach_benchmark(data, script, request, bars)
        if provisional_alerts:
            data["provisional_alerts"] = True
        result = await self._execute_windowed(
            principal, script, data, request.from_ms
        )
        record = result.pop("backtest", None)
        if script.kind != "strategy" and (
            result.get("fills") or result.get("orders")
        ):
            raise errors.ValidationFailedError(
                "only strategies can publish simulated fills"
            )
        starts = prepared.starts
        run_checks._check_events(result, starts)
        metadata: Mapping[str, object] = {
            "script_id": script.script_id,
            "version": script.version,
            "kind": script.kind,
            "source_hash": script.source_hash,
            "instrument_id": request.instrument_id,
            "tf": request.tf.value,
            "bars_count": len(bars),
            "bar_closes": prepared.closes,
            "feed_state": batch.feed_state.value,
            "data_source": batch.source,
            "complete": batch.complete,
            "overlay": script.overlay,
        }
        try:
            output = models.ScriptResult.model_validate({**result, **metadata})
            accounted = strategy._accounted(
                script,
                output,
                record=record,
                bars=bars,
                request=request,
                data=data,
                benchmark=benchmark,
            )
        except pydantic.ValidationError:
            raise errors.ValidationFailedError(
                "script output does not match the plot/simulation contract"
            ) from None
        _attach_analytics(
            ops=self,
            result=accounted,
            script=script,
            request=request,
            benchmark=benchmark,
            bars_count=len(bars),
        )
        if request.persist and self._runs is not None:
            accounted.run_id = run_checks._keep_run(
                self._runs, script, principal, request, accounted
            )
        return accounted
