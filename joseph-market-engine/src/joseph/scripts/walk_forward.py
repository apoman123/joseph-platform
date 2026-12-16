# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Walk-forward validation of one classic strategy: folds and a verdict.

The service ports TradingMCP's ``walk_forward_backtest``: it splits the
history into ``n_splits`` folds, runs the strategy in-sample (train) and
out-of-sample (test) on each, and scores how well the test window held up
against the train window. The robustness score, the fold mechanics and the
ROBUST / MODERATE / WEAK / OVERFITTED verdict bands are ported exactly.

Each slice runs through the platform's normal run path with the strategy's
warmup history in front of it, so a 50-bar EMA trades in a 30-bar test
window the way TradingMCP's warmed slices do; only trades opened inside the
slice count. A test window with less history than the strategy needs to warm
up is flagged ``insufficient_data`` and left out of the average -- a window
that cannot trade is not evidence of out-of-sample failure. The two SMA200
strategies are refused: their warmup exceeds typical fold sizes.
"""

import math
import statistics
from collections.abc import Callable
from typing import Annotated
from typing import Any

import fastapi
import pydantic

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import timeframes
from joseph.scripts import _race
from joseph.scripts import classic
from joseph.scripts import models
from joseph.scripts import script_bars
from joseph.scripts import service as script_service

DEFAULT_N_SPLITS = 3
"""TradingMCP's default fold count."""

MAX_N_SPLITS = 10
"""The largest fold count the fold mechanics support."""

MIN_TRAIN_RATIO = 0.5
"""TradingMCP's smallest train share of a fold."""

MAX_TRAIN_RATIO = 0.9
"""TradingMCP's largest train share of a fold."""

DEFAULT_RISK_FREE = 0.04
"""TradingMCP's default annual risk-free rate for the Sharpe ratio."""

MIN_TRAIN_CANDLES = 20
"""A train window smaller than this cannot be scored."""

MIN_TEST_CANDLES = 5
"""A test window smaller than this cannot be scored."""

CAVEAT = (
    "No parameters are optimised on the train window (fixed defaults run "
    "on both slices), so this score measures regime consistency across "
    "windows, not parameter overfitting in the classical sense."
)
"""The ported caveat that the score is regime consistency, not tuning."""


def split_folds(
    n_bars: int, n_splits: int, train_ratio: float
) -> list[dict[str, int]]:
    """Splits the bar count into fold boundaries the way TradingMCP does.

    Each fold is ``n_bars // n_splits`` bars (the last takes the remainder),
    split into a train head and a test tail by ``train_ratio``. Folds whose
    train or test window is too small to score are skipped.

    Args:
        n_bars: Bars of the full history.
        n_splits: Fold count, two through ten.
        train_ratio: The train share of each fold.

    Returns:
        One dict per scorable fold with its ``start``, ``end``, ``split``,
        ``test_start``, ``train_candles`` and ``test_candles``, in order.
    """
    fold_size = n_bars // n_splits
    folds: list[dict[str, int]] = []
    for fold_index in range(n_splits):
        start = fold_index * fold_size
        end = start + fold_size if fold_index < n_splits - 1 else n_bars
        window = end - start
        split = int(window * train_ratio)
        test_candles = window - split
        if split < MIN_TRAIN_CANDLES or test_candles < MIN_TEST_CANDLES:
            continue
        folds.append(
            {
                "fold": fold_index + 1,
                "start": start,
                "end": end,
                "split": split,
                "test_start": start + split,
                "train_candles": split,
                "test_candles": test_candles,
            }
        )
    return folds


