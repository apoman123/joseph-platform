// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Pine inputs as Joseph's `InputSpec` contract, and run input values back
//! into the engine's [`Inputs`].
//!
//! Every Pine input function maps onto one `type`:
//!
//! | Pine | `type` | default | other fields |
//! |---|---|---|---|
//! | `input.int` | `int` | integer | `minimum`, `maximum`, `step`; `options` (numbers) |
//! | `input.float` | `float` | number | as `int` |
//! | `input.bool` | `bool` | boolean | |
//! | `input.string` | `string` | text | `options` |
//! | `input.color` | `color` | `#RRGGBBAA` | |
//! | `input.source` | `source` | `close` | `options`: the eight bar sources |
//! | `input.symbol` | `symbol` | instrument id or ticker | |
//! | `input.timeframe` | `timeframe` | Pine interval text | `options` |
//! | `input.session` | `session` | `0930-1600` | `options` |
//! | `input.time` | `time` | epoch milliseconds | |
//! | `input.price` | `price` | number | |
//! | `input.text_area` | `text_area` | text | |
//! | `input.enum` | `enum` | the member's title | `options`: member titles |
//!
//! Each also carries `group`, `inline`, `tooltip`, `confirm`, `display`
//! (where its value shows: `status_line`, `data_window`; absent for Pine's
//! default rule) and `active_rule` (an `active=` argument the server
//! evaluates).

use joseph_pine::study::{Display, InputDisplay, InputKind, InputSpec, Source};
use joseph_pine::{Inputs, Script, Value as PineValue};
use serde_json::{Map, Value, json};

/// The engine's bounds of an input without `minval`/`maxval`, beyond which
/// a bound is not reported.
const UNBOUNDED_INT: i64 = 1_000_000_000_000;
/// As [`UNBOUNDED_INT`] for floats and prices.
const UNBOUNDED_FLOAT: f64 = 1e15;

/// Truncates `text` to `limit` characters.
pub fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// Returns a JSON number for `value`: an integer when it is one.
fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9e15 {
        json!(value as i64)
    } else {
        json!(value)
    }
}

/// Returns the Pine `type` of an input from its control `kind` and the
/// engine's value type.
fn type_of(kind: &InputKind, value_type: &str) -> &'static str {
    match kind {
        InputKind::Int { .. } => "int",
        InputKind::Float { .. } => "float",
        InputKind::Bool => "bool",
        InputKind::Source => "source",
        InputKind::Choice { .. } if value_type == "enum" => "enum",
        InputKind::Choice { .. } | InputKind::Text => "string",
        InputKind::NumericChoice { .. } if value_type == "int" => "int",
        InputKind::NumericChoice { .. } => "float",
        InputKind::TextArea => "text_area",
        InputKind::Timeframe { .. } => "timeframe",
        InputKind::Session { .. } => "session",
        InputKind::Time => "time",
        InputKind::Price { .. } => "price",
        InputKind::Color => "color",
        InputKind::Symbol => "symbol",
    }
}

/// Returns the saved engine value `value` as JSON for an input of `type`.
fn default_json(value: &PineValue, input_type: &str, zone: &jiff::tz::TimeZone) -> Value {
    match value {
        PineValue::Int(v) => json!(v),
        PineValue::Float(v) if v.is_finite() => json!(v),
        PineValue::Float(_) => Value::Null,
        PineValue::Bool(v) => json!(v),
        PineValue::Text(text) => match input_type {
            "time" => joseph_pine::parse_input_time(text, zone).map_or(Value::Null, |ms| json!(ms)),
            "int" | "float" => text.parse::<f64>().map_or(json!(text), number),
            _ => json!(text),
        },
    }
}

