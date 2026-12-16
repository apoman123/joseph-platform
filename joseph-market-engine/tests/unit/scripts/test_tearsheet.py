# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the self-contained HTML tearsheet generator."""

from __future__ import annotations

import json
import pathlib
import re
from typing import Literal

import pytest

from joseph.scripts import analytics
from joseph.scripts import tearsheet

FIXTURE_DIR = (
    pathlib.Path(__file__).resolve().parents[2] / "fixtures" / "analytics"
)
NAMES = ("daily_2y", "daily_2y_with_bench", "intraday_5m", "zero_heavy")

DAY_MS = 86_400_000

EXTERNAL_MARKERS = (
    "http://",
    "https://",
    "<link",
    "src=",
    "@import",
    "url(",
    "fetch(",
    "XMLHttpRequest",
)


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


def _metric(
    value: float | None,
    fmt: Literal["pct", "ratio", "days", "currency", "count"],
    category: str = "returns",
    higher: bool | None = None,
) -> analytics.AnalyticsMetric:
    """Builds one synthetic metric.

    Args:
        value: The metric value; None is allowed.
        fmt: The value's format kind.
        category: The metric's category key.
        higher: The direction flag, or None.

    Returns:
        The synthetic metric.
    """
    return analytics.AnalyticsMetric(
        value=value,
        fmt=fmt,
        category=category,
        higher_better=higher,
        label="Label",
        description="Description.",
    )


def _synthetic(
    *,
    symbol: str = "SYNTH:X",
    equity: list[analytics.Point] | None = None,
    benchmark: list[analytics.Point] | None = None,
    drawdown: list[analytics.Point] | None = None,
    monthly: dict[str, float] | None = None,
    rolling: list[analytics.Point] | None = None,
    metrics: dict[str, analytics.AnalyticsMetric] | None = None,
) -> analytics.MetricsBundle:
    """Builds a small synthetic bundle for renderer tests.

    Args:
        symbol: The meta's symbol.
        equity: The equity series override.
        benchmark: The benchmark series override.
        drawdown: The drawdown series override.
        monthly: The monthly returns override.
        rolling: The rolling-Sharpe series override.
        metrics: The metrics dict override.

    Returns:
        The synthetic bundle.
    """
    return analytics.MetricsBundle(
        schema_version=1,
        meta=analytics.AnalyticsMeta(
            symbol=symbol,
            strategy_id="s",
            bars=3,
            bar_seconds=86400,
            periods_per_year=365,
            start="2026-01-01",
            end="2026-01-03",
            currency="USD",
        ),
        categories=[
            analytics.AnalyticsCategory(key=key, label=label, order=order)
            for key, label, order in analytics.CATEGORIES
        ],
        metrics=metrics
        or {
            "comp": _metric(0.1234, "pct", "returns", True),
            "sharpe": _metric(1.5, "ratio", "risk_adjusted", True),
            "consecutive_wins": _metric(3, "count", "win_loss", True),
            "avg_win": _metric(1234.5, "currency", "win_loss", True),
            "under_water": _metric(5.0, "days", "drawdown", None),
            "skew": _metric(0.2, "ratio", "distribution_shape", None),
            "max_drawdown": _metric(-0.25, "pct", "drawdown", True),
            "alpha": _metric(None, "pct", "benchmark_relative", True),
        },
        series=analytics.AnalyticsSeries(
            equity=equity
            if equity is not None
            else [(0, 1.0), (DAY_MS, 1.1), (2 * DAY_MS, 0.99)],
            benchmark_equity=benchmark,
            drawdown=drawdown
            if drawdown is not None
            else [(0, 0.0), (DAY_MS, -0.1), (2 * DAY_MS, 0.0)],
            monthly_returns=monthly
            if monthly is not None
            else {"2026-01": 0.05},
            rolling_sharpe=rolling
            if rolling is not None
            else [(0, 0.5), (DAY_MS, -0.2), (2 * DAY_MS, 1.0)],
        ),
    )


@pytest.mark.parametrize("name", NAMES)
def test_fixtures_render_self_contained(
    bundles: dict[str, analytics.MetricsBundle], name: str
) -> None:
    """Every fixture renders a document with no external references."""
    document = tearsheet.render_tearsheet(bundles[name])
    assert document.startswith("<!doctype html>")
    for marker in EXTERNAL_MARKERS:
        assert marker not in document, (name, marker)


@pytest.mark.parametrize("name", NAMES)
def test_fixtures_render_deterministic(
    bundles: dict[str, analytics.MetricsBundle], name: str
) -> None:
    """The same bundle always renders the same bytes."""
    once = tearsheet.render_tearsheet(bundles[name])
    twice = tearsheet.render_tearsheet(bundles[name])
    assert once == twice


@pytest.mark.parametrize("name", NAMES)
def test_fixtures_render_four_charts(
    bundles: dict[str, analytics.MetricsBundle], name: str
) -> None:
    """All four chart sections and their SVGs render."""
    document = tearsheet.render_tearsheet(bundles[name])
    for section in (
        "chart-equity",
        "chart-drawdown",
        "chart-monthly",
        "chart-rolling",
    ):
        assert f'id="{section}"' in document, (name, section)
    assert document.count("<svg") >= 5, name


def test_chart_data_embedded(
    bundles: dict[str, analytics.MetricsBundle],
) -> None:
    """The daily fixture's real series points reach the polylines."""
    document = tearsheet.render_tearsheet(bundles["daily_2y"])
    biggest = 0
    for points in re.findall(r'points="([^"]+)"', document):
        biggest = max(biggest, len(points.split()))
    assert biggest >= 400, biggest


