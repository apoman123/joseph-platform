# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Multi-instrument backtest orchestration.

Fans one script out over many instruments through the unchanged
single-run path (:meth:`joseph.scripts.execution.ExecutionOperations.run`),
so every instrument keeps the warmup and ``sim_start`` logic the
TradingView-parity verification validated. Failures are captured per
instrument as error entries so one bad instrument never aborts the
batch; the collected results are assembled into the ``backtest-multi``
request, sent to the native ``joseph_backtest_multi_py`` bundle, and the
reply is validated against the frozen contract models in
:mod:`joseph.scripts.multi_models`.
"""

from __future__ import annotations

import asyncio
import dataclasses
import importlib
import json
import math
from collections.abc import Callable
from collections.abc import Sequence
from typing import Any
from typing import Protocol

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.scripts import analytics
from joseph.scripts import models
from joseph.scripts import multi_models
from joseph.scripts import service

_MULTI_MODULE = "joseph_backtest_multi_py"
"""The native extension module (built from crates/backtest-multi-py)."""

_MARGIN_CALL_EXIT_ID = "Margin call"
"""The broker's margin-call fill id (crates/backtest/src/broker.rs)."""

_RISK_MANAGEMENT_EXIT_ID = "Risk management"
"""The broker's risk-rule forced-close fill id (broker.rs)."""

_EXIT_TAGS = {
    _MARGIN_CALL_EXIT_ID: "margin_call",
    _RISK_MANAGEMENT_EXIT_ID: "risk_management",
}
"""Broker forced-close fill ids mapped to their exit-reason tags."""


class GroupResolver(Protocol):
    """Expands one preset group id into its member instrument ids."""

    async def __call__(self, group_id: str, top_n: int | None) -> Sequence[str]:
        """Resolves one preset group.

        Args:
            group_id: The preset group to expand.
            top_n: Membership cap for top-N style groups, or None.

        Returns:
            The group's member instrument ids, in resolver order.
        """
        ...


class WatchlistResolver(Protocol):
    """Expands one watchlist id into its member instrument ids."""

    async def __call__(
        self, principal: identity.Principal, watchlist_id: str
    ) -> Sequence[str]:
        """Resolves one watchlist.

        Args:
            principal: The authenticated owner of the watchlist.
            watchlist_id: The watchlist to expand.

        Returns:
            The watchlist's member instrument ids, in list order.
        """
        ...


@dataclasses.dataclass(frozen=True, slots=True)
class InstrumentMeta:
    """The registry metadata one aggregate instrument row needs.

    Attributes:
        venue: Venue name, e.g. ``binance``.
        asset_class: Asset class value, e.g. ``CRYPTO``.
        market_type: Market type value, e.g. ``spot``.
        quote: The instrument's quote currency, e.g. ``USDT``.
    """

    venue: str
    asset_class: str
    market_type: str
    quote: str


@dataclasses.dataclass(frozen=True, slots=True)
class _InstrumentRun:
    """One instrument's slot: its outcome plus resolved metadata.

    Attributes:
        outcome: The instrument's result or error entry.
        meta: Registry metadata, or None when the instrument failed
            before its metadata resolved.
    """

    outcome: multi_models.MultiInstrumentOutcome
    meta: InstrumentMeta | None


