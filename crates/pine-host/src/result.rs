// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The engine's outputs as the fields of Joseph's `ScriptResult`.
//!
//! The mapping keeps every Pine output typed while the Terminal's existing
//! painter still draws what it knows:
//!
//! - `plot()` series go to `plots` with their per-bar colour (only where it
//!   differs from the plot's first colour) and `hidden` where the colour is
//!   `na`; `plot_styles[name]` carries the legacy keys (`color`, `style`,
//!   `width`, `offset`, `display`, `hidden`, `line_style`) plus every Pine
//!   option (`pine_style`, `display_flags`, `trackprice`, `histbase`,
//!   `join`, `show_last`, `editable`, `format`, `precision`,
//!   `force_overlay`, `palette`, `title`, `shape`, `arrow`, `role`).
//! - `plotshape`, `plotchar`, `plotarrow`, `plotcandle` and `plotbar` keep
//!   their values as series shown only in the Data Window (so status-line
//!   and Data Window values exist for every output) and draw through
//!   per-bar `bar_visuals` of kind `shape`, `candle` and `bar`; `bgcolor`
//!   and `barcolor` are per-bar `bgcolor` and `barcolor` visuals.
//! - `hline` and `fill` are `hline` and `fill` visuals; labels, lines,
//!   boxes, tables, polylines and linefills are visuals of those kinds with
//!   all their Pine properties.
//! - `alert()` events and triggered `alertcondition()`s are `alerts` on
//!   confirmed bars; the `alertcondition()` declarations, `log.*` entries,
//!   the Pine version, format and the requests are in `pine`.
//!
//! The functions here are pure: the same bundle gives the same JSON in both
//! Market services.

use crate::inputs::clip;
use joseph_pine::drawings::NO_X;
use joseph_pine::strategy::StrategyReport;
use joseph_pine::study::{
    Display, FillBetween, Format, LineStyle, Location, PlotSpec, PlotStyle, ShapeKind,
};
use joseph_pine::{
    AlertKind, Bar, Drawings, INVISIBLE, Inputs, Instance, Meta, Output, Script, XLoc,
};
use serde_json::{Map, Value, json};
use std::collections::HashSet;

/// Most plot series a result holds.
const MAX_PLOTS: usize = 64;
/// Most persistent visuals a result holds.
const MAX_VISUALS: usize = 500;
/// Most per-bar visuals a result holds.
const MAX_BAR_VISUALS: usize = 16_000;
/// Most alert events a result holds.
const MAX_ALERTS: usize = 2_000;

/// What the mapping needs besides the instance.
pub struct Context<'a> {
    /// The chart bars the script ran on.
    pub bars: &'a [Bar],
    /// Nominal bar length in milliseconds, for drawings past the last bar.
    pub bar_ms: i64,
    /// Joseph's role of the script version.
    pub role: &'a str,
    /// Whether the last bar is still forming.
    pub forming: bool,
    /// Whether alert events of the forming bar are kept (live alert jobs).
    pub provisional_alerts: bool,
}

/// Returns `c` (0xRRGGBBAA) as `#rrggbb`, or `#rrggbbaa` when it is not
/// opaque; None for `na`.
pub fn color_text(c: u32) -> Option<String> {
    if c == INVISIBLE {
        None
    } else if c & 0xFF == 0xFF {
        Some(format!("#{:06x}", c >> 8))
    } else {
        Some(format!("#{c:08x}"))
    }
}

/// Returns a colour as JSON text, or null for `na`.
fn color_json(c: u32) -> Value {
    color_text(c).map_or(Value::Null, Value::String)
}

/// Returns a finite value as JSON, or null.
fn finite(value: f64) -> Value {
    if value.is_finite() {
        json!(value)
    } else {
        Value::Null
    }
}

/// Returns Pine's name of a plot style.
fn pine_style(style: PlotStyle) -> &'static str {
    match style {
        PlotStyle::Line => "line",
        PlotStyle::LineBr => "linebr",
        PlotStyle::StepLine => "stepline",
        PlotStyle::StepLineDiamond => "stepline_diamond",
        PlotStyle::StepLineBr => "steplinebr",
        PlotStyle::Histogram => "histogram",
        PlotStyle::Columns => "columns",
        PlotStyle::Area => "area",
        PlotStyle::AreaBr => "areabr",
        PlotStyle::Circles => "circles",
        PlotStyle::Cross => "cross",
        PlotStyle::Shape => "shape",
        PlotStyle::Candle => "candle",
        PlotStyle::OhlcBar => "bar",
        PlotStyle::Hidden => "hidden",
        PlotStyle::Background => "background",
        PlotStyle::BarColor => "barcolor",
    }
}

/// Returns the legacy painter style of a drawable `plot()` style.
fn legacy_style(style: PlotStyle) -> Option<&'static str> {
    Some(match style {
        PlotStyle::Line | PlotStyle::LineBr => "line",
        PlotStyle::StepLine | PlotStyle::StepLineDiamond | PlotStyle::StepLineBr => "step",
        PlotStyle::Histogram => "histogram",
        PlotStyle::Columns => "columns",
        PlotStyle::Area | PlotStyle::AreaBr => "area",
        PlotStyle::Circles => "circles",
        PlotStyle::Cross => "crosses",
        _ => return None,
    })
}

