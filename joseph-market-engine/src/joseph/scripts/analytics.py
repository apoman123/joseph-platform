# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The metrics contract seam for backtest analytics (Phase Q3).

The platform's compare and run surfaces emit one *metrics contract
bundle* per strategy run: a versioned JSON document with ``meta``,
``categories``, ``metrics`` and ``series`` sections, frozen here as
pydantic models so every endpoint validates against one schema. The
bundle is the seam between the platform and the metrics engine:

* ``MetricsProvider`` is the interface a metrics engine implements.
* ``FixtureMetricsProvider`` is the interim, fixture-backed provider
  that serves committed contract fixtures until the Rust metrics crate
  (``joseph_backtest_analytics``) lands. The Q6 integration swaps it
  at the single wiring point
  ``joseph.bootstrap.create_application(analytics_provider=...)``;
  no other code changes.
* ``input_from_result`` builds a provider request from a finished
  ``ScriptResult``, so a real provider receives the run's equity
  curve, the benchmark's aligned closes and the headline metadata.

Benchmark-relative metrics (``BENCHMARK_METRICS``) are always present
but ``null`` when a run names no benchmark: a missing benchmark never
fails a run and never drops keys.

Metric *values* in the fixtures are golden-measurement placeholders;
the Rust provider computes them from the series. The repository never
imports the measurement tooling; the fixtures are data only.
"""

from __future__ import annotations

import datetime
import math
from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any
from typing import Literal
from typing import Protocol
from typing import TypeAlias

import pydantic

from joseph.domain import instruments
from joseph.domain import sessions

if TYPE_CHECKING:
    from joseph.domain import timeframes
    from joseph.scripts import models

Point: TypeAlias = tuple[int, float]
"""One series sample: UTC epoch milliseconds and a finite value."""

SECONDS_PER_YEAR: int = 365 * 24 * 60 * 60
"""A calendar year of seconds; the engine trades around the clock."""

SCHEMA_VERSION: int = 1
"""The metrics contract version this module freezes."""

BENCHMARK_METRICS: frozenset[str] = frozenset(
    {
        "alpha",
        "beta",
        "information_ratio",
        "r_squared",
        "treynor_ratio",
    }
)
"""The metric keys that need a benchmark; null without one."""

DEFAULT_FIXTURE: str = "daily_2y"
"""The fixture ``FixtureMetricsProvider`` serves without a benchmark."""

BENCHMARK_FIXTURE: str = "daily_2y_with_bench"
"""The fixture ``FixtureMetricsProvider`` serves with a benchmark."""


class MetricSpec:
    """How one metric key renders and groups in a tearsheet.

    Attributes:
        fmt: Value formatting: ``pct``, ``ratio``, ``days``,
            ``currency`` or ``count``.
        category: The category key this metric belongs to.
        higher_better: Whether higher values are better; None marks a
            descriptive metric that is neither good nor bad by size.
        label: Display label.
        description: One-sentence explanation shown under the label.
    """

    __slots__ = ("category", "description", "fmt", "higher_better", "label")

    def __init__(
        self,
        fmt: str,
        category: str,
        higher_better: bool | None,
        label: str,
        description: str,
    ) -> None:
        """Records one metric's contract metadata.

        Args:
            fmt: Value formatting kind.
            category: Category key.
            higher_better: Direction flag, or None when descriptive.
            label: Display label.
            description: One-sentence explanation.
        """
        self.fmt = fmt
        self.category = category
        self.higher_better = higher_better
        self.label = label
        self.description = description


CATEGORIES: tuple[tuple[str, str, int], ...] = (
    ("returns", "Returns", 1),
    ("win_loss", "Win/Loss", 2),
    ("volatility", "Volatility", 3),
    ("risk_adjusted", "Risk-Adjusted", 4),
    ("probabilistic", "Probabilistic", 5),
    ("tail_risk", "Tail Risk", 6),
    ("distribution_shape", "Distribution Shape", 7),
    ("benchmark_relative", "Benchmark Relative", 8),
    ("drawdown", "Drawdown", 9),
    ("montecarlo", "Monte Carlo", 10),
)
"""The frozen category set: ``(key, label, order)`` per category."""

METRIC_SPECS: dict[str, MetricSpec] = {
    # Returns.
    "comp": MetricSpec(
        "pct",
        "returns",
        True,
        "Cumulative Return",
        "Total compounded return over the period.",
    ),
    "cagr": MetricSpec(
        "pct",
        "returns",
        True,
        "CAGR",
        "Compound annual growth rate of equity.",
    ),
    "expected_return": MetricSpec(
        "pct",
        "returns",
        True,
        "Expected Return",
        "Mean return per bar.",
    ),
    "geometric_mean": MetricSpec(
        "pct",
        "returns",
        True,
        "Geometric Mean",
        "Geometric mean of per-bar returns.",
    ),
    "avg_return": MetricSpec(
        "pct",
        "returns",
        True,
        "Average Return",
        "Arithmetic mean of per-bar returns.",
    ),
    "best": MetricSpec(
        "pct",
        "returns",
        None,
        "Best Bar",
        "Best single-bar return.",
    ),
    "worst": MetricSpec(
        "pct",
        "returns",
        None,
        "Worst Bar",
        "Worst single-bar return.",
    ),
    "monthly_returns": MetricSpec(
        "pct",
        "returns",
        None,
        "Monthly Returns",
        "Calendar-month compounded returns; the series carries them.",
    ),
    # Win/loss.
    "win_rate": MetricSpec(
        "pct",
        "win_loss",
        True,
        "Win Rate",
        "Share of bars with positive returns.",
    ),
    "avg_win": MetricSpec(
        "pct",
        "win_loss",
        True,
        "Average Win",
        "Mean return of winning bars.",
    ),
    "avg_loss": MetricSpec(
        "pct",
        "win_loss",
        True,
        "Average Loss",
        "Mean return of losing bars; negative.",
    ),
    "consecutive_wins": MetricSpec(
        "count",
        "win_loss",
        True,
        "Consecutive Wins",
        "Longest run of consecutive winning bars.",
    ),
    "consecutive_losses": MetricSpec(
        "count",
        "win_loss",
        False,
        "Consecutive Losses",
        "Longest run of consecutive losing bars.",
    ),
    "payoff_ratio": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "Payoff Ratio",
        "Average win over the average loss magnitude.",
    ),
    "win_loss_ratio": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "Win/Loss Ratio",
        "Average win over the average loss magnitude.",
    ),
    "profit_ratio": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "Profit Ratio",
        "Profit ratio combining win rate and payoff.",
    ),
    "profit_factor": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "Profit Factor",
        "Gross profit divided by gross loss.",
    ),
    "cpc_index": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "CPC Index",
        "Compounded profit per contract index.",
    ),
    "common_sense_ratio": MetricSpec(
        "ratio",
        "win_loss",
        True,
        "Common Sense Ratio",
        "Common sense ratio of gains to losses.",
    ),
    "outlier_win_ratio": MetricSpec(
        "ratio",
        "win_loss",
        None,
        "Outlier Win Ratio",
        "Share of total profit earned by outlier wins.",
    ),
    "outlier_loss_ratio": MetricSpec(
        "ratio",
        "win_loss",
        False,
        "Outlier Loss Ratio",
        "Share of total loss caused by outlier losses.",
    ),
    "kelly_criterion": MetricSpec(
        "pct",
        "win_loss",
        None,
        "Kelly Criterion",
        "Full-Kelly bet fraction implied by win rate and payoff.",
    ),
    # Volatility.
    "volatility": MetricSpec(
        "pct",
        "volatility",
        False,
        "Volatility",
        "Annualized standard deviation of per-bar returns.",
    ),
    "rolling_volatility": MetricSpec(
        "pct",
        "volatility",
        False,
        "Rolling Volatility",
        "Rolling-window volatility; a phase-2 series, null until then.",
    ),
    "implied_volatility": MetricSpec(
        "pct",
        "volatility",
        False,
        "Implied Volatility",
        "Volatility implied by the return series.",
    ),
    "exposure": MetricSpec(
        "pct",
        "volatility",
        None,
        "Exposure",
        "Share of bars with a non-zero position.",
    ),
    # Risk-adjusted.
    "sharpe": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Sharpe Ratio",
        "Excess return per unit of volatility, annualized.",
    ),
    "smart_sharpe": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Smart Sharpe",
        "Sharpe ratio with autocorrelation-adjusted volatility.",
    ),
    "sortino": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Sortino Ratio",
        "Excess return per unit of downside deviation, annualized.",
    ),
    "smart_sortino": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Smart Sortino",
        "Sortino ratio with autocorrelation-adjusted downside.",
    ),
    "adjusted_sortino": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Adjusted Sortino",
        "Sortino ratio with bias-corrected estimation.",
    ),
    "omega": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Omega Ratio",
        "Probability-weighted gain-to-loss ratio above a threshold.",
    ),
    "gain_to_pain_ratio": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Gain to Pain",
        "Cumulative return divided by the sum of drawdowns.",
    ),
    "rar": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "RAR",
        "Recovery-adjusted return ratio.",
    ),
    "calmar": MetricSpec(
        "ratio",
        "risk_adjusted",
        True,
        "Calmar Ratio",
        "CAGR divided by the maximum drawdown.",
    ),
    "serenity_index": MetricSpec(
        "ratio",
        "risk_adjusted",
        None,
        "Serenity Index",
        "Composite stability index of the return series.",
    ),
    "autocorr_penalty": MetricSpec(
        "ratio",
        "risk_adjusted",
        False,
        "Autocorrelation Penalty",
        "Sharpe penalty for return autocorrelation.",
    ),
    # Probabilistic.
    "probabilistic_sharpe_ratio": MetricSpec(
        "ratio",
        "probabilistic",
        True,
        "Probabilistic Sharpe",
        "Probability that the true Sharpe ratio exceeds zero.",
    ),
    "probabilistic_sortino_ratio": MetricSpec(
        "ratio",
        "probabilistic",
        True,
        "Probabilistic Sortino",
        "Probabilistic Sharpe applied to the Sortino ratio.",
    ),
    # Tail risk.
    "value_at_risk": MetricSpec(
        "pct",
        "tail_risk",
        True,
        "Value at Risk",
        "Historical value at risk at the five percent level.",
    ),
    "conditional_value_at_risk": MetricSpec(
        "pct",
        "tail_risk",
        True,
        "Conditional VaR",
        "Expected loss beyond the value-at-risk threshold.",
    ),
    "expected_shortfall": MetricSpec(
        "pct",
        "tail_risk",
        True,
        "Expected Shortfall",
        "Mean loss beyond the value-at-risk threshold.",
    ),
    "tail_ratio": MetricSpec(
        "ratio",
        "tail_risk",
        None,
        "Tail Ratio",
        "Ratio of the upper to the lower tail quantiles.",
    ),
    "risk_of_ruin": MetricSpec(
        "pct",
        "tail_risk",
        False,
        "Risk of Ruin",
        "Probability of losing the entire account.",
    ),
    # Distribution shape.
    "skew": MetricSpec(
        "ratio",
        "distribution_shape",
        None,
        "Skewness",
        "Asymmetry of the return distribution.",
    ),
    "kurtosis": MetricSpec(
        "ratio",
        "distribution_shape",
        None,
        "Kurtosis",
        "Tail heaviness of the return distribution.",
    ),
    # Benchmark relative; null without a benchmark.
    "alpha": MetricSpec(
        "pct",
        "benchmark_relative",
        True,
        "Alpha",
        "Benchmark-adjusted excess return.",
    ),
    "beta": MetricSpec(
        "ratio",
        "benchmark_relative",
        None,
        "Beta",
        "Sensitivity to benchmark moves.",
    ),
    "information_ratio": MetricSpec(
        "ratio",
        "benchmark_relative",
        True,
        "Information Ratio",
        "Active return divided by tracking error.",
    ),
    "r_squared": MetricSpec(
        "ratio",
        "benchmark_relative",
        None,
        "R Squared",
        "Share of variance explained by the benchmark.",
    ),
    "treynor_ratio": MetricSpec(
        "ratio",
        "benchmark_relative",
        True,
        "Treynor Ratio",
        "Excess return per unit of benchmark beta.",
    ),
    # Drawdown.
    "max_drawdown": MetricSpec(
        "pct",
        "drawdown",
        True,
        "Max Drawdown",
        "Largest peak-to-trough equity decline.",
    ),
    "drawdown_details": MetricSpec(
        "count",
        "drawdown",
        None,
        "Drawdown Details",
        "Drawdown segment details; carried by the measurement "
        "fixtures, null in the contract bundle.",
    ),
    "ulcer_index": MetricSpec(
        "ratio",
        "drawdown",
        False,
        "Ulcer Index",
        "Root-mean-square of drawdown depth over time.",
    ),
    "ulcer_performance_index": MetricSpec(
        "ratio",
        "drawdown",
        None,
        "Ulcer Performance Index",
        "Performance index relative to the ulcer measure.",
    ),
    "recovery_factor": MetricSpec(
        "ratio",
        "drawdown",
        True,
        "Recovery Factor",
        "Net return divided by the maximum drawdown.",
    ),
}
"""Every contract metric key and how it renders.

