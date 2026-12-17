# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the metrics contract seam (``joseph.scripts.analytics``)."""

from __future__ import annotations

import json
import math
import pathlib
import types
from typing import cast

import pytest

from joseph.domain import timeframes
from joseph.scripts import analytics
from joseph.scripts import models

FIXTURE_DIR = (
    pathlib.Path(__file__).resolve().parents[2] / "fixtures" / "analytics"
)
NAMES = ("daily_2y", "daily_2y_with_bench", "intraday_5m", "zero_heavy")

DAY_MS = 86_400_000


@pytest.fixture(scope="module")
def bundles() -> dict[str, analytics.MetricsBundle]:
    """Loads every committed contract fixture.

    Returns:
        The fixture bundles, by name.
    """
    return {
        name: analytics.MetricsBundle.model_validate(
            json.loads((FIXTURE_DIR / f"{name}.json").read_text())
        )
        for name in NAMES
    }


def test_fixtures_validate(bundles: dict[str, analytics.MetricsBundle]) -> None:
    """Every fixture round-trips through the contract schema."""
    for name, bundle in bundles.items():
        assert bundle.schema_version == analytics.SCHEMA_VERSION, name
        again = analytics.MetricsBundle.model_validate(
            json.loads(bundle.model_dump_json())
        )
        assert again == bundle, name


