// SPDX-License-Identifier: AGPL-3.0-only
//! Request body validation with the rules and messages of the Python
//! service's Pydantic models (`api/schemas.py`).
//!
//! A [`Model`] lists its fields in declaration order; validation collects
//! every error (missing, wrong type, pattern, range, extra field) with its
//! `body.<path>` location and the Pydantic message, and returns the
//! normalized object (defaults filled, lax booleans and integers coerced)
//! that the Python handler would `model_dump()`.

use serde_json::{Map, Number, Value};

use super::error::FieldError;

/// Plain decimal string, optionally negative, without exponent.
pub const DECIMAL_PATTERN: &str = "^-?(0|[1-9][0-9]*)(\\.[0-9]+)?$";
/// Unsigned plain decimal string.
pub const POSITIVE_PATTERN: &str = "^(0|[1-9][0-9]*)(\\.[0-9]+)?$";
/// Canonical instrument id `venue:kind:symbol`.
pub const INSTRUMENT_PATTERN: &str = "^(bybit|okx|coinbase|kraken|deriv|binance|hyperliquid|lighter|bitget|mexc|twse|tpex|nasdaq|nyse|cboe|treasury|mock):(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}$";

/// Venues of the instrument id pattern.
const INSTRUMENT_VENUES: &[&str] = &[
    "bybit",
    "okx",
    "coinbase",
    "kraken",
    "deriv",
    "binance",
    "hyperliquid",
    "lighter",
    "bitget",
    "mexc",
    "twse",
    "tpex",
    "nasdaq",
    "nyse",
    "cboe",
    "treasury",
    "mock",
];
/// Kinds of the instrument id pattern.
const INSTRUMENT_KINDS: &[&str] = &["perp", "spot", "future", "stock", "etf", "rate"];

/// Checks `text` against [`DECIMAL_PATTERN`] (`signed`) or
/// [`POSITIVE_PATTERN`].
fn matches_decimal(text: &str, signed: bool) -> bool {
    let body = if signed {
        text.strip_prefix('-').unwrap_or(text)
    } else {
        text
    };
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    let int_ok = int == "0"
        || (!int.is_empty() && !int.starts_with('0') && int.bytes().all(|b| b.is_ascii_digit()));
    let frac_ok = frac.is_none_or(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_digit()));
    int_ok && frac_ok
}

/// Checks `text` against [`INSTRUMENT_PATTERN`].
fn matches_instrument(text: &str) -> bool {
    let mut parts = text.splitn(3, ':');
    let (Some(venue), Some(kind), Some(symbol)) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    INSTRUMENT_VENUES.contains(&venue)
        && INSTRUMENT_KINDS.contains(&kind)
        && (1..=64).contains(&symbol.chars().count())
        && symbol
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._/-".contains(c))
}

/// A string constraint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pattern {
    /// [`DECIMAL_PATTERN`].
    Decimal,
    /// [`POSITIVE_PATTERN`].
    Positive,
    /// [`INSTRUMENT_PATTERN`].
    Instrument,
}

impl Pattern {
    /// Returns the regular expression text shown in messages.
    fn text(self) -> &'static str {
        match self {
            Self::Decimal => DECIMAL_PATTERN,
            Self::Positive => POSITIVE_PATTERN,
            Self::Instrument => INSTRUMENT_PATTERN,
        }
    }

    /// Checks `value`.
    fn matches(self, value: &str) -> bool {
        match self {
            Self::Decimal => matches_decimal(value, true),
            Self::Positive => matches_decimal(value, false),
            Self::Instrument => matches_instrument(value),
        }
    }
}

/// The type of a field.
#[derive(Debug, Clone)]
pub enum Ty {
    /// A string with optional length bounds and pattern.
    Str {
        /// Minimum length.
        min: Option<usize>,
        /// Maximum length.
        max: Option<usize>,
        /// Pattern.
        pattern: Option<Pattern>,
    },
    /// One of the given strings.
    Literal(&'static [&'static str]),
    /// A boolean (lax: 0/1 and yes/no strings).
    Bool,
    /// An integer with optional bounds (lax: integral floats and strings).
    Int {
        /// Inclusive lower bound.
        ge: Option<i64>,
        /// Exclusive lower bound.
        gt: Option<i64>,
    },
    /// A nested model.
    Model(Model),
    /// A list of items, at most `max` long.
    List(Box<Ty>, Option<usize>),
    /// A string-to-string dictionary.
    StrDict,
    /// `null` or the inner type.
    Optional(Box<Ty>),
}

