// SPDX-License-Identifier: AGPL-3.0-only
//! Input values validated against an indicator spec.

use crate::bar::PriceSource;
use crate::spec::{InputKind, Rgba, Spec};
use std::collections::BTreeMap;
use std::fmt;

/// A typed input value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// An integer.
    Int(i64),
    /// A float.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// Text, a choice option, or a source name.
    Text(String),
    /// A color as `0xRRGGBBAA`.
    Color(u32),
}

/// A request that a built-in cannot accept.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum IndicatorError {
    /// No built-in is registered under the ID.
    UnknownIndicator(String),
    /// The spec declares no input with the ID.
    UnknownInput(String),
    /// The value's type or range does not match the input's declaration.
    InvalidInput {
        /// ID of the rejected input.
        id: String,
        /// Human-readable reason.
        reason: String,
    },
}

impl fmt::Display for IndicatorError {
    /// Writes a message naming the rejected indicator or input to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownIndicator(id) => write!(formatter, "unknown indicator `{id}`"),
            Self::UnknownInput(id) => write!(formatter, "unknown input `{id}`"),
            Self::InvalidInput { id, reason } => write!(formatter, "input `{id}`: {reason}"),
        }
    }
}

impl std::error::Error for IndicatorError {}

/// A complete, validated set of input values for one spec.
#[derive(Clone, Debug, PartialEq)]
pub struct Params {
    /// Value of every declared input, keyed by input ID.
    values: BTreeMap<&'static str, Value>,
}

impl Params {
    /// Returns the defaults of `spec` with `overrides` applied.
    ///
    /// Integers are accepted for float inputs. Unknown IDs, mismatched types,
    /// out-of-range numbers, unlisted choices and unknown sources are errors.
    pub fn resolve(spec: &Spec, overrides: &[(&str, Value)]) -> Result<Self, IndicatorError> {
        let mut values: BTreeMap<&'static str, Value> = spec
            .inputs
            .iter()
            .map(|input| (input.id, input.default.clone()))
            .collect();
        for (id, value) in overrides {
            let input = spec
                .input(id)
                .ok_or_else(|| IndicatorError::UnknownInput((*id).into()))?;
            let invalid = |reason: &str| IndicatorError::InvalidInput {
                id: (*id).into(),
                reason: reason.into(),
            };
            let accepted = match (&input.kind, value) {
                (InputKind::Int { min, max }, Value::Int(number)) => {
                    if !(min..=max).contains(&number) {
                        return Err(invalid(&format!("must be between {min} and {max}")));
                    }
                    value.clone()
                }
                (InputKind::Float { min, max, .. }, Value::Float(_) | Value::Int(_)) => {
                    let number = match value {
                        Value::Int(number) => *number as f64,
                        Value::Float(number) => *number,
                        _ => unreachable!("matched numeric value"),
                    };
                    if !number.is_finite() || number < *min || number > *max {
                        return Err(invalid(&format!("must be between {min} and {max}")));
                    }
                    Value::Float(number)
                }
                (InputKind::Bool, Value::Bool(_)) | (InputKind::Color, Value::Color(_)) => {
                    value.clone()
                }
                (InputKind::Text, Value::Text(_)) => value.clone(),
                (InputKind::Symbol, Value::Text(text)) => {
                    if text.trim().is_empty() {
                        return Err(invalid("must name a symbol"));
                    }
                    value.clone()
                }
                (InputKind::Choice(options), Value::Text(text)) => {
                    if !options.contains(&text.as_str()) {
                        return Err(invalid("is not one of the listed options"));
                    }
                    value.clone()
                }
                (InputKind::Source, Value::Text(text)) => {
                    if PriceSource::from_name(text).is_none() {
                        return Err(invalid("is not a known price source"));
                    }
                    value.clone()
                }
                _ => return Err(invalid("has the wrong type")),
            };
            values.insert(input.id, accepted);
        }
        Ok(Self { values })
    }

    /// Returns the value of input `id`.
    ///
    /// # Panics
    ///
    /// Panics if the spec these params were resolved from declares no `id`,
    /// which is a programming error in the built-in.
    fn value(&self, id: &str) -> &Value {
        self.values
            .get(id)
            .unwrap_or_else(|| panic!("built-in reads undeclared input `{id}`"))
    }

    /// Returns integer input `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not an integer input.
    pub fn int(&self, id: &str) -> i64 {
        match self.value(id) {
            Value::Int(number) => *number,
            other => panic!("input `{id}` is {other:?}, not an integer"),
        }
    }

    /// Returns integer input `id` as a window length of at least one.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not an integer input.
    pub fn len(&self, id: &str) -> usize {
        usize::try_from(self.int(id).max(1)).unwrap_or(usize::MAX)
    }

