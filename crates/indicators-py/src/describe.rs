// SPDX-License-Identifier: AGPL-3.0-only
//! Plain JSON descriptions of specs, input values, steps and drawings.
//!
//! Python receives these as dicts, lists, strings and numbers, so callers
//! never depend on Rust types. Colors are `#rrggbbaa` strings and missing
//! numbers are `null` (the batch series keep `NaN`, see [`crate::python`]).

use joseph_indicators::{
    Category, Drawing, FillSpec, Format, InputKind, InputSpec, LevelSpec, LineStyle, Placement,
    PlotOffset, PlotSpec, PlotStyle, ProfileRow, Rgba, Spec, Value,
};
use serde_json::{Map, Value as Json, json};

/// Returns `color` as a lowercase `#rrggbbaa` string.
pub fn hex(color: Rgba) -> String {
    format!("#{:08x}", color.0)
}

/// Returns `number` as a JSON number, or `null` when it is not finite.
pub fn number(number: f64) -> Json {
    serde_json::Number::from_f64(number).map_or(Json::Null, Json::Number)
}

/// Returns the stable snake-case name of `category`.
pub fn category_name(category: Category) -> &'static str {
    match category {
        Category::MovingAverage => "moving_average",
        Category::Bands => "bands",
        Category::Trend => "trend",
        Category::Oscillator => "oscillator",
        Category::Volatility => "volatility",
        Category::Volume => "volume",
        Category::Drawing => "drawing",
        Category::Chart => "chart",
    }
}

/// Returns the stable snake-case name of `style`.
pub fn plot_style_name(style: PlotStyle) -> &'static str {
    match style {
        PlotStyle::Line => "line",
        PlotStyle::StepLine => "step_line",
        PlotStyle::Histogram => "histogram",
        PlotStyle::Columns => "columns",
        PlotStyle::Circles => "circles",
        PlotStyle::Area => "area",
        PlotStyle::Shape => "shape",
        PlotStyle::Background => "background",
    }
}

/// Returns the stable lowercase name of `style`.
pub fn line_style_name(style: LineStyle) -> &'static str {
    match style {
        LineStyle::Solid => "solid",
        LineStyle::Dashed => "dashed",
        LineStyle::Dotted => "dotted",
    }
}

/// Returns `value` as JSON, writing colors as `#rrggbbaa` strings.
pub fn value(value: &Value) -> Json {
    match value {
        Value::Int(number) => json!(number),
        Value::Float(number) => self::number(*number),
        Value::Bool(flag) => json!(flag),
        Value::Text(text) => json!(text),
        Value::Color(rgba) => json!(hex(Rgba(*rgba))),
    }
}

/// Returns the description of `input`: ID, title, kind, default and bounds.
fn input(input: &InputSpec) -> Json {
    let (kind, min, max, step, options) = match &input.kind {
        InputKind::Int { min, max } => ("int", json!(min), json!(max), json!(1), Json::Null),
        InputKind::Float { min, max, step } => (
            "float",
            number(*min),
            number(*max),
            number(*step),
            Json::Null,
        ),
        InputKind::Bool => ("bool", Json::Null, Json::Null, Json::Null, Json::Null),
        InputKind::Choice(options) => {
            ("choice", Json::Null, Json::Null, Json::Null, json!(options))
        }
        InputKind::Source => (
            "source",
            Json::Null,
            Json::Null,
            Json::Null,
            json!(
                joseph_indicators::PriceSource::ALL
                    .iter()
                    .map(|source| source.name())
                    .collect::<Vec<_>>()
            ),
        ),
        InputKind::Text => ("text", Json::Null, Json::Null, Json::Null, Json::Null),
        InputKind::Symbol => ("symbol", Json::Null, Json::Null, Json::Null, Json::Null),
        InputKind::Color => ("color", Json::Null, Json::Null, Json::Null, Json::Null),
    };
    json!({
        "id": input.id,
        "title": input.title,
        "kind": kind,
        "default": value(&input.default),
        "min": min,
        "max": max,
        "step": step,
        "options": options,
        "group": input.group,
    })
}