def test_fixture_metric_keys_match_specs(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """Each fixture carries exactly the contract's metric keys."""
    for name, bundle in bundles.items():
        assert set(bundle.metrics) == set(analytics.METRIC_SPECS), name


def test_specs_are_consistent() -> None:
    """Every spec's format, category and direction are legal."""
    categories = {key for key, _, _ in analytics.CATEGORIES}
    formats = {"pct", "ratio", "days", "currency", "count"}
    for key, spec in analytics.METRIC_SPECS.items():
        assert spec.fmt in formats, key
        assert spec.category in categories, key
        assert spec.higher_better in (True, False, None), key
        assert spec.label and spec.description, key
    assert set(analytics.METRIC_SPECS) >= analytics.BENCHMARK_METRICS
    for key in analytics.BENCHMARK_METRICS:
        assert analytics.METRIC_SPECS[key].category == ("benchmark_relative"), (
            key
        )


def test_categories_are_ordered() -> None:
    """The category set is the frozen, ordered ten."""
    orders = [order for _, _, order in analytics.CATEGORIES]
    assert orders == sorted(orders)
    assert len(set(orders)) == len(orders)
    assert len(analytics.CATEGORIES) == 10


def test_provider_without_benchmark_nulls(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """A benchmark-less request nulls the five benchmark metrics."""
    provider = analytics.FixtureMetricsProvider(bundles)
    bundle = provider.bundle(analytics.AnalyticsInput(symbol="X:Y", bars=2))
    for key in analytics.BENCHMARK_METRICS:
        assert bundle.metrics[key].value is None, key
    assert bundle.series.benchmark_equity is None
    assert bundle.meta.benchmark_symbol is None
    assert bundle.metrics["sharpe"].value is not None


def test_provider_with_benchmark_populates(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """A benchmarked request keeps the fixture's benchmark values."""
    provider = analytics.FixtureMetricsProvider(bundles)
    request = analytics.AnalyticsInput(
        symbol="X:Y",
        bars=2,
        benchmark_symbol="B:Y",
        benchmark_equity=[(0, 1.0), (DAY_MS, 2.0)],
    )
    bundle = provider.bundle(request)
    for key in analytics.BENCHMARK_METRICS:
        assert bundle.metrics[key].value is not None, key
    assert bundle.meta.benchmark_symbol == "B:Y"
    assert bundle.series.benchmark_equity == [(0, 1.0), (DAY_MS, 2.0)]


def test_provider_meta_override(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """The served meta reflects the request, not the fixture."""
    provider = analytics.FixtureMetricsProvider(bundles)
    request = analytics.AnalyticsInput(
        symbol="mock:perp:BTCUSD",
        strategy_id="cross",
        bars=120,
        bar_seconds=300,
        periods_per_year=105120,
        start="2026-12-01",
        end="2026-12-10",
    )
    meta = provider.bundle(request).meta
    assert meta.symbol == "mock:perp:BTCUSD"
    assert meta.strategy_id == "cross"
    assert meta.bars == 120
    assert meta.bar_seconds == 300
    assert meta.periods_per_year == 105120
    assert meta.start == "2026-12-01"
    assert meta.end == "2026-12-10"


def test_provider_series_replacement(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """The request's equity replaces the fixture's; drawdown follows."""
    provider = analytics.FixtureMetricsProvider(bundles)
    equity = [(0, 100.0), (DAY_MS, 110.0), (2 * DAY_MS, 99.0)]
    bundle = provider.bundle(
        analytics.AnalyticsInput(symbol="X:Y", equity=equity)
    )
    assert bundle.series.equity == equity
    assert bundle.series.drawdown[0][1] == pytest.approx(0.0)
    assert bundle.series.drawdown[2][1] == pytest.approx(99.0 / 110.0 - 1.0)


def test_provider_explicit_fixture(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """An explicit fixture name selects that bundle."""
    provider = analytics.FixtureMetricsProvider(bundles)
    bundle = provider.bundle(
        analytics.AnalyticsInput(symbol="X:Y", fixture="zero_heavy")
    )
    assert bundle.meta.strategy_id == "fixture:zero_heavy"


def test_provider_unknown_fixture_raises(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """An unknown fixture name is a loud wiring error."""
    provider = analytics.FixtureMetricsProvider(bundles)
    with pytest.raises(ValueError, match="unknown analytics fixture"):
        provider.bundle(analytics.AnalyticsInput(fixture="nope"))


def test_provider_init_missing_fixture() -> None:
    """A missing default or benchmark fixture fails at wiring time."""
    with pytest.raises(ValueError, match="missing"):
        analytics.FixtureMetricsProvider({}, default="daily_2y")


def test_provider_never_raises_without_benchmark(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """A minimal, benchmark-less request still yields a valid bundle."""
    provider = analytics.FixtureMetricsProvider(bundles)
    bundle = provider.bundle(analytics.AnalyticsInput())
    assert (
        analytics.MetricsBundle.model_validate(bundle.model_dump(mode="json"))
        == bundle
    )


def test_input_from_result() -> None:
    """The builder maps a result, timeframe and benchmark onto inputs."""
    result = types.SimpleNamespace(
        equity_curve=[
            models.PlotPoint(time_ms=1_704_067_200_000, value=100.0),
            models.PlotPoint(time_ms=1_704_153_600_000, value=101.0),
        ]
    )
    request = analytics.input_from_result(
        cast(models.ScriptResult, result),
        script_id="cross",
        instrument_id="mock:perp:BTCUSD",
        tf_seconds=86400,
        bars_count=2,
        benchmark={
            "instrument": "mock:perp:ETHUSD",
            "closes": [3000.0, 3030.0],
        },
    )
    assert request.symbol == "mock:perp:BTCUSD"
    assert request.strategy_id == "cross"
    assert request.bars == 2
    assert request.bar_seconds == 86400
    assert request.periods_per_year == 365
    assert request.start == "2024-01-01"
    assert request.end == "2024-01-02"
    assert request.benchmark_symbol == "mock:perp:ETHUSD"
    assert request.benchmark_equity == [
        (1_704_067_200_000, 3000.0),
        (1_704_153_600_000, 3030.0),
    ]
    assert request.equity == [
        (1_704_067_200_000, 100.0),
        (1_704_153_600_000, 101.0),
    ]


def test_input_from_result_without_benchmark() -> None:
    """No benchmark context leaves the benchmark fields empty."""
    result = types.SimpleNamespace(
        equity_curve=[models.PlotPoint(time_ms=0, value=1.0)]
    )
    request = analytics.input_from_result(
        cast(models.ScriptResult, result),
        script_id="s",
        instrument_id="X:Y",
        tf_seconds=300,
        bars_count=1,
        benchmark=None,
    )
    assert request.benchmark_symbol is None
    assert request.benchmark_equity == []
    assert request.periods_per_year == 105120


def test_input_skips_none_equity() -> None:
    """Warm-up (None) equity points never reach the provider."""
    result = types.SimpleNamespace(
        equity_curve=[
            models.PlotPoint(time_ms=0, value=None),
            models.PlotPoint(time_ms=DAY_MS, value=2.0),
        ]
    )
    request = analytics.input_from_result(
        cast(models.ScriptResult, result),
        script_id="s",
        instrument_id="X:Y",
        tf_seconds=86400,
        bars_count=2,
        benchmark=None,
    )
    assert request.equity == [(DAY_MS, 2.0)]


def test_drawdown_series() -> None:
    """The underwater curve is equity over running peak minus one."""
    points = [(0, 100.0), (1, 80.0), (2, 120.0), (3, 90.0)]
    out = analytics.drawdown_series(points)
    assert [time_ms for time_ms, _ in out] == [0, 1, 2, 3]
    assert [value for _, value in out] == pytest.approx([0.0, -0.2, 0.0, -0.25])


def test_fixture_series_downsampled(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """No fixture series exceeds the 2000-point chart ceiling."""
    for name, bundle in bundles.items():
        series = bundle.series
        lengths = [
            len(series.equity),
            len(series.drawdown),
            len(series.rolling_sharpe),
        ]
        if series.benchmark_equity is not None:
            lengths.append(len(series.benchmark_equity))
        assert max(lengths) <= 2000, name


def test_fixture_values_finite(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """Every fixture metric value is finite or null."""
    for name, bundle in bundles.items():
        for key, metric in bundle.metrics.items():
            assert metric.value is None or math.isfinite(metric.value), (
                name,
                key,
            )


def test_finite_helper() -> None:
    """The finiteness helper treats null as acceptable."""
    assert analytics.finite(None)
    assert analytics.finite(1.5)
    assert not analytics.finite(math.nan)
    assert not analytics.finite(math.inf)


def test_calendar_ppy_continuous_crypto() -> None:
    """Continuous venues annualize over flat 365 calendar days."""
    end = 1_765_000_000_000
    daily = analytics.calendar_periods_per_year(
        "binance:perp:BTCUSDT", timeframes.parse("1d"), end
    )
    assert daily == 365
    intraday = analytics.calendar_periods_per_year(
        "binance:perp:BTCUSDT", timeframes.parse("5m"), end
    )
    assert intraday == 105120


def test_calendar_ppy_twse_sessions() -> None:
    """TWSE equities annualize over XTAI trading sessions, not 365."""
    ppy = analytics.calendar_periods_per_year(
        "twse:stock:0050", timeframes.parse("1d"), 1_765_000_000_000
    )
    assert ppy is not None
    assert 230 <= ppy <= 252


def test_calendar_ppy_us_equity() -> None:
    """DEMO stocks follow the NYSE calendar (session-aware paths)."""
    ppy = analytics.calendar_periods_per_year(
        "mock:stock:AAPL", timeframes.parse("1d"), 1_765_000_000_000
    )
    assert ppy is not None
    assert 240 <= ppy <= 252


def test_calendar_ppy_invalid_id() -> None:
    """An unparseable id falls back to None (365-day convention)."""
    assert (
        analytics.calendar_periods_per_year(
            "not-an-id", timeframes.parse("1d"), 1_700_000_000_000
        )
        is None
    )


def test_input_from_result_explicit_periods_per_year() -> None:
    """An explicit calendar count wins over the 365-day fallback."""
    result = types.SimpleNamespace(
        equity_curve=[
            models.PlotPoint(time_ms=1_700_000_000_000, value=100.0),
            models.PlotPoint(time_ms=1_700_086_400_000, value=101.0),
        ]
    )
    request = analytics.input_from_result(
        cast(models.ScriptResult, result),
        script_id="s",
        instrument_id="twse:stock:0050",
        tf_seconds=86400,
        bars_count=2,
        benchmark=None,
        periods_per_year=244,
    )
    assert request.periods_per_year == 244