/// Returns one input as an `InputSpec` contract object.
fn input_spec(spec: &InputSpec, value_type: &str, zone: &jiff::tz::TimeZone) -> Value {
    let input_type = type_of(&spec.kind, value_type);
    let mut out = Map::new();
    out.insert(
        "default".into(),
        default_json(&spec.default, input_type, zone),
    );
    out.insert("title".into(), json!(clip(&spec.title, 120)));
    let mut bounds = |min: f64, max: f64, step: f64, unbounded: f64| {
        if min > -unbounded {
            out.insert("minimum".into(), json!(min));
        }
        if max < unbounded {
            out.insert("maximum".into(), json!(max));
        }
        out.insert("step".into(), json!(step));
    };
    match &spec.kind {
        InputKind::Int { min, max, step } => {
            bounds(*min as f64, *max as f64, *step as f64, UNBOUNDED_INT as f64)
        }
        InputKind::Float { min, max, step } | InputKind::Price { min, max, step } => {
            bounds(*min, *max, *step, UNBOUNDED_FLOAT);
        }
        _ => {}
    }
    let options: Option<Vec<Value>> = match &spec.kind {
        InputKind::Source => Some(Source::ALL.iter().map(|s| json!(s.name())).collect()),
        InputKind::Choice { options } => Some(options.iter().map(|o| json!(o)).collect()),
        InputKind::NumericChoice { options, .. } => Some(
            options
                .iter()
                .map(|o| o.parse::<f64>().map_or(json!(o), number))
                .collect(),
        ),
        InputKind::Timeframe {
            options: Some(options),
            ..
        }
        | InputKind::Session {
            options: Some(options),
        } => Some(options.iter().map(|o| json!(o)).collect()),
        _ => None,
    };
    if let Some(options) = options {
        out.insert(
            "options".into(),
            Value::Array(options.into_iter().take(200).collect()),
        );
    }
    if let Some(group) = &spec.group {
        out.insert("group".into(), json!(clip(group, 60)));
    }
    let presentation = &spec.presentation;
    if let Some(tooltip) = &presentation.tooltip {
        out.insert("tooltip".into(), json!(clip(tooltip, 500)));
    }
    out.insert("type".into(), json!(input_type));
    if let Some(inline) = &presentation.inline {
        out.insert("inline".into(), json!(clip(inline, 60)));
    }
    out.insert("confirm".into(), json!(presentation.confirm));
    if let InputDisplay::Mask(mask) = presentation.display {
        let surfaces: Vec<&str> = [
            (Display::STATUS_LINE, "status_line"),
            (Display::DATA_WINDOW, "data_window"),
        ]
        .into_iter()
        .filter(|(surface, _)| mask.contains(*surface))
        .map(|(_, name)| name)
        .collect();
        out.insert("display".into(), json!(surfaces));
    }
    out.insert("active_rule".into(), json!(presentation.has_active_rule));
    Value::Object(out)
}

/// Returns the script's inputs as `(id, InputSpec)` pairs, in declaration
/// order; `timezone` is the exchange's IANA zone, which legacy
/// `input.time` text is read in.
pub fn specs(script: &Script, timezone: &str) -> Vec<(String, Value)> {
    let zone = jiff::tz::TimeZone::get(timezone).unwrap_or(jiff::tz::TimeZone::UTC);
    let types = script.input_value_types();
    script
        .meta()
        .inputs
        .iter()
        .enumerate()
        .map(|(index, spec)| {
            let value_type = types.get(index).copied().unwrap_or("string");
            (spec.id.clone(), input_spec(spec, value_type, &zone))
        })
        .collect()
}

/// Returns the JSON number `value` as the option text of a numeric choice
/// it equals, or as plain text.
fn option_text(value: f64, options: &[String]) -> String {
    options
        .iter()
        .find(|option| option.parse::<f64>().ok() == Some(value))
        .cloned()
        .unwrap_or_else(|| value.to_string())
}

/// Converts run input values (JSON by input id) into engine inputs; values
/// of unknown ids are left out, and the engine coerces or drops values of
/// the wrong kind.
pub fn values(script: &Script, given: &Map<String, Value>) -> Inputs {
    let mut inputs = Inputs::default();
    for spec in &script.meta().inputs {
        let Some(value) = given.get(&spec.id) else {
            continue;
        };
        let converted = match (&spec.kind, value) {
            (InputKind::NumericChoice { options, .. }, Value::Number(n)) => {
                n.as_f64().map(|v| PineValue::Text(option_text(v, options)))
            }
            (InputKind::Time, Value::Number(n)) => {
                n.as_i64().map(|v| PineValue::Text(v.to_string()))
            }
            (_, Value::Bool(flag)) => Some(PineValue::Bool(*flag)),
            (_, Value::Number(n)) => match n.as_i64() {
                Some(int)
                    if !matches!(spec.kind, InputKind::Float { .. } | InputKind::Price { .. }) =>
                {
                    Some(PineValue::Int(int))
                }
                _ => n.as_f64().map(PineValue::Float),
            },
            (_, Value::String(text)) => Some(PineValue::Text(text.clone())),
            _ => None,
        };
        if let Some(converted) = converted {
            inputs.set(&spec.id, converted);
        }
    }
    inputs
}
