# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Race several classic strategies on one instrument over one set of bars.

The service ports TradingMCP's ``compare_strategies``: it runs each
requested strategy through the platform's normal batched run path -- one
fetch of the same candles, every strategy filling on the platform broker --
then ranks the results by the same rule TradingMCP uses. A strategy that
never traded reports a 0% return, which would otherwise outrank every
strategy that traded and lost in a falling market, so strategies with
trades rank first by return and the rest go last and can never be the
winner.

The router factory follows the existing app-module pattern
(``build_router(service, get_principal)``); the parent mounts it alongside
the other ``/v1/backtests`` routes.
"""

from collections.abc import Callable
from typing import Annotated
from typing import Any

import fastapi
import pydantic

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import timeframes
from joseph.scripts import _race
from joseph.scripts import analytics as analytics_lib
from joseph.scripts import classic
from joseph.scripts import models
from joseph.scripts import service as script_service

MAX_COMPARE_STRATEGIES = 16
"""The batched run path's ceiling on the studies of one request."""

STRATEGY_LABELS: dict[str, str] = {
    "plugin:classic:classic_rsi": "RSI Oversold/Overbought",
    "plugin:classic:classic_bollinger": "Bollinger Band Mean Reversion",
    "plugin:classic:classic_macd": "MACD Crossover",
    "plugin:classic:classic_ema_cross": "EMA 20/50 Golden/Death Cross",
    "plugin:classic:classic_supertrend": "Supertrend (ATR-based Trend)",
    "plugin:classic:classic_donchian": "Donchian Channel Breakout",
    "plugin:classic:classic_rsi_pullback": "RSI Pullback in Uptrend",
    "plugin:classic:classic_keltner_breakout": "Keltner Channel Breakout",
    "plugin:classic:classic_triple_ema": "EMA Cross with SMA200 Filter",
}
"""Display labels per catalog id, ported from TradingMCP's labels."""


def rank_results(rows: list[dict[str, Any]]) -> list[dict[str, Any]]:
    """Ranks leaderboard rows the way TradingMCP's compare does.

    Strategies that traded rank first by total return (highest first);
    strategies with no trades go last and are never the winner, because a
    no-trade 0% return would otherwise outrank a trading loss in a falling
    market. Each row gains a 1-based ``rank``.

    Args:
        rows: One dict per strategy, each with ``total_trades`` and
            ``total_return_pct``; mutated in place and returned.

    Returns:
        The same rows, sorted and ranked.
    """
    rows.sort(
        key=lambda row: (row["total_trades"] > 0, row["total_return_pct"]),
        reverse=True,
    )
    for index, row in enumerate(rows):
        row["rank"] = index + 1
    return rows


def pick_winner(rows: list[dict[str, Any]]) -> str | None:
    """Names the winning strategy, or None when nothing traded.

    Args:
        rows: Ranked leaderboard rows.

    Returns:
        The first row's ``strategy`` with trades, else None.
    """
    traded = [row for row in rows if row["total_trades"] > 0]
    return traded[0]["strategy"] if traded else None


def build_warnings(
    rows: list[dict[str, Any]],
    bars_analyzed: int | None,
    script_ids: list[str],
) -> str | None:
    """Writes the no-trade and short-history warnings, or None.

    Args:
        rows: The ranked leaderboard rows.
        bars_analyzed: Bars the run analysed, None when unavailable.
        script_ids: The strategies the request named.

    Returns:
        The joined warning text, or None when nothing to warn about.
    """
    notes: list[str] = []
    short = [
        sid
        for sid in script_ids
        if sid in classic.SMA200_STRATEGIES
        or sid.removeprefix("plugin:classic:") in classic.SMA200_STRATEGIES
    ]
    if (
        bars_analyzed is not None
        and bars_analyzed < classic.SMA200_MIN_BARS
        and short
    ):
        names = ", ".join(sorted(short))
        notes.append(
            f"Strategies {names} need "
            f"≥{classic.SMA200_MIN_BARS} bars (SMA200 warmup) to "
            f"produce signals; their zero-trade results are not "
            f"meaningful."
        )
    no_trades = [row["strategy"] for row in rows if row["total_trades"] == 0]
    if no_trades:
        notes.append(
            f"No trades in this period: {', '.join(no_trades)}. Strategies "
            f"without trades rank last and can't be the winner."
        )
    return " ".join(notes) if notes else None