/// Returns the surfaces of a display mask.
fn display_flags(mask: Display) -> Vec<&'static str> {
    [
        (Display::PANE, "pane"),
        (Display::STATUS_LINE, "status_line"),
        (Display::DATA_WINDOW, "data_window"),
        (Display::PRICE_SCALE, "price_scale"),
    ]
    .into_iter()
    .filter(|(surface, _)| mask.contains(*surface))
    .map(|(_, name)| name)
    .collect()
}

/// Returns a value format as `(format, precision)`.
pub fn format_parts(format: Format) -> (&'static str, Option<u8>) {
    match format {
        Format::Price => ("price", None),
        Format::Fixed(digits) => ("price", Some(digits)),
        Format::Percent(digits) => ("percent", Some(digits)),
        Format::Volume => ("volume", None),
    }
}

/// Returns the legacy and Pine names of a shape and the legacy position of
/// a location.
fn shape_names(kind: ShapeKind) -> (&'static str, &'static str) {
    match kind {
        ShapeKind::TriangleUp => ("triangle_up", "triangleup"),
        ShapeKind::TriangleDown => ("triangle_down", "triangledown"),
        ShapeKind::ArrowUp => ("arrow_up", "arrowup"),
        ShapeKind::ArrowDown => ("arrow_down", "arrowdown"),
        ShapeKind::Circle => ("circle", "circle"),
        ShapeKind::Cross => ("cross", "cross"),
        ShapeKind::XCross => ("xcross", "xcross"),
        ShapeKind::Diamond => ("diamond", "diamond"),
        ShapeKind::Square => ("square", "square"),
        ShapeKind::LabelUp => ("label_up", "labelup"),
        ShapeKind::LabelDown => ("label_down", "labeldown"),
        ShapeKind::Flag => ("flag", "flag"),
        ShapeKind::Char => ("character", "char"),
    }
}

/// Returns the Pine and legacy names of a shape location.
fn location_names(location: Location) -> (&'static str, &'static str) {
    match location {
        Location::AboveBar => ("abovebar", "above"),
        Location::BelowBar => ("belowbar", "below"),
        Location::Top => ("top", "top"),
        Location::Bottom => ("bottom", "bottom"),
        Location::Absolute => ("absolute", "at"),
    }
}

/// Returns a plot's colour on bar `b`: the script's raw colour, else its
/// palette entry; None for `na`.
fn plot_color(spec: &PlotSpec, out: &Output, i: usize, b: usize) -> Option<u32> {
    let raw = out.raw.get(i).and_then(|r| r.get(b)).copied().unwrap_or(0);
    if raw == INVISIBLE {
        return None;
    }
    if raw != 0 {
        return Some(raw);
    }
    let index = out
        .colors
        .get(i)
        .and_then(|c| c.get(b))
        .copied()
        .unwrap_or(0) as usize;
    spec.colors
        .get(index)
        .or(spec.colors.first())
        .map(|(_, c)| *c)
        .filter(|c| *c != INVISIBLE)
}

/// Returns an auxiliary colour (text or wick `k` = 0, border `k` = 1) of a
/// plot on bar `b`, None when unset or `na`.
fn auxiliary(out: &Output, i: usize, b: usize, k: usize) -> Option<u32> {
    let c = out.auxiliary.get(i)?.as_ref()?.get(b)?[k];
    (c != 0 && c != INVISIBLE).then_some(c)
}

/// Returns the value of plot `i` on bar `b` (NaN for `na`).
fn value(out: &Output, i: usize, b: usize) -> f64 {
    out.plots
        .get(i)
        .and_then(|p| p.get(b))
        .copied()
        .unwrap_or(f64::NAN)
}

/// Returns unique series names (at most 64 characters) for the plots, in
/// order: the title, or `Plot N` when it is empty, with ` (2)`, ` (3)`…
/// after repeats.
fn plot_names(meta: &Meta) -> Vec<String> {
    let mut taken: HashSet<String> = HashSet::new();
    meta.plots
        .iter()
        .enumerate()
        .map(|(index, plot)| {
            let base = if plot.title.trim().is_empty() {
                format!("Plot {}", index + 1)
            } else {
                clip(plot.title.trim(), 58)
            };
            let mut name = base.clone();
            let mut k = 2;
            while taken.contains(&name) {
                name = format!("{base} ({k})");
                k += 1;
            }
            taken.insert(name.clone());
            name
        })
        .collect()
}

/// Returns the result series names of a compiled script's value plots
/// (every style but `bgcolor` and `barcolor`) with its default inputs,
/// each with whether its `display` includes `display.pine_screener`.
fn value_plots(meta: &Meta) -> Vec<(String, bool)> {
    let names = plot_names(meta);
    meta.plots
        .iter()
        .zip(names)
        .filter(|(plot, _)| !matches!(plot.style, PlotStyle::Background | PlotStyle::BarColor))
        .map(|(plot, name)| (name, plot.display().contains(Display::PINE_SCREENER)))
        .collect()
}

/// Returns the result series names of a compiled script's value plots
/// with its default inputs, in declaration order.
pub fn series_plots(meta: &Meta) -> Vec<String> {
    value_plots(meta)
        .into_iter()
        .map(|(name, _)| name)
        .collect()
}

/// Returns the names of the plots a compiled script shows in the Pine
/// Screener with its default inputs: the value plots whose `display`
/// includes `display.pine_screener`.
pub fn screener_plots(meta: &Meta) -> Vec<String> {
    value_plots(meta)
        .into_iter()
        .filter_map(|(name, screened)| screened.then_some(name))
        .collect()
}