The Monte Carlo category exists for phase-2 metrics; it has no keys
yet. ``rolling_volatility``, ``drawdown_details`` and
``monthly_returns`` are placeholders: their values come from the
series section or a later phase, so the bundle carries them as null.
"""


class AnalyticsMeta(pydantic.BaseModel):
    """The bundle's run header.

    Attributes:
        symbol: The instrument's canonical identifier.
        strategy_id: The script that ran.
        bars: Bars the run evaluated.
        bar_seconds: One bar's length in seconds.
        periods_per_year: Bars per year the provider annualizes by.
        benchmark_symbol: The benchmark, or None without one.
        start: First bar's UTC date, ``YYYY-MM-DD``; empty when unknown.
        end: Last bar's UTC date, ``YYYY-MM-DD``; empty when unknown.
        currency: The account currency code.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    symbol: str
    strategy_id: str
    bars: int = pydantic.Field(ge=0)
    bar_seconds: int = pydantic.Field(gt=0)
    periods_per_year: int = pydantic.Field(gt=0)
    benchmark_symbol: str | None = None
    start: str
    end: str
    currency: str


class AnalyticsCategory(pydantic.BaseModel):
    """One metrics grouping.

    Attributes:
        key: Stable category key.
        label: Display label.
        order: One-based display order.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    key: str
    label: str
    order: int = pydantic.Field(ge=1)


class AnalyticsMetric(pydantic.BaseModel):
    """One scalar metric and how it renders.

    Attributes:
        value: The measurement; null when undefined or benchmark-gated.
        fmt: Value formatting kind.
        category: The category key this metric belongs to.
        higher_better: Direction flag, or None when descriptive.
        label: Display label.
        description: One-sentence explanation.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    value: float | None = None
    fmt: Literal["pct", "ratio", "days", "currency", "count"]
    category: str
    higher_better: bool | None = None
    label: str
    description: str


