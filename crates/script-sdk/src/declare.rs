// SPDX-License-Identifier: MIT
//! Script declarations and the typed inputs resolved from them.
//!
//! A [`Declaration`] is the Rust counterpart of the Python class attributes
//! (`ID`, `TITLE`, `INPUTS`, ...). It serializes to the same JSON object as
//! Python's `joseph_script.declarations`, so the host validates both languages
//! with one catalog schema and builds one settings dialog.

use crate::ScriptError;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::fmt;

/// Longest input or plot name, in characters.
pub const MAX_NAME_CHARS: usize = 64;

/// Most inputs one script may declare.
pub const MAX_INPUTS: usize = 64;

/// Most additional series one script may declare (Python's catalog rule).
pub const MAX_REQUESTS: usize = 4;

/// Most bars an ordinary request may fetch (Python `SeriesRequest`).
pub const MAX_REQUEST_LIMIT: u64 = 500;

/// Most bars an intrabar request may fetch (Python `SeriesRequest`).
pub const MAX_INTRABAR_LIMIT: u64 = 5000;

/// The resolutions a request or period may name (the contract
/// `Timeframe`), plus `auto`, which an intrabar request alone may use.
pub const TIMEFRAME_TOKENS: [&str; 21] = [
    "1s", "5s", "15s", "30s", "1m", "3m", "5m", "10m", "15m", "30m", "45m", "1h", "2h", "4h", "6h",
    "8h", "12h", "1d", "1w", "1M", "auto",
];

/// The bar fields an intrabar request may wait for (Python `SeriesRequest`).
pub const UNLESS_FIELDS: [&str; 3] = ["quote_turnover", "trade_count", "taker_buy_volume"];

/// The calendar periods a script may declare (Python's `PERIODS` rule).
pub const PERIOD_TIMEFRAMES: [&str; 3] = ["1d", "1w", "1M"];

/// One additional series declared with [`Declaration::request`], mirroring
/// Python's `joseph_script.Request`: the host fetches the closed bars of
/// another symbol or resolution, and the script reads them with
/// [`crate::Context::request`] without future-bar leakage.
///
/// Serializes to the same JSON as Python's `Request.to_json`: `tf`,
/// `instrument_id` and `limit` always, `intrabars`, `tf_input`, `unless`
/// and `unless_input` only when set.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Request {
    /// Resolution such as "4h"; an intrabar request may use "auto" and the
    /// host picks the chart's lower timeframe.
    pub tf: String,
    /// Canonical symbol; the chart's own when `None`.
    #[serde(default)]
    pub instrument_id: Option<String>,
    /// Most closed source bars, one through five hundred (five thousand
    /// for intrabars).
    #[serde(default = "default_request_limit")]
    pub limit: u64,
    /// Lower-timeframe bars inside the chart bars, read with
    /// [`crate::Context::intrabars`].
    #[serde(default, skip_serializing_if = "is_false")]
    pub intrabars: bool,
    /// Input whose value, unless "auto", replaces `tf`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tf_input: String,
    /// Bar field whose absence fetches intrabars; the others skip them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unless: String,
    /// Boolean input switching `unless` on.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unless_input: String,
}

/// Returns five hundred, the default of [`Request::limit`].
fn default_request_limit() -> u64 {
    MAX_REQUEST_LIMIT
}

/// Returns whether `value` is false, the skip condition of the optional
/// request fields.
fn is_false(value: &bool) -> bool {
    !*value
}

impl Request {
    /// Returns an ordinary request of resolution `tf` on the chart's
    /// symbol, bounded to five hundred closed bars.
    pub fn new(tf: impl Into<String>) -> Self {
        Self {
            tf: tf.into(),
            instrument_id: None,
            limit: MAX_REQUEST_LIMIT,
            intrabars: false,
            tf_input: String::new(),
            unless: String::new(),
            unless_input: String::new(),
        }
    }

    /// Returns this request on symbol `instrument_id` instead of the
    /// chart's own.
    pub fn symbol(mut self, instrument_id: impl Into<String>) -> Self {
        self.instrument_id = Some(instrument_id.into());
        self
    }

    /// Returns this request bounded to `limit` closed bars.
    pub fn limit(mut self, limit: u64) -> Self {
        self.limit = limit;
        self
    }

    /// Returns this request reading lower-timeframe bars inside the chart
    /// bars with [`crate::Context::intrabars`].
    pub fn intrabars(mut self, intrabars: bool) -> Self {
        self.intrabars = intrabars;
        self
    }

    /// Returns this request whose `tf` input `name` replaces unless its
    /// value is "auto".
    pub fn tf_input(mut self, name: impl Into<String>) -> Self {
        self.tf_input = name.into();
        self
    }

    /// Returns this request fetching intrabars only for chart bars that
    /// lack the bar field `name`.
    pub fn unless(mut self, field: impl Into<String>) -> Self {
        self.unless = field.into();
        self
    }

    /// Returns this request applying `unless` only while the boolean
    /// input `name` is true.
    pub fn unless_input(mut self, name: impl Into<String>) -> Self {
        self.unless_input = name.into();
        self
    }
}

/// A typed default or option value of a declared input.
#[derive(Clone, Debug, PartialEq)]
pub enum InputValue {
    /// A checkbox.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// A real number.
    Float(f64),
    /// Text, a choice option or a `#rrggbb` color.
    Text(String),
}

impl InputValue {
    /// Returns this value as JSON.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Bool(value) => Value::Bool(*value),
            Self::Int(value) => Value::from(*value),
            Self::Float(value) => serde_json::Number::from_f64(*value)
                .map(Value::Number)
                .unwrap_or(Value::Null),
            Self::Text(value) => Value::String(value.clone()),
        }
    }

    /// Converts the JSON `value` of an input, or returns `None` for arrays,
    /// objects, null and non-finite numbers.
    pub fn from_json(value: &Value) -> Option<Self> {
        match value {
            Value::Bool(value) => Some(Self::Bool(*value)),
            Value::Number(number) => match number.as_i64() {
                Some(value) => Some(Self::Int(value)),
                None => number
                    .as_f64()
                    .filter(|value| value.is_finite())
                    .map(Self::Float),
            },
            Value::String(value) => Some(Self::Text(value.clone())),
            _ => None,
        }
    }

    /// Returns the numeric value of an `Int` or `Float`.
    fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(value) => Some(*value as f64),
            Self::Float(value) => Some(*value),
            _ => None,
        }
    }

    /// Returns whether `other` holds the same value, comparing numbers by
    /// magnitude so `20` equals `20.0`.
    fn same_as(&self, other: &Self) -> bool {
        match (self.as_f64(), other.as_f64()) {
            (Some(left), Some(right)) => left == right,
            _ => self == other,
        }
    }
}