class MultiBacktestService:
    """Runs one script across many instruments as a single aggregate.

    Every instrument goes through the unchanged single-run path, under
    a semaphore bound on concurrency; a failing instrument becomes an
    error entry instead of aborting the batch. The completed results
    feed the native ``backtest-multi`` bundle, whose reply is validated
    against the frozen contract; equity is pooled raw in the account
    currency, and quote-currency mismatches are collected as warnings.
    """

    def __init__(
        self,
        scripts: service.ScriptService,
        *,
        groups: GroupResolver | None = None,
        watchlists: WatchlistResolver | None = None,
        bundle: Callable[[str], str] | None = None,
        concurrency: int = 4,
    ) -> None:
        """Connects the run path, the resolvers and the bundle binding.

        Args:
            scripts: The script service whose ``run`` path executes
                every instrument unchanged.
            groups: Preset-group resolver; required when a request
                cites group ids.
            watchlists: Watchlist resolver; required when a request
                cites watchlist ids.
            bundle: The binding's ``multi_bundle`` callable; the real
                ``joseph_backtest_multi_py`` extension when omitted.
            concurrency: Maximum instrument runs in flight at once,
                at least one.

        Raises:
            ImportError: If the bundle wheel is not installed and no
                callable was injected.
        """
        if bundle is None:
            try:
                module = importlib.import_module(_MULTI_MODULE)
            except ImportError:
                raise ImportError(
                    "the joseph_backtest_multi_py wheel is not installed; "
                    "build it from crates/backtest-multi-py"
                ) from None
            bundle = module.multi_bundle
        self._scripts = scripts
        self._groups = groups
        self._watchlists = watchlists
        self._multi_bundle = bundle
        self._slots = asyncio.Semaphore(max(1, concurrency))

    async def run(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> multi_models.MultiRunResult:
        """Runs the script over every selected instrument.

        Args:
            principal: Authenticated tenant owner.
            request: The multi-run request.

        Returns:
            The per-instrument outcomes, the validated aggregate when
            at least one instrument completed, and the run's warnings.

        Raises:
            errors.UnsupportedError: If group or watchlist expansion is
                requested but no resolver was wired.
            errors.ValidationFailedError: If the selection resolves to
                no instruments, or the completed runs carry no equity
                curve to anchor the aggregate window.
            ValueError: If the bundle binding rejects the request or
                returns an unexpected reply.
        """
        selected, resolution = await self._expand(principal, request)
        if not selected:
            raise errors.ValidationFailedError(
                "the selection resolved to no instruments"
            )
        runs = await self._run_all(principal, request, selected)
        completed = [
            run
            for run in runs
            if run.outcome.result is not None and run.meta is not None
        ]
        warnings = _currency_warnings(request, completed)
        aggregate: multi_models.MultiBundle | None = None
        periods: float | None = None
        if completed:
            from_ms, to_ms = _window_bounds(request, completed)
            periods, calendar_warning = _periods_per_year(
                request, completed, to_ms
            )
            if calendar_warning is not None:
                warnings.append(calendar_warning)
            aggregate = self._aggregate(
                _bundle_payload(request, completed, from_ms, to_ms, periods)
            )
        return multi_models.MultiRunResult(
            script_id=request.script_id,
            tf=request.tf.value,
            from_ms=request.from_ms,
            to_ms=request.to_ms,
            account_currency=request.account_currency,
            periods_per_year=periods,
            resolution=resolution,
            outcomes=[run.outcome for run in runs],
            aggregate=aggregate,
            warnings=warnings,
        )

    async def _expand(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
    ) -> tuple[list[str], multi_models.MultiResolution]:
        """Expands the selection into the final instrument list.

        Args:
            principal: Authenticated tenant owner.
            request: The multi-run request.

        Returns:
            The de-duplicated instrument ids and the resolution record.

        Raises:
            errors.UnsupportedError: If group or watchlist expansion is
                requested but no resolver was wired.
        """
        explicit = list(request.instrument_ids)
        resolved_at = self._scripts.market_data.now_ms()
        groups: list[multi_models.GroupExpansion] = []
        for group_id in request.group_ids:
            if self._groups is None:
                raise errors.UnsupportedError(
                    "preset groups are not wired; construct the service "
                    "with a group resolver"
                )
            members = await self._groups(group_id, request.group_top_n)
            groups.append(
                multi_models.GroupExpansion(
                    group_id=group_id,
                    top_n=request.group_top_n,
                    instrument_ids=list(members),
                    resolved_at_ms=resolved_at,
                )
            )
        watchlists: list[multi_models.WatchlistExpansion] = []
        for watchlist_id in request.watchlist_ids:
            if self._watchlists is None:
                raise errors.UnsupportedError(
                    "watchlists are not wired; construct the service "
                    "with a watchlist resolver"
                )
            members = await self._watchlists(principal, watchlist_id)
            watchlists.append(
                multi_models.WatchlistExpansion(
                    watchlist_id=watchlist_id,
                    instrument_ids=list(members),
                    resolved_at_ms=resolved_at,
                )
            )
        pooled: list[str] = list(explicit)
        for group_expansion in groups:
            pooled.extend(group_expansion.instrument_ids)
        for watchlist_expansion in watchlists:
            pooled.extend(watchlist_expansion.instrument_ids)
        selected = _unique(pooled)
        return selected, multi_models.MultiResolution(
            instrument_ids=explicit,
            groups=groups,
            watchlists=watchlists,
            selected=selected,
        )

    async def _run_all(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
        selected: Sequence[str],
    ) -> list[_InstrumentRun]:
        """Runs every selected instrument under the concurrency bound.

        Args:
            principal: Authenticated tenant owner.
            request: The multi-run request.
            selected: The expanded instrument ids, in run order.

        Returns:
            One slot per selected instrument, in selection order.
        """
        tasks = [
            self._run_instrument(principal, request, instrument_id)
            for instrument_id in selected
        ]
        return list(await asyncio.gather(*tasks))

    async def _run_instrument(
        self,
        principal: identity.Principal,
        request: multi_models.MultiRunRequest,
        instrument_id: str,
    ) -> _InstrumentRun:
        """Runs one instrument, capturing its failure as an error entry.

        Args:
            principal: Authenticated tenant owner.
            request: The multi-run request.
            instrument_id: The instrument to run.

        Returns:
            The instrument's slot: its result plus metadata, or its
            error entry when anything about it failed.
        """
        async with self._slots:
            try:
                instrument = await self._scripts.market_data.registry.get(
                    instruments.InstrumentId.parse(instrument_id)
                )
                meta = InstrumentMeta(
                    venue=instrument.instrument_id.venue.value,
                    asset_class=instrument.asset_class.value,
                    market_type=instrument.instrument_id.market_type.value,
                    quote=instrument.key.quote,
                )
                result = await self._scripts.run(
                    principal,
                    request.script_id,
                    _script_run(request, instrument_id),
                )
            except Exception as exc:  # noqa: BLE001 - isolation point: one failing instrument must not stop the batch
                return _InstrumentRun(
                    outcome=multi_models.MultiInstrumentOutcome(
                        instrument_id=instrument_id, error=_error_text(exc)
                    ),
                    meta=None,
                )
            return _InstrumentRun(
                outcome=multi_models.MultiInstrumentOutcome(
                    instrument_id=instrument_id, result=result
                ),
                meta=meta,
            )

    def _aggregate(self, payload: dict[str, Any]) -> multi_models.MultiBundle:
        """Calls the bundle binding and validates its reply.

        Args:
            payload: The assembled ``backtest-multi`` request.

        Returns:
            The validated aggregate bundle.

        Raises:
            ValueError: If the binding rejects the request or returns
                an unexpected reply shape.
        """
        raw = self._multi_bundle(json.dumps(payload))
        parsed: Any = json.loads(raw)
        if isinstance(parsed, dict) and "error" in parsed:
            raise ValueError(
                f"multi bundle rejected the request: {parsed['error']}"
            )
        if not isinstance(parsed, dict):
            raise ValueError(
                f"multi bundle returned unexpected JSON: {type(parsed)}"
            )
        return multi_models.MultiBundle.model_validate(parsed)


def _script_run(
    request: multi_models.MultiRunRequest, instrument_id: str
) -> models.ScriptRun:
    """Builds one instrument's single-run request from the multi-run.

    Args:
        request: The multi-run request.
        instrument_id: The instrument this run targets.

    Returns:
        The ScriptRun the unchanged single-run path executes.
    """
    return models.ScriptRun(
        version=request.version,
        instrument_id=instrument_id,
        tf=request.tf,
        limit=request.limit,
        from_ms=request.from_ms,
        to_ms=request.to_ms,
        inputs=request.inputs,
        initial_equity=request.initial_equity,
        commission_bps=request.commission_bps,
        slippage_bps=request.slippage_bps,
        strategy_properties=request.strategy_properties,
    )


def _unique(instrument_ids: Sequence[str]) -> list[str]:
    """Keeps the first occurrence of every id, in pooled order.

    Args:
        instrument_ids: The pooled selection.

    Returns:
        The unique ids, first-seen order.
    """
    seen: set[str] = set()
    unique: list[str] = []
    for instrument_id in instrument_ids:
        if instrument_id not in seen:
            seen.add(instrument_id)
            unique.append(instrument_id)
    return unique


def _error_text(exc: Exception) -> str:
    """Renders an instrument failure as a bounded error entry.

    Args:
        exc: The failure the instrument run raised.

    Returns:
        The Joseph error message, or the type-qualified text, truncated
        to five hundred characters.
    """
    if isinstance(exc, errors.JosephError):
        text = exc.message
    else:
        text = f"{type(exc).__name__}: {exc}"
    return text[:500]


def _currency_warnings(
    request: multi_models.MultiRunRequest,
    completed: Sequence[_InstrumentRun],
) -> list[str]:
    """Collects one warning per quote-currency mismatch.

    The platform pools equity raw: a curve quoted in another currency
    is summed as-is and flagged, never converted — the plan documents
    that v1 sums independent per-instrument equity.

    Args:
        request: The multi-run request.
        completed: The instrument slots that completed.

    Returns:
        One warning per instrument whose quote currency differs from
        the account currency, in run order.
    """
    warnings: list[str] = []
    account = request.account_currency.casefold()
    for run in completed:
        if run.meta is None:
            continue
        if run.meta.quote.casefold() != account:
            warnings.append(
                f"{run.outcome.instrument_id} is quoted in "
                f"{run.meta.quote}; equity is pooled in "
                f"{request.account_currency} without conversion"
            )
    return warnings


def _window_bounds(
    request: multi_models.MultiRunRequest,
    completed: Sequence[_InstrumentRun],
) -> tuple[int, int]:
    """Anchors the aggregate window on the request or the curves.

    Args:
        request: The multi-run request.
        completed: The instrument slots that completed.

    Returns:
        The inclusive start and exclusive end of the aggregate window.

    Raises:
        errors.ValidationFailedError: If no completed run carries an
            equity curve and the request carries no window bounds.
    """
    starts: list[int] = []
    ends: list[int] = []
    for run in completed:
        result = run.outcome.result
        if result is None or not result.equity_curve:
            continue
        starts.append(result.equity_curve[0].time_ms)
        ends.append(result.equity_curve[-1].time_ms)
    from_ms = request.from_ms
    if from_ms is None:
        from_ms = min(starts) if starts else None
    to_ms = request.to_ms
    if to_ms is None:
        to_ms = max(ends) if ends else None
    if from_ms is None or to_ms is None:
        raise errors.ValidationFailedError(
            "the completed runs carry no equity curve to anchor the "
            "aggregate window"
        )
    return from_ms, to_ms


def _periods_per_year(
    request: multi_models.MultiRunRequest,
    completed: Sequence[_InstrumentRun],
    end_ms: int,
) -> tuple[float, str | None]:
    """Resolves the aggregate's annualisation convention.

    Follows the repo's session-calendar convention
    (:func:`joseph.scripts.analytics.calendar_periods_per_year`): the
    unanimous calendar bar count of the completed instruments when
    every one resolves to it, else the 365-day bars-per-timeframe
    convention the calendar itself falls back to.

    Args:
        request: The multi-run request.
        completed: The instrument slots that completed.
        end_ms: The aggregate window end; the year window is
            ``[end_ms - 365 days, end_ms)``.

    Returns:
        The bars-per-year count and a warning when the instruments
        span different session calendars.
    """
    counts: set[int] = set()
    for run in completed:
        result = run.outcome.result
        if result is None:
            continue
        periods = analytics.calendar_periods_per_year(
            result.instrument_id, request.tf, end_ms
        )
        if periods is not None:
            counts.add(periods)
    if len(counts) == 1:
        return float(next(iter(counts))), None
    bar_seconds = request.tf.duration_ms / 1000
    fallback = max(1, round(analytics.SECONDS_PER_YEAR / bar_seconds))
    warning = None
    if len(counts) > 1:
        warning = (
            "instruments span different session calendars; annualised "
            "on the 24/7 convention"
        )
    return float(fallback), warning


def _bundle_payload(
    request: multi_models.MultiRunRequest,
    completed: Sequence[_InstrumentRun],
    from_ms: int,
    to_ms: int,
    periods_per_year: float,
) -> dict[str, Any]:
    """Assembles the ``backtest-multi`` request from the completed runs.

    Args:
        request: The multi-run request.
        completed: The instrument slots that completed.
        from_ms: The aggregate window start.
        to_ms: The aggregate window end.
        periods_per_year: The resolved annualisation convention.

    Returns:
        The JSON-ready request object for the bundle binding.
    """
    rows: list[dict[str, Any]] = []
    for run in completed:
        result = run.outcome.result
        meta = run.meta
        if result is None or meta is None:
            continue
        rows.append(_instrument_payload(request, result, meta))
    return {
        "from_ms": from_ms,
        "to_ms": to_ms,
        "periods_per_year": periods_per_year,
        "rf": request.rf,
        "account_currency": request.account_currency,
        "meta": {
            "script_id": request.script_id,
            "tf": request.tf.value,
            "from_ms": from_ms,
            "to_ms": to_ms,
            "account_currency": request.account_currency,
            "periods_per_year": periods_per_year,
            "rf": request.rf,
            "instruments": len(rows),
        },
        "instruments": rows,
    }


def _instrument_payload(
    request: multi_models.MultiRunRequest,
    result: models.ScriptResult,
    meta: InstrumentMeta,
) -> dict[str, Any]:
    """Builds one aggregate instrument row from a completed run.

    The equity curve becomes ``[time_ms, equity]`` pairs; warm-up
    ``None`` values are skipped (the crate requires finite numbers).
    The starting equity is the run's own ``initial_equity`` metric,
    which a strategy's ``initial_capital`` property may override.

    Args:
        request: The multi-run request.
        result: The completed instrument run.
        meta: The instrument's registry metadata.

    Returns:
        The crate's instrument object: metadata, starting equity, the
        equity curve and the trade rows.
    """
    curve = [
        [point.time_ms, point.value]
        for point in result.equity_curve
        if point.value is not None
    ]
    starting = result.metrics.get("initial_equity")
    if starting is None:
        starting = request.initial_equity
    return {
        "instrument_id": result.instrument_id,
        "venue": meta.venue,
        "asset_class": meta.asset_class,
        "market_type": meta.market_type,
        "initial_equity": starting,
        "equity_curve": curve,
        "trades": _trade_rows(result),
    }


def _trade_rows(result: models.ScriptResult) -> list[dict[str, Any]]:
    """Maps the platform's trades onto the crate's trade records.

    Direction is lower-cased (``LONG``/``SHORT`` to ``long``/``short``);
    an open trade carries null ``exit_time_ms``/``exit_price`` and the
    ``open`` flag. Exit reasons come from the Strategy Report's aligned
    trade rows — the platform's trade contract itself carries no reason
    field, while the broker records forced closes as fill ids
    (``Margin call`` and ``Risk management``,
    ``crates/backtest/src/broker.rs``) that surface there: those map to
    ``margin_call``/``risk_management`` and every other closed exit is
    a ``signal`` exit. Open trades carry the empty tag the crate's own
    contract sample uses. An open trade's P&L is the report row's
    unrealised profit (the platform leaves ``pnl`` empty while a
    position is open); without an aligned row it falls back to ``0.0``.

    Args:
        result: The completed instrument run.

    Returns:
        One crate trade row per platform trade, in platform order.
    """
    rows = _report_rows(result)
    trades: list[dict[str, Any]] = []
    for index, trade in enumerate(result.trades):
        open_trade = trade.exit_time_ms is None
        row: dict[str, Any] | None = None
        if rows is not None and index < len(rows):
            candidate = rows[index]
            if (
                candidate.get("entry_time_ms") == trade.entry_time_ms
                and bool(candidate.get("open")) == open_trade
            ):
                row = candidate
        trades.append(
            {
                "entry_time_ms": trade.entry_time_ms,
                "exit_time_ms": trade.exit_time_ms,
                "direction": trade.direction.lower(),
                "quantity": trade.quantity,
                "entry_price": trade.entry_price,
                "exit_price": trade.exit_price,
                "pnl": _trade_pnl(trade, row, open_trade),
                "exit_reason": _exit_reason(row, open_trade),
                "open": open_trade,
            }
        )
    return trades


def _report_rows(result: models.ScriptResult) -> list[dict[str, Any]] | None:
    """Reads the Strategy Report's trade rows, when the run carries one.

    Args:
        result: The completed instrument run.

    Returns:
        The report's ``trades`` rows, or None when the run carries no
        usable report.
    """
    strategy = result.strategy
    if not isinstance(strategy, dict):
        return None
    report = strategy.get("report")
    if not isinstance(report, dict):
        return None
    rows = report.get("trades")
    if not isinstance(rows, list):
        return None
    collected: list[dict[str, Any]] = []
    for row in rows:
        if not isinstance(row, dict):
            return None
        collected.append(row)
    return collected


def _trade_pnl(
    trade: models.StrategyTrade,
    row: dict[str, Any] | None,
    open_trade: bool,
) -> float:
    """Supplies one trade's P&L to the crate.

    A closed trade carries its realized P&L; an open trade takes the
    report row's unrealised profit, falling back to ``0.0`` without one.

    Args:
        trade: The platform trade.
        row: Its aligned report row, or None.
        open_trade: Whether the trade is still open.

    Returns:
        The finite P&L to supply.
    """
    if not open_trade:
        return trade.pnl if trade.pnl is not None else 0.0
    if row is None:
        return 0.0
    profit = row.get("profit")
    if isinstance(profit, bool) or not isinstance(profit, (int, float)):
        return 0.0
    if not math.isfinite(profit):
        return 0.0
    return float(profit)


def _exit_reason(row: dict[str, Any] | None, open_trade: bool) -> str:
    """Derives one trade's exit-reason tag.

    Maps the broker's forced-close fill ids (see :func:`_trade_rows`)
    onto snake-case tags; every other closed exit is a signal exit and
    an open trade carries the empty tag.

    Args:
        row: The trade's aligned report row, or None.
        open_trade: Whether the trade is still open.

    Returns:
        The exit-reason tag for the crate.
    """
    if open_trade:
        return ""
    if row is None:
        return "signal"
    exit_id = row.get("exit_id")
    if isinstance(exit_id, str) and exit_id in _EXIT_TAGS:
        return _EXIT_TAGS[exit_id]
    return "signal"
