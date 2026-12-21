// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The self-contained HTML tearsheet for one metrics contract bundle:
//! the port of the Python Market service's `joseph/scripts/tearsheet.py`.
//!
//! Pure string and SVG building: no templates, no external assets, no
//! new dependencies. The rendered document inlines its CSS, its one
//! small JavaScript block (the equity chart's log-scale toggle) and all
//! four charts (equity with optional benchmark, drawdown,
//! monthly-returns heatmap, rolling Sharpe), so it opens offline from
//! disk. Series are downsampled to at most 2000 samples per chart, and
//! every dynamic string is HTML-escaped.

use super::bundle::{AnalyticsBundle, AnalyticsMetric};

/// The contract's chart-downsample ceiling per series.
pub const MAX_CHART_POINTS: usize = 2000;
/// The heatmap's guard on client-supplied month dicts.
pub const MAX_HEATMAP_MONTHS: usize = 240;
/// The charts' viewBox width.
pub const CHART_WIDTH: f64 = 720.0;
/// The charts' viewBox height.
pub const CHART_HEIGHT: f64 = 260.0;

const PAD_LEFT: f64 = 58.0;
const PAD_RIGHT: f64 = 16.0;
const PAD_TOP: f64 = 14.0;
const PAD_BOTTOM: f64 = 30.0;