impl From<bool> for InputValue {
    /// Returns a boolean input value from `value`.
    fn from(value: bool) -> Self {
        Self::Bool(value)
    }
}

impl From<i64> for InputValue {
    /// Returns an integer input value from `value`.
    fn from(value: i64) -> Self {
        Self::Int(value)
    }
}

impl From<i32> for InputValue {
    /// Returns an integer input value from `value`.
    fn from(value: i32) -> Self {
        Self::Int(i64::from(value))
    }
}

impl From<f64> for InputValue {
    /// Returns a real input value from `value`.
    fn from(value: f64) -> Self {
        Self::Float(value)
    }
}

impl From<&str> for InputValue {
    /// Returns a text input value copied from `value`.
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

impl From<String> for InputValue {
    /// Returns a text input value holding `value`.
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

/// The typed control an input needs, like Pine's `input.*` functions.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// A whole number.
    Int,
    /// A real number.
    Float,
    /// A checkbox.
    Bool,
    /// Free text.
    String,
    /// A `#rrggbb` color.
    Color,
    /// A bar price source.
    Source,
    /// A symbol picker.
    Symbol,
    /// A resolution picker.
    Timeframe,
    /// A trading session.
    Session,
    /// An epoch-milliseconds time.
    Time,
    /// A price level.
    Price,
    /// A multi-line text box.
    TextArea,
    /// A choice among members.
    Enum,
}

/// A settings-dialog surface where an input's value shows.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplaySurface {
    /// The chart's status line.
    StatusLine,
    /// The data window.
    DataWindow,
}

/// Returns the human name of `kind` for error messages.
fn kind_label(kind: InputKind) -> &'static str {
    match kind {
        InputKind::Int => "an integer",
        InputKind::Float | InputKind::Price | InputKind::Time => "a number",
        InputKind::Bool => "a boolean",
        InputKind::String
        | InputKind::Color
        | InputKind::Source
        | InputKind::Symbol
        | InputKind::Timeframe
        | InputKind::Session
        | InputKind::TextArea
        | InputKind::Enum => "text",
    }
}

/// Returns whether `value` fits the typed control `kind`.
fn matches_kind(kind: InputKind, value: &InputValue) -> bool {
    match (kind, value) {
        (InputKind::Bool, InputValue::Bool(_)) => true,
        (InputKind::Int, InputValue::Int(_)) => true,
        (InputKind::Int, InputValue::Float(number)) => number.fract() == 0.0,
        (InputKind::Float | InputKind::Price | InputKind::Time, InputValue::Int(_)) => true,
        (InputKind::Float | InputKind::Price | InputKind::Time, InputValue::Float(_)) => true,
        (
            InputKind::String
            | InputKind::Color
            | InputKind::Source
            | InputKind::Symbol
            | InputKind::Timeframe
            | InputKind::Session
            | InputKind::TextArea
            | InputKind::Enum,
            InputValue::Text(_),
        ) => true,
        _ => false,
    }
}

/// A declared, user-configurable input, like Python's `joseph_script.Input`.
#[derive(Clone, Debug)]
pub struct Input {
    /// Value used when a run does not set the input.
    pub default: InputValue,
    /// Settings-dialog label; the input name when empty.
    pub title: String,
    /// Inclusive numeric lower bound.
    pub minimum: Option<f64>,
    /// Inclusive numeric upper bound.
    pub maximum: Option<f64>,
    /// Accepted values, shown as a choice list.
    pub options: Option<Vec<InputValue>>,
    /// Numeric spinner step.
    pub step: Option<f64>,
    /// Settings-dialog section, such as "Style".
    pub group: String,
    /// Help text shown next to the input.
    pub tooltip: String,
    /// Typed control; the dialog infers it from the default when None.
    pub kind: Option<InputKind>,
    /// Inputs sharing this id share a dialog row.
    pub inline: String,
    /// Whether the value is asked for when the study is added.
    pub confirm: bool,
    /// Dialog surfaces where the value shows.
    pub display: Vec<DisplaySurface>,
    /// Pine-style `active=` rule over the run's input values.
    pub active: Option<fn(&Inputs) -> bool>,
    /// Whether an `active=` rule gates the input; the marker outlives
    /// the rule, which never crosses the wire.
    pub active_rule: bool,
}

impl Input {
    /// Returns an input whose default is `default`, with no bounds.
    pub fn new(default: impl Into<InputValue>) -> Self {
        Self {
            default: default.into(),
            title: String::new(),
            minimum: None,
            maximum: None,
            options: None,
            step: None,
            group: String::new(),
            tooltip: String::new(),
            kind: None,
            inline: String::new(),
            confirm: false,
            display: Vec::new(),
            active: None,
            active_rule: false,
        }
    }

    /// Returns this input labelled `title`.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Returns this input with the inclusive lower bound `minimum`.
    pub fn minimum(mut self, minimum: f64) -> Self {
        self.minimum = Some(minimum);
        self
    }

    /// Returns this input with the inclusive upper bound `maximum`.
    pub fn maximum(mut self, maximum: f64) -> Self {
        self.maximum = Some(maximum);
        self
    }

    /// Returns this input restricted to `options`.
    pub fn options<I, V>(mut self, options: I) -> Self
    where
        I: IntoIterator<Item = V>,
        V: Into<InputValue>,
    {
        self.options = Some(options.into_iter().map(Into::into).collect());
        self
    }