/// Returns the description of `offset`, tagged by `kind`.
pub fn offset(offset: PlotOffset) -> Json {
    match offset {
        PlotOffset::None => json!({"kind": "none"}),
        PlotOffset::Fixed(bars) => json!({"kind": "fixed", "bars": bars}),
        PlotOffset::Input(id) => json!({"kind": "input", "input": id}),
        PlotOffset::Linear { input, factor, add } => {
            json!({"kind": "linear", "input": input, "factor": factor, "add": add})
        }
    }
}

/// Returns the description of `plot`: ID, title, style, color and offset.
fn plot(plot: &PlotSpec) -> Json {
    json!({
        "id": plot.id,
        "title": plot.title,
        "style": plot_style_name(plot.style),
        "color": hex(plot.color),
        "width": plot.width,
        "visible": plot.visible,
        "offset": offset(plot.offset),
    })
}

/// Returns the description of `level`: title, value, color and dash style.
fn level(level: &LevelSpec) -> Json {
    json!({
        "title": level.title,
        "value": number(level.value),
        "color": hex(level.color),
        "style": line_style_name(level.style),
    })
}

/// Returns the description of `fill`, tagged by what it spans.
fn fill(fill: &FillSpec) -> Json {
    let (kind, upper, lower, color) = match fill {
        FillSpec::Plots {
            upper,
            lower,
            color,
        } => ("plots", upper, lower, color),
        FillSpec::Levels {
            upper,
            lower,
            color,
        } => ("levels", upper, lower, color),
    };
    json!({"kind": kind, "upper": upper, "lower": lower, "color": hex(*color)})
}

/// Returns the complete description of `spec` as one JSON object.
pub fn spec(spec: &Spec) -> Json {
    let (format, precision) = match spec.format {
        Format::Price => ("price", Json::Null),
        Format::Volume => ("volume", Json::Null),
        Format::Percent => ("percent", Json::Null),
        Format::Fixed { precision } => ("fixed", json!(precision)),
    };
    json!({
        "id": spec.id,
        "name": spec.name,
        "short_name": spec.short_name,
        "category": category_name(spec.category),
        "placement": match spec.placement {
            Placement::Overlay => "overlay",
            Placement::Pane => "pane",
        },
        "format": format,
        "precision": precision,
        "inputs": spec.inputs.iter().map(input).collect::<Vec<_>>(),
        "plots": spec.plots.iter().map(plot).collect::<Vec<_>>(),
        "levels": spec.levels.iter().map(level).collect::<Vec<_>>(),
        "fills": spec.fills.iter().map(fill).collect::<Vec<_>>(),
    })
}

/// Returns the description of one volume-profile `row`.
fn profile_row(row: &ProfileRow) -> Json {
    json!({
        "low": number(row.low),
        "high": number(row.high),
        "up_volume": number(row.up_volume),
        "down_volume": number(row.down_volume),
    })
}