def fold_robustness(train_return: float, test_return: float) -> float:
    """Scores one fold's out-of-sample consistency.

    Ported from TradingMCP. When both windows lost money the test losing
    LESS scores above one (``train / test``); a losing train with a
    non-losing test scores zero; otherwise the test return over the train
    return, capped at two.

    Args:
        train_return: The train window's total return, percent.
        test_return: The test window's total return, percent.

    Returns:
        The fold's robustness score, in ``[-1, 2]``.
    """
    if train_return == 0:
        return 1.0 if test_return == 0 else 0.0
    if train_return < 0 and test_return < 0:
        return round(max(min(train_return / test_return, 2.0), 0.0), 2)
    if train_return < 0:
        return 0.0
    return round(max(min(test_return / train_return, 2.0), -1.0), 2)


def verdict(avg_score: float) -> str:
    """Names the robustness verdict band for an average score.

    Args:
        avg_score: The mean fold robustness score.

    Returns:
        The verdict string, ported from TradingMCP's bands.
    """
    if avg_score >= 0.8:
        return (
            "ROBUST -- strategy performs consistently in-sample and "
            "out-of-sample"
        )
    if avg_score >= 0.5:
        return "MODERATE -- some degradation out-of-sample, use with caution"
    if avg_score >= 0.2:
        return (
            "WEAK -- significant out-of-sample degradation, likely overfitted"
        )
    return "OVERFITTED -- strategy fails out-of-sample, do not trade live"


def aggregate_trades(
    returns: list[float],
    initial_capital: float,
    periods_per_year: int,
    risk_free: float = DEFAULT_RISK_FREE,
) -> dict[str, Any]:
    """Aggregates per-trade returns into the fold metrics.

    Compounds the trade returns into a final capital exactly as
    TradingMCP's trade-only metric path does, and derives the win rate, the
    close-to-close max drawdown and a per-trade Sharpe from the same
    series.

    Args:
        returns: Each trade's net return, percent, open trades forced
            closed at the slice's last close.
        initial_capital: The slice's starting capital.
        periods_per_year: Bars per year for the Sharpe annualisation.
        risk_free: The annual risk-free rate, decimal.

    Returns:
        ``total_return_pct``, ``total_trades``, ``win_rate_pct``,
        ``sharpe_ratio`` and ``max_drawdown_pct``.
    """
    if not returns:
        return {
            "total_return_pct": 0.0,
            "total_trades": 0,
            "win_rate_pct": 0.0,
            "sharpe_ratio": 0.0,
            "max_drawdown_pct": 0.0,
        }
    capital = initial_capital
    equity: list[float] = []
    for value in returns:
        capital *= 1.0 + value / 100.0
        equity.append(capital)
    total_return = (capital - initial_capital) / initial_capital * 100.0
    winners = [value for value in returns if value > 0]
    win_rate = len(winners) / len(returns) * 100.0
    peak = initial_capital
    max_dd = 0.0
    for value in equity:
        peak = max(peak, value)
        max_dd = max(max_dd, (peak - value) / peak * 100.0)
    fractions = [value / 100.0 for value in returns]
    sharpe = 0.0
    if len(fractions) > 1 and periods_per_year > 0:
        mean = statistics.fmean(fractions)
        std = statistics.stdev(fractions)
        if std > 0:
            sharpe = (mean - risk_free / periods_per_year) / std
            sharpe *= math.sqrt(periods_per_year)
    return {
        "total_return_pct": round(total_return, 2),
        "total_trades": len(returns),
        "win_rate_pct": round(win_rate, 1),
        "sharpe_ratio": round(sharpe, 2),
        "max_drawdown_pct": round(-max_dd, 2),
    }


def periods_per_year(timeframe: timeframes.Timeframe) -> int:
    """Converts a timeframe to its calendar bars per year.

    TradingMCP annualises the Sharpe with trading-day counts (252 daily);
    this derives the count from the bar length, which is display-only
    because the robustness score uses returns, not the Sharpe.

    Args:
        timeframe: The run's bar resolution.

    Returns:
        Bars per year, at least one.
    """
    duration = timeframe.duration_ms
    if duration <= 0:
        return 252
    return max(1, round(365 * 24 * 3600 * 1000 / duration))