    /// Returns this input with the spinner `step`.
    pub fn step(mut self, step: f64) -> Self {
        self.step = Some(step);
        self
    }

    /// Returns this input placed in the settings section `group`.
    pub fn group(mut self, group: impl Into<String>) -> Self {
        self.group = group.into();
        self
    }

    /// Returns this input with the help text `tooltip`.
    pub fn tooltip(mut self, tooltip: impl Into<String>) -> Self {
        self.tooltip = tooltip.into();
        self
    }

    /// Returns this input with the typed control `kind`.
    pub fn kind(mut self, kind: InputKind) -> Self {
        self.kind = Some(kind);
        self
    }

    /// Returns this input sharing the settings-dialog row `inline`.
    pub fn inline(mut self, inline: impl Into<String>) -> Self {
        self.inline = inline.into();
        self
    }

    /// Returns this input asking for its value when `confirm` is true.
    pub fn confirm(mut self, confirm: bool) -> Self {
        self.confirm = confirm;
        self
    }

    /// Returns this input showing its value on `surfaces` of the dialog.
    pub fn display<I: IntoIterator<Item = DisplaySurface>>(mut self, surfaces: I) -> Self {
        self.display = surfaces.into_iter().collect();
        self
    }

    /// Returns this input gated by the Pine-style `active=` rule `rule`.
    pub fn active(mut self, rule: fn(&Inputs) -> bool) -> Self {
        self.active = Some(rule);
        self.active_rule = true;
        self
    }

    /// Checks `value` for the input `name` against this declaration.
    fn check(&self, name: &str, value: &InputValue) -> Result<(), ScriptError> {
        let invalid = |reason: String| ScriptError::InvalidInput {
            name: name.to_owned(),
            reason,
        };
        if let Some(kind) = self.kind
            && !matches_kind(kind, value)
        {
            return Err(invalid(format!(
                "expected {}, got {}",
                kind_label(kind),
                kind_name(value)
            )));
        }
        let same_type = matches!(
            (&self.default, value),
            (InputValue::Bool(_), InputValue::Bool(_))
                | (InputValue::Text(_), InputValue::Text(_))
                | (InputValue::Int(_), InputValue::Int(_))
                | (
                    InputValue::Float(_),
                    InputValue::Int(_) | InputValue::Float(_)
                )
        ) || matches!((&self.default, value), (InputValue::Int(_), InputValue::Float(number)) if number.fract() == 0.0);
        if !same_type {
            return Err(invalid(format!(
                "expected {}, got {}",
                kind_name(&self.default),
                kind_name(value)
            )));
        }
        if let Some(number) = value.as_f64() {
            if let Some(minimum) = self.minimum.filter(|minimum| number < *minimum) {
                return Err(invalid(format!("{number} is below the minimum {minimum}")));
            }
            if let Some(maximum) = self.maximum.filter(|maximum| number > *maximum) {
                return Err(invalid(format!("{number} is above the maximum {maximum}")));
            }
        }
        let accepted =
            |options: &Vec<InputValue>| options.iter().any(|option| option.same_as(value));
        if self
            .options
            .as_ref()
            .is_some_and(|options| !accepted(options))
        {
            return Err(invalid("is not one of the accepted options".to_owned()));
        }
        Ok(())
    }
}

impl PartialEq for Input {
    /// Compares every field except the `active` rule: function pointers
    /// are not meaningfully comparable, and the rule stays in the
    /// declaring language.
    fn eq(&self, other: &Self) -> bool {
        self.default == other.default
            && self.title == other.title
            && self.minimum == other.minimum
            && self.maximum == other.maximum
            && self.options == other.options
            && self.step == other.step
            && self.group == other.group
            && self.tooltip == other.tooltip
            && self.kind == other.kind
            && self.inline == other.inline
            && self.confirm == other.confirm
            && self.display == other.display
            && self.active_rule == other.active_rule
    }
}

impl Serialize for Input {
    /// Writes the Python `Input.to_json` object, in its key order, to
    /// `serializer`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let options = self
            .options
            .as_ref()
            .map(|options| options.iter().map(InputValue::to_json).collect::<Vec<_>>());
        let size = 8
            + usize::from(self.kind.is_some())
            + usize::from(!self.inline.is_empty())
            + usize::from(self.confirm)
            + usize::from(!self.display.is_empty())
            + usize::from(self.active.is_some() || self.active_rule);
        let mut map = serializer.serialize_map(Some(size))?;
        map.serialize_entry("default", &self.default.to_json())?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("minimum", &self.minimum)?;
        map.serialize_entry("maximum", &self.maximum)?;
        map.serialize_entry("options", &options)?;
        map.serialize_entry("step", &self.step)?;
        map.serialize_entry("group", &self.group)?;
        map.serialize_entry("tooltip", &self.tooltip)?;
        if let Some(kind) = self.kind {
            map.serialize_entry("type", &kind)?;
        }
        if !self.inline.is_empty() {
            map.serialize_entry("inline", &self.inline)?;
        }
        if self.confirm {
            map.serialize_entry("confirm", &true)?;
        }
        if !self.display.is_empty() {
            map.serialize_entry("display", &self.display)?;
        }
        if self.active.is_some() || self.active_rule {
            // The rule itself stays in the declaring language; only its
            // marker crosses the wire, as in Pine.
            map.serialize_entry("active_rule", &true)?;
        }
        map.end()
    }
}

/// Returns a short type name of `value` for error messages.
fn kind_name(value: &InputValue) -> &'static str {
    match value {
        InputValue::Bool(_) => "a boolean",
        InputValue::Int(_) => "an integer",
        InputValue::Float(_) => "a number",
        InputValue::Text(_) => "text",
    }
}

/// Market data beyond the snapshot that a filter asks the scanner to load.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FilterMetric {
    /// Up to one hundred order-book levels per side.
    OrderBook,
    /// Derivatives open interest.
    OpenInterest,
    /// Derivatives funding rate.
    Funding,
}