class CompareSettings(pydantic.BaseModel):
    """TradingMCP-style capital and cost knobs of a race.

    Attributes:
        initial_capital: Starting simulated cash, in quote units.
        commission_pct: Commission, percent of value per side.
        slippage_pct: Slippage, percent of price per side.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    initial_capital: float = pydantic.Field(
        default=_race.DEFAULT_INITIAL_CAPITAL, gt=0, le=1e12
    )
    commission_pct: float = _race.DEFAULT_COMMISSION_PCT
    slippage_pct: float = _race.DEFAULT_SLIPPAGE_PCT


class CompareRequest(pydantic.BaseModel):
    """One race: several strategies, one instrument, one set of bars.

    Attributes:
        instrument_id: Canonical venue:market:symbol identifier.
        timeframe: Bar resolution such as ``1d``.
        limit: Maximum closed bars, two through five thousand.
        from_ms: Optional inclusive UTC epoch millisecond lower boundary.
        to_ms: Optional exclusive UTC epoch millisecond upper boundary.
        script_ids: Strategies to race; the nine classic ids by default.
        inputs: Input overrides shared by every strategy.
        settings: Capital and cost knobs.
        benchmark_instrument: Optional benchmark symbol; when set, each
            row's analytics bundle carries the benchmark-relative
            metrics, otherwise those metrics are null. Strategies only.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: models.InstrumentIdStr
    timeframe: timeframes.Timeframe
    limit: Annotated[int, pydantic.Field(ge=2, le=5000)] = 5000
    from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    to_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    script_ids: list[models.ScriptRef] | None = None
    inputs: dict[str, pydantic.JsonValue] = pydantic.Field(default_factory=dict)
    settings: CompareSettings = pydantic.Field(default_factory=CompareSettings)
    benchmark_instrument: models.InstrumentIdStr | None = None


class LeaderboardRow(pydantic.BaseModel):
    """One strategy's ranked result.

    Attributes:
        strategy: The catalog id that ran.
        strategy_label: Display label.
        total_return_pct: Net return over the run, percent.
        win_rate_pct: Share of trades that closed green.
        total_trades: Closed and open trades of the run.
        profit_factor: Gross profit over gross loss; None when undefined.
        sharpe_ratio: The report's Sharpe; None when undefined.
        calmar_ratio: Net profit over the max drawdown; None if absent.
        max_drawdown_pct: The report's max equity drawdown, percent.
        rank: 1-based leaderboard position.
        analytics: The metrics contract bundle of the run; None when no
            metrics provider is wired or the run failed.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    strategy: str
    strategy_label: str
    total_return_pct: float
    win_rate_pct: float
    total_trades: int
    profit_factor: float | None = None
    sharpe_ratio: float | None = None
    calmar_ratio: float | None = None
    max_drawdown_pct: float | None = None
    rank: int
    analytics: analytics_lib.MetricsBundle | None = None


class CompareResponse(pydantic.BaseModel):
    """A race's leaderboard.

    Attributes:
        instrument_id: The raced instrument.
        timeframe: The bar resolution.
        bars_analyzed: Bars every strategy ran on; None when no run
            succeeded.
        initial_capital: The starting cash.
        commission_pct: The per-side commission, percent.
        slippage_pct: The per-side slippage, percent.
        winner: The best strategy that traded, else None.
        ranking: The ranked rows, best first.
        failed: Strategies that could not run, with their reason.
        warnings: Short-history and no-trade notes, else None.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    timeframe: str
    bars_analyzed: int | None = None
    initial_capital: float
    commission_pct: float
    slippage_pct: float
    winner: str | None = None
    ranking: list[LeaderboardRow]
    failed: list[dict[str, str]]
    warnings: str | None = None


