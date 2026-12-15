# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Policy checks a single script run passes.

Provisional-bar use, backtest settings and event output are checked
against the request and the result; persistence is checked against
the run history, and a kept run is stored with its output.
"""

from __future__ import annotations

from typing import Any

from joseph.domain import errors
from joseph.domain import identity
from joseph.scripts import models
from joseph.scripts import resolution
from joseph.scripts import runs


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
    script: resolution.ResolvedScript,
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
    script: resolution.ResolvedScript,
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