class WalkForwardSettings(pydantic.BaseModel):
    """TradingMCP-style capital and cost knobs of a validation.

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


class WalkForwardRequest(pydantic.BaseModel):
    """One walk-forward validation of a single strategy.

    Attributes:
        instrument_id: Canonical venue:market:symbol identifier.
        timeframe: Bar resolution such as ``1d``.
        limit: Maximum closed bars, two through five thousand.
        from_ms: Optional inclusive UTC epoch millisecond lower boundary.
        to_ms: Optional exclusive UTC epoch millisecond upper boundary.
        script_id: The strategy to validate.
        n_splits: Fold count, two through ten.
        train_ratio: The train share of each fold, 0.5 through 0.9.
        inputs: Input overrides for the strategy.
        settings: Capital and cost knobs.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: models.InstrumentIdStr
    timeframe: timeframes.Timeframe
    limit: Annotated[int, pydantic.Field(ge=2, le=5000)] = 5000
    from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    to_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    script_id: models.ScriptRef
    n_splits: Annotated[int, pydantic.Field(ge=2, le=MAX_N_SPLITS)] = (
        DEFAULT_N_SPLITS
    )
    train_ratio: float = pydantic.Field(
        default=0.7, ge=MIN_TRAIN_RATIO, le=MAX_TRAIN_RATIO
    )
    inputs: dict[str, pydantic.JsonValue] = pydantic.Field(default_factory=dict)
    settings: WalkForwardSettings = pydantic.Field(
        default_factory=WalkForwardSettings
    )


class FoldResult(pydantic.BaseModel):
    """One fold's train and test windows and their robustness score.

    Attributes:
        fold: 1-based fold number.
        train_from_ms: First train bar start, epoch ms.
        train_to_ms: Last train bar start, epoch ms.
        train_candles: Train window bar count.
        train_return_pct: Train window total return, percent.
        train_trades: Train window trade count.
        train_sharpe: Train window per-trade Sharpe.
        test_from_ms: First test bar start, epoch ms.
        test_to_ms: Last test bar start, epoch ms.
        test_candles: Test window bar count.
        test_return_pct: Test window total return, percent.
        test_trades: Test window trade count.
        test_sharpe: Test window per-trade Sharpe.
        fold_robustness_score: The score, None when insufficient data.
        insufficient_data: True when the test window could not warm up.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    fold: int
    train_from_ms: int
    train_to_ms: int
    train_candles: int
    train_return_pct: float
    train_trades: int
    train_sharpe: float
    test_from_ms: int
    test_to_ms: int
    test_candles: int
    test_return_pct: float
    test_trades: int
    test_sharpe: float
    fold_robustness_score: float | None = None
    insufficient_data: bool = False


class WalkForwardResponse(pydantic.BaseModel):
    """A strategy's walk-forward validation.

    Attributes:
        instrument_id: The validated instrument.
        script_id: The validated strategy.
        timeframe: The bar resolution.
        total_candles: Bars of the full history.
        n_splits: The fold count.
        train_ratio: The train share.
        from_ms: The history's first bar start, epoch ms.
        to_ms: The history's last bar start, epoch ms.
        avg_train_return_pct: Mean train return over scored folds.
        avg_test_return_pct: Mean test return over scored folds.
        robustness_score: Mean fold robustness score.
        scored_folds: Folds that were scored.
        insufficient_data_folds: Folds excluded for lack of warmup.
        verdict: The robustness verdict band.
        caveat: What the score measures.
        oos_total_trades: Out-of-sample trade count across folds.
        oos_win_rate_pct: Out-of-sample win rate.
        oos_sharpe_ratio: Out-of-sample per-trade Sharpe.
        oos_max_drawdown_pct: Out-of-sample max drawdown, percent.
        oos_total_return_pct: Out-of-sample compounded return, percent.
        buy_and_hold_return_pct: The period's buy-and-hold return.
        initial_capital: The starting cash.
        commission_pct: The per-side commission, percent.
        slippage_pct: The per-side slippage, percent.
        folds: The per-fold results.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    script_id: str
    timeframe: str
    total_candles: int
    n_splits: int
    train_ratio: float
    from_ms: int
    to_ms: int
    avg_train_return_pct: float
    avg_test_return_pct: float
    robustness_score: float
    scored_folds: int
    insufficient_data_folds: int
    verdict: str
    caveat: str
    oos_total_trades: int
    oos_win_rate_pct: float
    oos_sharpe_ratio: float
    oos_max_drawdown_pct: float
    oos_total_return_pct: float
    buy_and_hold_return_pct: float
    initial_capital: float
    commission_pct: float
    slippage_pct: float
    folds: list[FoldResult]


