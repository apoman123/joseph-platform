// SPDX-License-Identifier: AGPL-3.0-only
//! Minimal JSON Schema (2020-12) validation against the contract schemas.
//!
//! Stands in for the Python `contract_validate` fixture without adding a
//! dependency. It supports the keywords the contract files use: `$ref`
//! (local and cross-file), `oneOf`, `anyOf`, `allOf`, `type`, `enum`,
//! `const`, `required`, `properties`, `additionalProperties`, `items`,
//! `minItems`, `maxItems`, `minLength`, `maxLength`, `minimum` and
//! `maximum`. `pattern` is enforced for the two decimal-string patterns
//! and ignored otherwise; `format` is ignored.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::Value;

/// The decimal-string pattern of `common.schema.json`.
const DECIMAL_PATTERN: &str = r"^-?(0|[1-9][0-9]*)(\.[0-9]+)?$";
/// The non-negative decimal-string pattern of `common.schema.json`.
const NON_NEGATIVE_PATTERN: &str = r"^(0|[1-9][0-9]*)(\.[0-9]+)?$";

/// Returns the directory holding the canonical contract schemas.
fn schemas_dir() -> PathBuf {
    std::env::var_os("JOSEPH_CONTRACTS_DIR").map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../joseph-terminal/packages/contracts/schemas")
        },
        PathBuf::from,
    )
}

/// Loads every `*.schema.json` file, keyed by file name.
fn load() -> BTreeMap<String, Value> {
    let mut files = BTreeMap::new();
    let entries = std::fs::read_dir(schemas_dir()).expect("the contract schemas are readable");
    for entry in entries {
        let path = entry.expect("schema directory entries are readable").path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_owned();
        if name.ends_with(".schema.json") {
            let text = std::fs::read_to_string(&path).expect("schema files are readable");
            files.insert(
                name,
                serde_json::from_str(&text).expect("schema files are JSON"),
            );
        }
    }
    files
}

/// Asserts that `instance` conforms to `{file}#/$defs/{definition}`.
///
/// # Panics
///
/// Panics with every violation found, each with its JSON path.
pub fn validate(file: &str, definition: &str, instance: &Value) {
    let files = load();
    let validator = Validator { files: &files };
    let mut errors = Vec::new();
    let schema = validator.resolve(file, &format!("#/$defs/{definition}"));
    validator.check(&schema.0, &schema.1, instance, "$", &mut errors);
    assert!(
        errors.is_empty(),
        "{file}#/$defs/{definition} violations:\n{}\ninstance: {instance}",
        errors.join("\n")
    );
}

/// Evaluates schema nodes against the loaded files.
struct Validator<'a> {
    /// Schema documents by file name.
    files: &'a BTreeMap<String, Value>,
}