def test_log_toggle_present() -> None:
    """The equity card carries its toggle and hidden log variant."""
    document = tearsheet.render_tearsheet(_synthetic())
    assert 'id="eq-toggle"' in document
    assert "jtToggleLog" in document
    assert 'id="eq-log"' in document
    assert 'style="display:none"' in document


def test_formats() -> None:
    """Each fmt kind formats per the contract's rendering rules."""
    assert tearsheet.format_value(0.1234, "pct", "USD") == "12.34%"
    assert tearsheet.format_value(1.5, "ratio", "USD") == "1.50"
    assert tearsheet.format_value(3, "count", "USD") == "3"
    assert tearsheet.format_value(1234.5, "currency", "USD") == "$1,234.50"
    assert tearsheet.format_value(1234.5, "currency", "EUR") == "€1,234.50"
    assert tearsheet.format_value(5000.0, "currency", "XYZ") == "XYZ 5,000.00"
    assert tearsheet.format_value(5, "days", "USD") == "5 days"
    assert tearsheet.format_value(None, "pct", "USD") == "—"
    assert tearsheet.format_value(1.5, "weird", "USD") == "1.5"


def test_row_classes() -> None:
    """The higher_better colouring rule classifies every case."""
    assert tearsheet.row_class(_metric(0.5, "pct", higher=True)) == "good"
    assert tearsheet.row_class(_metric(-0.5, "pct", higher=True)) == "bad"
    assert tearsheet.row_class(_metric(0.5, "pct", higher=False)) == "bad"
    assert tearsheet.row_class(_metric(-0.5, "pct", higher=False)) == "good"
    assert tearsheet.row_class(_metric(0.5, "pct", higher=None)) == "neutral"
    assert tearsheet.row_class(_metric(None, "pct", higher=True)) == "null"


def test_rendered_row_classes() -> None:
    """The rendered table carries the good/bad/neutral/null classes."""
    document = tearsheet.render_tearsheet(_synthetic())
    assert '<tr class="good">' in document
    assert '<tr class="bad">' in document
    assert '<tr class="neutral">' in document
    assert '<tr class="null">' in document
    assert "12.34%" in document
    assert "1.50" in document
    assert "$1,234.50" in document
    assert "5 days" in document


def test_downsample() -> None:
    """Oversized series stride down, keeping both endpoints."""
    points = [(i * DAY_MS, float(i)) for i in range(5000)]
    sampled = tearsheet.downsample(points)
    assert len(sampled) <= tearsheet.MAX_CHART_POINTS
    assert sampled[0] == points[0]
    assert sampled[-1] == points[-1]
    assert tearsheet.downsample(points[:10]) == points[:10]


def test_rendered_polyline_capped() -> None:
    """A 5000-point equity series renders at most 2000 chart points."""
    points = [(i * DAY_MS, 1.0 + i / 10000) for i in range(5000)]
    document = tearsheet.render_tearsheet(_synthetic(equity=points))
    biggest = 0
    for found in re.findall(r'points="([^"]+)"', document):
        biggest = max(biggest, len(found.split()))
    assert biggest <= tearsheet.MAX_CHART_POINTS


def test_escaping() -> None:
    """Dynamic strings are escaped; injected markup never renders."""
    document = tearsheet.render_tearsheet(
        _synthetic(symbol="<img src=x onerror=alert(1)>")
    )
    assert "<img src=x" not in document
    assert "&lt;img" in document


def test_benchmark_line_conditional() -> None:
    """The benchmark line draws only when a benchmark series exists."""
    with_bench = tearsheet.render_tearsheet(
        _synthetic(benchmark=[(0, 1.0), (DAY_MS, 1.05)])
    )
    assert 'class="bench"' in with_bench
    assert "Benchmark" in with_bench
    without = tearsheet.render_tearsheet(_synthetic(benchmark=None))
    assert 'class="bench"' not in without


def test_heatmap_cells() -> None:
    """Monthly returns render as labelled, signed heatmap cells."""
    document = tearsheet.render_tearsheet(
        _synthetic(monthly={"2024-01": 0.05, "2024-02": -0.03})
    )
    assert "5.0%" in document
    assert "-3.0%" in document


def test_empty_states() -> None:
    """Empty series render notes instead of crashing."""
    document = tearsheet.render_tearsheet(
        _synthetic(
            equity=[],
            benchmark=None,
            drawdown=[],
            monthly={},
            rolling=[],
        )
    )
    assert "No equity data." in document
    assert "No drawdown data." in document
    assert "No monthly data." in document
    assert "No rolling Sharpe data." in document


def test_header_meta() -> None:
    """The header carries the run's meta grid."""
    document = tearsheet.render_tearsheet(_synthetic())
    assert "Joseph Backtest Tearsheet" in document
    assert "SYNTH:X" in document
    assert "2026-01-01" in document
    assert "v1" in document


def test_filename_for() -> None:
    """Filenames are slug-safe: no spaces, colons or path separators."""
    name = tearsheet.filename_for(
        _synthetic(
            symbol="SYNTH:X",
        ).meta.model_copy(
            update={
                "start": "2024-01-02 00:00:00",
                "end": "2025-12-05 00:00:00",
            }
        )
    )
    assert name.endswith(".html")
    assert not re.search(r"[^A-Za-z0-9._-]", name)
