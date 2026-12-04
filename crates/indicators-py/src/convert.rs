// SPDX-License-Identifier: AGPL-3.0-only
//! Conversions from loosely typed caller values to validated Rust inputs.
//!
//! Python passes numbers, booleans and strings without knowing the Rust
//! [`Value`] variant an input expects; these functions use the spec to pick
//! it, so `length=20.0` reaches an integer input as `20` and a color input
//! accepts `"#2962ff"`. Everything else is validated by
//! [`joseph_indicators::Params::resolve`].

use crate::describe;
use jiff::tz::{Offset, TimeZone};
use joseph_indicators::{Builtin, IndicatorError, InputKind, Params, Spec, Value};
use serde_json::Value as Json;

/// A request the bindings cannot accept.
#[derive(Debug, thiserror::Error)]
pub enum BindingError {
    /// The built-in rejected the indicator ID or an input.
    #[error(transparent)]
    Indicator(#[from] IndicatorError),
    /// An input bar is malformed.
    #[error("bar {index}: {reason}")]
    Bar {
        /// Zero-based position of the bar in the input.
        index: usize,
        /// Human-readable reason.
        reason: String,
    },
    /// The time zone is not one the bindings can parse.
    #[error("time zone `{name}`: {reason}")]
    TimeZone {
        /// Time zone as given.
        name: String,
        /// Human-readable reason.
        reason: String,
    },
}

/// A caller value before it is matched to an input kind.
#[derive(Clone, Debug, PartialEq)]
pub enum Arg {
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// A string.
    Text(String),
}

/// Returns the built-in registered under `id`.
///
/// # Errors
///
/// Returns [`IndicatorError::UnknownIndicator`] when no built-in has `id`.
pub fn builtin(id: &str) -> Result<&'static Builtin, IndicatorError> {
    joseph_indicators::by_id(id).ok_or_else(|| IndicatorError::UnknownIndicator(id.into()))
}

/// Parses a `#rgb`, `#rrggbb` or `#rrggbbaa` `text` into `0xRRGGBBAA`.
pub fn parse_color(text: &str) -> Option<u32> {
    let digits = text.strip_prefix('#')?;
    if !digits.chars().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let expanded = match digits.len() {
        3 => digits.chars().flat_map(|digit| [digit, digit]).collect(),
        6 | 8 => digits.to_owned(),
        _ => return None,
    };
    let rgba = u32::from_str_radix(&expanded, 16).ok()?;
    Some(if expanded.len() == 6 {
        (rgba << 8) | 0xff
    } else {
        rgba
    })
}

/// Returns `arg` as the [`Value`] variant that an input of `kind` expects.
///
/// Values that fit no variant pass through unchanged, so
/// [`Params::resolve`] reports them with its own message.
fn value_for(kind: &InputKind, arg: &Arg) -> Value {
    match (kind, arg) {
        (InputKind::Int { .. }, Arg::Float(number))
            if number.fract() == 0.0 && number.abs() < 9.0e15 =>
        {
            // The guard keeps the float integral and inside the exactly
            // representable integer range, so the cast is lossless.
            Value::Int(*number as i64)
        }
        (InputKind::Color, Arg::Text(text)) => {
            parse_color(text).map_or_else(|| Value::Text(text.clone()), Value::Color)
        }
        (InputKind::Color, Arg::Int(number)) => {
            u32::try_from(*number).map_or(Value::Int(*number), Value::Color)
        }
        (_, Arg::Int(number)) => Value::Int(*number),
        (_, Arg::Float(number)) => Value::Float(*number),
        (_, Arg::Bool(flag)) => Value::Bool(*flag),
        (_, Arg::Text(text)) => Value::Text(text.clone()),
    }
}

/// Returns `args` as typed overrides for `spec`.
///
/// # Errors
///
/// Returns [`IndicatorError::UnknownInput`] for an ID `spec` does not declare.
pub fn overrides(
    spec: &Spec,
    args: &[(String, Arg)],
) -> Result<Vec<(String, Value)>, IndicatorError> {
    args.iter()
        .map(|(id, arg)| {
            let input = spec
                .input(id)
                .ok_or_else(|| IndicatorError::UnknownInput(id.clone()))?;
            Ok((id.clone(), value_for(&input.kind, arg)))
        })
        .collect()
}

/// Returns `overrides` borrowed in the form [`Params::resolve`] takes.
pub fn borrowed(overrides: &[(String, Value)]) -> Vec<(&str, Value)> {
    overrides
        .iter()
        .map(|(id, value)| (id.as_str(), value.clone()))
        .collect()
}

/// Returns every input value and every plot's drawing shift of `spec` with
/// `args` applied, as `{"params": {...}, "offsets": {...}}`.
///
/// # Errors
///
/// Returns the [`IndicatorError`] of the first rejected input.
pub fn validate(spec: &Spec, args: &[(String, Arg)]) -> Result<Json, IndicatorError> {
    let typed = overrides(spec, args)?;
    let params = Params::resolve(spec, &borrowed(&typed))?;
    let values = spec.inputs.iter().map(|input| {
        let chosen = typed
            .iter()
            .rev()
            .find(|(id, _)| id == input.id)
            .map_or(&input.default, |(_, value)| value);
        let resolved = match (&input.kind, chosen) {
            (InputKind::Float { .. }, Value::Int(number)) => Value::Float(*number as f64),
            _ => chosen.clone(),
        };
        (input.id.to_owned(), describe::value(&resolved))
    });
    let offsets = spec
        .plots
        .iter()
        .map(|plot| (plot.id.to_owned(), Json::from(plot.offset.resolve(&params))));
    Ok(describe::object([
        ("params".to_owned(), describe::object(values)),
        ("offsets".to_owned(), describe::object(offsets)),
    ]))
}