/// Returns the time of drawing coordinate `x` in `xloc`: a bar index past
/// the last bar steps on by the nominal bar length.
fn x_time(x: i64, xloc: XLoc, ctx: &Context<'_>) -> Value {
    if x == NO_X {
        return Value::Null;
    }
    match xloc {
        XLoc::BarTime => json!(x),
        XLoc::BarIndex => {
            let (Some(first), Some(last)) = (ctx.bars.first(), ctx.bars.last()) else {
                return Value::Null;
            };
            let count = ctx.bars.len() as i64;
            if (0..count).contains(&x) {
                json!(ctx.bars[x as usize].time)
            } else if x >= count {
                json!(
                    last.time
                        .saturating_add((x - count + 1).saturating_mul(ctx.bar_ms))
                )
            } else {
                json!(first.time.saturating_add(x.saturating_mul(ctx.bar_ms)))
            }
        }
    }
}

/// Returns Pine's name of an x-location.
fn xloc_name(xloc: XLoc) -> &'static str {
    match xloc {
        XLoc::BarIndex => "bar_index",
        XLoc::BarTime => "bar_time",
    }
}

/// Builds the plot series, styles and per-bar visuals.
struct Plots<'a> {
    /// The declaration.
    meta: &'a Meta,
    /// The output columns.
    out: &'a Output,
    /// Normalized input values.
    inputs: &'a Inputs,
    /// The run.
    ctx: &'a Context<'a>,
    /// Unique names, by plot index.
    names: Vec<String>,
    /// Series.
    series: Vec<Value>,
    /// Styles by series name.
    styles: Map<String, Value>,
    /// Per-bar visuals.
    bar_visuals: Vec<Value>,
    /// What was left out at a limit.
    notes: Vec<String>,
}

impl<'a> Plots<'a> {
    /// Returns plot `i` re-resolved for the inputs.
    fn spec(&self, i: usize) -> PlotSpec {
        let plot = &self.meta.plots[i];
        plot.resolved(self.inputs).unwrap_or_else(|| plot.clone())
    }

    /// Adds the value series of plot `i` with `style` keys.
    fn add_series(&mut self, i: usize, spec: &PlotSpec, mut style: Map<String, Value>) {
        if self.series.len() >= MAX_PLOTS {
            self.notes.push(format!(
                "plot \"{}\" was left out: a result holds at most {MAX_PLOTS} series",
                self.names[i]
            ));
            return;
        }
        let main = spec.colors.first().map(|(_, c)| *c);
        let points: Vec<Value> = self
            .ctx
            .bars
            .iter()
            .enumerate()
            .map(|(b, bar)| {
                let mut point = Map::new();
                point.insert("time_ms".into(), json!(bar.time));
                point.insert("value".into(), finite(value(self.out, i, b)));
                match plot_color(spec, self.out, i, b) {
                    None => {
                        point.insert("color".into(), Value::Null);
                        point.insert("hidden".into(), json!(true));
                    }
                    Some(c) if Some(c) != main => {
                        point.insert("color".into(), color_json(c));
                    }
                    Some(_) => {
                        point.insert("color".into(), Value::Null);
                    }
                }
                Value::Object(point)
            })
            .collect();
        let options = spec.options.as_ref();
        let display = spec.display();
        style.insert("title".into(), json!(spec.title));
        style.insert("pine_style".into(), json!(pine_style(spec.style)));
        style.insert("display_flags".into(), json!(display_flags(display)));
        style.insert(
            "palette".into(),
            json!(
                spec.colors
                    .iter()
                    .map(|(_, c)| color_json(*c))
                    .collect::<Vec<_>>()
            ),
        );
        style.insert("offset".into(), json!(self.meta.offset(i, self.inputs)));
        style.insert("editable".into(), json!(spec.editable()));
        let (format, precision) = format_parts(spec.format(self.meta.format));
        style.insert("format".into(), json!(format));
        if let Some(precision) = precision {
            style.insert("precision".into(), json!(precision));
        }
        if let Some(options) = options {
            style.insert("trackprice".into(), json!(options.trackprice));
            style.insert("join".into(), json!(options.join));
            style.insert("force_overlay".into(), json!(options.force_overlay));
            if let Some(show_last) = &options.show_last {
                style.insert("show_last".into(), json!(show_last.value(self.inputs)));
            }
            match options.linestyle {
                LineStyle::Solid => {}
                LineStyle::Dashed => {
                    style.insert("line_style".into(), json!("dashed"));
                }
                LineStyle::Dotted => {
                    style.insert("line_style".into(), json!("dotted"));
                }
            }
        }
        if !style.contains_key("color") {
            style.insert("color".into(), main.map_or(Value::Null, color_json));
        }
        let name = self.names[i].clone();
        self.series
            .push(json!({"name": name.clone(), "points": points}));
        self.styles.insert(name, Value::Object(style));
    }

    /// Adds a per-bar visual, if there is room.
    fn add_bar_visual(&mut self, visual: Value) {
        self.bar_visuals.push(visual);
    }

