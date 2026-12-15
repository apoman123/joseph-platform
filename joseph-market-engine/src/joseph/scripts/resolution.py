# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Script resolution and the timeframes a run reads.

``ResolvedScript`` binds a tenant version or a catalog class to its
entry; the timeframe helpers pick the intrabar, magnifier and period
timeframes a request resolves to, and ``request_tf`` validates the
declared timeframe against the chart and the script inputs.
``ResolutionOperations`` finds the runnable script for a run.
"""

from __future__ import annotations

import dataclasses
from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any

from joseph.domain import errors
from joseph.domain import timeframes
from joseph.scripts import accounting
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import models
from joseph.scripts import pine
from joseph.scripts import repository
from joseph.scripts import runner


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


class ResolutionOperations:
    """Finds the runnable script a run resolves to."""

    if TYPE_CHECKING:
        catalog: catalog_lib.ScriptCatalog
        repository: repository.ScriptRepository
        runner: runner.DockerRunner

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