class WalkForwardService:
    """Validates one strategy out-of-sample across walk-forward folds.

    The run path it reuses simulates every fold on the platform broker, so
    the folds trade exactly as the strategy's backtest would.
    """

    def __init__(self, scripts: script_service.ScriptService) -> None:
        """Connects the validation to the run path.

        Args:
            scripts: The script service that runs the strategy.
        """
        self._scripts = scripts

    async def walk_forward(
        self,
        principal: identity.Principal,
        request: WalkForwardRequest,
    ) -> dict[str, Any]:
        """Validates the strategy across folds and scores its robustness.

        Args:
            principal: Authenticated tenant owner.
            request: The instrument, range, strategy, folds and costs.

        Returns:
            The validation dict the router validates into
            ``WalkForwardResponse``.

        Raises:
            errors.ValidationFailedError: On an out-of-range fold count,
                train ratio, cost, an SMA200 strategy, or too little data.
            errors.MissingDataError: When the range has no closed bars.
        """
        short_id = request.script_id.removeprefix("plugin:classic:")
        if short_id in classic.SMA200_STRATEGIES:
            raise errors.ValidationFailedError(
                f"strategy '{request.script_id}' requires SMA200 warmup "
                f"(~{classic.SMA200_MIN_BARS} bars) which exceeds typical "
                f"walk-forward fold sizes; run it as a plain backtest "
                f"instead"
            )
        cost_error = _race.validate_costs(
            request.settings.initial_capital,
            request.settings.commission_pct,
            request.settings.slippage_pct,
        )
        if cost_error is not None:
            raise errors.ValidationFailedError(cost_error)
        if not MIN_TRAIN_RATIO <= request.train_ratio <= MAX_TRAIN_RATIO:
            raise errors.ValidationFailedError(
                f"train_ratio must be between {MIN_TRAIN_RATIO} and "
                f"{MAX_TRAIN_RATIO}"
            )
        base = models.ScriptRun(
            instrument_id=request.instrument_id,
            tf=request.timeframe,
            limit=request.limit,
            from_ms=request.from_ms,
            to_ms=request.to_ms,
            inputs=request.inputs,
            initial_equity=request.settings.initial_capital,
            commission_bps=_race.commission_bps(
                request.settings.commission_pct
            ),
            slippage_bps=_race.slippage_bps(request.settings.slippage_pct),
        )
        batch = await self._scripts.fetch(base)
        bars = script_bars.source_bars(batch, base).bars
        n_bars = len(bars)
        minimum = max(60, request.n_splits * 20)
        if n_bars < minimum:
            raise errors.MissingDataError(
                f"not enough data ({n_bars} bars) for "
                f"{request.n_splits} splits; try a longer period"
            )
        warmup = classic.WARMUP_BARS.get(short_id, 20)
        ann = periods_per_year(request.timeframe)
        capital = request.settings.initial_capital
        folds = split_folds(n_bars, request.n_splits, request.train_ratio)
        if not folds:
            raise errors.ValidationFailedError(
                "could not generate any valid folds; try a longer period "
                "or fewer splits"
            )
        fold_results: list[dict[str, Any]] = []
        all_test_returns: list[float] = []
        insufficient_folds = 0
        for fold in folds:
            start, end = fold["start"], fold["end"]
            test_start = fold["test_start"]
            train_returns = await self._slice_returns(
                principal,
                request,
                base=base,
                bars=bars,
                lo=start,
                hi=test_start,
                warmup=warmup,
            )
            test_returns = await self._slice_returns(
                principal,
                request,
                base=base,
                bars=bars,
                lo=test_start,
                hi=end,
                warmup=warmup,
            )
            insufficient = test_start < warmup
            train_metrics = aggregate_trades(train_returns, capital, ann)
            test_metrics = aggregate_trades(test_returns, capital, ann)
            all_test_returns.extend(test_returns)
            if insufficient:
                score: float | None = None
                insufficient_folds += 1
            else:
                score = fold_robustness(
                    train_metrics["total_return_pct"],
                    test_metrics["total_return_pct"],
                )
            fold_results.append(
                _fold_dict(fold, bars, train_metrics, test_metrics, score)
            )
        scored = [
            item for item in fold_results if not item["insufficient_data"]
        ]
        if not scored:
            raise errors.ValidationFailedError(
                f"every test window starts with less than the ~{warmup} "
                f"bars of history '{request.script_id}' needs to warm up; "
                f"use a longer period or fewer splits",
            )
        avg_train = statistics.fmean(
            item["train_return_pct"] for item in scored
        )
        avg_test = statistics.fmean(item["test_return_pct"] for item in scored)
        avg_robust = statistics.fmean(
            item["fold_robustness_score"] for item in scored
        )
        oos = aggregate_trades(all_test_returns, capital, ann)
        return {
            "instrument_id": request.instrument_id,
            "script_id": request.script_id,
            "timeframe": request.timeframe.value,
            "total_candles": n_bars,
            "n_splits": request.n_splits,
            "train_ratio": request.train_ratio,
            "from_ms": int(bars[0]["time_ms"]),
            "to_ms": int(bars[-1]["time_ms"]),
            "avg_train_return_pct": round(avg_train, 2),
            "avg_test_return_pct": round(avg_test, 2),
            "robustness_score": round(avg_robust, 2),
            "scored_folds": len(scored),
            "insufficient_data_folds": insufficient_folds,
            "verdict": verdict(avg_robust),
            "caveat": CAVEAT,
            "oos_total_trades": oos["total_trades"],
            "oos_win_rate_pct": oos["win_rate_pct"],
            "oos_sharpe_ratio": oos["sharpe_ratio"],
            "oos_max_drawdown_pct": oos["max_drawdown_pct"],
            "oos_total_return_pct": oos["total_return_pct"],
            "buy_and_hold_return_pct": _buy_and_hold(
                bars,
                request.settings.commission_pct,
                request.settings.slippage_pct,
            ),
            "initial_capital": capital,
            "commission_pct": request.settings.commission_pct,
            "slippage_pct": request.settings.slippage_pct,
            "folds": fold_results,
        }

    async def _slice_returns(
        self,
        principal: identity.Principal,
        request: WalkForwardRequest,
        *,
        base: models.ScriptRun,
        bars: list[dict[str, Any]],
        lo: int,
        hi: int,
        warmup: int,
    ) -> list[float]:
        """Runs one slice with warmup and returns its trade returns.

        The strategy runs on the ``warmup`` bars before the slice on history
        the slice would already have had, and only trades opened inside the
        slice count; a trade still open at the slice's last bar is forced
        closed at that close, as TradingMCP finalises open positions.

        Args:
            principal: Authenticated tenant owner.
            request: The validation request.
            base: The shared run settings.
            bars: The full history's bars, oldest first.
            lo: Inclusive start index of the slice.
            hi: Exclusive end index of the slice.
            warmup: Bars of history the strategy needs before the slice.

        Returns:
            Each opened trade's net return, percent.
        """
        warm_start = max(0, lo - warmup)
        run_request = base.model_copy(
            update={
                "from_ms": int(bars[warm_start]["time_ms"]),
                "to_ms": (int(bars[hi]["time_ms"]) if hi < len(bars) else None),
                "limit": 5000,
            }
        )
        result = await self._scripts.run(
            principal, request.script_id, run_request
        )
        slice_start = int(bars[lo]["time_ms"])
        last_close = float(bars[min(hi, len(bars)) - 1]["close"])
        returns: list[float] = []
        for trade in result.trades:
            if trade.entry_time_ms < slice_start:
                continue
            if trade.return_pct is not None:
                returns.append(float(trade.return_pct))
            elif trade.entry_price > 0:
                returns.append(
                    (last_close - trade.entry_price) / trade.entry_price * 100.0
                )
        return returns