    /// Maps plot `i`.
    fn plot(&mut self, i: usize) {
        let spec = self.spec(i);
        let display = spec.display();
        let mut style = Map::new();
        match spec.style {
            style_kind if legacy_style(style_kind).is_some() => {
                style.insert("style".into(), json!(legacy_style(style_kind)));
                style.insert("width".into(), json!(spec.width));
                style.insert("histbase".into(), finite(spec.base));
                if !display.contains(Display::PANE) {
                    if display.contains(Display::DATA_WINDOW) {
                        style.insert("display".into(), json!("data_window"));
                    } else {
                        style.insert("hidden".into(), json!(true));
                    }
                }
                self.add_series(i, &spec, style);
            }
            PlotStyle::Shape => {
                self.data_window_only(&mut style, display);
                if let Some(shape) = &spec.shape {
                    let (legacy, pine) = shape_names(shape.kind);
                    let (location, _) = location_names(shape.location);
                    let character = spec
                        .options
                        .as_ref()
                        .and_then(|o| o.character.as_deref())
                        .unwrap_or_default();
                    style.insert(
                        "shape".into(),
                        json!({"shape": legacy, "pine_shape": pine, "location": location,
                               "text": shape.text, "size": shape.size, "char": character}),
                    );
                }
                if let Some(arrow) = spec.options.as_ref().and_then(|o| o.arrow) {
                    style.insert(
                        "arrow".into(),
                        json!({"min_height": arrow.min, "max_height": arrow.max,
                               "direction": if arrow.up { "up" } else { "down" }}),
                    );
                }
                self.add_series(i, &spec, style);
                self.shapes(i, &spec);
            }
            PlotStyle::Candle | PlotStyle::OhlcBar => {
                self.data_window_only(&mut style, display);
                style.insert("role".into(), json!("open"));
                self.add_series(i, &spec, style);
                self.candles(i, &spec);
            }
            PlotStyle::Hidden => {
                let candle_part = (1..=3).find(|k| {
                    i >= *k
                        && matches!(
                            self.meta.plots[i - k].style,
                            PlotStyle::Candle | PlotStyle::OhlcBar
                        )
                        && (1..*k).all(|j| self.meta.plots[i - j].style == PlotStyle::Hidden)
                });
                match candle_part {
                    Some(k) => {
                        self.data_window_only(&mut style, display);
                        style.insert("role".into(), json!(["", "high", "low", "close"][k]));
                        style.insert("series_of".into(), json!(self.names[i - k]));
                    }
                    None => {
                        style.insert("hidden".into(), json!(true));
                    }
                }
                self.add_series(i, &spec, style);
            }
            PlotStyle::Background | PlotStyle::BarColor => self.colors(i, &spec),
            _ => {}
        }
    }

    /// Marks a series drawn by per-bar visuals as Data Window only (or
    /// hidden), so the painter leaves it to them.
    fn data_window_only(&self, style: &mut Map<String, Value>, display: Display) {
        if display.contains(Display::DATA_WINDOW) {
            style.insert("display".into(), json!("data_window"));
        } else {
            style.insert("hidden".into(), json!(true));
        }
    }

    /// Adds the shapes of a `plotshape`, `plotchar` or `plotarrow` plot.
    fn shapes(&mut self, i: usize, spec: &PlotSpec) {
        let Some(shape) = &spec.shape else {
            return;
        };
        if !spec.display().contains(Display::PANE) {
            return;
        }
        let options = spec.options.as_ref();
        let character = options
            .and_then(|o| o.character.as_deref())
            .unwrap_or_default()
            .to_owned();
        let force_overlay = options.is_some_and(|o| o.force_overlay);
        let offset = self.meta.offset(i, self.inputs);
        let (legacy, pine) = shape_names(shape.kind);
        let (location, position) = location_names(shape.location);
        for (b, bar) in self.ctx.bars.iter().enumerate() {
            let v = value(self.out, i, b);
            if v.is_nan() || v == 0.0 {
                continue;
            }
            let Some(color) = plot_color(spec, self.out, i, b) else {
                continue;
            };
            let price = if shape.location == Location::Absolute {
                v
            } else {
                bar.close
            };
            let mut data = json!({
                "shape": legacy, "text": shape.text, "position": position,
                "color": color_json(color), "time_ms": bar.time, "price": finite(price),
                "high": finite(bar.high), "low": finite(bar.low),
                "pine_shape": pine, "location": location, "size": shape.size,
                "value": v, "plot": self.names[i], "offset": offset,
                "force_overlay": force_overlay,
            });
            if !character.is_empty() {
                data["char"] = json!(character);
            }
            if let Some(text_color) = auxiliary(self.out, i, b, 0) {
                data["textcolor"] = color_json(text_color);
            }
            if let Some(arrow) = options.and_then(|o| o.arrow) {
                data["arrow_min_height"] = json!(arrow.min);
                data["arrow_max_height"] = json!(arrow.max);
            }
            let id = format!("{}:{}", self.names[i], bar.time);
            self.add_bar_visual(json!({"id": id, "kind": "shape", "data": data}));
        }
    }

