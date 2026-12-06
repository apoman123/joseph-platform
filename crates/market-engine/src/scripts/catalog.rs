// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The script catalog: the built-in and plugin `joseph_script` classes the
//! Python worker loaded (Python `scripts/catalog.py`), in catalog order.

use super::{models::SeriesRequest, wasm::WasmScript};
use crate::api::error::V1Error;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::sync::Arc;

/// One runnable built-in or plugin script.
#[derive(Debug, Deserialize)]
pub struct CatalogEntry {
    /// `builtin:<id>` or `plugin:<entry point>:<id>`.
    pub script_id: String,
    /// Role: indicator, strategy, library, filter or alert.
    pub kind: String,
    /// `builtin` or `plugin`.
    pub origin: String,
    /// Display name.
    pub title: String,
    /// Whether plots share the price pane.
    pub overlay: bool,
    /// Declared inputs, by name.
    pub inputs: Map<String, Value>,
    /// Declared additional series, by alias.
    pub requests: Map<String, Value>,
    /// Identity of the installed code.
    pub source_hash: String,
    /// False when disabled by configuration.
    pub enabled: bool,
    /// Declared calendar periods (`1d`, `1w`, `1M`).
    #[serde(default)]
    pub periods: Vec<String>,
    /// Market data a filter loads beyond the snapshot.
    #[serde(default)]
    pub metrics: Vec<String>,
    /// Source language; `python` for the worker's classes.
    #[serde(default)]
    pub language: String,
    /// The Python service's `CatalogScript` JSON without the source.
    pub listed: String,
    /// The same with the public source.
    pub detail: String,
    /// The module of a Wasm catalog script; None for Python classes.
    #[serde(skip)]
    pub wasm: Option<Arc<WasmScript>>,
}

impl CatalogEntry {
    /// Returns the default value of every declared input.
    pub fn defaults(&self) -> Map<String, Value> {
        self.inputs
            .iter()
            .map(|(name, spec)| (name.clone(), spec["default"].clone()))
            .collect()
    }

    /// Returns the declared additional series by alias.
    pub fn series_requests(&self) -> Vec<(String, SeriesRequest)> {
        self.requests
            .iter()
            .filter_map(|(alias, spec)| {
                serde_json::from_value(spec.clone())
                    .ok()
                    .map(|request| (alias.clone(), request))
            })
            .collect()
    }

    /// Returns the `strategy_version_id` of the entry, as Python's
    /// activations name catalog versions.
    pub fn strategy_version_id(&self) -> String {
        format!(
            "{}:v{}",
            self.script_id,
            &self.source_hash[..self.source_hash.len().min(12)]
        )
    }
}

/// The catalog and the plugin entry points that failed to load.
#[derive(Debug, Default, Deserialize)]
pub struct Catalog {
    /// Entries in catalog order.
    pub scripts: Vec<CatalogEntry>,
    /// Skipped entry points (`entry_point`, `distribution`, `reason`).
    pub failures: Vec<Value>,
}

/// Returns whether `script_id` names a catalog script (Python
/// `catalog.is_catalog_id`).
pub fn is_catalog_id(script_id: &str) -> bool {
    script_id.starts_with("builtin:") || script_id.starts_with("plugin:")
}

impl Catalog {
    /// Returns the enabled entry `script_id`: 404 when not installed, 422
    /// `UNSUPPORTED` when disabled by configuration.
    pub fn get(&self, script_id: &str) -> Result<&CatalogEntry, V1Error> {
        let entry = self
            .scripts
            .iter()
            .find(|entry| entry.script_id == script_id)
            .ok_or_else(|| V1Error::not_found(format!("script {script_id} is not installed")))?;
        if !entry.enabled {
            return Err(V1Error::unsupported(format!(
                "script {script_id} is disabled by configuration"
            )));
        }
        Ok(entry)
    }

    /// Returns the entries of `kind`, or all, enabled or not.
    pub fn entries<'a>(&'a self, kind: Option<&'a str>) -> impl Iterator<Item = &'a CatalogEntry> {
        self.scripts
            .iter()
            .filter(move |entry| kind.is_none_or(|kind| entry.kind == kind))
    }

    /// Returns the Python `CatalogList` JSON text of the entries of `kind`.
    pub fn list_json(&self, kind: Option<&str>) -> String {
        let scripts: Vec<&str> = self
            .entries(kind)
            .map(|entry| entry.listed.as_str())
            .collect();
        let failures = serde_json::to_string(&self.failures).unwrap_or_else(|_| "[]".into());
        format!(
            "{{\"scripts\":[{}],\"failures\":{failures}}}",
            scripts.join(",")
        )
    }
}