class CompareService:
    """Races classic strategies over one fetch of the same candles.

    The batched run path it reuses fills every strategy on the platform
    broker over one set of candles, so the race compares like with like.
    """

    def __init__(self, scripts: script_service.ScriptService) -> None:
        """Connects the race to the run path.

        Args:
            scripts: The script service that runs the strategies.
        """
        self._scripts = scripts

    async def compare(
        self,
        principal: identity.Principal,
        request: CompareRequest,
    ) -> dict[str, Any]:
        """Runs every requested strategy and ranks the results.

        Args:
            principal: Authenticated tenant owner.
            request: The instrument, range, strategies and costs.

        Returns:
            The leaderboard dict the router validates into
            ``CompareResponse``.

        Raises:
            errors.ValidationFailedError: On an over-long strategy list or
                an out-of-range capital or cost.
        """
        script_ids = list(request.script_ids or classic.DEFAULT_COMPARE_IDS)
        if len(script_ids) > MAX_COMPARE_STRATEGIES:
            raise errors.ValidationFailedError(
                f"compare runs at most {MAX_COMPARE_STRATEGIES} strategies, "
                f"got {len(script_ids)}"
            )
        cost_error = _race.validate_costs(
            request.settings.initial_capital,
            request.settings.commission_pct,
            request.settings.slippage_pct,
        )
        if cost_error is not None:
            raise errors.ValidationFailedError(cost_error)
        batch = models.ScriptBatchRun(
            instrument_id=request.instrument_id,
            tf=request.timeframe,
            limit=request.limit,
            from_ms=request.from_ms,
            to_ms=request.to_ms,
            initial_equity=request.settings.initial_capital,
            commission_bps=_race.commission_bps(
                request.settings.commission_pct
            ),
            slippage_bps=_race.slippage_bps(request.settings.slippage_pct),
            inputs=request.inputs,
            benchmark_instrument=request.benchmark_instrument,
            include_analytics=True,
            runs=[models.ScriptBatchItem(script_id=sid) for sid in script_ids],
        )
        outcome = await self._scripts.run_batch(principal, batch)
        rows: list[dict[str, Any]] = []
        failed: list[dict[str, str]] = []
        bars_analyzed: int | None = None
        for entry in outcome.results:
            if entry.result is None:
                failed.append(
                    {"script_id": entry.script_id, "error": entry.error or ""}
                )
                continue
            if bars_analyzed is None:
                bars_analyzed = entry.result.bars_count
            rows.append(_leaderboard_row(entry.script_id, entry.result))
        rank_results(rows)
        return {
            "instrument_id": request.instrument_id,
            "timeframe": request.timeframe.value,
            "bars_analyzed": bars_analyzed,
            "initial_capital": request.settings.initial_capital,
            "commission_pct": request.settings.commission_pct,
            "slippage_pct": request.settings.slippage_pct,
            "winner": pick_winner(rows),
            "ranking": rows,
            "failed": failed,
            "warnings": build_warnings(rows, bars_analyzed, script_ids),
        }


def _leaderboard_row(
    script_id: str, result: models.ScriptResult
) -> dict[str, Any]:
    """Maps one strategy run's metrics onto a leaderboard row.

    Args:
        script_id: The catalog id that ran.
        result: Its run result.

    Returns:
        The row dict ``rank_results`` sorts.
    """
    metrics = result.metrics
    return {
        "strategy": script_id,
        "strategy_label": STRATEGY_LABELS.get(script_id, script_id),
        "total_return_pct": float(metrics.get("return_pct", 0.0)),
        "win_rate_pct": float(metrics.get("win_rate_pct", 0.0)),
        "total_trades": int(metrics.get("trade_count", 0)),
        "profit_factor": metrics.get("profit_factor"),
        "sharpe_ratio": metrics.get("sharpe"),
        "calmar_ratio": metrics.get("return_of_max_drawdown"),
        "max_drawdown_pct": metrics.get("max_drawdown_pct"),
        "analytics": result.analytics,
    }


def build_router(
    service: CompareService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the strategy race route.

    Args:
        service: The compare service.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router serving ``POST /v1/backtests/compare``.
    """
    router = fastapi.APIRouter(prefix="/v1/backtests", tags=["backtests"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.post("/compare")
    async def compare_race(
        body: CompareRequest, principal: owner
    ) -> CompareResponse:
        """Races the classic strategies on one instrument.

        Args:
            body: The instrument, range, strategies and costs.
            principal: Authenticated tenant owner.

        Returns:
            The ranked leaderboard, best first.

        Raises:
            errors.JosephError: On an over-long list or bad costs.
        """
        payload = await service.compare(principal, body)
        return CompareResponse.model_validate(payload)

    return router