def _fold_dict(
    fold: dict[str, int],
    bars: list[dict[str, Any]],
    train: dict[str, Any],
    test: dict[str, Any],
    score: float | None,
) -> dict[str, Any]:
    """Builds one fold's result dict from its window metrics.

    Args:
        fold: The fold's boundaries from ``split_folds``.
        bars: The full history's bars, oldest first.
        train: The train window's aggregated metrics.
        test: The test window's aggregated metrics.
        score: The robustness score, None when insufficient data.

    Returns:
        The fold dict for ``FoldResult``.
    """
    start, end = fold["start"], fold["end"]
    split = fold["split"]
    return {
        "fold": fold["fold"],
        "train_from_ms": int(bars[start]["time_ms"]),
        "train_to_ms": int(bars[start + split - 1]["time_ms"]),
        "train_candles": fold["train_candles"],
        "train_return_pct": train["total_return_pct"],
        "train_trades": train["total_trades"],
        "train_sharpe": train["sharpe_ratio"],
        "test_from_ms": int(bars[start + split]["time_ms"]),
        "test_to_ms": int(bars[end - 1]["time_ms"]),
        "test_candles": fold["test_candles"],
        "test_return_pct": test["total_return_pct"],
        "test_trades": test["total_trades"],
        "test_sharpe": test["sharpe_ratio"],
        "fold_robustness_score": score,
        "insufficient_data": score is None,
    }