/// Checks that `text` is one JSON value, for responses spliced from parts.
pub fn is_json(text: &str) -> bool {
    serde_json::from_str::<Value>(text).is_ok()
}

/// Formats a JSON value like Python's `str` of the decoded value.
pub(crate) fn py_str(value: &Value) -> String {
    match value {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

/// Returns whether two JSON values are equal like the decoded Python
/// values: numbers by value (`10.0 == 10`), the rest structurally.
fn same_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Number(a), Value::Number(b)) => a.as_f64() == b.as_f64(),
        _ => left == right,
    }
}

/// Validates `overrides` of the declared inputs of `entry` (Python
/// `jobs.check_inputs`): every name declared, a value of the default's JSON
/// type (boolean, number, string, list or object), numbers within bounds
/// and values among the options.
pub fn check_inputs(entry: &CatalogEntry, overrides: &Map<String, Value>) -> Result<(), V1Error> {
    for (name, value) in overrides {
        let Some(spec) = entry.inputs.get(name) else {
            return Err(V1Error::validation(format!(
                "{} has no input {name}",
                entry.script_id
            )));
        };
        let default = &spec["default"];
        let other_kind = match default {
            Value::String(_) => !value.is_string(),
            Value::Array(_) => !value.is_array(),
            Value::Object(_) => !value.is_object(),
            _ => false,
        };
        if default.is_boolean() != value.is_boolean()
            || (default.is_number() && !value.is_number())
            || other_kind
        {
            let kind = match default {
                Value::Bool(_) => "bool",
                Value::Number(number) if number.is_f64() => "float",
                Value::Number(_) => "int",
                Value::String(_) => "str",
                Value::Array(_) => "list",
                Value::Object(_) => "dict",
                Value::Null => "NoneType",
            };
            return Err(V1Error::validation(format!("{name} must be a {kind}")));
        }
        if let Some(number) = value.as_f64().filter(|_| value.is_number()) {
            let below = spec["minimum"].as_f64().is_some_and(|min| number < min);
            let above = spec["maximum"].as_f64().is_some_and(|max| number > max);
            if below || above {
                return Err(V1Error::validation(format!(
                    "{name} must be between {} and {}",
                    py_str(&spec["minimum"]),
                    py_str(&spec["maximum"])
                )));
            }
        }
        if let Some(options) = spec["options"].as_array()
            && !options.iter().any(|option| same_value(option, value))
        {
            let listed: Vec<String> = options.iter().map(py_str).collect();
            return Err(V1Error::validation(format!(
                "{name} must be one of {}",
                listed.join(", ")
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Returns a catalog entry declaring unbounded inputs with `defaults`.
    fn entry(defaults: Value) -> CatalogEntry {
        let inputs: Map<String, Value> = defaults
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, default)| {
                let spec = json!({"default": default, "minimum": null, "maximum": null,
                    "options": null});
                (name.clone(), spec)
            })
            .collect();
        serde_json::from_value(json!({
            "script_id": "builtin:probe", "kind": "filter", "origin": "builtin",
            "title": "Probe", "overlay": true, "inputs": inputs, "requests": {},
            "source_hash": "h", "enabled": true, "listed": "{}", "detail": "{}",
        }))
        .unwrap()
    }

    /// Checks every JSON type, not only booleans and numbers.
    #[test]
    fn values_must_have_the_declared_json_type() {
        let probe = entry(json!({"label": "above", "levels": [1], "style": {},
            "length": 20, "enabled": true}));
        for (name, value, message) in [
            ("label", json!(["above"]), "label must be a str"),
            ("label", json!(3), "label must be a str"),
            ("levels", json!("1,2"), "levels must be a list"),
            ("style", json!(["x"]), "style must be a dict"),
            ("length", json!("20"), "length must be a int"),
            ("enabled", json!(1), "enabled must be a bool"),
        ] {
            let mut overrides = Map::new();
            overrides.insert(name.into(), value);
            let refused = check_inputs(&probe, &overrides).unwrap_err();
            assert_eq!(refused.message(), message);
        }
        let mut fine = Map::new();
        fine.insert("label".into(), json!("below"));
        fine.insert("levels".into(), json!([]));
        fine.insert("style".into(), json!({"a": 1}));
        assert!(check_inputs(&probe, &fine).is_ok());
    }
}