class AnalyticsSeries(pydantic.BaseModel):
    """The bundle's chart series; points are ``(time_ms, value)``.

    Attributes:
        equity: Strategy equity over the run.
        benchmark_equity: The benchmark over the run; None without one.
        drawdown: Equity drawdown as a negative fraction per point.
        monthly_returns: Calendar-month compounded returns, by month.
        rolling_sharpe: Rolling-window Sharpe ratio, annualized.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    equity: list[Point]
    benchmark_equity: list[Point] | None = None
    drawdown: list[Point]
    monthly_returns: dict[str, float]
    rolling_sharpe: list[Point]


class MetricsBundle(pydantic.BaseModel):
    """One run's metrics contract bundle (the frozen JSON contract).

    Attributes:
        schema_version: The contract version; currently 1.
        meta: The run header.
        categories: The category set, in display order.
        metrics: Every contract metric key, present even when null.
        series: The chart series.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    schema_version: int = pydantic.Field(ge=1)
    meta: AnalyticsMeta
    categories: list[AnalyticsCategory]
    metrics: dict[str, AnalyticsMetric]
    series: AnalyticsSeries


class TearsheetExport(pydantic.BaseModel):
    """The JSON envelope around a rendered tearsheet (MCP-safe).

    Attributes:
        filename: The suggested download filename.
        content_type: The document's media type.
        size_bytes: The document's UTF-8 byte length.
        html: The rendered document.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    filename: str
    content_type: str
    size_bytes: int = pydantic.Field(ge=0)
    html: str


class AnalyticsInput(pydantic.BaseModel):
    """What a metrics provider receives for one finished run.

    A real provider computes metrics from ``equity`` and
    ``benchmark_equity``; the interim fixture provider serves committed
    fixtures and overrides ``meta`` from these fields.

    Attributes:
        symbol: The instrument's canonical identifier.
        strategy_id: The script that ran.
        bars: Bars the run evaluated.
        bar_seconds: One bar's length in seconds.
        periods_per_year: Bars per year to annualize by.
        start: First bar's UTC date; empty when unknown.
        end: Last bar's UTC date; empty when unknown.
        currency: The account currency code.
        benchmark_symbol: The benchmark, or None without one.
        equity: The run's equity curve, ``(time_ms, value)`` pairs.
        benchmark_equity: The benchmark aligned to the equity curve.
        rf: The risk-free rate per bar used by the metrics.
        fixture: An explicit fixture name; None selects by benchmark.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    symbol: str = ""
    strategy_id: str = ""
    bars: int = pydantic.Field(default=0, ge=0)
    bar_seconds: int = 0
    periods_per_year: int = 0
    start: str = ""
    end: str = ""
    currency: str = "USD"
    benchmark_symbol: str | None = None
    equity: list[Point] = pydantic.Field(default_factory=list)
    benchmark_equity: list[Point] = pydantic.Field(default_factory=list)
    rf: float = 0.0
    fixture: str | None = None