impl Validator<'_> {
    /// Resolves `reference` seen in file `current` to its file name and
    /// schema node.
    fn resolve(&self, current: &str, reference: &str) -> (String, Value) {
        let (file, pointer) = reference.split_once('#').unwrap_or((reference, ""));
        let file = if file.is_empty() {
            current.to_owned()
        } else {
            file.rsplit('/').next().unwrap_or(file).to_owned()
        };
        let document = self
            .files
            .get(&file)
            .unwrap_or_else(|| panic!("unknown schema file {file}"));
        let node = document
            .pointer(pointer)
            .unwrap_or_else(|| panic!("unresolved reference {reference} in {current}"))
            .clone();
        (file, node)
    }

    /// Appends to `errors` each violation of `schema` (from `file`) by
    /// `value` at `path`.
    fn check(
        &self,
        file: &str,
        schema: &Value,
        value: &Value,
        path: &str,
        errors: &mut Vec<String>,
    ) {
        let Value::Object(rules) = schema else {
            if schema == &Value::Bool(false) {
                errors.push(format!("{path}: no value is allowed"));
            }
            return;
        };
        if let Some(Value::String(reference)) = rules.get("$ref") {
            let (target_file, target) = self.resolve(file, reference);
            self.check(&target_file, &target, value, path, errors);
        }
        if let Some(Value::Array(options)) = rules.get("oneOf") {
            let matches = options
                .iter()
                .filter(|option| self.passes(file, option, value))
                .count();
            if matches != 1 {
                errors.push(format!("{path}: matches {matches} oneOf branches"));
            }
        }
        if let Some(Value::Array(options)) = rules.get("anyOf")
            && !options.iter().any(|o| self.passes(file, o, value))
        {
            errors.push(format!("{path}: matches no anyOf branch"));
        }
        if let Some(Value::Array(parts)) = rules.get("allOf") {
            for part in parts {
                self.check(file, part, value, path, errors);
            }
        }
        if let Some(types) = rules.get("type") {
            let allowed: Vec<&str> = match types {
                Value::String(one) => vec![one.as_str()],
                Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
                _ => Vec::new(),
            };
            if !allowed.iter().any(|t| has_type(value, t)) {
                errors.push(format!("{path}: {value} is not of type {allowed:?}"));
            }
        }
        if let Some(Value::Array(options)) = rules.get("enum")
            && !options.contains(value)
        {
            errors.push(format!("{path}: {value} is not one of {options:?}"));
        }
        if let Some(expected) = rules.get("const")
            && expected != value
        {
            errors.push(format!("{path}: {value} is not {expected}"));
        }
        match value {
            Value::String(text) => check_string(rules, text, path, errors),
            Value::Number(number) => {
                let n = number.as_f64().unwrap_or(f64::NAN);
                if let Some(min) = rules.get("minimum").and_then(Value::as_f64)
                    && n < min
                {
                    errors.push(format!("{path}: {n} < minimum {min}"));
                }
                if let Some(max) = rules.get("maximum").and_then(Value::as_f64)
                    && n > max
                {
                    errors.push(format!("{path}: {n} > maximum {max}"));
                }
            }
            Value::Array(items) => {
                let count = items.len() as u64;
                if let Some(min) = rules.get("minItems").and_then(Value::as_u64)
                    && count < min
                {
                    errors.push(format!("{path}: {count} items < {min}"));
                }
                if let Some(max) = rules.get("maxItems").and_then(Value::as_u64)
                    && count > max
                {
                    errors.push(format!("{path}: {count} items > {max}"));
                }
                if let Some(item_schema) = rules.get("items") {
                    for (index, item) in items.iter().enumerate() {
                        self.check(file, item_schema, item, &format!("{path}[{index}]"), errors);
                    }
                }
            }
            Value::Object(map) => {
                if let Some(Value::Array(required)) = rules.get("required") {
                    for key in required.iter().filter_map(Value::as_str) {
                        if !map.contains_key(key) {
                            errors.push(format!("{path}: missing required {key}"));
                        }
                    }
                }
                let properties = rules.get("properties").and_then(Value::as_object);
                for (key, item) in map {
                    let child = format!("{path}.{key}");
                    match properties.and_then(|p| p.get(key)) {
                        Some(property) => self.check(file, property, item, &child, errors),
                        None => match rules.get("additionalProperties") {
                            Some(Value::Bool(false)) => {
                                errors.push(format!("{path}: unexpected property {key}"));
                            }
                            Some(extra @ Value::Object(_)) => {
                                self.check(file, extra, item, &child, errors);
                            }
                            _ => {}
                        },
                    }
                }
            }
            Value::Null | Value::Bool(_) => {}
        }
    }

    /// Checks whether `value` satisfies `schema` from `file`.
    fn passes(&self, file: &str, schema: &Value, value: &Value) -> bool {
        let mut errors = Vec::new();
        self.check(file, schema, value, "$", &mut errors);
        errors.is_empty()
    }
}

/// Appends to `errors` each string-keyword violation of `rules` by `text`
/// at `path`.
fn check_string(
    rules: &serde_json::Map<String, Value>,
    text: &str,
    path: &str,
    errors: &mut Vec<String>,
) {
    let length = text.chars().count() as u64;
    if let Some(min) = rules.get("minLength").and_then(Value::as_u64)
        && length < min
    {
        errors.push(format!("{path}: length {length} < {min}"));
    }
    if let Some(max) = rules.get("maxLength").and_then(Value::as_u64)
        && length > max
    {
        errors.push(format!("{path}: length {length} > {max}"));
    }
    let valid = match rules.get("pattern").and_then(Value::as_str) {
        Some(DECIMAL_PATTERN) => is_decimal_text(text, true),
        Some(NON_NEGATIVE_PATTERN) => is_decimal_text(text, false),
        _ => true,
    };
    if !valid {
        errors.push(format!("{path}: {text:?} is not a contract decimal string"));
    }
}

/// Checks whether `text` is a plain decimal without exponent or leading
/// zeros, negative only when `allow_negative`.
fn is_decimal_text(text: &str, allow_negative: bool) -> bool {
    let body = match text.strip_prefix('-') {
        Some(rest) if allow_negative => rest,
        Some(_) => return false,
        None => text,
    };
    let (whole, fraction) = match body.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (body, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let whole_ok = digits(whole) && (whole == "0" || !whole.starts_with('0'));
    whole_ok && fraction.is_none_or(digits)
}

/// Checks whether `value` has the JSON Schema type `name`.
fn has_type(value: &Value, name: &str) -> bool {
    match name {
        "null" => value.is_null(),
        "boolean" => value.is_boolean(),
        "string" => value.is_string(),
        "array" => value.is_array(),
        "object" => value.is_object(),
        "number" => value.is_number(),
        "integer" => {
            value.is_i64() || value.is_u64() || value.as_f64().is_some_and(|n| n.fract() == 0.0)
        }
        _ => false,
    }
}
