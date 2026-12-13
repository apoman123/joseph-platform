# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Authoring, library pin resolution.

Authoring, library pin resolution and closed-candle Python script execution.
"""

from __future__ import annotations

import asyncio
import bisect
import collections
import dataclasses
import json
from collections.abc import AsyncIterator
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import pydantic

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters import http
from joseph.market_data.app import service as market_service
from joseph.scripts import accounting
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import delta
from joseph.scripts import execution_cache
from joseph.scripts import importer
from joseph.scripts import models
from joseph.scripts import pine
from joseph.scripts import processes as process_pool
from joseph.scripts import repository
from joseph.scripts import runner
from joseph.scripts import runs
from joseph.scripts import worker

ANCHOR_SLACK = 250
"""Extra bars a live indicator window may grow by before it moves.

Live indicator runs keep their first bar fixed while new bars arrive, so
the evaluated history stays a prefix of the next run's and incremental
indicators resume instead of recomputing. The window moves, with one
complete run, once per this many new bars.
"""


@dataclasses.dataclass(frozen=True, slots=True)
class SourceBars:
    """Script bar records converted once from one fetched candle batch.

    Attributes:
        bars: bar_record dictionaries in order; shared by the studies of a
            batch and never modified.
        starts: UTC millisecond start times of those bars.
        closes: End time by start time (as a string) of each closed bar.
    """

    bars: list[dict[str, Any]]
    starts: frozenset[int]
    closes: dict[str, int]


@dataclasses.dataclass(frozen=True, slots=True)
class ResolvedScript:
    """A runnable script: a tenant version or a trusted catalog class.

    Attributes:
        script_id: Tenant slug or catalog id.
        version: Tenant version, or 0 for catalog scripts.
        kind: Script role.
        name: Display title.
        overlay: Whether plots share the price pane.
        defaults: Default input values.
        requests: Declared additional series.
        source_hash: Exact source/configuration identity.
        entry: Catalog entry for built-in and plugin scripts, else None.
        tenant: Tenant version for tenant source, else None.
        periods: Calendar periods whose per-bar bounds the host computes.
        metrics: Market data a filter loads beyond the snapshot.
        strategy: A strategy's declared properties (Python ``PROPERTIES``,
            Pine ``strategy()``); empty otherwise.
    """

    script_id: str
    version: int
    kind: str
    name: str
    overlay: bool
    defaults: dict[str, Any]
    requests: dict[str, models.SeriesRequest]
    source_hash: str
    entry: catalog_lib.CatalogEntry | None
    tenant: models.ScriptVersion | None
    periods: tuple[str, ...] = ()
    metrics: tuple[str, ...] = ()
    strategy: dict[str, Any] = dataclasses.field(default_factory=dict)


def auto_intrabar_tf(
    chart: timeframes.Timeframe,
) -> timeframes.Timeframe | None:
    """Picks the lower timeframe of ``Request(tf="auto", intrabars=True)``.

    Args:
        chart: Chart resolution.

    Returns:
        1s on seconds charts, 1m intraday, 5m on daily and 1h on weekly and
        monthly charts; None on 1s and 1m charts, which have no practical
        lower timeframe.
    """
    if chart in {timeframes.Timeframe.S1, timeframes.Timeframe.M1}:
        return None
    if chart.is_seconds:
        return timeframes.Timeframe.S1
    if chart.duration_ms < timeframes.Timeframe.D1.duration_ms:
        return timeframes.Timeframe.M1
    if chart is timeframes.Timeframe.D1:
        return timeframes.Timeframe.M5
    return timeframes.Timeframe.H1


_MAGNIFIER_TFS = {
    (1, "s"): timeframes.Timeframe.S1,
    (30, "s"): timeframes.Timeframe.S30,
    (1, "m"): timeframes.Timeframe.M1,
    (3, "m"): timeframes.Timeframe.M3,
    (5, "m"): timeframes.Timeframe.M5,
    (10, "m"): timeframes.Timeframe.M10,
    (30, "m"): timeframes.Timeframe.M30,
    (60, "m"): timeframes.Timeframe.H1,
    (240, "m"): timeframes.Timeframe.H4,
    (1, "d"): timeframes.Timeframe.D1,
}


def magnifier_timeframe(
    chart: timeframes.Timeframe,
) -> timeframes.Timeframe | None:
    """Picks the lower timeframe the bar magnifier walks on a chart.

    TradingView walks 60m on daily, 30m on 4h, 10m on hourly and 1d on
    weekly and monthly charts; a 1m chart's 10s intrabars are not a
    contract interval, so those runs keep the standard path.

    Args:
        chart: Chart resolution.

    Returns:
        The lower timeframe, or None when there is none to fetch.
    """
    picked = accounting.magnifier_tf(chart.duration_ms // 1000)
    if picked is None:
        return None
    return _MAGNIFIER_TFS.get((int(picked[0]), str(picked[1])))


def magnifier_on(script: ResolvedScript, request: models.ScriptRun) -> bool:
    """Returns whether a strategy run declares ``use_bar_magnifier``.

    Args:
        script: The resolved script, whose class properties are the
            declaration.
        request: The run request, whose properties override it.

    Returns:
        The effective ``use_bar_magnifier`` flag.
    """
    declared = bool(script.strategy.get("use_bar_magnifier", False))
    override = (request.strategy_properties or {}).get("use_bar_magnifier")
    return declared if override is None else bool(override)


def currency_feed(
    script: ResolvedScript,
    request: models.ScriptRun,
    instrument: Mapping[str, Any],
    bars: Sequence[Mapping[str, Any]],
) -> dict[str, Any] | None:
    """Resolves the account currency's rate feed of a strategy run.

    Returns the ``{"from", "to", "closes"}`` feed when the run declares a
    ``currency`` other than the symbol's quote currency, or None when it
    runs in the symbol's own currency (rate 1) or the symbol has no quote.
    TradingView converts at the pair's previous daily closes; the platform
    has no FX feed yet, so such a run must carry the timeline.

    Args:
        script: The resolved script, whose class properties are the
            declaration.
        request: The run request, whose properties override it.
        instrument: Contract instrument of the run.
        bars: The run's bars, oldest first.

    Returns:
        The rate feed, or None.

    Raises:
        errors.MissingDataError: If the run converts but carries no rates
            reaching the window.
    """
    quote = str((instrument.get("key") or {}).get("quote") or "")
    if not quote:
        return None
    declared = script.strategy.get("currency")
    override = (request.strategy_properties or {}).get("currency")
    currency = override if isinstance(override, str) else declared
    if not isinstance(currency, str) or not currency:
        return None
    if currency.upper() == quote.upper():
        return None
    rates = request.currency_rates or []
    if not rates:
        raise errors.MissingDataError(
            f"the strategy's account currency is {currency}, but the run "
            f"carries no {quote} to {currency} rates; send currency_rates "
            "with the pair's previous daily closes"
        )
    first = bars[0].get("time_ms") if bars else None
    if isinstance(first, (int, float)) and rates[0][0] > first:
        raise errors.MissingDataError(
            f"the {quote} to {currency} rates do not reach the run's first bar"
        )
    return {
        "from": quote,
        "to": currency,
        "closes": [[int(time_ms), float(rate)] for time_ms, rate in rates],
    }


def _attach_currency_feed(
    data: dict[str, Any],
    script: ResolvedScript,
    request: models.ScriptRun,
    bars: Sequence[Mapping[str, Any]],
) -> None:
    """Attaches the run's account-currency rate feed to the bundle.

    A Pine run gets the feed as a bundle field; a Python strategy's guest
    reads it from its ``strategy_settings``, which
    ``_strategy_overrides`` already resolved.

    Args:
        data: The run bundle, mutated in place.
        script: The resolved script.
        request: The run request.
        bars: The run's bars, oldest first.

    Returns:
        None; the bundle carries the feed when the run converts.

    Raises:
        errors.MissingDataError: As :func:`currency_feed`.
    """
    feed = currency_feed(script, request, data["instrument"], bars)
    if feed is not None and _is_pine(script):
        data["currency_rates"] = feed


def slice_intrabars(
    lower: list[dict[str, Any]],
    bars: list[dict[str, Any]],
) -> list[list[dict[str, Any]]]:
    """Groups lower-timeframe bars into the chart bars that hold them.

    A lower bar belongs to the chart bar that fully contains it; bars
    spanning a chart boundary belong to neither.

    Args:
        lower: Lower-timeframe bars in chronological order.
        bars: Chart bars in chronological order.

    Returns:
        One list of lower bars per chart bar, in order.
    """
    rows: list[list[dict[str, Any]]] = []
    start = 0
    for bar in bars:
        begin = int(bar["time_ms"])
        end = int(bar["end_ms"])
        while start < len(lower) and int(lower[start]["time_ms"]) < begin:
            start += 1
        row = []
        index = start
        while index < len(lower):
            candle = lower[index]
            candle_end = int(candle["end_ms"])
            if candle_end > end:
                break
            row.append(candle)
            index += 1
        rows.append(row)
    return rows


def auto_period_tf(chart: timeframes.Timeframe) -> timeframes.Timeframe | None:
    """Picks the period of an ordinary ``auto`` request.

    Args:
        chart: Chart resolution.

    Returns:
        The day below daily charts, the week below weekly and the month
        below monthly charts; None on monthly charts.
    """
    for period in (
        timeframes.Timeframe.D1,
        timeframes.Timeframe.W1,
        timeframes.Timeframe.MN1,
    ):
        if chart.duration_ms < period.duration_ms:
            return period
    return None


def request_tf(
    declared: models.SeriesRequest,
    chart: timeframes.Timeframe,
    inputs: Mapping[str, Any],
) -> timeframes.Timeframe | None:
    """Resolves the resolution a declared request reads for one run.

    Args:
        declared: Declared request.
        chart: Chart resolution.
        inputs: Effective run inputs; ``tf_input`` names one of them.

    Returns:
        The resolution, or None when an intrabar request has no lower
        timeframe below the chart.

    Raises:
        errors.ValidationFailedError: If the selected input is not a
            resolution.
    """
    chosen: object = declared.tf
    if declared.tf_input:
        value = inputs.get(declared.tf_input, "auto")
        chosen = "auto" if value in ("", None) else value
    if chosen == "auto":
        if declared.intrabars:
            return auto_intrabar_tf(chart)
        return auto_period_tf(chart)
    try:
        resolved = timeframes.parse(str(chosen))
    except ValueError:
        raise errors.ValidationFailedError(
            f"{declared.tf_input or 'tf'} is not a supported resolution"
        ) from None
    if declared.intrabars and resolved.duration_ms >= chart.duration_ms:
        return None
    return resolved


def period_bounds(
    instrument_id: str,
    bars: list[dict[str, Any]],
    periods: tuple[str, ...],
) -> dict[str, list[list[int]]]:
    """Computes the calendar period around every bar for ``ctx.period``.

    Args:
        instrument_id: Canonical instrument whose session calendar applies.
        bars: Source bars in order.
        periods: Declared periods ("1d", "1w", "1M").

    Returns:
        Per period, one [start, next start] pair per bar in UTC
        milliseconds.

    Raises:
        errors.ValidationFailedError: If a bar lies outside the calendar.
    """
    calendar = sessions.for_instrument(
        instruments.InstrumentId.parse(instrument_id)
    )
    table: dict[str, list[list[int]]] = {}
    for name in periods:
        tf = timeframes.parse(name)
        following: dict[int, int] = {}
        rows: list[list[int]] = []
        try:
            for bar in bars:
                start = calendar.floor(tf, int(bar["time_ms"]))
                if start not in following:
                    following[start] = calendar.shift(tf, start, 1)
                rows.append([start, following[start]])
        except ValueError as exc:
            raise errors.ValidationFailedError(str(exc)) from None
        table[name] = rows
    return table


def bar_record(bar: market.Candle) -> dict[str, Any]:
    """Converts a candle to the JSON bar shape scripts read.

    Args:
        bar: Source candle.

    Returns:
        time_ms/end_ms/is_final/OHLCV plus optional provider fields, which
        stay None when the source did not publish them.
    """
    return {
        "time_ms": bar.start_ms,
        "end_ms": bar.end_ms,
        "is_final": bar.is_final,
        "open": float(bar.open),
        "high": float(bar.high),
        "low": float(bar.low),
        "close": float(bar.close),
        "volume": float(bar.base_volume),
        "quote_turnover": None
        if bar.quote_turnover is None
        else float(bar.quote_turnover),
        "trade_count": bar.trade_count,
        "taker_buy_volume": None
        if bar.taker_buy_base_volume is None
        else float(bar.taker_buy_base_volume),
        "taker_buy_method": None
        if bar.taker_buy_method is None
        else str(bar.taker_buy_method.value),
    }


def source_bars(
    batch: market_service.CandleBatchResult, request: models.ScriptRun
) -> SourceBars:
    """Selects and converts the candles one script run reads.

    Args:
        batch: Fetched candles.
        request: Run settings selecting provisional and ended bars.

    Returns:
        Bar records, their starts and closed-bar end times.
    """
    bars = [
        bar_record(bar)
        for bar in batch.candles
        if (bar.is_final or request.include_open)
        and (request.to_ms is None or bar.end_ms <= request.to_ms)
    ]
    return SourceBars(
        bars=bars,
        starts=frozenset(bar["time_ms"] for bar in bars),
        closes={
            str(int(bar["time_ms"])): int(bar["end_ms"])
            for bar in bars
            if bar["is_final"]
        },
    )


def _check_provisional(
    kind: str, request: models.ScriptRun, provisional_alerts: bool
) -> None:
    """Allows the provisional bar to indicators and live alert scripts.

    Args:
        kind: Script role.
        request: Run settings.
        provisional_alerts: Whether a live alert job runs the script.

    Raises:
        errors.ValidationFailedError: When another role asks for the
            provisional bar.
    """
    if (
        request.include_open
        and kind != "indicator"
        and not (provisional_alerts and kind == "alert")
    ):
        raise errors.ValidationFailedError(
            "provisional bars are supported only for indicators"
        )


def _check_backtest_settings(kind: str, request: models.ScriptRun) -> None:
    """Refuses backtest settings on runs that are not strategies.

    Only strategy scripts can backtest. An indicator, filter or alert run
    that carries simulation settings is a rejected request; settings left
    at their defaults pass so existing callers are unaffected.

    Args:
        kind: Script role.
        request: Run settings.

    Raises:
        errors.ValidationFailedError: When a non-strategy run carries
            backtest settings.
    """
    if kind == "strategy":
        return
    default_equity = models.ScriptRun.model_fields["initial_equity"].default
    if (
        request.initial_equity != default_equity
        or request.commission_bps != 0.0
        or request.slippage_bps != 0.0
        or request.strategy_properties is not None
        or request.benchmark_instrument is not None
    ):
        raise errors.ValidationFailedError(
            "only strategy scripts accept backtest settings"
        )


def _check_events(result: dict[str, Any], starts: frozenset[int]) -> None:
    """Refuses events that reference bars the run never evaluated.

    Args:
        result: The worker result.
        starts: Source bar starts of the run.

    Raises:
        errors.ValidationFailedError: When an alert, fill or order
            references a bar outside the run's source bars.
    """
    if any(
        event.get("time_ms") not in starts for event in result.get("alerts", [])
    ) or any(
        fill.get("time_ms") not in starts
        for fill in (*result.get("fills", []), *result.get("orders", []))
    ):
        raise errors.ValidationFailedError(
            "script events must reference actual evaluated source bars"
        )


def _check_persist(
    script: ResolvedScript,
    request: models.ScriptRun,
    history: runs.BacktestRuns | None,
) -> None:
    """Refuses run persistence that cannot be kept.

    Args:
        script: Resolved script.
        request: Run settings.
        history: Backtest run history, None without a database.

    Raises:
        errors.ValidationFailedError: When a non-strategy asks to persist.
        errors.UnsupportedError: When no history is configured.
    """
    if not request.persist:
        return
    if script.kind != "strategy":
        raise errors.ValidationFailedError(
            "only strategy scripts accept run persistence"
        )
    if history is None:
        raise errors.UnsupportedError(
            "backtest run history needs a database; set JOSEPH_DATABASE_URL"
        )


def _keep_run(
    history: runs.BacktestRuns,
    script: ResolvedScript,
    principal: identity.Principal,
    request: models.ScriptRun,
    output: models.ScriptResult,
) -> str:
    """Keeps a finished strategy run in the backtest history.

    Args:
        history: Run history to save into.
        script: Resolved script.
        principal: Tenant the run belongs to.
        request: The run request.
        output: The run's result.

    Returns:
        The new run id.
    """
    language = script.tenant.language if script.tenant is not None else "python"
    return history.save(
        principal,
        script_id=script.script_id,
        version=script.version,
        language=language,
        request=request,
        summary=output.metrics,
        report=output.strategy,
    )


def require_write(principal: identity.Principal) -> None:
    """Applies the same authoring permission policy.

    Applies the same authoring permission policy as existing strategy versions.

    Args:
        principal: Authenticated caller, optionally carrying explicit scopes.

    Returns:
        None if unscoped development identity or strategy:write is granted.

    Raises:
        errors.ForbiddenError: If explicit scopes do not permit authoring.
    """
    if principal.scopes and not principal.has_scope("strategy:write"):
        raise errors.ForbiddenError("strategy:write scope required")


def apply_declarations(
    script: models.ScriptInput, raw: object
) -> models.ScriptInput:
    """Replaces a declared script's settings with its class declarations.

    Args:
        script: The declared script.
        raw: Declarations the runner read from its class.

    Returns:
        The script with name, overlay, defaults, requests, inputs,
        titles, category, periods, metrics and strategy properties from
        the class.

    Raises:
        errors.ValidationFailedError: If the declarations are invalid.
    """
    if not isinstance(raw, Mapping):
        raise errors.ValidationFailedError(
            "the runner returned malformed declarations"
        )
    declared = catalog_lib.check_declarations(
        raw, kind=script.kind, name=script.name
    )
    data = script.model_dump()
    data.update(
        name=declared.title,
        short_title=declared.short_title,
        description=declared.description,
        category=declared.category,
        overlay=declared.overlay,
        inputs=declared.inputs,
        defaults=declared.defaults,
        requests=declared.requests,
        periods=list(declared.periods),
        metrics=list(declared.metrics),
        strategy=dict(declared.strategy) if declared.strategy else None,
        declared=True,
    )
    try:
        return models.ScriptInput.model_validate(data, strict=False)
    except pydantic.ValidationError as exc:
        first = exc.errors()[0]
        where = ".".join(str(part) for part in first["loc"])
        raise errors.ValidationFailedError(
            f"invalid declaration {where}: {first['msg']}"
        ) from None


def candidate_script(candidate: importer.Candidate) -> models.ScriptInput:
    """Builds the script an analyzed import file becomes.

    Args:
        candidate: The analyzed file.

    Returns:
        A declared Python script (renamed to its class ``ID`` later) or a
        Pine script under its file's script id.

    Raises:
        pydantic.ValidationError: If the file breaks the script contract.
    """
    if candidate.language == "pine":
        return models.ScriptInput.model_validate(
            {
                "script_id": candidate.script_id,
                "kind": candidate.kind,
                "name": candidate.class_name[:120] or str(candidate.script_id),
                "source": candidate.source,
                "language": "pine",
            },
            strict=False,
        )
    return models.ScriptInput.model_validate(
        {
            "script_id": "imported",
            "kind": candidate.kind,
            "name": candidate.class_name[:120],
            "source": candidate.source,
            "declared": True,
            "module": candidate.module,
            "modules": candidate.modules,
        },
        strict=False,
    )


def imported_script(
    script: models.ScriptInput, described: Mapping[str, Any]
) -> models.ScriptInput:
    """Applies an imported class's declarations and its id.

    Args:
        script: Declared script before its declarations apply.
        described: What the runner read from its class.

    Returns:
        The script under its class ``ID`` ("_" becomes "-").

    Raises:
        errors.ValidationFailedError: If the class failed to load or its
            declarations or id are invalid.
    """
    if described.get("error"):
        raise errors.ValidationFailedError(
            f"failed to load: {described['error']}"
        )
    declared = apply_declarations(script, described.get("declarations"))
    slug = catalog_lib.check_declarations(
        described["declarations"], kind=script.kind, name=script.name
    ).slug.replace("_", "-")[:63]
    try:
        return models.ScriptInput.model_validate(
            {**declared.model_dump(), "script_id": slug}, strict=False
        )
    except pydantic.ValidationError:
        raise errors.ValidationFailedError(
            f"class ID {slug} is not a valid script id"
        ) from None


def _strategy_overrides(
    script: ResolvedScript,
    request: models.ScriptRun,
    instrument: Mapping[str, Any],
) -> dict[str, Any]:
    """Returns the bundle fields of a run's strategy properties.

    Args:
        script: The resolved script.
        request: The run request.
        instrument: Contract instrument of the run.

    Returns:
        ``{"strategy_properties": ...}`` for a Pine version run with
        properties; ``{"strategy_settings": ...}`` (the broker settings
        ``accounting.run_settings`` resolves) for a Python strategy;
        otherwise nothing.
    """
    if _is_pine(script):
        if request.strategy_properties is None:
            return {}
        return {"strategy_properties": request.strategy_properties}
    if script.kind != "strategy":
        return {}
    return {"strategy_settings": accounting.run_settings(instrument, request)}


def _is_pine(script: ResolvedScript) -> bool:
    """Tells whether a script is a Pine version.

    Args:
        script: The resolved script.

    Returns:
        True for a tenant Pine version.
    """
    return script.tenant is not None and script.tenant.language == "pine"


def _accounted(
    script: ResolvedScript,
    output: models.ScriptResult,
    *,
    record: object,
    bars: list[dict[str, Any]],
    request: models.ScriptRun,
    data: Mapping[str, Any],
    benchmark: Mapping[str, Any] | None = None,
) -> models.ScriptResult:
    """Replays a strategy's orders on the host's bars.

    A Pine strategy's broker emulator is trusted host code, so its Strategy
    Report stands as computed; Python strategies report the record of their
    orders, which ``accounting.reconcile`` verifies and replays.

    Args:
        script: The resolved script.
        output: Its validated result.
        record: The ``backtest`` record the script reported, if any.
        bars: Source bars of the run.
        request: The run request.
        data: The bundle fields the script ran with.
        benchmark: The benchmark symbol the run names (its instrument and
            closes aligned with the bars), for the report's benchmark
            analytics; None when the run names no benchmark.

    Returns:
        The result to return.

    Raises:
        errors.ValidationFailedError: If a non-strategy reported orders.
    """
    if _is_pine(script):
        return output
    if script.kind != "strategy":
        if record is not None:
            raise errors.ValidationFailedError(
                "only strategies can publish simulated fills"
            )
        return output
    return accounting.reconcile(
        output,
        record,
        bars,
        request,
        settings=data.get("strategy_settings") or {},
        inputs=data.get("inputs") or {},
        intrabars=data.get("intrabars") or (),
        benchmark=benchmark,
    )


class ScriptService:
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
        """
        self.repository = store
        self.runner = runtime
        self.market_data = market_data
        self._runs = runs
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

    def resolve(
        self, tenant_id: str, script_id: str, version: int | None = None
    ) -> ResolvedScript:
        """Finds a runnable tenant version or catalog script.

        Args:
            tenant_id: Owner of tenant scripts.
            script_id: Tenant slug or catalog id.
            version: Tenant version, latest when None; ignored for catalog
                scripts.

        Returns:
            The resolved script.

        Raises:
            errors.NotFoundError: If no such script or version exists.
            errors.UnsupportedError: If a catalog script is disabled.
        """
        if catalog_lib.is_catalog_id(script_id):
            entry = self.catalog.get(script_id)
            return ResolvedScript(
                script_id=entry.script_id,
                version=0,
                kind=entry.kind,
                name=entry.title,
                overlay=entry.overlay,
                defaults=entry.defaults,
                requests={
                    alias: models.SeriesRequest.model_validate(
                        spec, strict=False
                    )
                    for alias, spec in entry.requests.items()
                },
                source_hash=entry.source_hash,
                entry=entry,
                tenant=None,
                periods=entry.periods,
                metrics=entry.metrics,
                strategy=dict(entry.strategy),
            )
        script = self.repository.get(tenant_id, script_id, version)
        return ResolvedScript(
            script_id=script.script_id,
            version=script.version,
            kind=script.kind,
            name=script.name,
            overlay=script.overlay,
            defaults=dict(script.defaults),
            requests=dict(script.requests),
            source_hash=script.source_hash,
            entry=None,
            tenant=script,
            periods=tuple(script.periods),
            metrics=tuple(script.metrics),
            strategy=dict(script.strategy or {}),
        )

    def runnable(self, script: ResolvedScript) -> bool:
        """Tells whether a script can execute in this deployment.

        Args:
            script: Resolved script.

        Returns:
            True for catalog scripts, for Pine versions when the engine
            extension is installed, and for Python tenant source when the
            isolated runtime is enabled.
        """
        if script.tenant is not None and script.tenant.language == "pine":
            return pine.available()
        return script.entry is not None or self.runner.enabled

    async def execute(
        self,
        tenant_id: str,
        script: ResolvedScript,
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
            if script.tenant.language == "pine":
                return await self._execute_pine(tenant_id, script, data)
            if not self.runner.enabled:
                raise errors.UnsupportedError(
                    "enable JOSEPH_SCRIPT_RUNTIME=docker and build the "
                    "runner image; see README"
                )
            bundle = self.bundle(tenant_id, script.tenant)
            bundle.update(data)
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
        self, script: ResolvedScript, payload: dict[str, Any]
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
        tf = request_tf(declared, request.tf, inputs)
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
        return [bar_record(bar) for bar in extra.candles if bar.is_final]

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
        tf = magnifier_timeframe(request.tf)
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
        lower = [bar_record(bar) for bar in extra.candles if bar.is_final]
        return slice_intrabars(lower, bars)

    async def _attach_magnifier(
        self,
        data: dict[str, Any],
        script: ResolvedScript,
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
            or _is_pine(script)
            or not magnifier_on(script, request)
        ):
            return
        intrabars = await self._magnifier_intrabars(request, bars)
        if intrabars:
            data["intrabars"] = intrabars

    def bundle(
        self,
        tenant_id: str,
        script: models.ScriptInput,
        *,
        seen: frozenset[tuple[str, int]] = frozenset(),
        budget: list[int] | None = None,
    ) -> dict[str, Any]:
        """Resolves a pinned library graph.

        Resolves a pinned library graph without executing source on the server.

        Args:
            tenant_id: Authenticated owner of every referenced library.
            script: Script source with alias-to-immutable-version dependencies.
            seen: Ancestor identities for depth/cycle checks, initially empty.
            budget: Optional shared graph node/byte counters, initially empty.

        Returns:
            Private recursively resolved source bundle for the runner only.

        Raises:
            errors.ValidationFailedError: For cycles, excessive depth or imports
                of an indicator/strategy instead of a library.
            errors.NotFoundError: If an owned dependency version is absent.
        """
        if budget is None:
            budget = [0, 0]
        budget[0] += 1
        budget[1] += len(script.source.encode()) + sum(
            len(text.encode()) for text in script.modules.values()
        )
        if budget[0] > 64 or budget[1] > 1_000_000:
            raise errors.ValidationFailedError(
                "resolved library graph exceeds its source budget"
            )
        if len(seen) >= 16:
            raise errors.ValidationFailedError(
                "library import depth exceeds sixteen"
            )
        libraries = {}
        for alias, reference in script.libraries.items():
            key = (reference.script_id, reference.version)
            if key in seen or reference.script_id == script.script_id:
                raise errors.ValidationFailedError(
                    "circular library dependency"
                )
            library = self.repository.get(
                tenant_id, reference.script_id, reference.version
            )
            if library.kind != "library":
                raise errors.ValidationFailedError(
                    "only library scripts can be imported"
                )
            libraries[alias] = self.bundle(
                tenant_id, library, seen=seen | {key}, budget=budget
            )
        data = script.model_dump(exclude={"expected_version"})
        data["libraries"] = libraries
        return data

    def validate(
        self, principal: identity.Principal, script: models.ScriptInput
    ) -> models.ScriptValidation:
        """Checks Python structure and owned pinned dependencies.

        Checks Python structure and owned pinned dependencies without execution.

        Args:
            principal: Authenticated tenant owner.
            script: Source and declaration to validate.

        Returns:
            Validity, declared kind and explicit non-execution status.

        Raises:
            errors.ValidationFailedError: If source or its dependency graph
                fails.
            errors.NotFoundError: If a pinned tenant-owned library is absent.
        """
        models.validate_source(script)
        if script.language == "pine":
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            declared = pine.apply_declaration(script, declaration)
            warnings = [
                models.ScriptDiagnostic.model_validate(item)
                for item in declaration["diagnostics"]
            ]
            return models.ScriptValidation(
                valid=True,
                kind=script.kind,
                executed=False,
                language="pine",
                declaration=declared.pine,
                inputs=declared.inputs,
                diagnostics=warnings or None,
            )
        self.bundle(principal.tenant_id, script)
        return models.ScriptValidation(
            valid=True, kind=script.kind, executed=False
        )

    def pine_libraries(
        self, tenant_id: str, script: models.ScriptInput
    ) -> dict[str, str]:
        """Resolves the libraries a Pine version imports, transitively.

        An import path resolves to the version a pin keyed by that path
        names, else to the tenant's Pine library whose id is the path's
        name as a slug at the path's version; the engine's bundled
        TradingView libraries need nothing. A path that resolves to no
        saved Pine library is left out, so the compiler reports it at its
        import line.

        Args:
            tenant_id: Owner of every library.
            script: The importing version.

        Returns:
            Library sources by import path.

        Raises:
            errors.ValidationFailedError: If the graph exceeds sixty-four
                versions, one MB or sixteen levels, or a path names a
                script that is not a Pine library.
        """
        sources: dict[str, str] = {}
        pending: list[tuple[models.ScriptInput, int]] = [(script, 0)]
        size = 0
        while pending:
            importer_script, depth = pending.pop()
            for path in pine.imports(importer_script.source):
                if path in sources:
                    continue
                pinned = importer_script.libraries.get(path)
                if pinned is not None:
                    script_id, version = pinned.script_id, pinned.version
                else:
                    slug = pine.library_script_id(path)
                    if slug is None:
                        continue
                    script_id, version = slug, pine.library_version(path)
                if depth + 1 > pine.GRAPH_DEPTH:
                    raise errors.ValidationFailedError(
                        "library import depth exceeds sixteen"
                    )
                try:
                    library = self.repository.get(tenant_id, script_id, version)
                except errors.NotFoundError:
                    continue
                if library.kind != "library" or library.language != "pine":
                    raise errors.ValidationFailedError(
                        f"{path} names {script_id} version {version}, which "
                        "is not a Pine library"
                    )
                size += len(library.source.encode())
                sources[path] = library.source
                if len(sources) >= pine.GRAPH_NODES or size > pine.GRAPH_BYTES:
                    raise errors.ValidationFailedError(
                        "resolved library graph exceeds its source budget"
                    )
                pending.append((library, depth + 1))
        return sources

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
                    bar_record(bar) for bar in batch.candles if bar.is_final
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

    async def _execute_pine(
        self,
        tenant_id: str,
        script: ResolvedScript,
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
        # Compiled for this chart, so syminfo.tickerid names its symbol.
        declaration = pine.declaration_of(
            version, libraries, data["instrument"]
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

    async def save(
        self,
        principal: identity.Principal,
        script: models.ScriptInput,
        *,
        create: bool,
    ) -> models.ScriptVersion:
        """Validates and atomically saves an immutable version.

        Validates and atomically saves an immutable version for an authorized
        user.

        Args:
            principal: Authenticated caller with authoring permission.
            script: Source, kind, dependency pins and optimistic edit version.
            create: True for a new script, False for an existing version update.

        Returns:
            Newly saved version with content provenance.

        Raises:
            errors.ForbiddenError: If authoring permission is absent.
            errors.ValidationFailedError: If source/dependencies/kind are
                invalid.
            errors.NotFoundError: If the script or a pinned library is absent.
            errors.ConflictError: If an edit is stale or the slug already
                exists.
        """
        require_write(principal)
        if script.language == "pine":
            models.validate_source(script)
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            script = pine.apply_declaration(script, declaration)
            return self.repository.save(
                principal.tenant_id, script, create=create
            )
        self.validate(principal, script)
        if script.declared:
            script = await self.declare(script)
        return self.repository.save(principal.tenant_id, script, create=create)

    async def describe(
        self,
        scripts: list[dict[str, Any]],
        modules: Mapping[str, str],
    ) -> list[dict[str, Any]]:
        """Reads class declarations of tenant source in the isolated runner.

        Args:
            scripts: ``script_id``, ``kind``, ``source`` and ``module`` of
                each script.
            modules: Helper modules shared by the scripts.

        Returns:
            Per script, ``declarations`` (untrusted JSON) or an ``error``.

        Raises:
            errors.UnsupportedError: If the isolated runtime is disabled.
            errors.ValidationFailedError: If the runner fails as a whole.
        """
        if not self.runner.enabled:
            raise errors.UnsupportedError(
                "reading script declarations needs the isolated runtime: "
                "enable JOSEPH_SCRIPT_RUNTIME=docker and build the runner "
                "image; see README"
            )
        result = await self.runner.run(
            {"describe": {"modules": dict(modules), "scripts": scripts}}
        )
        described = result.get("scripts")
        if not isinstance(described, list) or len(described) != len(scripts):
            raise errors.ValidationFailedError(
                "the runner returned malformed declarations"
            )
        return [item if isinstance(item, dict) else {} for item in described]

    async def declare(self, script: models.ScriptInput) -> models.ScriptInput:
        """Reads a declared script's settings from its class in the runner.

        Args:
            script: Declared script about to be saved.

        Returns:
            The script with its class declarations applied.

        Raises:
            errors.UnsupportedError: If the isolated runtime is disabled.
            errors.ValidationFailedError: If the class fails to load or its
                declarations are invalid.
        """
        (described,) = await self.describe(
            [
                {
                    "script_id": script.script_id,
                    "kind": script.kind,
                    "source": script.source,
                    "module": script.module,
                }
            ],
            script.modules,
        )
        if described.get("error"):
            raise errors.ValidationFailedError(
                f"the script failed to load: {described['error']}"
            )
        return apply_declarations(script, described.get("declarations"))

    async def import_files(
        self, principal: identity.Principal, body: models.ScriptImport
    ) -> models.ScriptImportResult:
        """Saves the scripts among selected files as the caller's own.

        Each script file becomes a declared script whose id is its class
        ``ID`` ("_" becomes "-"): a new script, or a new version of the
        caller's script with that id when its content changed. Its helper
        modules are bundled with it. Nothing runs on the host: the files
        are analyzed statically and the classes load only in the runner.

        Args:
            principal: Authenticated author with strategy:write permission.
            body: Selected files.

        Returns:
            One outcome per script file and the skipped files.

        Raises:
            errors.ForbiddenError: If authoring permission is absent.
            errors.ValidationFailedError: If the files exceed four MB.
            errors.UnsupportedError: If the isolated runtime is disabled.
        """
        require_write(principal)
        if sum(len(item.source.encode()) for item in body.files) > 4_000_000:
            raise errors.ValidationFailedError(
                "selected files exceed four MB; select the scripts' folder "
                "without tests or virtual environments"
            )
        analysis = importer.analyze(
            [(item.path, item.source) for item in body.files]
        )
        outcomes: dict[str, models.ImportedScript] = {}
        ready: list[tuple[importer.Candidate, models.ScriptInput]] = []
        for candidate in analysis.scripts:
            failed = models.ImportedScript(
                path=candidate.path,
                kind=candidate.kind,
                status="failed",
                name=candidate.class_name,
                modules=len(candidate.modules),
                error=candidate.error,
            )
            if candidate.error is not None:
                outcomes[candidate.path] = failed
                continue
            try:
                script = candidate_script(candidate)
                models.validate_source(script)
            except pydantic.ValidationError as exc:
                outcomes[candidate.path] = failed.model_copy(
                    update={"error": str(exc.errors()[0]["msg"])}
                )
                continue
            except errors.ValidationFailedError as exc:
                outcomes[candidate.path] = failed.model_copy(
                    update={"error": exc.message}
                )
                continue
            if script.language == "pine":
                outcomes[candidate.path] = self._save_pine_imported(
                    principal, failed, script
                )
                continue
            ready.append((candidate, script))
        if ready:
            shared: dict[str, str] = {}
            for _, script in ready:
                shared.update(script.modules)
            described = await self.describe(
                [
                    {
                        "script_id": "imported",
                        "kind": script.kind,
                        "source": script.source,
                        "module": script.module,
                    }
                    for _, script in ready
                ],
                shared,
            )
            for (candidate, script), item in zip(ready, described, strict=True):
                outcomes[candidate.path] = self._save_imported(
                    principal, candidate, script, item
                )
        return models.ScriptImportResult(
            scripts=[outcomes[path] for path in sorted(outcomes)],
            skipped=[
                {"path": path, "reason": reason}
                for path, reason in analysis.skipped
            ],
            files=len(body.files),
        )

    def _save_imported(
        self,
        principal: identity.Principal,
        candidate: importer.Candidate,
        script: models.ScriptInput,
        described: Mapping[str, Any],
    ) -> models.ImportedScript:
        """Saves one described script file of an import.

        Args:
            principal: Authenticated author.
            candidate: The analyzed file.
            script: Its declared script, before declarations apply.
            described: What the runner read from its class.

        Returns:
            Its outcome.
        """
        outcome = models.ImportedScript(
            path=candidate.path,
            kind=script.kind,
            status="failed",
            name=candidate.class_name,
            modules=len(script.modules),
        )
        try:
            declared = imported_script(script, described)
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return self._store_imported(principal, outcome, declared)

    def _save_pine_imported(
        self,
        principal: identity.Principal,
        outcome: models.ImportedScript,
        script: models.ScriptInput,
    ) -> models.ImportedScript:
        """Compiles and saves one imported ``.pine`` file.

        Args:
            principal: Authenticated author.
            outcome: Its failed outcome, to fill in.
            script: Its Pine script.

        Returns:
            Its outcome.
        """
        outcome = outcome.model_copy(
            update={"script_id": script.script_id, "error": None}
        )
        try:
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            declared = pine.apply_declaration(script, declaration)
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return self._store_imported(principal, outcome, declared)

    def _store_imported(
        self,
        principal: identity.Principal,
        outcome: models.ImportedScript,
        declared: models.ScriptInput,
    ) -> models.ImportedScript:
        """Saves an imported script unless its latest version is the same.

        Args:
            principal: Authenticated author.
            outcome: Its failed outcome, to fill in.
            declared: The script with its declarations applied.

        Returns:
            Its outcome: created, updated, unchanged or failed.
        """
        outcome = outcome.model_copy(
            update={"script_id": declared.script_id, "name": declared.name}
        )
        try:
            try:
                prior = self.repository.get(
                    principal.tenant_id, declared.script_id
                )
            except errors.NotFoundError:
                saved = self.repository.save(
                    principal.tenant_id, declared, create=True
                )
                return outcome.model_copy(
                    update={"status": "created", "version": saved.version}
                )
            if prior.kind != declared.kind:
                return outcome.model_copy(
                    update={
                        "error": (
                            f"your {prior.kind} script {prior.script_id} "
                            "already uses this id"
                        )
                    }
                )
            if repository.content_hash(declared) == prior.source_hash:
                return outcome.model_copy(
                    update={"status": "unchanged", "version": prior.version}
                )
            saved = self.repository.save(
                principal.tenant_id,
                declared.model_copy(update={"expected_version": prior.version}),
                create=False,
            )
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return outcome.model_copy(
            update={"status": "updated", "version": saved.version}
        )

    async def fetch(
        self, request: models.ScriptRun
    ) -> market_service.CandleBatchResult:
        """Fetches the chart candles of a run request.

        Live indicator requests (provisional bar, no explicit range) fetch
        up to ANCHOR_SLACK more bars and start at the previous refresh's
        first bar, so they may hold more than ``limit`` bars.

        A run reads at most ``MAX_LIMIT`` (5,000) bars, the newest of its
        window; ``JOSEPH_MAX_ANCHORED_BARS`` does not apply here. It sizes
        the candle store (at least 20,000 bars per series), which therefore
        always holds a whole run, and an anchor further back than the run's
        bars is reported by the script as outside the loaded bars.

        Args:
            request: Instrument, resolution and range.

        Returns:
            The candle batch. Venue requests it causes yield the rate limit
            to waiting chart batches.
        """
        live = (
            request.include_open
            and request.from_ms is None
            and request.to_ms is None
        )
        fetched = min(market_service.MAX_LIMIT, request.limit + ANCHOR_SLACK)
        with http.background():
            batch = await self.market_data.get_batch(
                request.instrument_id,
                request.tf,
                from_ms=request.from_ms,
                to_ms=request.to_ms,
                limit=fetched if live else request.limit,
            )
        if not live:
            return batch
        return self._anchor(batch, request, fetched)

    def _anchor(
        self,
        batch: market_service.CandleBatchResult,
        request: models.ScriptRun,
        fetched: int,
    ) -> market_service.CandleBatchResult:
        """Starts a live window at the bar earlier refreshes started at.

        The window keeps at least ``request.limit`` bars while the fetch
        leaves room (at most five thousand), else at least the fetch minus
        ANCHOR_SLACK. It keeps its first bar until fewer bars than that
        follow it, then restarts that many bars from the newest.

        Args:
            batch: Up to ``fetched`` newest candles.
            request: Live run settings; the key is instrument, resolution
                and limit.
            fetched: Bars requested from the market data service.

        Returns:
            The batch from the anchored first bar, without earlier gaps.
        """
        candles = batch.candles
        if not candles:
            return batch
        minimum = min(request.limit, fetched - ANCHOR_SLACK)
        key = (request.instrument_id, request.tf.value, request.limit)
        anchor = self._anchors.get(key)
        starts = [candle.start_ms for candle in candles]
        index = bisect.bisect_left(starts, anchor) if anchor is not None else 0
        if (
            anchor is None
            or index >= len(candles)
            or starts[index] != anchor
            or len(candles) - index < minimum
        ):
            index = max(0, len(candles) - minimum)
        self._anchors[key] = starts[index]
        self._anchors.move_to_end(key)
        while len(self._anchors) > 1024:
            self._anchors.popitem(last=False)
        first = starts[index]
        return dataclasses.replace(
            batch,
            candles=candles[index:],
            gaps=tuple(gap for gap in batch.gaps if gap[1] > first),
        )

    async def run_batch(
        self, principal: identity.Principal, request: models.ScriptBatchRun
    ) -> models.ScriptBatchResult:
        """Runs several studies over one fetch of the same chart candles.

        Args:
            principal: Authenticated tenant owner.
            request: Shared chart range plus one entry per study.

        Returns:
            One result or error per entry in request order. Studies execute in
            parallel within the global runner bound; failures are independent.

        Raises:
            errors.JosephError: If the shared candles cannot be fetched.
        """
        indexed = [
            item async for item in self.batch_entries(principal, request)
        ]
        indexed.sort(key=lambda item: item[0])
        return models.ScriptBatchResult(results=[entry for _, entry in indexed])

    async def _batch_entry(
        self,
        principal: identity.Principal,
        request: models.ScriptBatchRun,
        index: int,
        source: market_service.CandleBatchResult,
    ) -> tuple[int, models.ScriptBatchEntry]:
        """Runs one indexed study without allowing its failure to stop siblings.

        Args:
            principal: Authenticated tenant owner.
            request: Shared candle request and ordered script entries.
            index: Zero-based index of the script to execute.
            source: Candles fetched once for the entire batch.

        Returns:
            Original index and either a validated result or an error entry.
        """
        item = request.runs[index]
        shared = {
            name: getattr(request, name)
            for name in models.ScriptRun.model_fields
        }
        single = models.ScriptRun(
            **shared
            | {
                "version": item.version,
                "inputs": {**request.inputs, **item.inputs},
            }
        )
        try:
            result = await self.run(
                principal, item.script_id, single, source=source
            )
        except errors.JosephError as exc:
            return index, models.ScriptBatchEntry.model_validate(
                {
                    "script_id": item.script_id,
                    "error": str(exc)[:500],
                    "diagnostics": exc.diagnostics
                    if isinstance(exc, errors.ScriptError)
                    else None,
                }
            )
        return index, self._delivery(
            principal.tenant_id, item.script_id, item.base_etag, result
        )

    def _delivery(
        self,
        tenant_id: str,
        script_id: str,
        base_etag: str | None,
        result: models.ScriptResult,
    ) -> models.ScriptBatchEntry:
        """Sends a result whole, or as a patch against one the client holds.

        Args:
            tenant_id: Owner; patches use only results sent to this tenant.
            script_id: Requested script id.
            base_etag: Etag of the client's copy, if any.
            result: Validated new result.

        Returns:
            Entry with the etag and either the result or, when the client's
            copy is known and the patch is under half the result's size,
            the patch.
        """
        encoded = result.model_dump_json().encode()
        tag = delta.etag(encoded)
        held = (
            self.delivered.get(tenant_id, base_etag)
            if base_etag is not None
            else None
        )
        self.delivered.put(tenant_id, tag, encoded)
        if base_etag == tag:
            return models.ScriptBatchEntry(
                script_id=script_id, etag=tag, patch={}
            )
        if held is not None:
            patch = delta.diff(json.loads(held), json.loads(encoded))
            if len(json.dumps(patch, separators=(",", ":"))) * 2 < len(encoded):
                return models.ScriptBatchEntry(
                    script_id=script_id, etag=tag, patch=patch
                )
        return models.ScriptBatchEntry(
            script_id=script_id, result=result, etag=tag
        )

    async def batch_entries(
        self,
        principal: identity.Principal,
        request: models.ScriptBatchRun,
        source: market_service.CandleBatchResult | None = None,
    ) -> AsyncIterator[tuple[int, models.ScriptBatchEntry]]:
        """Yields parallel study results as each finishes, within runner limits.

        Args:
            principal: Authenticated tenant owner.
            request: Shared chart range and up to sixteen study entries.
            source: Optional already fetched source; None fetches once.

        Yields:
            Original request index and result/error entry, in completion order.

        Raises:
            errors.JosephError: If the shared candles cannot be fetched.
            asyncio.CancelledError: When disconnected, after per-entry cleanup.
        """
        source = source or await self.fetch(request)
        tasks = [
            asyncio.create_task(
                self._batch_entry(principal, request, index, source)
            )
            for index in range(len(request.runs))
        ]
        try:
            for completed in asyncio.as_completed(tasks):
                yield await completed
        finally:
            for task in tasks:
                if not task.done():
                    task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)

    def _source_bars(
        self,
        batch: market_service.CandleBatchResult,
        request: models.ScriptRun,
    ) -> SourceBars:
        """Converts fetched candles once for every study of a batch.

        Studies of one batched run share the fetched candles and the bar
        selection, so the conversion is reused instead of repeated per study.

        Args:
            batch: Fetched candles, shared by the studies of a batch.
            request: Run settings selecting provisional and ended bars.

        Returns:
            Read-only bar records, their starts and closed-bar end times.
        """
        key = (id(batch), request.include_open, request.to_ms)
        found = self._converted.get(key)
        if found is not None and found[0] is batch:
            self._converted.move_to_end(key)
            return found[1]
        converted = source_bars(batch, request)
        # The entry keeps the batch alive, so its id cannot be reused.
        self._converted[key] = (batch, converted)
        while len(self._converted) > 4:
            self._converted.popitem(last=False)
        return converted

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
        converted = source_bars(batch, benchmark)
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
        script: ResolvedScript,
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
        if benchmark is not None and _is_pine(script):
            data["benchmark"] = benchmark
        return benchmark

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
        _check_provisional(script.kind, request, provisional_alerts)
        _check_backtest_settings(script.kind, request)
        _check_persist(script, request, self._runs)
        batch = source or await self.fetch(request)
        prepared = (
            self._source_bars(batch, request)
            if source is not None
            else source_bars(batch, request)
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
            data["periods"] = period_bounds(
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
            }
        )
        data.update(_strategy_overrides(script, request, data["instrument"]))
        _attach_currency_feed(data, script, request, bars)
        await self._attach_magnifier(data, script, request, bars)
        # The benchmark symbol: the report compares the strategy against
        # it (alpha, beta, information ratio); see `_attach_benchmark`.
        benchmark = await self._attach_benchmark(data, script, request, bars)
        if provisional_alerts:
            data["provisional_alerts"] = True
        result = dict(await self.execute(principal.tenant_id, script, data))
        record = result.pop("backtest", None)
        if script.kind != "strategy" and (
            result.get("fills") or result.get("orders")
        ):
            raise errors.ValidationFailedError(
                "only strategies can publish simulated fills"
            )
        starts = prepared.starts
        _check_events(result, starts)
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
            accounted = _accounted(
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
        if request.persist and self._runs is not None:
            accounted.run_id = _keep_run(
                self._runs, script, principal, request, accounted
            )
        return accounted