impl Ty {
    /// Returns a plain string.
    pub fn string() -> Self {
        Self::Str {
            min: None,
            max: None,
            pattern: None,
        }
    }

    /// Returns a string with length bounds `min` and `max`.
    pub fn bounded(min: Option<usize>, max: Option<usize>) -> Self {
        Self::Str {
            min,
            max,
            pattern: None,
        }
    }

    /// Returns a string matching `pattern` (at most 64 characters for the
    /// decimal patterns).
    pub fn pattern(pattern: Pattern) -> Self {
        let max = match pattern {
            Pattern::Instrument => None,
            _ => Some(64),
        };
        Self::Str {
            min: None,
            max,
            pattern: Some(pattern),
        }
    }

    /// Returns `null` or `self`.
    pub fn optional(self) -> Self {
        Self::Optional(Box::new(self))
    }
}

/// One field of a model.
#[derive(Debug, Clone)]
pub struct Field {
    /// Name.
    pub name: &'static str,
    /// Type.
    pub ty: Ty,
    /// Default; `None` makes the field required.
    pub default: Option<Value>,
}

/// Returns the required field `name` of type `ty`.
pub fn required(name: &'static str, ty: Ty) -> Field {
    Field {
        name,
        ty,
        default: None,
    }
}

/// Returns the field `name` of type `ty` defaulting to `default`.
pub fn optional(name: &'static str, ty: Ty, default: Value) -> Field {
    Field {
        name,
        ty,
        default: Some(default),
    }
}

/// A model: fields in declaration order; extra fields are forbidden.
#[derive(Debug, Clone)]
pub struct Model(pub Vec<Field>);