    /// Adds the candles or bars of a `plotcandle` or `plotbar` plot.
    fn candles(&mut self, i: usize, spec: &PlotSpec) {
        if i + 3 >= self.meta.plots.len() || !spec.display().contains(Display::PANE) {
            return;
        }
        let kind = if spec.style == PlotStyle::Candle {
            "candle"
        } else {
            "bar"
        };
        let force_overlay = spec.options.as_ref().is_some_and(|o| o.force_overlay);
        for (b, bar) in self.ctx.bars.iter().enumerate() {
            let ohlc = [0, 1, 2, 3].map(|k| value(self.out, i + k, b));
            if ohlc.iter().any(|v| !v.is_finite()) {
                continue;
            }
            let Some(color) = plot_color(spec, self.out, i, b) else {
                continue;
            };
            let mut data = json!({
                "time_ms": bar.time, "name": self.names[i], "open": ohlc[0],
                "high": ohlc[1], "low": ohlc[2], "close": ohlc[3],
                "color": color_json(color), "force_overlay": force_overlay,
            });
            if let Some(wick) = auxiliary(self.out, i, b, 0) {
                data["wickcolor"] = color_json(wick);
            }
            if let Some(border) = auxiliary(self.out, i, b, 1) {
                data["bordercolor"] = color_json(border);
            }
            let id = format!("{}:{}", self.names[i], bar.time);
            self.add_bar_visual(json!({"id": id, "kind": kind, "data": data}));
        }
    }

    /// Adds the per-bar colours of a `bgcolor` or `barcolor` plot.
    fn colors(&mut self, i: usize, spec: &PlotSpec) {
        if !spec.display().contains(Display::PANE) {
            return;
        }
        let background = spec.style == PlotStyle::Background;
        let offset = self.meta.offset(i, self.inputs);
        let force_overlay = spec.options.as_ref().is_some_and(|o| o.force_overlay);
        let show_last = spec
            .options
            .as_ref()
            .and_then(|o| o.show_last.as_ref())
            .map(|s| s.value(self.inputs).max(0) as usize);
        let count = self.ctx.bars.len();
        let first = show_last.map_or(0, |n| count.saturating_sub(n));
        for (b, bar) in self.ctx.bars.iter().enumerate().skip(first) {
            let Some(color) = plot_color(spec, self.out, i, b) else {
                continue;
            };
            let id = format!("{}:{}", self.names[i], bar.time);
            let visual = if background {
                json!({"id": id, "kind": "bgcolor", "data": {
                    "time_ms": bar.time, "color": color_json(color), "opacity": 1.0,
                    "title": spec.title, "offset": offset, "force_overlay": force_overlay,
                }})
            } else {
                json!({"id": id, "kind": "barcolor", "data": {
                    "time_ms": bar.time, "color": color_json(color),
                    "open": finite(bar.open), "high": finite(bar.high),
                    "low": finite(bar.low), "close": finite(bar.close),
                    "title": spec.title, "offset": offset,
                }})
            };
            self.add_bar_visual(visual);
        }
    }
}

/// Returns the `hline` and `fill` visuals.
fn levels_and_fills(
    meta: &Meta,
    out: &Output,
    instance: &Instance,
    names: &[String],
    ctx: &Context<'_>,
) -> Vec<Value> {
    let inputs = instance.inputs();
    let levels = instance.levels();
    let mut visuals = Vec::new();
    for (k, hline) in meta.hlines.iter().enumerate() {
        let (price, color) = levels
            .get(k)
            .copied()
            .unwrap_or((hline.value, Some(hline.color)));
        if !price.is_finite() {
            continue;
        }
        let style = match hline.style {
            LineStyle::Solid => "solid",
            LineStyle::Dashed => "dashed",
            LineStyle::Dotted => "dotted",
        };
        visuals.push(
            json!({"id": format!("hline:{k}"), "kind": "hline", "data": {
                "name": hline.title, "price": price,
                "color": color_json(color.unwrap_or(hline.color)), "style": style,
                "width": hline.width, "hidden": !hline.visible, "editable": hline.editable,
            }}),
        );
    }
    for (f, fill) in meta.fills.iter().enumerate() {
        let (first, second) = match fill.between {
            FillBetween::Plots(a, b) => (
                names.get(a).cloned().unwrap_or_default(),
                names.get(b).cloned().unwrap_or_default(),
            ),
            FillBetween::HLines(a, b) => (format!("hline:{a}"), format!("hline:{b}")),
        };
        let main = fill.colors.first().map_or(INVISIBLE, |(_, c)| *c);
        let bar_color = |b: usize| -> Option<u32> {
            let raw = out
                .fill_raw
                .get(f)
                .and_then(|r| r.get(b))
                .copied()
                .unwrap_or(0);
            if raw == INVISIBLE {
                return None;
            }
            if raw != 0 {
                return Some(raw);
            }
            let index = out
                .fills
                .get(f)
                .and_then(|r| r.get(b))
                .copied()
                .unwrap_or(0) as usize;
            fill.colors
                .get(index)
                .map(|(_, c)| *c)
                .filter(|c| *c != INVISIBLE)
        };
        let colors: Vec<Option<u32>> = (0..ctx.bars.len()).map(bar_color).collect();
        let mut data = json!({
            "first": first, "second": second, "color": color_json(main), "opacity": 1.0,
            "title": fill.title, "fill_gaps": fill.fill_gaps, "editable": fill.editable,
            "hidden": !fill.visible_with(inputs),
        });
        if let Some(show_last) = fill.show_last {
            data["show_last"] = json!(show_last);
        }
        if colors.iter().any(|c| *c != Some(main)) {
            data["colors"] = Value::Array(
                ctx.bars
                    .iter()
                    .zip(&colors)
                    .map(|(bar, c)| json!({"time_ms": bar.time, "color": c.map_or(Value::Null, color_json)}))
                    .collect(),
            );
        }
        if let Some([top, bottom]) = fill.gradient {
            data["gradient"] = json!({
                "top": names.get(top).cloned().unwrap_or_default(),
                "bottom": names.get(bottom).cloned().unwrap_or_default(),
            });
        }
        visuals.push(json!({"id": format!("fill:{f}"), "kind": "fill", "data": data}));
    }
    visuals
}