def _buy_and_hold(
    bars: list[dict[str, Any]], commission_pct: float, slippage_pct: float
) -> float:
    """Computes the period's buy-and-hold return, net of one round trip.

    Args:
        bars: The full history's bars, oldest first.
        commission_pct: Commission, percent of value per side.
        slippage_pct: Slippage, percent of price per side.

    Returns:
        The buy-and-hold return, percent.
    """
    if len(bars) < 2:
        return 0.0
    gross = (
        (float(bars[-1]["close"]) - float(bars[0]["close"]))
        / float(bars[0]["close"])
        * 100.0
    )
    return round(gross - (commission_pct + slippage_pct) * 2, 2)


def build_router(
    service: WalkForwardService,
    get_principal: Callable[..., identity.Principal],
) -> fastapi.APIRouter:
    """Builds the walk-forward validation route.

    Args:
        service: The walk-forward service.
        get_principal: Bearer-token authentication dependency.

    Returns:
        Router serving ``POST /v1/backtests/walk-forward``.
    """
    router = fastapi.APIRouter(prefix="/v1/backtests", tags=["backtests"])
    owner = Annotated[identity.Principal, fastapi.Depends(get_principal)]

    @router.post("/walk-forward")
    async def walk_forward(
        body: WalkForwardRequest, principal: owner
    ) -> WalkForwardResponse:
        """Validates one strategy out-of-sample across folds.

        Args:
            body: The instrument, range, strategy, folds and costs.
            principal: Authenticated tenant owner.

        Returns:
            The fold results and the robustness verdict.

        Raises:
            errors.JosephError: On bad folds, an SMA200 strategy or too
                little data.
        """
        payload = await service.walk_forward(principal, body)
        return WalkForwardResponse.model_validate(payload)

    return router
