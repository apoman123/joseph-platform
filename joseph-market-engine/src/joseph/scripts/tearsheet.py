# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The self-contained HTML tearsheet for one metrics contract bundle.

Pure-Python string and SVG building: no templates, no external assets,
no new dependencies. The rendered document inlines its CSS, its one
small JavaScript block (the equity chart's log-scale toggle) and all
four charts (equity with optional benchmark, drawdown, monthly-returns
heatmap, rolling Sharpe), so it opens offline from disk. analytics.Point series
are downsampled to at most 2000 samples per chart, and every dynamic
string is HTML-escaped.
"""

from __future__ import annotations

import datetime
import html
import math
import re
from collections.abc import Sequence
from typing import Final

from joseph.scripts import analytics

MAX_CHART_POINTS: Final = 2000
"""The contract's chart-downsample ceiling per series."""

MAX_HEATMAP_MONTHS: Final = 240
"""The heatmap's guard on client-supplied month dicts."""

CHART_WIDTH: Final = 720
"""The charts' viewBox width."""

CHART_HEIGHT: Final = 260
"""The charts' viewBox height."""

_PAD_LEFT = 58.0
_PAD_RIGHT = 16.0
_PAD_TOP = 14.0
_PAD_BOTTOM = 30.0

_CURRENCY_SYMBOLS: Final[dict[str, str]] = {
    "USD": "$",
    "EUR": "€",
    "GBP": "£",
    "JPY": "¥",
}

_MONTHS: Final = (
    "Jan",
    "Feb",
    "Mar",
    "Apr",
    "May",
    "Jun",
    "Jul",
    "Aug",
    "Sep",
    "Oct",
    "Nov",
    "Dec",
)

_CSS: Final = """
:root { color-scheme: light; }
body { margin: 0; background: #f6f8fa; color: #1f2328;
  font: 14px/1.45 -apple-system, "Segoe UI", Roboto, Helvetica, Arial,
  sans-serif; }
main { max-width: 860px; margin: 0 auto; padding: 16px; }
header.card, section.card { background: #ffffff; border: 1px solid
  #d0d7de; border-radius: 8px; padding: 16px 20px; margin-bottom: 16px; }
h1 { font-size: 20px; margin: 0 0 4px; }
h2 { font-size: 15px; margin: 0 0 10px; color: #24292f; }
.subtitle { color: #57606a; margin: 0 0 12px; font-size: 13px; }
dl.meta { display: grid; grid-template-columns: max-content 1fr;
  gap: 4px 16px; margin: 0; font-size: 13px; }
dl.meta dt { color: #57606a; }
dl.meta dd { margin: 0; font-weight: 600; }
table { width: 100%; border-collapse: collapse; font-size: 13px; }
th { text-align: left; color: #57606a; font-weight: 600; padding: 4px 8px;
  border-bottom: 1px solid #d0d7de; }
td { padding: 4px 8px; border-bottom: 1px solid #eaeef2;
  vertical-align: top; }
td.key code { font-size: 11px; color: #57606a; }
td.value { text-align: right; font-family: ui-monospace, Consolas,
  monospace; white-space: nowrap; }
td.desc { color: #57606a; }
tr.good td.value { color: #1a7f37; }
tr.bad td.value { color: #cf222e; }
tr.null td.value { color: #8c959f; }
.empty { color: #57606a; font-style: italic; margin: 8px 0; }
.legend { font-size: 12px; color: #57606a; margin: 6px 0 0; }
.legend .swatch { display: inline-block; width: 18px; height: 0;
  border-top: 3px solid #2f6feb; vertical-align: middle;
  margin: 0 4px 0 12px; }
.legend .swatch.bench { border-top: 3px dashed #8b949e; }
.legend .swatch.dd { border-top: 3px solid #cf222e; }
button.toggle { font: 12px/1 inherit; padding: 4px 10px; border: 1px solid
  #d0d7de; border-radius: 6px; background: #f6f8fa; color: #24292f;
  cursor: pointer; float: right; }
svg { width: 100%; height: auto; display: block; }
footer { color: #8c959f; font-size: 12px; text-align: center;
  padding: 8px 0 24px; }
"""

_JS: Final = """
function jtToggleLog() {
  var linear = document.getElementById("eq-linear");
  var log = document.getElementById("eq-log");
  var button = document.getElementById("eq-toggle");
  if (!linear || !log || !button) { return; }
  var showingLinear = linear.style.display !== "none";
  linear.style.display = showingLinear ? "none" : "";
  log.style.display = showingLinear ? "" : "none";
  button.textContent = showingLinear ? "Linear" : "Log";
}
"""


def render_tearsheet(bundle: analytics.MetricsBundle) -> str:
    """Renders one metrics bundle as a self-contained HTML document.

    The output references nothing external — no network fetches, no
    external fonts, no CDN assets — and is deterministic: the same
    bundle always renders the same bytes.

    Args:
        bundle: The metrics contract bundle to render.

    Returns:
        The complete HTML document, ready to write to a file.
    """
    symbol = _esc(bundle.meta.symbol)
    strategy = _esc(bundle.meta.strategy_id)
    parts: list[str] = [
        "<!doctype html>\n",
        '<html lang="en">\n<head>\n',
        '<meta charset="utf-8">\n',
        '<meta name="viewport" content="width=device-width, '
        'initial-scale=1">\n',
        f"<title>Tearsheet — {symbol} — {strategy}</title>\n",
        "<style>",
        _CSS,
        "</style>\n</head>\n<body>\n<main>\n",
        _header(bundle),
        _metrics_section(bundle),
        _equity_section(bundle.series),
        _drawdown_section(bundle.series),
        _heatmap_section(bundle.series),
        _rolling_section(bundle.series),
        "</main>\n",
        "<footer>Rendered server-side by the Joseph market engine — "
        "self-contained; this file opens offline.</footer>\n",
        "<script>",
        _JS,
        "</script>\n",
        "</body>\n</html>\n",
    ]
    return "".join(parts)


def filename_for(meta: analytics.AnalyticsMeta) -> str:
    """Builds the tearsheet's download filename from the bundle meta.

    Args:
        meta: The bundle's run header.

    Returns:
        A slug-safe ``tearsheet-….html`` filename.
    """
    slug = re.sub(r"[^A-Za-z0-9._-]+", "-", f"{meta.symbol}-{meta.strategy_id}")
    slug = slug.strip("-").lower() or "run"
    window = f"{meta.start}-{meta.end}" if meta.start or meta.end else ""
    name = f"tearsheet-{slug}"
    if window:
        name = f"{name}-{window}"
    name = re.sub(r"[^A-Za-z0-9._-]+", "-", name).strip("-")
    return f"{name[:160]}.html"


def format_value(value: float | None, fmt: str, currency: str) -> str:
    """Formats one metric value per its ``fmt`` kind.

    Args:
        value: The measurement; None renders as the em-dash placeholder.
        fmt: One of ``pct``, ``ratio``, ``days``, ``currency`` or
            ``count``; unknown kinds fall back to a general number.
        currency: The meta's currency code for ``currency`` formatting.

    Returns:
        The display string; ``—`` when the value is null.
    """
    if value is None:
        return "—"
    symbol = _CURRENCY_SYMBOLS.get(currency, currency)
    suffix = "" if symbol in _CURRENCY_SYMBOLS.values() else " "
    return {
        "pct": f"{value * 100:.2f}%",
        "ratio": f"{value:.2f}",
        "days": f"{value:,.0f} days",
        "currency": f"{symbol}{suffix}{value:,.2f}",
        "count": f"{value:,.0f}",
    }.get(fmt, f"{value:g}")


def row_class(metric: analytics.AnalyticsMetric) -> str:
    """Classifies one metric row for good/bad colouring.

    ``higher_better`` True marks non-negative values good and negative
    values bad; False inverts that; None (descriptive metrics) and null
    values stay neutral. The rule is documented for the terminal's
    metrics panel to mirror.

    Args:
        metric: The metric to classify.

    Returns:
        One of ``good``, ``bad``, ``neutral`` or ``null``.
    """
    if metric.value is None:
        return "null"
    if metric.higher_better is None:
        return "neutral"
    positive = metric.value >= 0.0
    good = positive if metric.higher_better else not positive
    return "good" if good else "bad"


def downsample(
    points: Sequence[analytics.Point], limit: int = MAX_CHART_POINTS
) -> list[analytics.Point]:
    """Strides a point series down to at most ``limit`` samples.

    The first sample always survives and the last replaces the stride
    tail, so the chart keeps both endpoints.

    Args:
        points: The series, oldest first.
        limit: The maximum number of samples kept.

    Returns:
        The downsampled series; a copy of the input when it fits.
    """
    if len(points) <= limit:
        return list(points)
    stride = -(-len(points) // limit)
    sampled = list(points[::stride])
    sampled[-1] = points[-1]
    return sampled[:limit]


def _esc(value: object) -> str:
    """Escapes one dynamic string for HTML text or attributes.

    Args:
        value: Anything renderable; str() is applied first.

    Returns:
        The HTML-escaped string.
    """
    return html.escape(str(value), quote=True)


def _header(bundle: analytics.MetricsBundle) -> str:
    """Renders the document header: title plus the run's meta grid.

    Args:
        bundle: The metrics contract bundle.

    Returns:
        The header HTML.
    """
    meta = bundle.meta
    period = (
        f"{meta.start or '?'} → {meta.end or '?'}"
        if meta.start or meta.end
        else "unknown"
    )
    pairs = (
        ("Symbol", meta.symbol),
        ("Strategy", meta.strategy_id),
        ("Period", period),
        ("Bars", f"{meta.bars:,}"),
        ("Bar length", _duration(meta.bar_seconds)),
        ("Periods per year", f"{meta.periods_per_year:,}"),
        ("Currency", meta.currency),
        ("Benchmark", meta.benchmark_symbol or "—"),
        ("Schema", f"v{bundle.schema_version}"),
    )
    rows = "".join(
        f"<dt>{_esc(name)}</dt><dd>{_esc(value)}</dd>" for name, value in pairs
    )
    return (
        '<header class="card">\n'
        "<h1>Joseph Backtest Tearsheet</h1>\n"
        f'<p class="subtitle">{_esc(meta.symbol)} · '
        f"{_esc(meta.strategy_id)}</p>\n"
        f'<dl class="meta">{rows}</dl>\n'
        "</header>\n"
    )


def _duration(bar_seconds: int) -> str:
    """Humanizes a bar length in seconds.

    Args:
        bar_seconds: One bar's length.

    Returns:
        A short label such as ``5 min`` or ``1 day``.
    """
    if bar_seconds % 86400 == 0:
        days = bar_seconds // 86400
        return f"{days} day" if days == 1 else f"{days} days"
    if bar_seconds % 3600 == 0:
        hours = bar_seconds // 3600
        return f"{hours} hour" if hours == 1 else f"{hours} hours"
    if bar_seconds % 60 == 0:
        minutes = bar_seconds // 60
        return f"{minutes} min" if minutes == 1 else f"{minutes} mins"
    return "1 sec" if bar_seconds == 1 else f"{bar_seconds} sec"


def _metrics_section(bundle: analytics.MetricsBundle) -> str:
    """Renders the category-grouped metrics table.

    Args:
        bundle: The metrics contract bundle.

    Returns:
        One card section per category, in the bundle's category order.
    """
    order = {category.key: category.order for category in bundle.categories}
    labels = {category.key: category.label for category in bundle.categories}
    groups: dict[str, list[tuple[str, analytics.AnalyticsMetric]]] = {}
    for key, metric in bundle.metrics.items():
        groups.setdefault(metric.category, []).append((key, metric))
    sections: list[str] = []
    for category_key in sorted(
        groups, key=lambda key: (order.get(key, 999), key)
    ):
        label = labels.get(category_key, category_key)
        rows = "".join(
            _metric_row(key, metric, bundle)
            for key, metric in groups[category_key]
        )
        sections.append(
            f'<section class="card" id="cat-{_esc(category_key)}">\n'
            f"<h2>{_esc(label)}</h2>\n"
            "<table>\n"
            "<thead><tr><th>Key</th><th>Metric</th>"
            '<th style="text-align:right">Value</th>'
            "<th>Description</th></tr></thead>\n"
            f"<tbody>{rows}</tbody>\n"
            "</section>\n"
        )
    return "".join(sections)


def _metric_row(
    key: str, metric: analytics.AnalyticsMetric, bundle: analytics.MetricsBundle
) -> str:
    """Renders one metrics table row.

    Args:
        key: The metric's contract key.
        metric: The metric's value and rendering metadata.
        bundle: The bundle; supplies the currency for ``currency`` fmt.

    Returns:
        The table row markup.
    """
    value = format_value(metric.value, metric.fmt, bundle.meta.currency)
    return (
        f'<tr class="{row_class(metric)}">'
        f'<td class="key"><code>{_esc(key)}</code></td>'
        f"<td>{_esc(metric.label)}</td>"
        f'<td class="value">{_esc(value)}</td>'
        f'<td class="desc">{_esc(metric.description)}</td>'
        "</tr>"
    )


def _equity_section(series: analytics.AnalyticsSeries) -> str:
    """Renders the equity chart card with its log-scale toggle.

    Both series normalize to their first value (relative performance,
    base 1.0); the benchmark draws dashed when present. A linear and a
    log variant render server-side; the inline script toggles between
    them, so the document needs no JavaScript to show the linear chart.

    Args:
        series: The bundle's chart series.

    Returns:
        The equity card HTML; an empty-state note without data.
    """
    if not series.equity:
        return _empty_card("chart-equity", "Equity curve", "equity")
    equity = downsample(series.equity)
    benchmark = (
        downsample(series.benchmark_equity) if series.benchmark_equity else []
    )
    legend = '<p class="legend"><span class="swatch"></span>Strategy'
    if benchmark:
        legend += '<span class="swatch bench"></span>Benchmark'
    legend += "</p>"
    linear = _equity_svg(equity, benchmark, log=False, element_id="eq-linear")
    log = _equity_svg(equity, benchmark, log=True, element_id="eq-log")
    return (
        '<section class="card" id="chart-equity">\n'
        "<h2>Equity curve</h2>\n"
        '<button class="toggle" id="eq-toggle" type="button" '
        'onclick="jtToggleLog()">Log</button>\n'
        f"{linear}\n{log}\n{legend}\n"
        "</section>\n"
    )


def _equity_svg(
    equity: list[analytics.Point],
    benchmark: list[analytics.Point],
    *,
    log: bool,
    element_id: str,
) -> str:
    """Renders one equity-curve SVG (linear or log scaled).

    Args:
        equity: The downsampled strategy points.
        benchmark: The downsampled benchmark points; may be empty.
        log: Whether to use the log10 vertical scale.
        element_id: The SVG element's id; ``eq-log`` renders hidden
            until the toggle shows it.

    Returns:
        The SVG markup.
    """
    equity = _normalize(equity)
    benchmark = _normalize(benchmark)
    times = [t for t, _ in equity] + [t for t, _ in benchmark]
    values = [v for _, v in equity] + [v for _, v in benchmark]
    if log:
        values = [math.log10(max(value, 1e-9)) for value in values]
    low, high = _extent(values)
    t0, t1 = _time_range(times)
    tag = (
        f'<svg id="{_esc(element_id)}" viewBox="0 0 {CHART_WIDTH} '
        f'{CHART_HEIGHT}" role="img" aria-label="Equity curve"'
    )
    if element_id == "eq-log":
        tag += ' style="display:none"'
    tag += ">"
    parts: list[str] = [
        tag,
        _grid_and_labels([t for t, _ in equity], low, high, log),
    ]
    baseline = _y_for(0.0 if log else 1.0, low, high)
    parts.append(
        f'<line x1="{_PAD_LEFT}" y1="{baseline:.1f}" '
        f'x2="{CHART_WIDTH - _PAD_RIGHT}" y2="{baseline:.1f}" '
        'stroke="#d0d7de" stroke-dasharray="4 4"/>'
    )
    if benchmark:
        parts.append(
            _polyline(
                _pair_coords(benchmark, t0, t1, low, high),
                'class="bench" stroke="#8b949e" fill="none" '
                'stroke-dasharray="6 4"',
            )
        )
    parts.append(
        _polyline(
            _pair_coords(equity, t0, t1, low, high),
            'stroke="#2f6feb" fill="none"',
        )
    )
    parts.append("</svg>")
    return "\n".join(parts)


def _drawdown_section(series: analytics.AnalyticsSeries) -> str:
    """Renders the underwater (drawdown) area chart card.

    Args:
        series: The bundle's chart series.

    Returns:
        The drawdown card HTML; an empty-state note without data.
    """
    points = downsample(series.drawdown)
    if not points:
        return _empty_card("chart-drawdown", "Drawdown", "drawdown")
    values = [value for _, value in points]
    low, high = min([*values, 0.0]), 0.0
    t0, t1 = _time_range([t for t, _ in points])
    coords = _pair_coords(points, t0, t1, low, high)
    baseline = _y_for(0.0, low, high)
    interior = " L ".join(f"{x:.1f},{y:.1f}" for x, y in coords)
    area = (
        f"M {coords[0][0]:.1f},{baseline:.1f} L {interior} "
        f"L {coords[-1][0]:.1f},{baseline:.1f} Z"
    )
    return (
        '<section class="card" id="chart-drawdown">\n'
        "<h2>Drawdown</h2>\n"
        f'<svg viewBox="0 0 {CHART_WIDTH} {CHART_HEIGHT}" role="img" '
        'aria-label="Drawdown under water">\n'
        f"{_grid_and_labels([t for t, _ in points], low, high, False)}\n"
        f'<path d="{area}" fill="rgba(207,34,46,0.30)" '
        'stroke="#cf222e" stroke-width="1"/>\n'
        "</svg>\n"
        '<p class="legend"><span class="swatch dd"></span>Under water '
        "(fraction of peak)</p>\n"
        "</section>\n"
    )


def _heatmap_section(series: analytics.AnalyticsSeries) -> str:
    """Renders the monthly-returns heatmap grid card.

    Args:
        series: The bundle's chart series.

    Returns:
        The heatmap card HTML; an empty-state note without data.
    """
    months = _recent_months(series.monthly_returns, MAX_HEATMAP_MONTHS)
    cells: dict[tuple[int, int], float] = {}
    years: list[int] = []
    for key, value in months:
        year, month = _split_month(key)
        if year is None:
            continue
        if year not in years:
            years.append(year)
        cells[(year, month)] = value
    if not cells:
        return _empty_card("chart-monthly", "Monthly returns", "monthly")
    years.sort()
    max_abs = max(abs(value) for value in cells.values())
    cell_w, cell_h = 46.0, 26.0
    left, top = 52.0, 26.0
    width = left + 12 * cell_w + 8
    height = top + len(years) * cell_h + 8
    parts: list[str] = [
        f'<svg viewBox="0 0 {width:.0f} {height:.0f}" role="img" '
        'aria-label="Monthly returns heatmap">'
    ]
    for month in range(1, 13):
        x = left + (month - 1) * cell_w + cell_w / 2
        parts.append(
            f'<text x="{x:.0f}" y="16" font-size="10" fill="#57606a" '
            f'text-anchor="middle">{_MONTHS[month - 1]}</text>'
        )
    for row, year in enumerate(years):
        y = top + row * cell_h
        parts.append(
            f'<text x="{left - 8:.0f}" y="{y + cell_h / 2 + 4:.0f}" '
            f'font-size="11" fill="#24292f" text-anchor="end">'
            f"{year}</text>"
        )
        for month in range(1, 13):
            x = left + (month - 1) * cell_w
            parts.append(
                _heatmap_cell(
                    x,
                    y,
                    cell_w,
                    cell_h,
                    value=cells.get((year, month)),
                    max_abs=max_abs,
                )
            )
    parts.append("</svg>")
    return (
        '<section class="card" id="chart-monthly">\n'
        "<h2>Monthly returns</h2>\n"
        f"{chr(10).join(parts)}\n"
        '<p class="legend">Green: positive month, red: negative; '
        "shading scales with magnitude.</p>\n"
        "</section>\n"
    )


def _heatmap_cell(
    x: float,
    y: float,
    width: float,
    height: float,
    *,
    value: float | None,
    max_abs: float,
) -> str:
    """Renders one heatmap cell.

    Args:
        x: Cell left edge in viewBox units.
        y: Cell top edge in viewBox units.
        width: Cell width.
        height: Cell height.
        value: The month's return; None renders an empty cell.
        max_abs: The largest absolute month return, for scaling.

    Returns:
        The cell's rect (and text when valued) markup.
    """
    if value is None:
        return (
            f'<rect x="{x:.0f}" y="{y:.0f}" width="{width - 2:.0f}" '
            f'height="{height - 2:.0f}" rx="3" fill="#eaeef2"/>'
        )
    alpha = 0.12 + 0.73 * (abs(value) / max_abs if max_abs > 0 else 0.0)
    colour = "26,127,55" if value >= 0 else "207,34,46"
    text = (
        f'<text x="{x + width / 2:.0f}" '
        f'y="{y + height / 2 + 4:.0f}" font-size="10" fill="#1f2328" '
        f'text-anchor="middle">{value * 100:.1f}%</text>'
    )
    return (
        f'<rect x="{x:.0f}" y="{y:.0f}" width="{width - 2:.0f}" '
        f'height="{height - 2:.0f}" rx="3" '
        f'fill="rgba({colour},{alpha:.2f})"/>{text}'
    )


def _rolling_section(series: analytics.AnalyticsSeries) -> str:
    """Renders the rolling-Sharpe line chart card.

    Args:
        series: The bundle's chart series.

    Returns:
        The rolling-Sharpe card HTML; an empty-state note without data.
    """
    points = downsample(series.rolling_sharpe)
    if not points:
        return _empty_card("chart-rolling", "Rolling Sharpe", "rolling Sharpe")
    values = [value for _, value in points]
    low, high = _extent(values)
    t0, t1 = _time_range([t for t, _ in points])
    parts: list[str] = [
        f'<svg viewBox="0 0 {CHART_WIDTH} {CHART_HEIGHT}" role="img" '
        'aria-label="Rolling Sharpe ratio">',
        _grid_and_labels([t for t, _ in points], low, high, False),
    ]
    if low <= 0.0 <= high:
        zero = _y_for(0.0, low, high)
        parts.append(
            f'<line x1="{_PAD_LEFT}" y1="{zero:.1f}" '
            f'x2="{CHART_WIDTH - _PAD_RIGHT}" y2="{zero:.1f}" '
            'stroke="#57606a" stroke-dasharray="4 4"/>'
        )
    parts.append(
        _polyline(
            _pair_coords(points, t0, t1, low, high),
            'stroke="#2f6feb" fill="none"',
        )
    )
    parts.append("</svg>")
    return (
        '<section class="card" id="chart-rolling">\n'
        "<h2>Rolling Sharpe</h2>\n"
        f"{chr(10).join(parts)}\n"
        '<p class="legend">Annualized rolling-window Sharpe; the '
        "dashed line marks zero.</p>\n"
        "</section>\n"
    )


def _empty_card(section_id: str, title: str, noun: str) -> str:
    """Renders a chart card's empty-state placeholder.

    Args:
        section_id: The card's element id.
        title: The card's heading.
        noun: The missing data's name for the note.

    Returns:
        The card HTML with an empty-state note.
    """
    return (
        f'<section class="card" id="{_esc(section_id)}">\n'
        f"<h2>{_esc(title)}</h2>\n"
        f'<p class="empty">No {_esc(noun)} data.</p>\n'
        "</section>\n"
    )


def _polyline(coords: Sequence[tuple[float, float]], style: str) -> str:
    """Renders an SVG polyline from scaled coordinates.

    Args:
        coords: The ``(x, y)`` points in viewBox units.
        style: The element's styling attributes.

    Returns:
        The polyline markup; empty for fewer than two points, which
        SVG cannot stroke.
    """
    if len(coords) < 2:
        return ""
    joined = " ".join(f"{x:.1f},{y:.1f}" for x, y in coords)
    return f'<polyline points="{joined}" {style}/>'


def _grid_and_labels(
    times: Sequence[int], low: float, high: float, log: bool
) -> str:
    """Renders the grid lines and axis labels shared by line charts.

    Args:
        times: The series' timestamps, for the date labels.
        low: The vertical scale's lower bound (log10 units when log).
        high: The vertical scale's upper bound.
        log: Whether the vertical scale is logarithmic.

    Returns:
        The grid and label markup.
    """
    parts: list[str] = []
    usable = CHART_HEIGHT - _PAD_TOP - _PAD_BOTTOM
    for fraction in (0.0, 0.5, 1.0):
        y = _PAD_TOP + fraction * usable
        parts.append(
            f'<line x1="{_PAD_LEFT}" y1="{y:.1f}" '
            f'x2="{CHART_WIDTH - _PAD_RIGHT}" y2="{y:.1f}" '
            'stroke="#eaeef2"/>'
        )
    for fraction, value in (
        (0.0, high),
        (0.5, (low + high) / 2),
        (1.0, low),
    ):
        y = _PAD_TOP + fraction * usable
        label = f"{10**value:.3g}" if log else f"{value:.3g}"
        parts.append(
            f'<text x="{_PAD_LEFT - 6}" y="{y + 4:.1f}" font-size="10" '
            f'fill="#57606a" text-anchor="end">{_esc(label)}</text>'
        )
    if times:
        parts.append(
            f'<text x="{_PAD_LEFT}" y="{CHART_HEIGHT - 8}" '
            f'font-size="10" fill="#57606a">'
            f"{_esc(_date_label(times[0]))}</text>"
        )
        parts.append(
            f'<text x="{CHART_WIDTH - _PAD_RIGHT}" '
            f'y="{CHART_HEIGHT - 8}" font-size="10" fill="#57606a" '
            f'text-anchor="end">{_esc(_date_label(times[-1]))}</text>'
        )
    return "\n".join(parts)


def _date_label(time_ms: int) -> str:
    """Formats a timestamp as a UTC ``MM-DD`` axis label.

    Args:
        time_ms: UTC epoch milliseconds.

    Returns:
        The two-part date label.
    """
    moment = datetime.datetime.fromtimestamp(time_ms / 1000, tz=datetime.UTC)
    return moment.strftime("%m-%d")


def _pair_coords(
    pairs: Sequence[analytics.Point], t0: int, t1: int, low: float, high: float
) -> list[tuple[float, float]]:
    """Maps ``(time_ms, value)`` pairs to viewBox coordinates.

    Horizontal position is time-proportional across the shared ``t0``
    to ``t1`` range, so series of different lengths stay aligned.

    Args:
        pairs: The samples, in vertical-scale units (log10 for log
            charts).
        t0: The shared horizontal range's start, epoch milliseconds.
        t1: The shared horizontal range's end, epoch milliseconds.
        low: The vertical scale's lower bound.
        high: The vertical scale's upper bound.

    Returns:
        One ``(x, y)`` pair per sample, in input order.
    """
    span_x = CHART_WIDTH - _PAD_LEFT - _PAD_RIGHT
    usable = CHART_HEIGHT - _PAD_TOP - _PAD_BOTTOM
    out: list[tuple[float, float]] = []
    for time_ms, value in pairs:
        x = (
            _PAD_LEFT
            if t1 == t0
            else _PAD_LEFT + (time_ms - t0) / (t1 - t0) * span_x
        )
        y = (
            _PAD_TOP + usable / 2
            if high == low
            else _PAD_TOP + (1.0 - (value - low) / (high - low)) * usable
        )
        out.append((x, y))
    return out


def _y_for(value: float, low: float, high: float) -> float:
    """Maps one vertical-scale value to a viewBox y coordinate.

    Args:
        value: The value; already log10-scaled when the chart is log.
        low: The scale's lower bound.
        high: The scale's upper bound.

    Returns:
        The y coordinate; a flat scale centers its value.
    """
    usable = CHART_HEIGHT - _PAD_TOP - _PAD_BOTTOM
    if high == low:
        return _PAD_TOP + usable / 2
    fraction = (value - low) / (high - low)
    return _PAD_TOP + (1.0 - fraction) * usable


def _time_range(times: Sequence[int]) -> tuple[int, int]:
    """Computes the shared horizontal range of one chart's times.

    Args:
        times: The timestamps of every series drawn on the chart.

    Returns:
        The ``(min, max)`` pair; ``(0, 0)`` when there are none.
    """
    if not times:
        return 0, 0
    return min(times), max(times)


def _normalize(points: Sequence[analytics.Point]) -> list[analytics.Point]:
    """Divides a series by its first value (relative performance).

    Args:
        points: The series, oldest first; may be empty.

    Returns:
        The series normalized to a base of 1.0; a non-positive or zero
        first value leaves the series unchanged.
    """
    if not points or points[0][1] <= 0.0:
        return list(points)
    base = points[0][1]
    return [(time_ms, value / base) for time_ms, value in points]


def _extent(values: Sequence[float]) -> tuple[float, float]:
    """Computes a padded ``(low, high)`` extent over the values.

    Args:
        values: The values to bound; empty yields ``(0, 1)``.

    Returns:
        The padded extent; flat inputs pad by five percent.
    """
    if not values:
        return 0.0, 1.0
    low, high = min(values), max(values)
    if low == high:
        pad = abs(low) * 0.05 or 0.05
        return low - pad, high + pad
    span = high - low
    return low - span * 0.05, high + span * 0.05


def _recent_months(
    monthly: dict[str, float], limit: int
) -> list[tuple[str, float]]:
    """Keeps the most recent months of a monthly-returns mapping.

    Args:
        monthly: The ``YYYY-MM`` to return mapping.
        limit: The maximum number of months kept.

    Returns:
        The most recent ``limit`` ``(key, value)`` pairs, ascending.
    """
    items = sorted(monthly.items())
    return items[-limit:] if len(items) > limit else items


def _split_month(key: str) -> tuple[int | None, int]:
    """Parses a ``YYYY-MM`` heatmap key.

    Args:
        key: The month key.

    Returns:
        The ``(year, month)`` pair; the year is None when unparseable.
    """
    parts = key.split("-")
    if len(parts) != 2:
        return None, 0
    try:
        year = int(parts[0])
        month = int(parts[1])
    except ValueError:
        return None, 0
    if not 1 <= month <= 12:
        return None, 0
    return year, month