/// Returns the label, line, box, table, polyline and linefill visuals, in
/// creation order, with the number left out at the visual limit.
fn drawings(d: &Drawings, ctx: &Context<'_>, room: usize) -> (Vec<Value>, usize) {
    let mut all: Vec<(u32, Value)> = Vec::new();
    for l in &d.labels {
        let bar = match l.xloc {
            XLoc::BarIndex => usize::try_from(l.x).ok().and_then(|b| ctx.bars.get(b)),
            XLoc::BarTime => ctx.bars.iter().find(|bar| bar.time == l.x),
        };
        let yloc = l.yloc.trim_start_matches("yloc.");
        let (price, position) = match (yloc, bar) {
            ("abovebar", Some(bar)) => (bar.high, "above"),
            ("belowbar", Some(bar)) => (bar.low, "below"),
            _ => (l.y, "at"),
        };
        let mut data = json!({
            "text": l.text, "time_ms": x_time(l.x, l.xloc, ctx), "price": finite(price),
            "color": color_json(l.color), "position": position,
            "style": l.style, "textcolor": color_json(l.textcolor), "size": l.size,
            "textalign": l.textalign, "tooltip": l.tooltip,
            "text_font_family": l.text_font_family, "text_formatting": l.text_formatting,
            "yloc": yloc, "xloc": xloc_name(l.xloc), "force_overlay": l.force_overlay,
        });
        if l.xloc == XLoc::BarIndex {
            data["bar_index"] = json!(l.x);
        }
        all.push((
            l.id,
            json!({"id": format!("label:{}", l.id), "kind": "label", "data": data}),
        ));
    }
    let line = |l: &joseph_pine::Line| {
        json!({
            "from_ms": x_time(l.x1, l.xloc, ctx), "from_price": finite(l.y1),
            "to_ms": x_time(l.x2, l.xloc, ctx), "to_price": finite(l.y2),
            "color": color_json(l.color), "width": l.width, "style": l.style,
            "extend": l.extend, "xloc": xloc_name(l.xloc), "force_overlay": l.force_overlay,
        })
    };
    for l in &d.lines {
        all.push((
            l.id,
            json!({"id": format!("line:{}", l.id), "kind": "line", "data": line(l)}),
        ));
    }
    for b in &d.boxes {
        all.push((
            b.id,
            json!({"id": format!("box:{}", b.id), "kind": "box", "data": {
                "from_ms": x_time(b.left, b.xloc, ctx), "to_ms": x_time(b.right, b.xloc, ctx),
                "upper": finite(b.top), "lower": finite(b.bottom),
                "color": color_json(b.bgcolor), "opacity": 1.0, "text": b.text,
                "border_color": color_json(b.border_color), "border_width": b.border_width,
                "border_style": b.border_style, "extend": b.extend,
                "text_size": b.text_size, "text_color": color_json(b.text_color),
                "text_halign": b.text_halign, "text_valign": b.text_valign,
                "text_wrap": b.text_wrap, "text_font_family": b.text_font_family,
                "text_formatting": b.text_formatting, "xloc": xloc_name(b.xloc),
                "force_overlay": b.force_overlay,
            }}),
        ));
    }
    for t in &d.tables {
        let rows: Vec<Vec<String>> = (0..t.rows)
            .map(|r| {
                (0..t.columns)
                    .map(|c| {
                        t.cells
                            .get(r * t.columns + c)
                            .map(|cell| cell.text.to_string())
                            .unwrap_or_default()
                    })
                    .collect()
            })
            .collect();
        let cells: Vec<Value> = t
            .cells
            .iter()
            .enumerate()
            .filter(|(_, cell)| **cell != joseph_pine::TableCell::default())
            .map(|(k, cell)| {
                json!({
                    "row": k / t.columns.max(1), "column": k % t.columns.max(1),
                    "text": cell.text, "width": cell.width, "height": cell.height,
                    "text_color": color_json(cell.text_color),
                    "text_halign": cell.text_halign, "text_valign": cell.text_valign,
                    "text_size": cell.text_size, "bgcolor": color_json(cell.bgcolor),
                    "tooltip": cell.tooltip, "text_font_family": cell.text_font_family,
                    "text_formatting": cell.text_formatting,
                })
            })
            .collect();
        let text_color = t
            .cells
            .iter()
            .find(|cell| !cell.text.is_empty())
            .map_or(Value::Null, |cell| color_json(cell.text_color));
        all.push((
            t.id,
            json!({"id": format!("table:{}", t.id), "kind": "table", "data": {
                "rows": rows, "position": t.position, "color": text_color,
                "background": color_json(t.bgcolor), "columns": t.columns, "row_count": t.rows,
                "cells": cells,
                "merges": t.merged.iter().map(|m| json!([m.0, m.1, m.2, m.3])).collect::<Vec<_>>(),
                "frame_color": color_json(t.frame_color), "frame_width": t.frame_width,
                "border_color": color_json(t.border_color), "border_width": t.border_width,
                "force_overlay": t.force_overlay,
            }}),
        ));
    }
    for p in &d.polylines {
        let points: Vec<Value> = p
            .points
            .iter()
            .map(|(x, y)| json!([x_time(*x, p.xloc, ctx), finite(*y)]))
            .collect();
        all.push((
            p.id,
            json!({"id": format!("polyline:{}", p.id), "kind": "polyline", "data": {
                "points": points, "color": color_json(p.line_color), "closed": p.closed,
                "fill": color_json(p.fill_color), "curved": p.curved,
                "line_style": p.line_style, "line_width": p.line_width,
                "xloc": xloc_name(p.xloc), "force_overlay": p.force_overlay,
            }}),
        ));
    }
    for f in &d.linefills {
        all.push((
            f.id,
            json!({"id": format!("linefill:{}", f.id), "kind": "linefill", "data": {
                "first": format!("line:{}", f.a.id), "second": format!("line:{}", f.b.id),
                "color": color_json(f.color), "opacity": 1.0,
                "first_line": line(&f.a), "second_line": line(&f.b),
            }}),
        ));
    }
    all.sort_by_key(|(id, _)| *id);
    let dropped = all.len().saturating_sub(room);
    (
        all.into_iter().skip(dropped).map(|(_, v)| v).collect(),
        dropped,
    )
}