class MetricsProvider(Protocol):
    """The seam between a finished run and the metrics contract."""

    def bundle(self, request: AnalyticsInput) -> MetricsBundle:
        """Returns the contract bundle for one finished run.

        Args:
            request: The run's equity curve, benchmark and metadata.

        Returns:
            A bundle that validates against ``MetricsBundle``.
        """
        ...


class FixtureMetricsProvider:
    """The interim, fixture-backed metrics provider.

    Serves committed contract fixtures until the Rust metrics crate
    lands: it selects a fixture by benchmark presence (or an explicit
    name), overrides ``meta`` from the request, replaces the equity and
    benchmark series with the run's own data, and enforces the
    benchmark-null rule on ``BENCHMARK_METRICS``. Metric *values*,
    ``monthly_returns`` and ``rolling_sharpe`` stay fixture values;
    the Rust provider (Q6) computes them from the series.
    """

    def __init__(
        self,
        bundles: Mapping[str, MetricsBundle],
        *,
        default: str = DEFAULT_FIXTURE,
        benchmark: str = BENCHMARK_FIXTURE,
    ) -> None:
        """Validates the fixture set at wiring time.

        Args:
            bundles: Every committed fixture bundle, by name.
            default: The fixture served without a benchmark.
            benchmark: The fixture served with a benchmark.

        Raises:
            ValueError: If either selected fixture name is missing.
        """
        missing = sorted(
            {name for name in (default, benchmark) if name not in bundles}
        )
        if missing:
            raise ValueError(
                f"analytics fixtures are missing: {', '.join(missing)}"
            )
        self._bundles = dict(bundles)
        self._default = default
        self._benchmark = benchmark

    def bundle(self, request: AnalyticsInput) -> MetricsBundle:
        """Returns the fixture bundle for one request.

        Args:
            request: The run's equity curve, benchmark and metadata.

        Returns:
            A deep copy of the selected fixture, with ``meta`` from the
            request, the request's series where present, and the
            benchmark-null rule applied.

        Raises:
            ValueError: If the request names an unknown fixture.
        """
        name = request.fixture or (
            self._benchmark if request.benchmark_symbol else self._default
        )
        template = self._bundles.get(name)
        if template is None:
            raise ValueError(f"unknown analytics fixture {name!r}")
        bundle = template.model_copy(deep=True)
        bundle.meta = _meta_for(bundle.meta, request)
        _apply_series(bundle.series, request)
        if not request.benchmark_symbol:
            for key in BENCHMARK_METRICS:
                metric = bundle.metrics.get(key)
                if metric is not None:
                    metric.value = None
        return bundle