/// Formats the literal choices `options` like Pydantic: `'a', 'b' or 'c'`.
fn literal_text(options: &[&str]) -> String {
    let quoted: Vec<String> = options.iter().map(|o| format!("'{o}'")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// Returns `characters` or `character` for `n`.
fn chars_word(n: usize) -> &'static str {
    if n == 1 { "character" } else { "characters" }
}

/// Validation state: collected errors.
struct Validator {
    /// Errors in discovery order.
    errors: Vec<FieldError>,
}

impl Validator {
    /// Records `message` at `loc`.
    fn error(&mut self, loc: &[String], message: impl Into<String>) {
        self.errors.push(FieldError {
            field: loc.join("."),
            message: message.into(),
        });
    }

    /// Validates `value` as `ty` at `loc`; returns the normalized value.
    fn value(&mut self, ty: &Ty, value: &Value, loc: &[String]) -> Option<Value> {
        match ty {
            Ty::Optional(inner) => {
                if value.is_null() {
                    Some(Value::Null)
                } else {
                    self.value(inner, value, loc)
                }
            }
            Ty::Str { min, max, pattern } => {
                let Value::String(text) = value else {
                    self.error(loc, "Input should be a valid string");
                    return None;
                };
                let len = text.chars().count();
                if let Some(min) = min.filter(|m| len < *m) {
                    self.error(
                        loc,
                        format!("String should have at least {min} {}", chars_word(min)),
                    );
                    return None;
                }
                if let Some(max) = max.filter(|m| len > *m) {
                    self.error(
                        loc,
                        format!("String should have at most {max} {}", chars_word(max)),
                    );
                    return None;
                }
                if let Some(pattern) = pattern.filter(|p| !p.matches(text)) {
                    self.error(
                        loc,
                        format!("String should match pattern '{}'", pattern.text()),
                    );
                    return None;
                }
                Some(value.clone())
            }
            Ty::Literal(options) => match value {
                Value::String(text) if options.contains(&text.as_str()) => Some(value.clone()),
                _ => {
                    self.error(loc, format!("Input should be {}", literal_text(options)));
                    None
                }
            },
            Ty::Bool => self.boolean(value, loc),
            Ty::Int { ge, gt } => {
                let parsed = self.integer(value, loc)?;
                if let Some(bound) = ge.filter(|b| parsed < *b) {
                    self.error(
                        loc,
                        format!("Input should be greater than or equal to {bound}"),
                    );
                    return None;
                }
                if let Some(bound) = gt.filter(|b| parsed <= *b) {
                    self.error(loc, format!("Input should be greater than {bound}"));
                    return None;
                }
                Some(Value::Number(Number::from(parsed)))
            }
            Ty::Model(model) => self.model(model, value, loc),
            Ty::List(inner, max) => {
                let Value::Array(items) = value else {
                    self.error(loc, "Input should be a valid list");
                    return None;
                };
                if let Some(max) = max.filter(|m| items.len() > *m) {
                    self.error(
                        loc,
                        format!(
                            "List should have at most {max} item{} after validation, not {}",
                            if max == 1 { "" } else { "s" },
                            items.len()
                        ),
                    );
                    return None;
                }
                let mut out = Vec::with_capacity(items.len());
                let mut ok = true;
                for (index, item) in items.iter().enumerate() {
                    let mut child = loc.to_vec();
                    child.push(index.to_string());
                    match self.value(inner, item, &child) {
                        Some(v) => out.push(v),
                        None => ok = false,
                    }
                }
                ok.then_some(Value::Array(out))
            }
            Ty::StrDict => {
                let Value::Object(map) = value else {
                    self.error(loc, "Input should be a valid dictionary");
                    return None;
                };
                let mut ok = true;
                for (key, item) in map {
                    if !item.is_string() {
                        let mut child = loc.to_vec();
                        child.push(key.clone());
                        self.error(&child, "Input should be a valid string");
                        ok = false;
                    }
                }
                ok.then(|| value.clone())
            }
        }
    }

    /// Validates a lax boolean.
    fn boolean(&mut self, value: &Value, loc: &[String]) -> Option<Value> {
        let parsed = match value {
            Value::Bool(b) => Some(*b),
            Value::Number(n) => match n.as_f64() {
                Some(0.0) => Some(false),
                Some(1.0) => Some(true),
                _ => None,
            },
            Value::String(text) => match text.to_lowercase().as_str() {
                "0" | "off" | "f" | "false" | "n" | "no" => Some(false),
                "1" | "on" | "t" | "true" | "y" | "yes" => Some(true),
                _ => None,
            },
            _ => {
                self.error(loc, "Input should be a valid boolean");
                return None;
            }
        };
        match parsed {
            Some(b) => Some(Value::Bool(b)),
            None => {
                self.error(
                    loc,
                    "Input should be a valid boolean, unable to interpret input",
                );
                None
            }
        }
    }

    /// Validates a lax integer.
    fn integer(&mut self, value: &Value, loc: &[String]) -> Option<i64> {
        match value {
            Value::Bool(b) => Some(i64::from(*b)),
            Value::Number(n) => {
                if let Some(i) = n.as_i64() {
                    return Some(i);
                }
                match n.as_f64() {
                    Some(x) if x.fract() == 0.0 && x.abs() < 9.0e15 => {
                        format!("{x:.0}").parse().ok()
                    }
                    Some(_) => {
                        self.error(
                            loc,
                            "Input should be a valid integer, got a number with a fractional part",
                        );
                        None
                    }
                    None => {
                        self.error(loc, "Input should be a valid integer");
                        None
                    }
                }
            }
            Value::String(text) => match text.trim().parse::<i64>() {
                Ok(i) => Some(i),
                Err(_) => {
                    self.error(
                        loc,
                        "Input should be a valid integer, unable to parse string as an integer",
                    );
                    None
                }
            },
            _ => {
                self.error(loc, "Input should be a valid integer");
                None
            }
        }
    }

    /// Validates `value` as `model` at `loc`.
    fn model(&mut self, model: &Model, value: &Value, loc: &[String]) -> Option<Value> {
        let Value::Object(map) = value else {
            self.error(
                loc,
                "Input should be a valid dictionary or object to extract fields from",
            );
            return None;
        };
        let mut out = Map::new();
        let mut ok = true;
        for field in &model.0 {
            let mut child = loc.to_vec();
            child.push(field.name.to_owned());
            match map.get(field.name) {
                Some(raw) => match self.value(&field.ty, raw, &child) {
                    Some(v) => {
                        out.insert(field.name.to_owned(), v);
                    }
                    None => ok = false,
                },
                None => match &field.default {
                    Some(default) => {
                        out.insert(field.name.to_owned(), default.clone());
                    }
                    None => {
                        self.error(&child, "Field required");
                        ok = false;
                    }
                },
            }
        }
        for key in map.keys() {
            if !model.0.iter().any(|f| f.name == key) {
                let mut child = loc.to_vec();
                child.push(key.clone());
                self.error(&child, "Extra inputs are not permitted");
                ok = false;
            }
        }
        ok.then_some(Value::Object(out))
    }
}

/// Returns the character index Python's `json` reports for `err` in `raw`:
/// the failing character, or the end of the text for a truncated document.
fn decode_position(raw: &[u8], err: &serde_json::Error) -> usize {
    let line_start: usize = raw
        .split(|b| *b == b'\n')
        .take(err.line().saturating_sub(1))
        .map(|line| line.len() + 1)
        .sum();
    let column = if err.is_eof() {
        err.column()
    } else {
        err.column().saturating_sub(1)
    };
    let byte = (line_start + column).min(raw.len());
    String::from_utf8_lossy(&raw[..byte]).chars().count()
}

/// Validates the raw request `body` as `model`; returns the normalized
/// object or every field error (locations start with `body`).
///
/// # Errors
///
/// The field errors of an empty, malformed or invalid body.
pub fn body(model: &Model, raw: &[u8]) -> Result<Value, Vec<FieldError>> {
    let loc = vec!["body".to_owned()];
    if raw.iter().all(u8::is_ascii_whitespace) {
        return Err(vec![FieldError {
            field: "body".into(),
            message: "Field required".into(),
        }]);
    }
    let value: Value = serde_json::from_slice(raw).map_err(|err| {
        vec![FieldError {
            field: format!("body.{}", decode_position(raw, &err)),
            message: "JSON decode error".into(),
        }]
    })?;
    let mut validator = Validator { errors: Vec::new() };
    match validator.model(model, &value, &loc) {
        Some(normalized) if validator.errors.is_empty() => Ok(normalized),
        _ => Err(validator.errors),
    }
}

/// The models of the Python service, by name.
pub mod models {
    use super::{Model, Pattern, Ty, optional, required};
    use serde_json::{Value, json};

    /// `StopLossBody`.
    fn stop_loss() -> Model {
        Model(vec![
            required("trigger", Ty::pattern(Pattern::Decimal)),
            optional("basis", Ty::Literal(&["mark", "last"]), json!("mark")),
        ])
    }

    /// `TakeProfitBody`.
    fn take_profit() -> Model {
        Model(vec![
            required("trigger", Ty::pattern(Pattern::Decimal)),
            optional("fraction", Ty::pattern(Pattern::Positive), json!("1")),
        ])
    }

    /// `BracketBody`.
    fn bracket() -> Model {
        Model(vec![
            optional("stop_loss", Ty::Model(stop_loss()).optional(), Value::Null),
            optional(
                "take_profit",
                Ty::List(Box::new(Ty::Model(take_profit())), Some(4)),
                json!([]),
            ),
        ])
    }

    /// `IntentBody`.
    pub fn intent() -> Model {
        Model(vec![
            required("account_id", Ty::bounded(Some(1), Some(128))),
            required("instrument_id", Ty::pattern(Pattern::Instrument)),
            required("side", Ty::Literal(&["buy", "sell"])),
            required("position_effect", Ty::Literal(&["open", "close", "reduce"])),
            required(
                "order_type",
                Ty::Literal(&["market", "limit", "stop_market", "stop_limit"]),
            ),
            required("quantity_base", Ty::pattern(Pattern::Positive)),
            optional(
                "limit_price",
                Ty::pattern(Pattern::Decimal).optional(),
                Value::Null,
            ),
            optional(
                "trigger_price",
                Ty::pattern(Pattern::Decimal).optional(),
                Value::Null,
            ),
            optional(
                "trigger_basis",
                Ty::Literal(&["mark", "last"]).optional(),
                Value::Null,
            ),
            required(
                "time_in_force",
                Ty::Literal(&["GTC", "IOC", "FOK", "POST_ONLY", "DAY"]),
            ),
            required("reduce_only", Ty::Bool),
            optional(
                "margin_mode",
                Ty::Literal(&["isolated", "cross"]),
                json!("isolated"),
            ),
            optional(
                "leverage",
                Ty::pattern(Pattern::Positive).optional(),
                Value::Null,
            ),
            optional("bracket", Ty::Model(bracket()).optional(), Value::Null),
            required("mode", Ty::Literal(&["PAPER", "SHADOW", "LIVE"])),
            required(
                "source",
                Ty::Literal(&["MANUAL_TICKET", "CHART", "QUICK_TRADE"]),
            ),
            optional("strategy_version_id", Ty::string().optional(), Value::Null),
            optional("signal_id", Ty::string().optional(), Value::Null),
            optional(
                "expires_at_ms",
                Ty::Int { ge: None, gt: None }.optional(),
                Value::Null,
            ),
            optional(
                "preview_token",
                Ty::bounded(None, Some(256)).optional(),
                Value::Null,
            ),
            optional("outside_rth", Ty::Bool, json!(false)),
        ])
    }

    /// `AmendBody`.
    pub fn amend() -> Model {
        Model(vec![
            optional(
                "limit_price",
                Ty::pattern(Pattern::Decimal).optional(),
                Value::Null,
            ),
            optional(
                "trigger_price",
                Ty::pattern(Pattern::Decimal).optional(),
                Value::Null,
            ),
            optional(
                "quantity_base",
                Ty::pattern(Pattern::Positive).optional(),
                Value::Null,
            ),
            optional(
                "expected_version",
                Ty::Int {
                    ge: Some(0),
                    gt: None,
                }
                .optional(),
                Value::Null,
            ),
        ])
    }

    /// `CloseBody`.
    pub fn close() -> Model {
        Model(vec![
            required("fraction", Ty::pattern(Pattern::Positive)),
            required("order_type", Ty::Literal(&["market", "limit"])),
            optional(
                "limit_price",
                Ty::pattern(Pattern::Decimal).optional(),
                Value::Null,
            ),
            optional(
                "preview_token",
                Ty::bounded(None, Some(256)).optional(),
                Value::Null,
            ),
        ])
    }

    /// `KillSwitchBody`.
    pub fn kill_switch() -> Model {
        Model(vec![
            required("scope", Ty::Literal(&["GLOBAL", "ACCOUNT", "STRATEGY"])),
            optional("target_id", Ty::string().optional(), Value::Null),
            required("engage", Ty::Bool),
            required("cancel_open_orders", Ty::Bool),
            required("flatten_positions", Ty::Bool),
            required("reason", Ty::bounded(Some(1), Some(500))),
        ])
    }

    /// `LimitsBody`.
    pub fn limits() -> Model {
        Model(vec![
            required("account_id", Ty::string()),
            required("limits", Ty::StrDict),
        ])
    }

    /// `DeploymentLimitsBody`.
    fn deployment_limits() -> Model {
        Model(vec![
            required("max_notional", Ty::pattern(Pattern::Positive)),
            required(
                "max_open_positions",
                Ty::Int {
                    ge: Some(0),
                    gt: None,
                },
            ),
            required("max_daily_loss", Ty::pattern(Pattern::Positive)),
            required(
                "allowed_instruments",
                Ty::List(Box::new(Ty::pattern(Pattern::Instrument)), None),
            ),
            required("max_leverage", Ty::pattern(Pattern::Positive)),
        ])
    }

    /// `SizingBody`.
    fn sizing() -> Model {
        Model(vec![
            required("model", Ty::Literal(&["RISK_PCT", "FIXED_QTY"])),
            optional(
                "risk_pct",
                Ty::pattern(Pattern::Positive).optional(),
                Value::Null,
            ),
            optional(
                "fixed_qty",
                Ty::pattern(Pattern::Positive).optional(),
                Value::Null,
            ),
        ])
    }

    /// `DeploymentBody`.
    pub fn deployment() -> Model {
        Model(vec![
            required("strategy_version_id", Ty::bounded(Some(3), Some(128))),
            required("account_id", Ty::string()),
            required("mode", Ty::Literal(&["PAPER", "SHADOW", "AUTO_LIVE"])),
            required("limits", Ty::Model(deployment_limits())),
            required("sizing", Ty::Model(sizing())),
        ])
    }

    /// `LiveConsentBody`.
    pub fn live_consent() -> Model {
        Model(vec![
            required("step_up_code", Ty::bounded(Some(6), Some(8))),
            required("acknowledge_risk", Ty::Bool),
            optional(
                "duration_ms",
                Ty::Int {
                    ge: None,
                    gt: Some(0),
                },
                json!(86_400_000),
            ),
        ])
    }

    /// `AccountLiveConsentBody`.
    pub fn account_live_consent() -> Model {
        Model(vec![
            required("step_up_code", Ty::bounded(Some(6), Some(8))),
            required("acknowledge_risk", Ty::Bool),
            optional(
                "duration_ms",
                Ty::Int {
                    ge: None,
                    gt: Some(0),
                }
                .optional(),
                Value::Null,
            ),
        ])
    }

    /// `ConnectBody`.
    pub fn connect() -> Model {
        Model(vec![
            required(
                "venue",
                Ty::Literal(&[
                    "binance",
                    "hyperliquid",
                    "lighter",
                    "bitget",
                    "mexc",
                    "ibkr",
                    "sinopac",
                    "cathay",
                ]),
            ),
            optional("label", Ty::bounded(None, Some(120)), json!("")),
            required("credentials", Ty::StrDict),
            required("withdrawal_permission_disabled", Ty::Bool),
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns the field errors of `body` against the intent model.
    fn intent_errors(body: &Value) -> Vec<(String, String)> {
        match super::body(&models::intent(), body.to_string().as_bytes()) {
            Ok(_) => Vec::new(),
            Err(errors) => errors.into_iter().map(|e| (e.field, e.message)).collect(),
        }
    }

    /// Returns a valid intent body.
    fn valid() -> Value {
        json!({
            "account_id": "acct-paper-tenant-a", "instrument_id": "mock:perp:BTCUSD",
            "side": "buy", "position_effect": "open", "order_type": "market",
            "quantity_base": "0.010", "time_in_force": "IOC", "reduce_only": false,
            "mode": "PAPER", "source": "MANUAL_TICKET", "leverage": "2"
        })
    }

    /// Checks defaults and the Pydantic messages of common failures.
    #[test]
    fn validates_like_pydantic() {
        let normalized = body(&models::intent(), valid().to_string().as_bytes()).unwrap();
        assert_eq!(normalized["margin_mode"], "isolated");
        assert_eq!(normalized["outside_rth"], false);
        assert_eq!(normalized["bracket"], Value::Null);
        let mut bad = valid();
        bad["quantity_base"] = json!(0.01);
        bad["source"] = json!("STRATEGY");
        bad["instrument_id"] = json!("BTCUSDT");
        bad["eval"] = json!("1");
        bad.as_object_mut().unwrap().remove("side");
        assert_eq!(
            intent_errors(&bad),
            vec![
                (
                    "body.instrument_id".into(),
                    format!("String should match pattern '{INSTRUMENT_PATTERN}'")
                ),
                ("body.side".into(), "Field required".into()),
                (
                    "body.quantity_base".into(),
                    "Input should be a valid string".into()
                ),
                (
                    "body.source".into(),
                    "Input should be 'MANUAL_TICKET', 'CHART' or 'QUICK_TRADE'".into()
                ),
                ("body.eval".into(), "Extra inputs are not permitted".into()),
            ]
        );
    }

    /// Checks decimal and instrument patterns.
    #[test]
    fn patterns_match_the_python_regexes() {
        for ok in ["0", "1", "10.5", "0.001"] {
            assert!(matches_decimal(ok, false), "{ok}");
        }
        for bad in ["01", "1.", ".5", "1e3", "-1", ""] {
            assert!(!matches_decimal(bad, false), "{bad}");
        }
        assert!(matches_decimal("-0.5", true));
        assert!(matches_instrument("twse:stock:2330"));
        assert!(!matches_instrument("mock:perp:"));
        assert!(!matches_instrument("ftx:perp:BTC"));
    }

    /// Checks empty and malformed bodies.
    #[test]
    fn empty_and_malformed_bodies() {
        let empty = body(&models::close(), b"").unwrap_err();
        assert_eq!(empty[0].field, "body");
        let broken = body(&models::close(), b"{").unwrap_err();
        assert_eq!(broken[0].message, "JSON decode error");
        let list = body(&models::close(), b"[]").unwrap_err();
        assert_eq!(
            list[0].message,
            "Input should be a valid dictionary or object to extract fields from"
        );
    }
}
