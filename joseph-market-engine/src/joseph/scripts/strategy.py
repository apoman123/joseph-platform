# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Strategy-run bundle fields and result accounting.

``currency_feed`` prices a strategy run from its request bars,
``_strategy_overrides`` and ``_attach_currency_feed`` fill the
bundle fields a strategy run adds, ``_accounted`` replays a
strategy run's orders against authoritative candles, and
``_is_pine`` tells Pine scripts from Python ones.
"""

from __future__ import annotations

from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

from joseph.domain import errors
from joseph.scripts import accounting
from joseph.scripts import models
from joseph.scripts import resolution


def currency_feed(
    script: resolution.ResolvedScript,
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
    script: resolution.ResolvedScript,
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


def _strategy_overrides(
    script: resolution.ResolvedScript,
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


def _is_pine(script: resolution.ResolvedScript) -> bool:
    """Tells whether a script is a Pine version.

    Args:
        script: The resolved script.

    Returns:
        True for a tenant Pine version.
    """
    return script.tenant is not None and script.tenant.language == "pine"


def _accounted(
    script: resolution.ResolvedScript,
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