/// Returns the alert events on confirmed bars (and on the forming bar with
/// `provisional`): one per name and bar, the newest [`MAX_ALERTS`].
fn alerts(instance: &Instance, provisional: bool) -> Vec<Value> {
    let mut seen: HashSet<(String, i64)> = HashSet::new();
    let mut events: Vec<Value> = Vec::new();
    for alert in instance.alerts() {
        if alert.forming && !provisional {
            continue;
        }
        let (source, fallback) = match alert.kind {
            AlertKind::Alert => ("alert", "alert"),
            AlertKind::Condition => ("alertcondition", "alertcondition"),
            AlertKind::OrderFill => ("order_fill", "order fill"),
        };
        let name = match alert.kind {
            AlertKind::Condition => clip(alert.title.trim(), 64),
            _ => fallback.to_owned(),
        };
        let name = if name.is_empty() {
            fallback.to_owned()
        } else {
            name
        };
        if !seen.insert((name.clone(), alert.time)) {
            continue;
        }
        let message = if alert.message.trim().is_empty() {
            name.clone()
        } else {
            clip(&alert.message, 500)
        };
        let mut event = json!({
            "name": name, "message": message, "time_ms": alert.time, "severity": "INFO",
            "source": source,
        });
        // Only alert() carries its own frequency; alertcondition() and fills
        // fire as the alert job's frequency says.
        let frequency = alert.freq.trim_start_matches("alert.freq_");
        if alert.kind == AlertKind::Alert
            && matches!(frequency, "once_per_bar" | "once_per_bar_close" | "all")
        {
            event["freq"] = json!(frequency);
        }
        events.push(event);
    }
    let extra = events.len().saturating_sub(MAX_ALERTS);
    events.drain(..extra);
    events
}

/// Returns the filter decision on the last bar: the first
/// `alertcondition()` fired there, or, without one, the first `plot()` is
/// neither `na` nor zero there.
fn matched(script: &Script, instance: &Instance, ctx: &Context<'_>) -> bool {
    let Some(last) = ctx.bars.len().checked_sub(1) else {
        return false;
    };
    if let Some((title, _)) = script.alert_condition_messages().first() {
        return instance
            .alerts()
            .iter()
            .any(|alert| alert.bar == last && &alert.title == title);
    }
    let meta = script.meta();
    meta.plots
        .iter()
        .position(|plot| legacy_style(plot.style).is_some())
        .is_some_and(|i| {
            let v = value(instance.output(), i, last);
            v.is_finite() && v != 0.0
        })
}

/// Returns the logs of the run.
fn logs(instance: &Instance) -> Vec<Value> {
    instance
        .logs()
        .iter()
        .map(|entry| {
            json!({
                "time_ms": entry.time, "bar_index": entry.bar, "level": entry.level,
                "line": entry.line, "message": clip(&entry.message, 2000),
                "provisional": entry.forming,
            })
        })
        .collect()
}

/// Returns the `metrics` of a strategy report: the finite numbers of its
/// top level and of its All tab (`net_profit`, `max_drawdown`, `sharpe`, …),
/// by the report's field names.
fn report_metrics(report: &Value) -> Map<String, Value> {
    let mut metrics = Map::new();
    let numbers = [&report["report"], &report["report"]["all"]];
    for section in numbers {
        for (key, value) in section.as_object().into_iter().flatten() {
            if let Some(number) = value.as_f64().filter(|n| n.is_finite())
                && !metrics.contains_key(key)
            {
                metrics.insert(key.clone(), json!(number));
            }
        }
    }
    metrics
}