/// What a script declares about itself without running.
///
/// Serializes to the object Python's `joseph_script.declarations` returns:
/// `id`, `title`, `short_title`, `description`, `category`, `overlay`,
/// `inputs` (keyed by name, in declaration order), `requests`, `periods` and
/// `metrics`, plus `strategy` (a strategy's properties) when it declares
/// any.
#[derive(Clone, Debug, PartialEq)]
pub struct Declaration {
    /// Catalog slug: lowercase letters, digits, `-` and `_`, starting with a
    /// letter; empty for tenant scripts that use their saved id.
    pub id: String,
    /// Display name.
    pub title: String,
    /// Compact legend name; the title when empty.
    pub short_title: String,
    /// One or two plain-text sentences for catalogs.
    pub description: String,
    /// Catalog section, such as "Trend".
    pub category: String,
    /// Whether plots share the price pane.
    pub overlay: bool,
    /// Declared inputs in display order.
    pub inputs: Vec<(String, Input)>,
    /// Additional series in declaration order, keyed by the alias the
    /// script reads them with.
    pub requests: Vec<(String, Request)>,
    /// Calendar periods read with [`crate::Context::period`], each `1d`,
    /// `1w` or `1M`.
    pub periods: Vec<String>,
    /// Filters only: data the scanner loads before `matches`.
    pub metrics: Vec<FilterMetric>,
    /// Strategies only: properties by Pine `strategy()` argument name
    /// (`initial_capital`, `pyramiding`, `commission_type`, ...), which a
    /// run's `strategy_properties` may replace.
    pub properties: Map<String, Value>,
    /// Strategies only: the alert-message template the strategy's order
    /// fills raise (Pine's `//@strategy_alert_message`), or `None` for
    /// TradingView's default. Not part of the serialized declaration;
    /// the guest reads it from its own code.
    pub alert_message: Option<String>,
}

impl Declaration {
    /// Returns an overlay declaration with catalog slug `id` and no inputs.
    pub fn new(id: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            title: String::new(),
            short_title: String::new(),
            description: String::new(),
            category: String::new(),
            overlay: true,
            inputs: Vec::new(),
            requests: Vec::new(),
            periods: Vec::new(),
            metrics: Vec::new(),
            properties: Map::new(),
            alert_message: None,
        }
    }

    /// Returns this declaration with the display name `title`.
    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// Returns this declaration with the legend name `short_title`.
    pub fn short_title(mut self, short_title: impl Into<String>) -> Self {
        self.short_title = short_title.into();
        self
    }

    /// Returns this declaration with the catalog text `description`.
    pub fn description(mut self, description: impl Into<String>) -> Self {
        self.description = description.into();
        self
    }

    /// Returns this declaration in the catalog section `category`.
    pub fn category(mut self, category: impl Into<String>) -> Self {
        self.category = category.into();
        self
    }

    /// Returns this declaration drawn on the price pane when `overlay` is
    /// true and in its own pane otherwise.
    pub fn overlay(mut self, overlay: bool) -> Self {
        self.overlay = overlay;
        self
    }

    /// Returns this declaration with the input `name` declared as `input`.
    pub fn input(mut self, name: impl Into<String>, input: Input) -> Self {
        self.inputs.push((name.into(), input));
        self
    }

    /// Returns this declaration with the additional series `alias`
    /// declared as `request`, read with [`crate::Context::request`].
    pub fn request(mut self, alias: impl Into<String>, request: Request) -> Self {
        self.requests.push((alias.into(), request));
        self
    }

    /// Returns this declaration with the calendar period `tf` (`1d`, `1w`
    /// or `1M`) declared, read with [`crate::Context::period`].
    pub fn period(mut self, tf: impl Into<String>) -> Self {
        self.periods.push(tf.into());
        self
    }

    /// Returns this strategy declaration with the property `name` (a Pine
    /// `strategy()` argument, such as `pyramiding` or `commission_value`)
    /// set to `value`.
    pub fn property(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.properties.insert(name.into(), value.into());
        self
    }

    /// Returns this strategy declaration with every property of
    /// `properties` set.
    pub fn properties(mut self, properties: Map<String, Value>) -> Self {
        self.properties.extend(properties);
        self
    }

    /// Returns this strategy declaration whose order-fill alerts render
    /// the `{{strategy.*}}` template `message`, like Pine's
    /// `//@strategy_alert_message`.
    pub fn alert_message(mut self, message: impl Into<String>) -> Self {
        self.alert_message = Some(message.into());
        self
    }

    /// Returns this filter declaration asking the scanner for `metric`.
    pub fn metric(mut self, metric: FilterMetric) -> Self {
        self.metrics.push(metric);
        self
    }

    /// Checks the slug, input names and defaults of this declaration.
    pub fn validate(&self) -> Result<(), ScriptError> {
        let invalid = |reason: String| Err(ScriptError::InvalidDeclaration(reason));
        if !self.id.is_empty() {
            let mut characters = self.id.chars();
            let valid = characters
                .next()
                .is_some_and(|first| first.is_ascii_lowercase())
                && characters.all(|character| {
                    character.is_ascii_lowercase()
                        || character.is_ascii_digit()
                        || character == '-'
                        || character == '_'
                });
            if !valid || self.id.len() > MAX_NAME_CHARS {
                return invalid(format!(
                    "id `{}` must start with a lowercase letter and use only \
                     lowercase letters, digits, `-` and `_`",
                    self.id
                ));
            }
        }
        if self.inputs.len() > MAX_INPUTS {
            return invalid(format!("at most {MAX_INPUTS} inputs may be declared"));
        }
        for (index, (name, input)) in self.inputs.iter().enumerate() {
            if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
                return invalid(format!("input names need 1 to {MAX_NAME_CHARS} characters"));
            }
            if self.inputs[..index].iter().any(|(other, _)| other == name) {
                return invalid(format!("input `{name}` is declared twice"));
            }
            if matches!(input.default, InputValue::Float(value) if !value.is_finite()) {
                return invalid(format!("input `{name}` needs a finite default"));
            }
            input
                .check(name, &input.default)
                .map_err(|error| ScriptError::InvalidDeclaration(format!("default {error}")))?;
        }
        if self.requests.len() > MAX_REQUESTS {
            return invalid(format!("at most {MAX_REQUESTS} requests may be declared"));
        }
        for (index, (alias, request)) in self.requests.iter().enumerate() {
            if !valid_request_alias(alias) {
                return invalid(format!(
                    "request alias `{alias}` must start with a letter or `_` and use only \
                     letters, digits and `_`"
                ));
            }
            if self.requests[..index]
                .iter()
                .any(|(other, _)| other == alias)
            {
                return invalid(format!("request `{alias}` is declared twice"));
            }
            if request.tf.is_empty()
                || (request.tf != "auto" && !TIMEFRAME_TOKENS.contains(&request.tf.as_str()))
            {
                return invalid(format!(
                    "request `{alias}` needs a timeframe such as `4h` (or `auto` when \
                     intrabars is true)"
                ));
            }
            if request.tf == "auto" && !request.intrabars {
                return invalid(format!(
                    "request `{alias}` may use `auto` only with intrabars"
                ));
            }
            if request.limit == 0 || request.limit > MAX_INTRABAR_LIMIT {
                return invalid(format!(
                    "request `{alias}` needs a limit of 1 to {MAX_INTRABAR_LIMIT} bars"
                ));
            }
            if !request.intrabars {
                if request.limit > MAX_REQUEST_LIMIT {
                    return invalid(format!(
                        "ordinary request `{alias}` needs a limit of at most \
                         {MAX_REQUEST_LIMIT} bars"
                    ));
                }
                if !request.unless.is_empty() {
                    return invalid(format!(
                        "ordinary request `{alias}` cannot use `unless`; declare it with \
                         intrabars"
                    ));
                }
            }
            if !request.unless.is_empty() && !UNLESS_FIELDS.contains(&request.unless.as_str()) {
                return invalid(format!(
                    "request `{alias}` can wait only for quote_turnover, trade_count or \
                     taker_buy_volume"
                ));
            }
            if request.tf_input.chars().count() > MAX_NAME_CHARS
                || request.unless_input.chars().count() > MAX_NAME_CHARS
            {
                return invalid(format!(
                    "request `{alias}` input names need at most {MAX_NAME_CHARS} characters"
                ));
            }
        }
        for (index, period) in self.periods.iter().enumerate() {
            if !PERIOD_TIMEFRAMES.contains(&period.as_str()) {
                return invalid(format!("period `{period}` must be one of 1d, 1w or 1M"));
            }
            if self.periods[..index].iter().any(|other| other == period) {
                return invalid(format!("period `{period}` is declared twice"));
            }
        }
        if let Some(name) = self
            .properties
            .keys()
            .find(|name| !joseph_backtest::script::PROPERTY_NAMES.contains(&name.as_str()))
        {
            return invalid(format!("`{name}` is not a strategy property"));
        }
        Ok(())
    }
}