def drawdown_series(points: list[Point]) -> list[Point]:
    """Derives the underwater curve of an equity series.

    Each point becomes ``equity / peak - 1`` (a non-positive fraction)
    at the same timestamp; the peak is the running maximum. Pure chart
    data, not a metric: the contract's drawdown metric stays the
    provider's to compute.

    Args:
        points: Equity ``(time_ms, value)`` pairs, oldest first.

    Returns:
        One ``(time_ms, fraction)`` pair per input point.
    """
    out: list[Point] = []
    peak = 0.0
    for time_ms, value in points:
        peak = max(peak, value)
        out.append((time_ms, value / peak - 1.0 if peak > 0.0 else 0.0))
    return out


def calendar_periods_per_year(
    instrument_id: str, tf: timeframes.Timeframe, end_ms: int
) -> int | None:
    """Returns the annual bar count on the instrument's session calendar.

    Continuous (24/7 crypto) venues annualize over 365 calendar days;
    exchange-listed instruments follow their session calendar (XTAI for
    TWSE, XNYS for the US), so a TWSE daily run annualizes over its
    trading sessions rather than a flat 365.

    Args:
        instrument_id: Canonical ``venue:market:symbol`` identifier.
        tf: The run's chart timeframe.
        end_ms: Exclusive window end in UTC epoch milliseconds; the
            year window is ``[end_ms - 365 days, end_ms)``.

    Returns:
        The positive bar count, or None when the calendar cannot
        answer so the caller keeps the 365-day convention.
    """
    try:
        instrument = instruments.InstrumentId.parse(instrument_id)
    except ValueError:
        return None
    try:
        calendar = sessions.for_instrument(instrument)
        bars = calendar.bars_between(
            tf, end_ms - SECONDS_PER_YEAR * 1000, end_ms
        )
    except (ValueError, KeyError):
        return None
    return bars if bars > 0 else None