/// Returns the description of `drawing`, tagged by `kind`.
pub fn drawing(drawing: &Drawing) -> Json {
    match drawing {
        Drawing::Line {
            from_ms,
            from_price,
            to_ms,
            to_price,
            extend_right,
            color,
            style,
        } => json!({
            "kind": "line",
            "from_ms": from_ms,
            "from_price": number(*from_price),
            "to_ms": to_ms,
            "to_price": number(*to_price),
            "extend_left": false,
            "extend_right": extend_right,
            "width": 1,
            "color": hex(*color),
            "style": line_style_name(*style),
        }),
        Drawing::Segment {
            from_ms,
            from_price,
            to_ms,
            to_price,
            extend_left,
            extend_right,
            width,
            color,
            style,
        } => json!({
            "kind": "line",
            "from_ms": from_ms,
            "from_price": number(*from_price),
            "to_ms": to_ms,
            "to_price": number(*to_price),
            "extend_left": extend_left,
            "extend_right": extend_right,
            "width": width,
            "color": hex(*color),
            "style": line_style_name(*style),
        }),
        Drawing::Label {
            time_ms,
            price,
            text,
            color,
        } => json!({
            "kind": "label",
            "time_ms": time_ms,
            "price": number(*price),
            "text": text,
            "color": hex(*color),
            "side_x": 0,
            "side_y": 0,
        }),
        Drawing::SideLabel {
            time_ms,
            price,
            text,
            color,
            side_x,
            side_y,
        } => json!({
            "kind": "label",
            "time_ms": time_ms,
            "price": number(*price),
            "text": text,
            "color": hex(*color),
            "side_x": side_x,
            "side_y": side_y,
        }),
        Drawing::Box {
            from_ms,
            to_ms,
            top,
            bottom,
            color,
        } => json!({
            "kind": "box",
            "from_ms": from_ms,
            "to_ms": to_ms,
            "top": number(*top),
            "bottom": number(*bottom),
            "color": hex(*color),
        }),
        Drawing::Profile {
            from_ms,
            to_ms,
            rows,
            poc,
            value_area,
        } => json!({
            "kind": "profile",
            "from_ms": from_ms,
            "to_ms": to_ms,
            "rows": rows.iter().map(profile_row).collect::<Vec<_>>(),
            "poc": poc,
            "value_area": [value_area.0, value_area.1],
        }),
        Drawing::Table { header, rows } => json!({
            "kind": "table",
            "header": header,
            "rows": rows,
        }),
        Drawing::Fill {
            from_ms,
            to_ms,
            upper_from,
            upper_to,
            lower_from,
            lower_to,
            extend_left,
            extend_right,
            color,
        } => json!({
            "kind": "fill",
            "from_ms": from_ms,
            "to_ms": to_ms,
            "upper_from": number(*upper_from),
            "upper_to": number(*upper_to),
            "lower_from": number(*lower_from),
            "lower_to": number(*lower_to),
            "extend_left": extend_left,
            "extend_right": extend_right,
            "color": hex(*color),
        }),
    }
}

/// Returns the per-bar color overrides `colors` as hex strings or `null`.
pub fn colors(colors: &[Option<Rgba>]) -> Json {
    Json::Array(
        colors
            .iter()
            .map(|color| color.map_or(Json::Null, |rgba| json!(hex(rgba))))
            .collect(),
    )
}

/// Returns a JSON object of `entries`, keeping their order.
pub fn object(entries: impl IntoIterator<Item = (String, Json)>) -> Json {
    Json::Object(entries.into_iter().collect::<Map<_, _>>())
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_indicators::{by_id, registry};

    /// Checks that every built-in describes as an object with its plots.
    #[test]
    fn describes_every_builtin() {
        for builtin in registry() {
            let described = spec(&builtin.spec);
            assert_eq!(described["id"], builtin.spec.id);
            assert_eq!(
                described["plots"].as_array().map(Vec::len),
                Some(builtin.spec.plots.len())
            );
            assert_eq!(
                described["inputs"].as_array().map(Vec::len),
                Some(builtin.spec.inputs.len())
            );
        }
    }

    /// Checks the color, offset and input encodings on concrete built-ins.
    #[test]
    fn encodes_colors_offsets_and_sources() {
        assert_eq!(hex(Rgba(0x2962_ffff)), "#2962ffff");
        assert_eq!(number(f64::NAN), Json::Null);
        let ema = spec(&by_id("ema").expect("ema is registered").spec);
        assert_eq!(ema["placement"], "overlay");
        let source = ema["inputs"]
            .as_array()
            .and_then(|inputs| inputs.iter().find(|input| input["id"] == "source"))
            .expect("ema has a source input");
        assert_eq!(source["kind"], "source");
        assert_eq!(source["default"], "close");
        assert!(
            offset(PlotOffset::Linear {
                input: "length",
                factor: -1,
                add: 1
            })["factor"]
                == -1
        );
    }
}