/// Returns whether `alias` is a Python identifier (the catalog rule for
/// request aliases), approximated with the Unicode alphabetic classes.
fn valid_request_alias(alias: &str) -> bool {
    let mut characters = alias.chars();
    characters
        .next()
        .is_some_and(|first| first.is_alphabetic() || first == '_')
        && alias
            .chars()
            .all(|character| character.is_alphanumeric() || character == '_')
}

impl Serialize for Declaration {
    /// Writes the Python-compatible declaration object to `serializer`.
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        /// Declared inputs written as a JSON object in declaration order.
        struct OrderedInputs<'a>(&'a [(String, Input)]);

        impl Serialize for OrderedInputs<'_> {
            /// Writes each input under its name to `serializer`.
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(self.0.len()))?;
                for (name, input) in self.0 {
                    map.serialize_entry(name, input)?;
                }
                map.end()
            }
        }

        /// Declared requests written as a JSON object in declaration order.
        struct OrderedRequests<'a>(&'a [(String, Request)]);

        impl Serialize for OrderedRequests<'_> {
            /// Writes each request under its alias to `serializer`.
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                let mut map = serializer.serialize_map(Some(self.0.len()))?;
                for (alias, request) in self.0 {
                    map.serialize_entry(alias, request)?;
                }
                map.end()
            }
        }

        let mut map = serializer.serialize_map(Some(10))?;
        map.serialize_entry("id", &self.id)?;
        map.serialize_entry("title", &self.title)?;
        map.serialize_entry("short_title", &self.short_title)?;
        map.serialize_entry("description", &self.description)?;
        map.serialize_entry("category", &self.category)?;
        map.serialize_entry("overlay", &self.overlay)?;
        map.serialize_entry("inputs", &OrderedInputs(&self.inputs))?;
        map.serialize_entry("requests", &OrderedRequests(&self.requests))?;
        map.serialize_entry("periods", &self.periods)?;
        map.serialize_entry("metrics", &self.metrics)?;
        if !self.properties.is_empty() {
            map.serialize_entry("strategy", &self.properties)?;
        }
        map.end()
    }
}

/// One input as it appears on the wire.
#[derive(Deserialize)]
struct InputWire {
    /// JSON default value.
    default: Value,
    /// Settings-dialog label.
    #[serde(default)]
    title: String,
    /// Inclusive numeric lower bound.
    #[serde(default)]
    minimum: Option<f64>,
    /// Inclusive numeric upper bound.
    #[serde(default)]
    maximum: Option<f64>,
    /// Accepted values.
    #[serde(default)]
    options: Option<Vec<Value>>,
    /// Numeric spinner step.
    #[serde(default)]
    step: Option<f64>,
    /// Settings-dialog section.
    #[serde(default)]
    group: String,
    /// Help text.
    #[serde(default)]
    tooltip: String,
    /// Typed control; inferred from the default when absent.
    #[serde(default, rename = "type")]
    kind: Option<InputKind>,
    /// Inputs sharing this id share a dialog row.
    #[serde(default)]
    inline: String,
    /// Whether the value is asked for when the study is added.
    #[serde(default)]
    confirm: bool,
    /// Dialog surfaces where the value shows.
    #[serde(default)]
    display: Vec<DisplaySurface>,
    /// Whether an `active=` rule may disable the input.
    #[serde(default)]
    active_rule: bool,
}