def input_from_result(
    result: models.ScriptResult,
    *,
    script_id: str,
    instrument_id: str,
    tf_seconds: int,
    bars_count: int,
    benchmark: Mapping[str, Any] | None,
    periods_per_year: int | None = None,
) -> AnalyticsInput:
    """Builds a provider request from a finished strategy run.

    The equity curve feeds ``equity``; the aligned benchmark closes
    pair with the curve's timestamps. ``periods_per_year`` follows the
    instrument's session calendar when the caller supplies it,
    else the 24/7 convention (365 days); the currency defaults to ``USD`` until
    the run carries one, and ``rf`` is zero until it carries a rate.

    Args:
        result: The run's result; only ``equity_curve`` is read.
        script_id: The script that ran.
        instrument_id: The run's instrument.
        tf_seconds: One bar's length in seconds.
        bars_count: Bars the run evaluated.
        benchmark: The aligned benchmark context, or None.
        periods_per_year: Calendar-aware bars per year from
            ``calendar_periods_per_year``; None keeps the 365-day
            convention.

    Returns:
        The provider request for this run.
    """
    equity: list[Point] = [
        (point.time_ms, float(point.value))
        for point in result.equity_curve
        if point.value is not None
    ]
    start = _iso_date(equity[0][0]) if equity else ""
    end = _iso_date(equity[-1][0]) if equity else ""
    benchmark_symbol = (
        str(benchmark["instrument"]) if benchmark is not None else None
    )
    closes: list[float] = (
        [float(close) for close in benchmark["closes"]]
        if benchmark is not None
        else []
    )
    benchmark_equity: list[Point] = [
        (time_ms, close)
        for (time_ms, _), close in zip(equity, closes, strict=False)
    ]
    return AnalyticsInput(
        symbol=instrument_id,
        strategy_id=script_id,
        bars=bars_count,
        bar_seconds=tf_seconds,
        periods_per_year=(
            periods_per_year
            if periods_per_year is not None
            else (SECONDS_PER_YEAR // tf_seconds if tf_seconds > 0 else 0)
        ),
        start=start,
        end=end,
        benchmark_symbol=benchmark_symbol,
        equity=equity,
        benchmark_equity=benchmark_equity,
    )


def _meta_for(
    template: AnalyticsMeta, request: AnalyticsInput
) -> AnalyticsMeta:
    """Merges the request's headline fields over a fixture's meta.

    Args:
        template: The fixture bundle's meta.
        request: The run's metadata; empty fields keep the template's.

    Returns:
        The meta the served bundle carries.
    """
    return AnalyticsMeta(
        symbol=request.symbol or template.symbol,
        strategy_id=request.strategy_id or template.strategy_id,
        bars=request.bars or template.bars,
        bar_seconds=request.bar_seconds or template.bar_seconds,
        periods_per_year=(
            request.periods_per_year or template.periods_per_year
        ),
        benchmark_symbol=request.benchmark_symbol,
        start=request.start or template.start,
        end=request.end or template.end,
        currency=request.currency or template.currency,
    )


def _apply_series(series: AnalyticsSeries, request: AnalyticsInput) -> None:
    """Puts the run's own series into a fixture bundle, in place.

    The equity and benchmark curves come from the request when
    present; the drawdown is derived from the request's equity. The
    fixture's ``monthly_returns`` and ``rolling_sharpe`` stay until a
    real provider computes them.

    Args:
        series: The bundle's series section; mutated in place.
        request: The run's series data.
    """
    if request.equity:
        series.equity = list(request.equity)
        series.drawdown = drawdown_series(list(request.equity))
    series.benchmark_equity = (
        list(request.benchmark_equity) if request.benchmark_symbol else None
    )


def _iso_date(time_ms: int) -> str:
    """Formats epoch milliseconds as a UTC ``YYYY-MM-DD`` date.

    Args:
        time_ms: UTC epoch milliseconds.

    Returns:
        The date string.
    """
    moment = datetime.datetime.fromtimestamp(time_ms / 1000, tz=datetime.UTC)
    return moment.strftime("%Y-%m-%d")


def finite(value: float | None) -> bool:
    """Reports whether a metric value is finite or null.

    Args:
        value: The metric value; None counts as finite (absent).

    Returns:
        True when the value is None or a finite number.
    """
    return value is None or math.isfinite(value)