const CURRENCY_SYMBOLS: [(&str, &str); 4] = [
    ("USD", "$"),
    ("EUR", "\u{20ac}"),
    ("GBP", "\u{a3}"),
    ("JPY", "\u{a5}"),
];

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const CSS: &str = "
:root { color-scheme: light; }
body { margin: 0; background: #f6f8fa; color: #1f2328;
  font: 14px/1.45 -apple-system, \"Segoe UI\", Roboto, Helvetica, Arial,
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
";

const JS: &str = "
function jtToggleLog() {
  var linear = document.getElementById(\"eq-linear\");
  var log = document.getElementById(\"eq-log\");
  var button = document.getElementById(\"eq-toggle\");
  if (!linear || !log || !button) { return; }
  var showingLinear = linear.style.display !== \"none\";
  linear.style.display = showingLinear ? \"none\" : \"\";
  log.style.display = showingLinear ? \"\" : \"none\";
  button.textContent = showingLinear ? \"Linear\" : \"Log\";
}
";

/// Renders one metrics bundle as a self-contained HTML document (Python
/// `render_tearsheet`).
///
/// The output references nothing external -- no network fetches, no
/// external fonts, no CDN assets -- and is deterministic: the same
/// bundle always renders the same bytes.
pub fn render_tearsheet(bundle: &AnalyticsBundle) -> String {
    let symbol = esc(&bundle.meta.symbol);
    let strategy = esc(&bundle.meta.strategy_id);
    let mut parts = vec![
        "<!doctype html>\n".to_owned(),
        "<html lang=\"en\">\n<head>\n".to_owned(),
        "<meta charset=\"utf-8\">\n".to_owned(),
        "<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n".to_owned(),
        format!("<title>Tearsheet \u{2014} {symbol} \u{2014} {strategy}</title>\n"),
        "<style>".to_owned(),
        CSS.to_owned(),
        "</style>\n</head>\n<body>\n<main>\n".to_owned(),
        header(bundle),
        metrics_section(bundle),
        equity_section(&bundle.series),
        drawdown_section(&bundle.series),
        heatmap_section(&bundle.series),
        rolling_section(&bundle.series),
        "</main>\n".to_owned(),
        "<footer>Rendered server-side by the Joseph market engine \u{2014} self-contained; this file opens offline.</footer>\n".to_owned(),
        "<script>".to_owned(),
        JS.to_owned(),
        "</script>\n".to_owned(),
        "</body>\n</html>\n".to_owned(),
    ];
    parts.retain(|part| !part.is_empty());
    parts.join("")
}

/// Builds the tearsheet's download filename from the bundle meta
/// (Python `filename_for`).
pub fn filename_for(meta: &super::bundle::AnalyticsMeta) -> String {
    let pattern = regex::Regex::new(r"[^A-Za-z0-9._-]+").expect("a valid regex");
    let slug = pattern
        .replace_all(&format!("{}-{}", meta.symbol, meta.strategy_id), "-")
        .to_string();
    let slug = slug.trim_matches('-').to_lowercase();
    let slug = if slug.is_empty() { "run" } else { &slug };
    let window = if !meta.start.is_empty() || !meta.end.is_empty() {
        format!("{}-{}", meta.start, meta.end)
    } else {
        String::new()
    };
    let mut name = format!("tearsheet-{slug}");
    if !window.is_empty() {
        name = format!("{name}-{window}");
    }
    let name = pattern.replace_all(&name, "-").trim_matches('-').to_owned();
    let name: String = name.chars().take(160).collect();
    format!("{name}.html")
}

/// Formats one metric value per its `fmt` kind (Python
/// `format_value`).
pub fn format_value(value: Option<f64>, fmt: &str, currency: &str) -> String {
    let Some(value) = value else {
        return "\u{2014}".to_owned();
    };
    let symbol = CURRENCY_SYMBOLS
        .iter()
        .find(|(code, _)| *code == currency)
        .map_or(currency, |(_, symbol)| *symbol);
    let known = CURRENCY_SYMBOLS.iter().any(|(_, known)| *known == symbol);
    let suffix = if known { "" } else { " " };
    match fmt {
        "pct" => format!("{}%", fmt_fixed(value * 100.0, 2)),
        "ratio" => fmt_fixed(value, 2),
        "days" => format!("{} days", fmt_comma(value, 0)),
        "currency" => format!("{symbol}{suffix}{}", fmt_comma(value, 2)),
        "count" => fmt_comma(value, 0),
        _ => fmt_g(value, 6),
    }
}

/// Classifies one metric row for good/bad colouring (Python
/// `row_class`).
pub fn row_class(metric: &AnalyticsMetric) -> &'static str {
    let Some(value) = metric.value else {
        return "null";
    };
    let Some(higher) = metric.higher_better else {
        return "neutral";
    };
    let positive = value >= 0.0;
    let good = if higher { positive } else { !positive };
    if good { "good" } else { "bad" }
}

/// Strides a point series down to at most `limit` samples (Python
/// `downsample`): the first sample always survives and the last
/// replaces the stride tail, so the chart keeps both endpoints.
pub fn downsample(points: &[(i64, f64)], limit: usize) -> Vec<(i64, f64)> {
    if points.len() <= limit {
        return points.to_vec();
    }
    let stride = points.len().div_ceil(limit).max(1);
    let sampled: Vec<(i64, f64)> = points.iter().step_by(stride).copied().collect();
    let mut sampled = sampled;
    if let Some(last) = sampled.last_mut() {
        *last = *points.last().expect("non-empty");
    }
    sampled.truncate(limit);
    sampled
}

/// Escapes one dynamic string for HTML text or attributes (Python
/// `_esc`, `html.escape(..., quote=True)`).
fn esc(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            other => out.push(other),
        }
    }
    out
}

/// Renders the document header: title plus the run's meta grid (Python
/// `_header`).
fn header(bundle: &AnalyticsBundle) -> String {
    let meta = &bundle.meta;
    let period = if !meta.start.is_empty() || !meta.end.is_empty() {
        format!(
            "{} \u{2192} {}",
            if meta.start.is_empty() {
                "?"
            } else {
                &meta.start
            },
            if meta.end.is_empty() { "?" } else { &meta.end }
        )
    } else {
        "unknown".to_owned()
    };
    let pairs = [
        ("Symbol", meta.symbol.clone()),
        ("Strategy", meta.strategy_id.clone()),
        ("Period", period),
        ("Bars", fmt_comma(meta.bars as f64, 0)),
        ("Bar length", duration(meta.bar_seconds)),
        (
            "Periods per year",
            fmt_comma(meta.periods_per_year as f64, 0),
        ),
        ("Currency", meta.currency.clone()),
        (
            "Benchmark",
            meta.benchmark_symbol.clone().unwrap_or("\u{2014}".into()),
        ),
        ("Schema", format!("v{}", bundle.schema_version)),
    ];
    let rows: String = pairs
        .iter()
        .map(|(name, value)| format!("<dt>{}</dt><dd>{}</dd>", esc(name), esc(value)))
        .collect();
    format!(
        "<header class=\"card\">\n<h1>Joseph Backtest Tearsheet</h1>\n<p class=\"subtitle\">{} \u{b7} {}</p>\n<dl class=\"meta\">{rows}</dl>\n</header>\n",
        esc(&meta.symbol),
        esc(&meta.strategy_id)
    )
}

/// Humanizes a bar length in seconds (Python `_duration`).
fn duration(bar_seconds: i64) -> String {
    if bar_seconds % 86_400 == 0 {
        let days = bar_seconds / 86_400;
        return if days == 1 {
            "1 day".into()
        } else {
            format!("{days} days")
        };
    }
    if bar_seconds % 3600 == 0 {
        let hours = bar_seconds / 3600;
        return if hours == 1 {
            "1 hour".into()
        } else {
            format!("{hours} hours")
        };
    }
    if bar_seconds % 60 == 0 {
        let minutes = bar_seconds / 60;
        return if minutes == 1 {
            "1 min".into()
        } else {
            format!("{minutes} mins")
        };
    }
    if bar_seconds == 1 {
        "1 sec".into()
    } else {
        format!("{bar_seconds} sec")
    }
}

/// Renders the category-grouped metrics table (Python
/// `_metrics_section`).
fn metrics_section(bundle: &AnalyticsBundle) -> String {
    let mut order: Vec<(String, i64)> = bundle
        .categories
        .iter()
        .map(|category| (category.key.clone(), category.order))
        .collect();
    order.sort_by(|left, right| left.0.cmp(&right.0));
    let order_of = |key: &str| {
        order
            .iter()
            .find(|(candidate, _)| candidate == key)
            .map_or(999, |(_, value)| *value)
    };
    let label_of = |key: &str| -> String {
        bundle
            .categories
            .iter()
            .find(|category| category.key == key)
            .map_or_else(|| key.to_owned(), |category| category.label.clone())
    };
    // The Python service groups the metrics dict in its insertion
    // order; the parsed bundle keeps the contract's key order.
    let mut categories: Vec<String> = Vec::new();
    let mut groups: Vec<Vec<(String, &AnalyticsMetric)>> = Vec::new();
    for (key, metric) in &bundle.metrics {
        let index = match categories
            .iter()
            .position(|category| category == &metric.category)
        {
            Some(index) => index,
            None => {
                categories.push(metric.category.clone());
                groups.push(Vec::new());
                categories.len() - 1
            }
        };
        groups[index].push((key.clone(), metric));
    }
    let mut indexed: Vec<(usize, &str)> = categories
        .iter()
        .enumerate()
        .map(|(index, key)| (index, key.as_str()))
        .collect();
    indexed.sort_by(|left, right| {
        order_of(left.1)
            .cmp(&order_of(right.1))
            .then_with(|| left.1.cmp(right.1))
    });
    let mut sections = String::new();
    for (_, category_key) in indexed {
        let index = categories
            .iter()
            .position(|category| category == category_key)
            .expect("a collected category");
        let rows: String = groups[index]
            .iter()
            .map(|(key, metric)| metric_row(key, metric, bundle))
            .collect();
        sections.push_str(&format!(
            "<section class=\"card\" id=\"cat-{}\">\n<h2>{}</h2>\n<table>\n<thead><tr><th>Key</th><th>Metric</th><th style=\"text-align:right\">Value</th><th>Description</th></tr></thead>\n<tbody>{rows}</tbody>\n</section>\n",
            esc(category_key),
            esc(&label_of(category_key)),
        ));
    }
    sections
}

/// Renders one metrics table row (Python `_metric_row`).
fn metric_row(key: &str, metric: &AnalyticsMetric, bundle: &AnalyticsBundle) -> String {
    let value = format_value(metric.value, &metric.fmt, &bundle.meta.currency);
    format!(
        "<tr class=\"{}\"><td class=\"key\"><code>{}</code></td><td>{}</td><td class=\"value\">{}</td><td class=\"desc\">{}</td></tr>",
        row_class(metric),
        esc(key),
        esc(&metric.label),
        esc(&value),
        esc(&metric.description)
    )
}

/// Renders the equity chart card with its log-scale toggle (Python
/// `_equity_section`).
fn equity_section(series: &super::bundle::AnalyticsSeries) -> String {
    if series.equity.is_empty() {
        return empty_card("chart-equity", "Equity curve", "equity");
    }
    let equity = downsample(&series.equity, MAX_CHART_POINTS);
    let benchmark = match &series.benchmark_equity {
        Some(points) if !points.is_empty() => downsample(points, MAX_CHART_POINTS),
        _ => Vec::new(),
    };
    let mut legend = "<p class=\"legend\"><span class=\"swatch\"></span>Strategy".to_owned();
    if !benchmark.is_empty() {
        legend.push_str("<span class=\"swatch bench\"></span>Benchmark");
    }
    legend.push_str("</p>");
    let linear = equity_svg(&equity, &benchmark, false, "eq-linear");
    let log = equity_svg(&equity, &benchmark, true, "eq-log");
    format!(
        "<section class=\"card\" id=\"chart-equity\">\n<h2>Equity curve</h2>\n<button class=\"toggle\" id=\"eq-toggle\" type=\"button\" onclick=\"jtToggleLog()\">Log</button>\n{linear}\n{log}\n{legend}\n</section>\n"
    )
}

/// Renders one equity-curve SVG, linear or log scaled (Python
/// `_equity_svg`).
fn equity_svg(
    equity: &[(i64, f64)],
    benchmark: &[(i64, f64)],
    log: bool,
    element_id: &str,
) -> String {
    let equity = normalize(equity);
    let benchmark = normalize(benchmark);
    let mut times: Vec<i64> = equity.iter().map(|point| point.0).collect();
    times.extend(benchmark.iter().map(|point| point.0));
    let mut values: Vec<f64> = equity.iter().map(|point| point.1).collect();
    values.extend(benchmark.iter().map(|point| point.1));
    if log {
        for value in &mut values {
            *value = value.max(1e-9).log10();
        }
    }
    let (low, high) = extent(&values);
    let (t0, t1) = time_range(&times);
    let mut tag = format!(
        "<svg id=\"{}\" viewBox=\"0 0 {} {}\" role=\"img\" aria-label=\"Equity curve\"",
        esc(element_id),
        fmt_whole(CHART_WIDTH),
        fmt_whole(CHART_HEIGHT)
    );
    if element_id == "eq-log" {
        tag.push_str(" style=\"display:none\"");
    }
    tag.push('>');
    let equity_times: Vec<i64> = equity.iter().map(|point| point.0).collect();
    let mut parts = vec![tag, grid_and_labels(&equity_times, low, high, log)];
    let baseline = y_for(if log { 0.0 } else { 1.0 }, low, high);
    parts.push(format!(
        "<line x1=\"{}\" y1=\"{baseline:.1}\" x2=\"{}\" y2=\"{baseline:.1}\" stroke=\"#d0d7de\" stroke-dasharray=\"4 4\"/>",
        fmt_whole(PAD_LEFT),
        fmt_whole(CHART_WIDTH - PAD_RIGHT)
    ));
    if !benchmark.is_empty() {
        parts.push(polyline(
            &pair_coords(&benchmark, t0, t1, low, high),
            "class=\"bench\" stroke=\"#8b949e\" fill=\"none\" stroke-dasharray=\"6 4\"",
        ));
    }
    parts.push(polyline(
        &pair_coords(&equity, t0, t1, low, high),
        "stroke=\"#2f6feb\" fill=\"none\"",
    ));
    parts.push("</svg>".to_owned());
    parts.join("\n")
}

/// Renders the underwater (drawdown) area chart card (Python
/// `_drawdown_section`).
fn drawdown_section(series: &super::bundle::AnalyticsSeries) -> String {
    let points = downsample(&series.drawdown, MAX_CHART_POINTS);
    if points.is_empty() {
        return empty_card("chart-drawdown", "Drawdown", "drawdown");
    }
    let values: Vec<f64> = points.iter().map(|point| point.1).collect();
    let low = values.iter().copied().fold(0.0_f64, f64::min);
    let high = 0.0;
    let times: Vec<i64> = points.iter().map(|point| point.0).collect();
    let (t0, t1) = time_range(&times);
    let coords = pair_coords(&points, t0, t1, low, high);
    let baseline = y_for(0.0, low, high);
    let interior: String = coords
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect::<Vec<_>>()
        .join(" L ");
    let area = format!(
        "M {:.1},{baseline:.1} L {interior} L {:.1},{baseline:.1} Z",
        coords[0].0,
        coords[coords.len() - 1].0
    );
    format!(
        "<section class=\"card\" id=\"chart-drawdown\">\n<h2>Drawdown</h2>\n<svg viewBox=\"0 0 {} {}\" role=\"img\" aria-label=\"Drawdown under water\">\n{}\n<path d=\"{area}\" fill=\"rgba(207,34,46,0.30)\" stroke=\"#cf222e\" stroke-width=\"1\"/>\n</svg>\n<p class=\"legend\"><span class=\"swatch dd\"></span>Under water (fraction of peak)</p>\n</section>\n",
        fmt_whole(CHART_WIDTH),
        fmt_whole(CHART_HEIGHT),
        grid_and_labels(&times, low, high, false)
    )
}

/// Renders the monthly-returns heatmap grid card (Python
/// `_heatmap_section`).
fn heatmap_section(series: &super::bundle::AnalyticsSeries) -> String {
    let months = recent_months(&series.monthly_returns, MAX_HEATMAP_MONTHS);
    let mut cells: Vec<((i64, i64), f64)> = Vec::new();
    let mut years: Vec<i64> = Vec::new();
    for (key, value) in months {
        let (year, month) = split_month(&key);
        let Some(year) = year else { continue };
        if !years.contains(&year) {
            years.push(year);
        }
        cells.push(((year, month), value));
    }
    if cells.is_empty() {
        return empty_card("chart-monthly", "Monthly returns", "monthly");
    }
    years.sort();
    let max_abs = cells
        .iter()
        .map(|(_, value)| value.abs())
        .fold(0.0_f64, f64::max);
    let (cell_w, cell_h) = (46.0, 26.0);
    let (left, top) = (52.0, 26.0);
    let width = left + 12.0 * cell_w + 8.0;
    let height = top + years.len() as f64 * cell_h + 8.0;
    let mut parts = vec![format!(
        "<svg viewBox=\"0 0 {:.0} {:.0}\" role=\"img\" aria-label=\"Monthly returns heatmap\">",
        width, height
    )];
    for month in 1..=12 {
        let x = left + (month - 1) as f64 * cell_w + cell_w / 2.0;
        parts.push(format!(
            "<text x=\"{:.0}\" y=\"16\" font-size=\"10\" fill=\"#57606a\" text-anchor=\"middle\">{}</text>",
            x, MONTHS[month - 1]
        ));
    }
    for (row, year) in years.iter().enumerate() {
        let y = top + row as f64 * cell_h;
        parts.push(format!(
            "<text x=\"{:.0}\" y=\"{:.0}\" font-size=\"11\" fill=\"#24292f\" text-anchor=\"end\">{year}</text>",
            left - 8.0,
            y + cell_h / 2.0 + 4.0
        ));
        for month in 1..=12 {
            let x = left + (month - 1) as f64 * cell_w;
            let value = cells
                .iter()
                .find(|((cell_year, cell_month), _)| *cell_year == *year && *cell_month == month)
                .map(|(_, value)| *value);
            parts.push(heatmap_cell(x, y, cell_w, cell_h, value, max_abs));
        }
    }
    parts.push("</svg>".to_owned());
    format!(
        "<section class=\"card\" id=\"chart-monthly\">\n<h2>Monthly returns</h2>\n{}\n<p class=\"legend\">Green: positive month, red: negative; shading scales with magnitude.</p>\n</section>\n",
        parts.join("\n")
    )
}

/// Renders one heatmap cell (Python `_heatmap_cell`).
fn heatmap_cell(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
    value: Option<f64>,
    max_abs: f64,
) -> String {
    let Some(value) = value else {
        return format!(
            "<rect x=\"{x:.0}\" y=\"{y:.0}\" width=\"{:.0}\" height=\"{:.0}\" rx=\"3\" fill=\"#eaeef2\"/>",
            width - 2.0,
            height - 2.0
        );
    };
    let alpha = 0.12
        + 0.73
            * (if max_abs > 0.0 {
                value.abs() / max_abs
            } else {
                0.0
            });
    let colour = if value >= 0.0 {
        "26,127,55"
    } else {
        "207,34,46"
    };
    let text = format!(
        "<text x=\"{:.0}\" y=\"{:.0}\" font-size=\"10\" fill=\"#1f2328\" text-anchor=\"middle\">{:.1}%</text>",
        x + width / 2.0,
        y + height / 2.0 + 4.0,
        value * 100.0
    );
    format!(
        "<rect x=\"{x:.0}\" y=\"{y:.0}\" width=\"{:.0}\" height=\"{:.0}\" rx=\"3\" fill=\"rgba({colour},{alpha:.2})\"/>{}",
        width - 2.0,
        height - 2.0,
        text
    )
}

/// Renders the rolling-Sharpe line chart card (Python
/// `_rolling_section`).
fn rolling_section(series: &super::bundle::AnalyticsSeries) -> String {
    let points = downsample(&series.rolling_sharpe, MAX_CHART_POINTS);
    if points.is_empty() {
        return empty_card("chart-rolling", "Rolling Sharpe", "rolling Sharpe");
    }
    let values: Vec<f64> = points.iter().map(|point| point.1).collect();
    let (low, high) = extent(&values);
    let times: Vec<i64> = points.iter().map(|point| point.0).collect();
    let (t0, t1) = time_range(&times);
    let mut parts = vec![format!(
        "<svg viewBox=\"0 0 {} {}\" role=\"img\" aria-label=\"Rolling Sharpe ratio\">",
        fmt_whole(CHART_WIDTH),
        fmt_whole(CHART_HEIGHT)
    )];
    parts.push(grid_and_labels(&times, low, high, false));
    if low <= 0.0 && 0.0 <= high {
        let zero = y_for(0.0, low, high);
        parts.push(format!(
            "<line x1=\"{}\" y1=\"{zero:.1}\" x2=\"{}\" y2=\"{zero:.1}\" stroke=\"#57606a\" stroke-dasharray=\"4 4\"/>",
            fmt_whole(PAD_LEFT),
            fmt_whole(CHART_WIDTH - PAD_RIGHT)
        ));
    }
    parts.push(polyline(
        &pair_coords(&points, t0, t1, low, high),
        "stroke=\"#2f6feb\" fill=\"none\"",
    ));
    parts.push("</svg>".to_owned());
    format!(
        "<section class=\"card\" id=\"chart-rolling\">\n<h2>Rolling Sharpe</h2>\n{}\n<p class=\"legend\">Annualized rolling-window Sharpe; the dashed line marks zero.</p>\n</section>\n",
        parts.join("\n")
    )
}

/// Renders a chart card's empty-state placeholder (Python
/// `_empty_card`).
fn empty_card(section_id: &str, title: &str, noun: &str) -> String {
    format!(
        "<section class=\"card\" id=\"{}\">\n<h2>{}</h2>\n<p class=\"empty\">No {} data.</p>\n</section>\n",
        esc(section_id),
        esc(title),
        esc(noun)
    )
}

/// Renders an SVG polyline from scaled coordinates (Python
/// `_polyline`): empty for fewer than two points, which SVG cannot
/// stroke.
fn polyline(coords: &[(f64, f64)], style: &str) -> String {
    if coords.len() < 2 {
        return String::new();
    }
    let joined: Vec<String> = coords
        .iter()
        .map(|(x, y)| format!("{x:.1},{y:.1}"))
        .collect();
    format!("<polyline points=\"{}\" {style}/>", joined.join(" "))
}

/// Renders the grid lines and axis labels shared by line charts
/// (Python `_grid_and_labels`).
fn grid_and_labels(times: &[i64], low: f64, high: f64, log: bool) -> String {
    let mut parts: Vec<String> = Vec::new();
    let usable = CHART_HEIGHT - PAD_TOP - PAD_BOTTOM;
    for fraction in [0.0, 0.5, 1.0] {
        let y = PAD_TOP + fraction * usable;
        parts.push(format!(
            "<line x1=\"{}\" y1=\"{y:.1}\" x2=\"{}\" y2=\"{y:.1}\" stroke=\"#eaeef2\"/>",
            fmt_whole(PAD_LEFT),
            fmt_whole(CHART_WIDTH - PAD_RIGHT)
        ));
    }
    for (fraction, value) in [(0.0, high), (0.5, (low + high) / 2.0), (1.0, low)] {
        let y = PAD_TOP + fraction * usable;
        let label = if log {
            fmt_g(10.0_f64.powf(value), 3)
        } else {
            fmt_g(value, 3)
        };
        parts.push(format!(
            "<text x=\"{}\" y=\"{:.1}\" font-size=\"10\" fill=\"#57606a\" text-anchor=\"end\">{}</text>",
            fmt_whole(PAD_LEFT - 6.0),
            y + 4.0,
            esc(&label)
        ));
    }
    if !times.is_empty() {
        parts.push(format!(
            "<text x=\"{}\" y=\"{}\" font-size=\"10\" fill=\"#57606a\">{}</text>",
            fmt_whole(PAD_LEFT),
            fmt_whole(CHART_HEIGHT - 8.0),
            esc(&date_label(times[0]))
        ));
        parts.push(format!(
            "<text x=\"{}\" y=\"{}\" font-size=\"10\" fill=\"#57606a\" text-anchor=\"end\">{}</text>",
            fmt_whole(CHART_WIDTH - PAD_RIGHT),
            fmt_whole(CHART_HEIGHT - 8.0),
            esc(&date_label(*times.last().expect("non-empty")))
        ));
    }
    parts.join("\n")
}

/// Formats a timestamp as a UTC `MM-DD` axis label (Python
/// `_date_label`).
fn date_label(time_ms: i64) -> String {
    let (month, day) = utc_month_day(time_ms);
    format!("{month:02}-{day:02}")
}

/// Maps `(time_ms, value)` pairs to viewBox coordinates (Python
/// `_pair_coords`): horizontal position is time-proportional across
/// the shared `t0` to `t1` range.
fn pair_coords(pairs: &[(i64, f64)], t0: i64, t1: i64, low: f64, high: f64) -> Vec<(f64, f64)> {
    let span_x = CHART_WIDTH - PAD_LEFT - PAD_RIGHT;
    let usable = CHART_HEIGHT - PAD_TOP - PAD_BOTTOM;
    pairs
        .iter()
        .map(|&(time_ms, value)| {
            let x = if t1 == t0 {
                PAD_LEFT
            } else {
                PAD_LEFT + (time_ms - t0) as f64 / (t1 - t0) as f64 * span_x
            };
            let y = if high == low {
                PAD_TOP + usable / 2.0
            } else {
                PAD_TOP + (1.0 - (value - low) / (high - low)) * usable
            };
            (x, y)
        })
        .collect()
}

/// Maps one vertical-scale value to a viewBox y coordinate (Python
/// `_y_for`).
fn y_for(value: f64, low: f64, high: f64) -> f64 {
    let usable = CHART_HEIGHT - PAD_TOP - PAD_BOTTOM;
    if high == low {
        return PAD_TOP + usable / 2.0;
    }
    let fraction = (value - low) / (high - low);
    PAD_TOP + (1.0 - fraction) * usable
}

/// Computes the shared horizontal range of one chart's times (Python
/// `_time_range`).
fn time_range(times: &[i64]) -> (i64, i64) {
    if times.is_empty() {
        return (0, 0);
    }
    let mut min = times[0];
    let mut max = times[0];
    for time in times {
        min = min.min(*time);
        max = max.max(*time);
    }
    (min, max)
}

/// Divides a series by its first value, relative performance (Python
/// `_normalize`): a non-positive or zero first value leaves the series
/// unchanged.
fn normalize(points: &[(i64, f64)]) -> Vec<(i64, f64)> {
    if points.is_empty() || points[0].1 <= 0.0 {
        return points.to_vec();
    }
    let base = points[0].1;
    points
        .iter()
        .map(|&(time_ms, value)| (time_ms, value / base))
        .collect()
}

/// Computes a padded `(low, high)` extent over the values (Python
/// `_extent`): empty yields `(0, 1)`, flat inputs pad by five percent.
fn extent(values: &[f64]) -> (f64, f64) {
    if values.is_empty() {
        return (0.0, 1.0);
    }
    let low = values.iter().copied().fold(f64::INFINITY, f64::min);
    let high = values.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    if low == high {
        let pad = (low.abs() * 0.05).max(0.05);
        return (low - pad, high + pad);
    }
    let span = high - low;
    (low - span * 0.05, high + span * 0.05)
}

/// Keeps the most recent months of a monthly-returns mapping (Python
/// `_recent_months`), ascending.
fn recent_months(
    monthly: &std::collections::BTreeMap<String, f64>,
    limit: usize,
) -> Vec<(String, f64)> {
    let items: Vec<(String, f64)> = monthly
        .iter()
        .map(|(key, value)| (key.clone(), *value))
        .collect();
    if items.len() > limit {
        items[items.len() - limit..].to_vec()
    } else {
        items
    }
}

/// Parses a `YYYY-MM` heatmap key (Python `_split_month`).
fn split_month(key: &str) -> (Option<i64>, i64) {
    let parts: Vec<&str> = key.split('-').collect();
    if parts.len() != 2 {
        return (None, 0);
    }
    let (Ok(year), Ok(month)) = (parts[0].parse::<i64>(), parts[1].parse::<i64>()) else {
        return (None, 0);
    };
    if !(1..=12).contains(&month) {
        return (None, 0);
    }
    (Some(year), month)
}

/// Formats a whole number without an exponent or separators (the
/// Python `:.0f` of the viewBox constants).
fn fmt_whole(value: f64) -> String {
    format!("{value:.0}")
}

/// Formats one fixed-decimal number the way Python's `:.Nf` does.
fn fmt_fixed(value: f64, decimals: usize) -> String {
    format!("{value:.decimals$}")
}

/// Formats one number with thousands separators and fixed decimals
/// (Python's `:,.Nf`).
fn fmt_comma(value: f64, decimals: usize) -> String {
    group_digits(&fmt_fixed(value, decimals))
}

/// Inserts thousands separators into the integer part of `text`.
fn group_digits(text: &str) -> String {
    let (sign, rest) = match text.strip_prefix('-') {
        Some(rest) => ("-", rest),
        None => ("", text),
    };
    let (int, frac) = match rest.split_once('.') {
        Some((int, frac)) => (int.to_owned(), format!(".{frac}")),
        None => (rest.to_owned(), String::new()),
    };
    let chars: Vec<char> = int.chars().collect();
    let mut out = String::from(sign);
    for (index, ch) in chars.iter().enumerate() {
        if index > 0 && (chars.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(*ch);
    }
    out.push_str(&frac);
    out
}

/// Formats one number the way Python's `%g` does at `precision`
/// significant digits: scientific outside the exponent window, fixed
/// with trailing zeros stripped inside it.
fn fmt_g(value: f64, precision: usize) -> String {
    if value.is_nan() {
        return "nan".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 {
            "inf".to_owned()
        } else {
            "-inf".to_owned()
        };
    }
    let precision = precision.max(1);
    if value == 0.0 {
        return "0".to_owned();
    }
    let exp = value.abs().log10().floor() as i32;
    if exp < -4 || exp >= precision as i32 {
        // Scientific: mantissa at precision-1 decimals, zeros stripped.
        let text = format!("{:.*e}", precision - 1, value);
        let (mantissa, exponent) = text.split_once('e').expect("an exponent");
        let mantissa = strip_zeros(mantissa);
        let exp: i32 = exponent.parse().expect("an exponent");
        let sign = if exp < 0 { '-' } else { '+' };
        format!("{mantissa}e{sign}{:02}", exp.abs())
    } else {
        let decimals = (precision as i32 - 1 - exp).max(0) as usize;
        strip_zeros(&format!("{value:.decimals$}"))
    }
}

/// Strips the trailing zeros (and a trailing dot) Python's `%g` drops.
fn strip_zeros(text: &str) -> String {
    if let Some((int, frac)) = text.split_once('.') {
        let frac = frac.trim_end_matches('0');
        if frac.is_empty() {
            int.to_owned()
        } else {
            format!("{int}.{frac}")
        }
    } else {
        text.to_owned()
    }
}

/// Returns the UTC month and day of a timestamp.
fn utc_month_day(time_ms: i64) -> (i64, i64) {
    let (_, month, day) = utc_ymd(time_ms);
    (month, day)
}

/// Returns the UTC `(year, month, day)` of a timestamp (the days
/// algorithm, Hinnant's civil-from-days).
fn utc_ymd(time_ms: i64) -> (i64, i64, i64) {
    let days = time_ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m, d)
}