/// A declaration as it appears on the wire.
#[derive(Deserialize)]
struct DeclarationWire {
    /// Catalog slug.
    #[serde(default)]
    id: String,
    /// Display name.
    #[serde(default)]
    title: String,
    /// Legend name.
    #[serde(default)]
    short_title: String,
    /// Catalog description.
    #[serde(default)]
    description: String,
    /// Catalog section.
    #[serde(default)]
    category: String,
    /// Whether plots share the price pane.
    #[serde(default = "default_overlay")]
    overlay: bool,
    /// Inputs in declaration order.
    #[serde(default, deserialize_with = "ordered_inputs")]
    inputs: Vec<(String, InputWire)>,
    /// Requests in declaration order.
    #[serde(default, deserialize_with = "ordered_requests")]
    requests: Vec<(String, Request)>,
    /// Calendar periods.
    #[serde(default)]
    periods: Vec<String>,
    /// Filter metrics.
    #[serde(default)]
    metrics: Vec<FilterMetric>,
    /// Strategy properties.
    #[serde(default)]
    strategy: Map<String, Value>,
}

/// Returns the default overlay flag, true.
fn default_overlay() -> bool {
    true
}

/// Reads a JSON object of inputs from `deserializer`, keeping key order.
fn ordered_inputs<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(String, InputWire)>, D::Error> {
    /// Visitor collecting map entries in order.
    struct Entries;

    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<(String, InputWire)>;

        /// Describes the expected object to `formatter`.
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object of inputs keyed by name")
        }

        /// Collects every entry of `map` in order.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = map.next_entry()? {
                entries.push(entry);
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Entries)
}

/// Reads a JSON object of requests from `deserializer`, keeping key order.
fn ordered_requests<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<(String, Request)>, D::Error> {
    /// Visitor collecting map entries in order.
    struct Entries;

    impl<'de> Visitor<'de> for Entries {
        type Value = Vec<(String, Request)>;

        /// Describes the expected object to `formatter`.
        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            formatter.write_str("an object of requests keyed by alias")
        }

        /// Collects every entry of `map` in order.
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = Vec::new();
            while let Some(entry) = map.next_entry()? {
                entries.push(entry);
            }
            Ok(entries)
        }
    }

    deserializer.deserialize_map(Entries)
}

impl<'de> Deserialize<'de> for Declaration {
    /// Reads a Python-compatible declaration object from `deserializer`.
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = DeclarationWire::deserialize(deserializer)?;
        let value = |json: &Value| {
            InputValue::from_json(json)
                .ok_or_else(|| de::Error::custom("input values are booleans, numbers or text"))
        };
        let mut inputs = Vec::with_capacity(wire.inputs.len());
        for (name, input) in wire.inputs {
            let options = match input.options {
                Some(options) => Some(options.iter().map(value).collect::<Result<_, _>>()?),
                None => None,
            };
            inputs.push((
                name,
                Input {
                    default: value(&input.default)?,
                    title: input.title,
                    minimum: input.minimum,
                    maximum: input.maximum,
                    options,
                    step: input.step,
                    group: input.group,
                    tooltip: input.tooltip,
                    kind: input.kind,
                    inline: input.inline,
                    confirm: input.confirm,
                    display: input.display,
                    // The `active=` rule stays in the declaring language,
                    // like the alert-message template; only its marker
                    // crosses the wire.
                    active: None,
                    active_rule: input.active_rule,
                },
            ));
        }
        Ok(Self {
            id: wire.id,
            title: wire.title,
            short_title: wire.short_title,
            description: wire.description,
            category: wire.category,
            overlay: wire.overlay,
            inputs,
            requests: wire.requests,
            periods: wire.periods,
            metrics: wire.metrics,
            properties: wire.strategy,
            // The alert-message template is not part of the wire
            // format; the guest reads it from its own declaration.
            alert_message: None,
        })
    }
}

/// Input values of one run: declared defaults merged with the job's params.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inputs {
    /// Value of every declared input and every extra param, by name.
    values: BTreeMap<String, Value>,
}

impl Inputs {
    /// Merges `params` over the defaults of `declaration` and checks every
    /// declared input against its type, bounds and options. Params the
    /// declaration does not name are kept unchecked, as in Python.
    pub fn resolve(
        declaration: &Declaration,
        params: &Map<String, Value>,
    ) -> Result<Self, ScriptError> {
        let mut values: BTreeMap<String, Value> = params
            .iter()
            .map(|(name, value)| (name.clone(), value.clone()))
            .collect();
        for (name, input) in &declaration.inputs {
            let value = match params.get(name) {
                Some(json) => {
                    let value =
                        InputValue::from_json(json).ok_or_else(|| ScriptError::InvalidInput {
                            name: name.clone(),
                            reason: "must be a boolean, finite number or text".to_owned(),
                        })?;
                    input.check(name, &value)?;
                    json.clone()
                }
                None => input.default.to_json(),
            };
            values.insert(name.clone(), value);
        }
        Ok(Self { values })
    }

    /// Returns the JSON value of input `name`, if the run has one.
    pub fn value(&self, name: &str) -> Option<&Value> {
        self.values.get(name)
    }

    /// Returns input `name` as a number.
    pub fn f64(&self, name: &str) -> Result<f64, ScriptError> {
        self.value(name)
            .and_then(Value::as_f64)
            .filter(|value| value.is_finite())
            .ok_or_else(|| self.wrong(name, "a number"))
    }

    /// Returns input `name` as a whole number; integral reals are accepted.
    pub fn i64(&self, name: &str) -> Result<i64, ScriptError> {
        let value = self
            .value(name)
            .ok_or_else(|| self.wrong(name, "an integer"))?;
        if let Some(integer) = value.as_i64() {
            return Ok(integer);
        }
        match value.as_f64() {
            Some(real) if real.fract() == 0.0 && real.abs() < 9.0e15 => Ok(real as i64),
            _ => Err(self.wrong(name, "an integer")),
        }
    }