    /// Returns float input `id`; integer inputs are widened.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not numeric.
    pub fn float(&self, id: &str) -> f64 {
        match self.value(id) {
            Value::Float(number) => *number,
            Value::Int(number) => *number as f64,
            other => panic!("input `{id}` is {other:?}, not a number"),
        }
    }

    /// Returns boolean input `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not a boolean input.
    pub fn bool(&self, id: &str) -> bool {
        match self.value(id) {
            Value::Bool(flag) => *flag,
            other => panic!("input `{id}` is {other:?}, not a boolean"),
        }
    }

    /// Returns text, choice, source or symbol input `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not textual.
    pub fn text(&self, id: &str) -> &str {
        match self.value(id) {
            Value::Text(text) => text,
            other => panic!("input `{id}` is {other:?}, not text"),
        }
    }

    /// Returns color input `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or not a color input.
    pub fn color(&self, id: &str) -> Rgba {
        match self.value(id) {
            Value::Color(rgba) => Rgba(*rgba),
            other => panic!("input `{id}` is {other:?}, not a color"),
        }
    }

    /// Returns source input `id`.
    ///
    /// # Panics
    ///
    /// Panics if `id` is undeclared or holds an unknown source name, which
    /// [`Params::resolve`] rejects for overrides.
    pub fn source(&self, id: &str) -> PriceSource {
        let name = self.text(id);
        PriceSource::from_name(name)
            .unwrap_or_else(|| panic!("input `{id}` holds unknown source `{name}`"))
    }
}

impl From<i64> for Value {
    /// Wraps `number` as an integer value.
    fn from(number: i64) -> Self {
        Self::Int(number)
    }
}

impl From<i32> for Value {
    /// Wraps `number` as an integer value.
    fn from(number: i32) -> Self {
        Self::Int(number.into())
    }
}

impl From<f64> for Value {
    /// Wraps `number` as a float value.
    fn from(number: f64) -> Self {
        Self::Float(number)
    }
}

impl From<bool> for Value {
    /// Wraps `flag` as a boolean value.
    fn from(flag: bool) -> Self {
        Self::Bool(flag)
    }
}

impl From<&str> for Value {
    /// Wraps `text` as a text, choice or source value.
    fn from(text: &str) -> Self {
        Self::Text(text.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::{Category, Format, Placement, choice, float, length, source, symbol};

    /// Returns a small spec exercising each validated input kind.
    fn spec() -> Spec {
        Spec {
            id: "test",
            name: "Test",
            short_name: "T",
            category: Category::Trend,
            placement: Placement::Pane,
            format: Format::Price,
            inputs: vec![
                length(14),
                source("close"),
                float("mult", "Multiplier", 2.0, 0.1, 10.0, 0.1),
                choice("mode", "Mode", "a", &["a", "b"]),
                symbol("symbol", "Symbol", "NASDAQ:GOOG"),
            ],
            plots: Vec::new(),
            levels: Vec::new(),
            fills: Vec::new(),
        }
    }

    /// Checks defaults, accepted overrides and each rejection.
    #[test]
    fn validates_overrides_against_the_spec() {
        let spec = spec();
        let defaults = Params::resolve(&spec, &[]).unwrap();
        assert_eq!(defaults.len("length"), 14);
        assert_eq!(defaults.source("source"), PriceSource::Close);
        let params = Params::resolve(
            &spec,
            &[("mult", Value::Int(3)), ("mode", Value::Text("b".into()))],
        )
        .unwrap();
        assert_eq!(params.float("mult"), 3.0);
        assert_eq!(params.text("mode"), "b");
        let params = Params::resolve(&spec, &[("symbol", Value::from("NYSE:IBM"))]).unwrap();
        assert_eq!(params.text("symbol"), "NYSE:IBM");
        assert_eq!(
            spec.symbol_inputs()
                .map(|input| input.id)
                .collect::<Vec<_>>(),
            ["symbol"]
        );
        for (id, value) in [
            ("length", Value::Int(0)),
            ("mult", Value::Float(f64::NAN)),
            ("mode", Value::Text("c".into())),
            ("source", Value::Text("vwap".into())),
            ("length", Value::Bool(true)),
            ("symbol", Value::Text(" ".into())),
            ("symbol", Value::Int(1)),
        ] {
            assert!(matches!(
                Params::resolve(&spec, &[(id, value)]),
                Err(IndicatorError::InvalidInput { .. })
            ));
        }
        assert_eq!(
            Params::resolve(&spec, &[("nope", Value::Int(1))]),
            Err(IndicatorError::UnknownInput("nope".into()))
        );
    }
}