/// Parses a signed `±HH[:MM]` or `±HHMM` offset in `text`.
fn fixed_offset(text: &str) -> Option<Offset> {
    let (sign, rest) = match text.as_bytes().first()? {
        b'+' => (1, &text[1..]),
        b'-' => (-1, &text[1..]),
        _ => return None,
    };
    let (hours, minutes) = match rest.split_once(':') {
        Some((hours, minutes)) => (hours, minutes),
        None if rest.len() == 4 => rest.split_at(2),
        None => (rest, "0"),
    };
    if hours.is_empty()
        || hours.len() > 2
        || minutes.len() > 2
        || !hours
            .chars()
            .chain(minutes.chars())
            .all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let hours: i32 = hours.parse().ok()?;
    let minutes: i32 = minutes.parse().ok()?;
    if hours > 25 || minutes > 59 {
        return None;
    }
    Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()
}

/// Returns the time zone named `name`, read from `tzif` data when given.
///
/// Without data, `name` is `UTC`, a fixed offset such as `+05:30`, or a
/// POSIX TZ string such as `EST5EDT,M3.2.0,M11.1.0`. IANA names need the
/// zone's TZif data, which the Python wrapper reads from the system or the
/// `tzdata` package.
///
/// # Errors
///
/// Returns [`BindingError::TimeZone`] when `name` or `tzif` does not parse.
pub fn time_zone(name: &str, tzif: Option<&[u8]>) -> Result<TimeZone, BindingError> {
    let fail = |reason: String| BindingError::TimeZone {
        name: name.into(),
        reason,
    };
    if let Some(data) = tzif {
        return TimeZone::tzif(name, data).map_err(|error| fail(error.to_string()));
    }
    if matches!(name, "" | "UTC" | "Etc/UTC" | "Z" | "utc") {
        return Ok(TimeZone::UTC);
    }
    if let Some(offset) = fixed_offset(name) {
        return Ok(TimeZone::fixed(offset));
    }
    TimeZone::posix(name).map_err(|_| {
        fail(
            "pass UTC, a fixed offset such as +05:30, a POSIX TZ string, or the \
             zone's TZif data"
                .into(),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the spec of the built-in `id`.
    fn spec(id: &str) -> &'static Spec {
        &builtin(id).expect("the built-in is registered").spec
    }

    /// Checks hex color parsing in all three lengths and its rejections.
    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#2962ff"), Some(0x2962_ffff));
        assert_eq!(parse_color("#2962ff80"), Some(0x2962_ff80));
        assert_eq!(parse_color("#abc"), Some(0xaabb_ccff));
        assert_eq!(parse_color("2962ff"), None);
        assert_eq!(parse_color("#2962fg"), None);
        assert_eq!(parse_color("#2962f"), None);
    }

    /// Checks that integral floats reach integer inputs and colors parse.
    #[test]
    fn matches_args_to_input_kinds() {
        let typed = overrides(
            spec("ema"),
            &[
                ("length".into(), Arg::Float(30.0)),
                ("source".into(), Arg::Text("hl2".into())),
            ],
        )
        .expect("ema declares both inputs");
        assert_eq!(typed[0].1, Value::Int(30));
        assert_eq!(typed[1].1, Value::Text("hl2".into()));
        assert_eq!(
            value_for(&InputKind::Color, &Arg::Text("#ff0000".into())),
            Value::Color(0xff00_00ff)
        );
        assert_eq!(
            value_for(&InputKind::Int { min: 1, max: 9 }, &Arg::Float(1.5)),
            Value::Float(1.5)
        );
        assert_eq!(
            overrides(spec("ema"), &[("nope".into(), Arg::Int(1))]),
            Err(IndicatorError::UnknownInput("nope".into()))
        );
    }

    /// Checks resolved values, widened floats and resolved offsets.
    #[test]
    fn validates_params_and_offsets() {
        let resolved = validate(spec("bb"), &[("mult".into(), Arg::Int(3))])
            .expect("bb accepts an integer multiplier");
        assert_eq!(resolved["params"]["mult"].as_f64(), Some(3.0));
        assert_eq!(resolved["params"]["length"], 20);
        assert!(
            resolved["offsets"]
                .as_object()
                .is_some_and(|offsets| !offsets.is_empty())
        );
        let error = validate(spec("bb"), &[("length".into(), Arg::Int(0))])
            .expect_err("length zero is out of range");
        assert!(matches!(error, IndicatorError::InvalidInput { .. }));
    }

    /// Checks UTC, fixed offsets, POSIX strings and a rejected name.
    #[test]
    fn parses_time_zones() {
        assert_eq!(time_zone("UTC", None).ok(), Some(TimeZone::UTC));
        let fixed = time_zone("+05:30", None).expect("a fixed offset parses");
        assert_eq!(
            fixed.to_fixed_offset().ok(),
            Offset::from_seconds(19_800).ok()
        );
        assert!(time_zone("-0500", None).is_ok());
        assert!(time_zone("EST5EDT,M3.2.0,M11.1.0", None).is_ok());
        assert!(time_zone("America/New_York", None).is_err());
        assert!(time_zone("UTC", Some(b"not tzif")).is_err());
    }
}