    /// Returns input `name` as a positive length, such as a lookback.
    pub fn length(&self, name: &str) -> Result<usize, ScriptError> {
        let value = self.i64(name)?;
        usize::try_from(value)
            .ok()
            .filter(|length| *length > 0)
            .ok_or_else(|| self.wrong(name, "a positive integer"))
    }

    /// Returns input `name` as a boolean.
    pub fn bool(&self, name: &str) -> Result<bool, ScriptError> {
        self.value(name)
            .and_then(Value::as_bool)
            .ok_or_else(|| self.wrong(name, "a boolean"))
    }

    /// Returns input `name` as text.
    pub fn text(&self, name: &str) -> Result<&str, ScriptError> {
        self.value(name)
            .and_then(Value::as_str)
            .ok_or_else(|| self.wrong(name, "text"))
    }

    /// Returns the error for reading input `name` as `expected`.
    fn wrong(&self, name: &str, expected: &str) -> ScriptError {
        let reason = if self.values.contains_key(name) {
            format!("is not {expected}")
        } else {
            "is neither declared nor set by the run".to_owned()
        };
        ScriptError::InvalidInput {
            name: name.to_owned(),
            reason,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a declaration with one bounded length and one choice input.
    fn sample() -> Declaration {
        Declaration::new("sample")
            .title("Sample")
            .input(
                "length",
                Input::new(20).title("Length").minimum(1.0).maximum(500.0),
            )
            .input("source", Input::new("close").options(["open", "close"]))
    }

    /// Checks that a declaration serializes like Python's `declarations`
    /// and reads back with its input order intact.
    #[test]
    fn declarations_round_trip_in_python_shape() {
        let declaration = sample().input("alpha", Input::new(0.5));
        let json = serde_json::to_string(&declaration).expect("serializes");
        assert!(json.starts_with(r#"{"id":"sample","title":"Sample","short_title":"""#));
        assert!(json.contains(
            r#""length":{"default":20,"title":"Length","minimum":1.0,"maximum":500.0,"options":null"#
        ));
        assert!(json.contains(r#""requests":{},"periods":[],"metrics":[]"#));
        let back: Declaration = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, declaration);
        let names: Vec<_> = back.inputs.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["length", "source", "alpha"]);
    }

    /// Checks that a request serializes in Python's `Request.to_json`
    /// shape: the fixed fields always, the optional ones only when set.
    #[test]
    fn requests_serialize_in_python_shape() {
        let plain = Request::new("4h");
        let json = serde_json::to_string(&plain).expect("serializes");
        assert_eq!(json, r#"{"tf":"4h","instrument_id":null,"limit":500}"#);
        let full = Request::new("auto")
            .symbol("binance:perp:BTCUSDT")
            .limit(5_000)
            .intrabars(true)
            .tf_input("resolution")
            .unless("quote_turnover")
            .unless_input("deep");
        let json = serde_json::to_string(&full).expect("serializes");
        assert_eq!(
            json,
            r#"{"tf":"auto","instrument_id":"binance:perp:BTCUSDT","limit":5000,"intrabars":true,"tf_input":"resolution","unless":"quote_turnover","unless_input":"deep"}"#
        );
        let back: Request = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, full);
    }

    /// Checks that declared requests and periods serialize in declaration
    /// order and read back.
    #[test]
    fn declaration_requests_and_periods_round_trip() {
        let declaration = sample()
            .request("htf", Request::new("4h"))
            .request(
                "btc",
                Request::new("1h").symbol("binance:perp:BTCUSDT").limit(200),
            )
            .period("1d")
            .period("1w");
        let json = serde_json::to_string(&declaration).expect("serializes");
        assert!(json.contains(
            r#""requests":{"htf":{"tf":"4h","instrument_id":null,"limit":500},"btc":{"tf":"1h","instrument_id":"binance:perp:BTCUSDT","limit":200}}"#
        ));
        assert!(json.contains(r#""periods":["1d","1w"]"#));
        let back: Declaration = serde_json::from_str(&json).expect("parses");
        assert_eq!(back, declaration);
        let aliases: Vec<_> = back
            .requests
            .iter()
            .map(|(alias, _)| alias.as_str())
            .collect();
        assert_eq!(aliases, ["htf", "btc"]);
    }

    /// Checks that the request and period rules of the Python catalog
    /// reject malformed declarations.
    #[test]
    fn request_and_period_rules_are_checked() {
        let valid = sample().request("htf", Request::new("4h")).period("1d");
        assert_eq!(valid.validate(), Ok(()));
        let cases = [
            // More than four requests.
            sample()
                .request("a", Request::new("1h"))
                .request("b", Request::new("1h"))
                .request("c", Request::new("1h"))
                .request("d", Request::new("1h"))
                .request("e", Request::new("1h")),
            // Alias not an identifier.
            sample().request("9x", Request::new("1h")),
            // Duplicate alias.
            sample()
                .request("htf", Request::new("1h"))
                .request("htf", Request::new("4h")),
            // Unknown timeframe.
            sample().request("htf", Request::new("7h")),
            // `auto` without intrabars.
            sample().request("htf", Request::new("auto")),
            // Ordinary limit over five hundred.
            sample().request("htf", Request::new("1h").limit(501)),
            // Zero limit.
            sample().request("htf", Request::new("1h").limit(0)),
            // `unless` without intrabars.
            sample().request("htf", Request::new("1h").unless("quote_turnover")),
            // Unknown `unless` field.
            sample().request("htf", Request::new("1h").intrabars(true).unless("volume")),
            // Unknown period.
            sample().period("2h"),
            // Duplicate period.
            sample().period("1d").period("1d"),
        ];
        for declaration in cases {
            assert!(
                declaration.validate().is_err(),
                "{declaration:?} must be rejected"
            );
        }
        // Intrabars may fetch five thousand bars and use `auto` and `unless`.
        let intrabar = sample().request(
            "deep",
            Request::new("auto")
                .limit(5_000)
                .intrabars(true)
                .unless("trade_count")
                .unless_input("deep"),
        );
        assert_eq!(intrabar.validate(), Ok(()));
    }

    /// Checks that defaults fill missing params and declared bounds,
    /// options and types reject bad values.
    #[test]
    fn inputs_merge_defaults_and_check_declarations() {
        let declaration = sample();
        let inputs = Inputs::resolve(&declaration, &Map::new()).expect("defaults are valid");
        assert_eq!(inputs.length("length"), Ok(20));
        assert_eq!(inputs.text("source"), Ok("close"));
        let params = |json: &str| serde_json::from_str::<Map<String, Value>>(json).expect("json");
        let overridden =
            Inputs::resolve(&declaration, &params(r#"{"length": 7.0, "extra": true}"#))
                .expect("integral real is an integer");
        assert_eq!(overridden.i64("length"), Ok(7));
        assert_eq!(overridden.bool("extra"), Ok(true));
        for bad in [
            r#"{"length": 0}"#,
            r#"{"length": 2.5}"#,
            r#"{"length": "x"}"#,
            r#"{"source": "hl2"}"#,
        ] {
            assert!(
                matches!(
                    Inputs::resolve(&declaration, &params(bad)),
                    Err(ScriptError::InvalidInput { .. })
                ),
                "{bad} must be rejected"
            );
        }
        assert!(inputs.f64("missing").is_err());
    }

    /// Checks slug, duplicate-name and default validation.
    #[test]
    fn declarations_validate_slugs_names_and_defaults() {
        assert_eq!(sample().validate(), Ok(()));
        assert!(Declaration::new("Bad Id").validate().is_err());
        assert!(
            Declaration::new("dup")
                .input("a", Input::new(1))
                .input("a", Input::new(2))
                .validate()
                .is_err()
        );
        assert!(
            Declaration::new("bounds")
                .input("a", Input::new(0).minimum(1.0))
                .validate()
                .is_err()
        );
    }

    /// Checks that the four properties the SDK engine now accepts pass
    /// declaration validation, while an unknown name still does not.
    #[test]
    fn the_four_sdk_properties_pass_validation() {
        let declaration = Declaration::new("live_bar")
            .property("calc_on_order_fills", Value::Bool(true))
            .property("calc_on_every_tick", Value::Bool(true))
            .property("use_bar_magnifier", Value::Bool(true))
            .property("currency", Value::String("EUR".into()));
        assert_eq!(declaration.validate(), Ok(()));
        assert!(
            Declaration::new("bogus")
                .property("not_a_property", Value::Bool(true))
                .validate()
                .is_err()
        );
    }

    /// Returns an input exercising every typed UI field.
    fn styled() -> Input {
        Input::new(20)
            .kind(InputKind::Int)
            .title("Length")
            .inline("params")
            .confirm(true)
            .display([DisplaySurface::StatusLine])
            .active(|values| values.bool("deep").unwrap_or(false))
    }

    /// Checks that the typed and UI fields serialize after the fixed ones,
    /// in Python's `Input.to_json` key order, and that the `active` rule
    /// itself never crosses the wire.
    #[test]
    fn typed_inputs_serialize_in_python_shape() {
        let json = serde_json::to_string(&styled()).expect("serializes");
        assert_eq!(
            json,
            r#"{"default":20,"title":"Length","minimum":null,"maximum":null,"options":null,"step":null,"group":"","tooltip":"","type":"int","inline":"params","confirm":true,"display":["status_line"],"active_rule":true}"#
        );
        let wire: InputWire = serde_json::from_str(&json).expect("parses");
        assert_eq!(wire.kind, Some(InputKind::Int));
        assert_eq!(wire.inline, "params");
        assert!(wire.confirm);
        assert_eq!(wire.display, vec![DisplaySurface::StatusLine]);
        // The rule itself stays in the declaring language: a declaration
        // read back from the wire carries the marker but no rule.
        let declaration = Declaration::new("round").input(
            "length",
            Input::new(20)
                .kind(InputKind::Int)
                .active(|values| values.bool("deep").unwrap_or(false)),
        );
        let text = serde_json::to_string(&declaration).expect("serializes");
        assert!(text.contains(r#""active_rule":true"#));
        let back: Declaration = serde_json::from_str(&text).expect("parses");
        assert!(back.inputs[0].1.active.is_none());
        assert!(back.inputs[0].1.active_rule);
        // An input without the new fields keeps its old eight-key shape.
        let plain = Input::new(1);
        assert_eq!(
            serde_json::to_string(&plain).expect("serializes"),
            r#"{"default":1,"title":"","minimum":null,"maximum":null,"options":null,"step":null,"group":"","tooltip":""}"#
        );
    }

    /// Checks that a typed input rejects values and defaults of another
    /// family, at declaration validation and at run resolution alike.
    #[test]
    fn typed_inputs_check_value_families() {
        let declaration = Declaration::new("kinds")
            .input("length", Input::new(20).kind(InputKind::Int))
            .input("factor", Input::new(1.5).kind(InputKind::Float))
            .input("use_filter", Input::new(true).kind(InputKind::Bool))
            .input("pair", Input::new("BTCUSDT").kind(InputKind::Symbol))
            .input(
                "mode",
                Input::new("fast")
                    .kind(InputKind::Enum)
                    .options(["fast", "slow"]),
            );
        assert_eq!(declaration.validate(), Ok(()));
        let bad_default =
            Declaration::new("bad").input("length", Input::new("x").kind(InputKind::Int));
        assert!(bad_default.validate().is_err());
        let params = |json: &str| serde_json::from_str::<Map<String, Value>>(json).expect("json");
        for bad in [
            r#"{"length": "x"}"#,
            r#"{"length": 2.5}"#,
            r#"{"factor": true}"#,
            r#"{"use_filter": 1}"#,
            r#"{"pair": 1}"#,
            r#"{"mode": "medium"}"#,
        ] {
            assert!(
                matches!(
                    Inputs::resolve(&declaration, &params(bad)),
                    Err(ScriptError::InvalidInput { .. })
                ),
                "{bad} must be rejected"
            );
        }
        // Integral reals still satisfy an integer control.
        let integral =
            Inputs::resolve(&declaration, &params(r#"{"length": 7.0}"#)).expect("integral");
        assert_eq!(integral.i64("length"), Ok(7));
    }
}