/// Returns a strategy report's market orders still waiting after the last
/// closed bar as Joseph's pending `orders`, and the signed position from its
/// fills: what strategy activations turn into entry and exit signals.
///
/// `strategy.entry` and `strategy.order` give `long` or `short`,
/// `strategy.close` gives `close`; each is queued on the last bar at its
/// close, like a Python strategy's order. Limit and stop orders and
/// `strategy.exit` brackets stay in the report only, because activations
/// forward market orders.
fn report_orders(report: &Value, ctx: &Context<'_>) -> (Vec<Value>, f64) {
    let position: f64 = report["fills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|fill| fill["qty"].as_f64())
        .sum();
    let position = if position.abs() < 1e-12 {
        0.0
    } else {
        position
    };
    let Some(last) = ctx
        .bars
        .last()
        .filter(|bar| bar.close.is_finite() && bar.close > 0.0)
    else {
        return (Vec::new(), position);
    };
    if ctx.forming {
        return (Vec::new(), position);
    }
    let orders = report["pending"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|order| order["limit"].is_null() && order["stop"].is_null())
        .filter_map(|order| {
            let action = match order["kind"].as_str()? {
                "entry" | "order" if order["long"] == true => "long",
                "entry" | "order" => "short",
                "close" => "close",
                _ => return None,
            };
            let quantity = order["qty"]
                .as_f64()
                .filter(|q| q.is_finite())
                .unwrap_or(0.0)
                .abs();
            let comment = [order["comment"].as_str(), order["id"].as_str()]
                .into_iter()
                .flatten()
                .find(|text| !text.is_empty())
                .unwrap_or_default();
            Some(json!({
                "time_ms": last.time, "action": action, "quantity": quantity,
                "reference": last.close, "stop": Value::Null, "target": Value::Null,
                "comment": clip(comment, 120), "status": "pending",
                "fill_time_ms": Value::Null,
            }))
        })
        .collect();
    (orders, position)
}

/// Returns the equity curve of a strategy report as plot points.
fn report_equity(report: &Value) -> Vec<Value> {
    report["report"]["equity"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|point| {
            let equity = point["equity"].as_f64().filter(|e| e.is_finite())?;
            Some(json!({"time_ms": point["time_ms"], "value": equity, "color": Value::Null}))
        })
        .collect()
}

/// Returns the worker-shaped reply of a finished run (the `ScriptResult`
/// fields a worker returns), with `pine` holding the Pine-only details;
/// `requests` describes the series the script asked for and `report` is a
/// strategy's Strategy Report.
pub fn reply(
    script: &Script,
    instance: &Instance,
    ctx: &Context<'_>,
    requests: Value,
    report: Option<&StrategyReport>,
) -> Value {
    let meta = script.meta();
    let out = instance.output();
    let inputs = instance.inputs();
    let mut plots = Plots {
        meta,
        out,
        inputs,
        ctx,
        names: plot_names(meta),
        series: Vec::new(),
        styles: Map::new(),
        bar_visuals: Vec::new(),
        notes: Vec::new(),
    };
    for i in 0..meta.plots.len() {
        plots.plot(i);
    }
    let mut visuals = levels_and_fills(meta, out, instance, &plots.names, ctx);
    let room = MAX_VISUALS.saturating_sub(visuals.len());
    let mut notes = std::mem::take(&mut plots.notes);
    if let Some(d) = instance.drawings() {
        let (drawn, dropped) = drawings(d, ctx, room);
        visuals.extend(drawn);
        if dropped > 0 {
            notes.push(format!(
                "the {dropped} oldest drawings were left out: a result holds at most \
                 {MAX_VISUALS} drawings"
            ));
        }
    }
    visuals.truncate(MAX_VISUALS);
    let mut bar_visuals = std::mem::take(&mut plots.bar_visuals);
    if bar_visuals.len() > MAX_BAR_VISUALS {
        let dropped = bar_visuals.len() - MAX_BAR_VISUALS;
        bar_visuals.sort_by_key(|v| v["data"]["time_ms"].as_i64().unwrap_or_default());
        bar_visuals.drain(..dropped);
        notes.push(format!(
            "the {dropped} oldest per-bar shapes and colours were left out: a result holds \
             at most {MAX_BAR_VISUALS}"
        ));
    }
    let (format, precision) = format_parts(meta.format);
    let alertconditions: Vec<Value> = script
        .alert_condition_messages()
        .into_iter()
        .map(|(title, message)| json!({"title": title, "message": message}))
        .collect();
    let mut pine = json!({
        "version": script.version(),
        "format": format,
        "alertconditions": alertconditions,
        "logs": logs(instance),
        "requests": requests,
        "notes": notes,
    });
    if let Some(precision) = precision {
        pine["precision"] = json!(precision);
    }
    let report = report.and_then(|report| serde_json::to_value(report).ok());
    let (metrics, equity) = match &report {
        Some(report) => (report_metrics(report), report_equity(report)),
        None => (Map::new(), Vec::new()),
    };
    let (orders, position) = match &report {
        Some(report) if ctx.role == "strategy" => report_orders(report, ctx),
        _ => (Vec::new(), 0.0),
    };
    if let Some(report) = report {
        pine["strategy"] = report;
    }
    let matched = (ctx.role == "filter").then(|| matched(script, instance, ctx));
    let events = if ctx.role == "filter" {
        Vec::new()
    } else {
        alerts(instance, ctx.provisional_alerts)
    };
    json!({
        "plots": plots.series,
        "fills": [],
        "orders": orders,
        "position_size": position,
        "matched": matched,
        "alerts": events,
        "visuals": visuals,
        "bar_visuals": bar_visuals,
        "plot_styles": plots.styles,
        "equity_curve": equity,
        "metrics": metrics,
        "pine": pine,
    })
}

/// Tests the colour helpers.
#[cfg(test)]
mod tests {
    use super::*;

    /// Writes opaque colours with six digits and others with eight.
    #[test]
    fn writes_colors() {
        assert_eq!(color_text(0x2196F3FF).as_deref(), Some("#2196f3"));
        assert_eq!(color_text(0x2196F380).as_deref(), Some("#2196f380"));
        assert_eq!(color_text(INVISIBLE), None);
    }
}
