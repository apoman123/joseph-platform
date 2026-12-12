// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The script catalog: the built-in and plugin `joseph_script` classes the
//! Python worker loaded (Python `scripts/catalog.py`), in catalog order.

use super::{models::SeriesRequest, wasm::WasmScript};
use crate::api::error::V1Error;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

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
    /// A strategy's declared properties (Python `PROPERTIES`, Pine
    /// `strategy()`); empty otherwise.
    #[serde(default)]
    pub strategy: Map<String, Value>,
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

/// A retired catalog id, or retired inputs of an id, that still resolve
/// (Python `catalog.Alias`, contract `CatalogAlias`).
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
pub struct Alias {
    /// Catalog id the alias runs.
    pub script_id: String,
    /// Retired input name to the target's input name.
    #[serde(default)]
    pub inputs: BTreeMap<String, String>,
    /// Retired input name to a map from retired text values to the
    /// target's values, applied before the rename.
    #[serde(default)]
    pub values: BTreeMap<String, Map<String, Value>>,
    /// Retired color input to the target plot it colors.
    #[serde(default)]
    pub colors: BTreeMap<String, String>,
    /// Retired level input to the target level whose value it sets.
    #[serde(default)]
    pub levels: BTreeMap<String, String>,
    /// Retired plot name to the target's plot name.
    #[serde(default)]
    pub plots: BTreeMap<String, String>,
    /// Retired inputs the target has no use for.
    #[serde(default)]
    pub dropped: Vec<String>,
}

impl Alias {
    /// Translates retired `inputs` to the target's, whose declared inputs
    /// are `declared` (Python `Alias.translate`): declared names pass
    /// unchanged, retired names are renamed with their text values mapped,
    /// style and dropped inputs are removed, and unknown names are kept so
    /// validation reports them.
    pub fn translate(
        &self,
        declared: &Map<String, Value>,
        inputs: &Map<String, Value>,
    ) -> Map<String, Value> {
        let removed: BTreeSet<&String> = self
            .colors
            .keys()
            .chain(self.levels.keys())
            .chain(self.dropped.iter())
            .collect();
        let mut translated = Map::new();
        for (name, value) in inputs {
            if declared.contains_key(name) && !self.inputs.contains_key(name) {
                translated.insert(name.clone(), value.clone());
                continue;
            }
            if removed.contains(name) {
                continue;
            }
            let mapped = value
                .as_str()
                .and_then(|text| self.values.get(name)?.get(text))
                .unwrap_or(value);
            let target = self.inputs.get(name).unwrap_or(name);
            translated.insert(target.clone(), mapped.clone());
        }
        translated
    }
}

/// The catalog and the plugin entry points that failed to load.
#[derive(Debug, Default, Deserialize)]
pub struct Catalog {
    /// Entries in catalog order.
    pub scripts: Vec<CatalogEntry>,
    /// Skipped entry points (`entry_point`, `distribution`, `reason`).
    pub failures: Vec<Value>,
    /// Retired catalog ids that still resolve, by retired id; the worker
    /// lists only those whose target loaded.
    #[serde(default)]
    pub aliases: BTreeMap<String, Alias>,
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

    /// Returns the Python `CatalogList` JSON text of the entries of `kind`
    /// and the aliases whose target has that role.
    pub fn list_json(&self, kind: Option<&str>) -> String {
        let scripts: Vec<&str> = self
            .entries(kind)
            .map(|entry| entry.listed.as_str())
            .collect();
        let failures = serde_json::to_string(&self.failures).unwrap_or_else(|_| "[]".into());
        let aliases: BTreeMap<&String, &Alias> = self
            .aliases
            .iter()
            .filter(|(_, alias)| {
                self.entries(kind)
                    .any(|entry| entry.script_id == alias.script_id)
            })
            .collect();
        let aliases = serde_json::to_string(&aliases).unwrap_or_else(|_| "{}".into());
        format!(
            "{{\"scripts\":[{}],\"failures\":{failures},\"aliases\":{aliases}}}",
            scripts.join(",")
        )
    }

    /// Resolves a retired `script_id` and its retired `inputs` (Python
    /// `ScriptCatalog.canonical`): returns the id to run and the overrides
    /// for it, unchanged when the id is not an alias of an installed script.
    pub fn canonical(
        &self,
        script_id: &str,
        inputs: &Map<String, Value>,
    ) -> (String, Map<String, Value>) {
        if let Some(alias) = self.aliases.get(script_id)
            && let Some(entry) = self
                .scripts
                .iter()
                .find(|entry| entry.script_id == alias.script_id)
        {
            return (
                alias.script_id.clone(),
                alias.translate(&entry.inputs, inputs),
            );
        }
        (script_id.to_owned(), inputs.clone())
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

    /// Returns a catalog of one `builtin:pivots_std` entry and the aliases
    /// the Python catalog publishes for it and for `builtin:rsi`.
    fn aliased() -> Catalog {
        let mut target = entry(json!({"tf": "Auto", "back": 15, "labels": true}));
        target.script_id = "builtin:pivots_std".into();
        let mut rsi = entry(json!({"length": 14}));
        rsi.script_id = "builtin:rsi".into();
        serde_json::from_value::<Catalog>(json!({"scripts": [], "failures": [], "aliases": {
            "builtin:pivot_points": {"script_id": "builtin:pivots_std",
                "inputs": {"period": "tf", "pivots_back": "back", "show_labels": "labels"},
                "values": {"period": {"auto": "Auto", "1w": "Weekly"}},
                "colors": {}, "levels": {}, "plots": {},
                "dropped": ["pivot_color"]},
            "builtin:rsi": {"script_id": "builtin:rsi", "inputs": {}, "values": {},
                "colors": {"color": "RSI"}, "levels": {"upper": "Upper Band"},
                "plots": {}, "dropped": []},
            "builtin:rust-gone": {"script_id": "builtin:gone"},
        }}))
        .map(|mut catalog| {
            catalog.scripts = vec![target, rsi];
            catalog
        })
        .unwrap()
    }

    /// Retired ids run as their target with renamed, mapped and dropped
    /// inputs, as the Python catalog translates them.
    #[test]
    fn aliases_translate_retired_ids_and_inputs() {
        let catalog = aliased();
        let inputs = json!({"period": "1w", "pivots_back": 5, "pivot_color": "#ffffff",
            "labels": false, "unknown": 1});
        let (id, translated) =
            catalog.canonical("builtin:pivot_points", inputs.as_object().unwrap());
        assert_eq!(id, "builtin:pivots_std");
        assert_eq!(
            Value::Object(translated),
            json!({"tf": "Weekly", "back": 5, "labels": false, "unknown": 1})
        );
        let inputs = json!({"length": 10, "upper": 80, "color": "#000000"});
        let (id, translated) = catalog.canonical("builtin:rsi", inputs.as_object().unwrap());
        assert_eq!(
            (id.as_str(), Value::Object(translated)),
            ("builtin:rsi", json!({"length": 10}))
        );
        let (id, kept) = catalog.canonical("builtin:rust-gone", inputs.as_object().unwrap());
        assert_eq!((id.as_str(), kept.len()), ("builtin:rust-gone", 3));
    }

    /// The listing carries the aliases whose target has the listed role.
    #[test]
    fn listing_carries_the_aliases_of_the_role() {
        let catalog = aliased();
        let all: Value = serde_json::from_str(&catalog.list_json(None)).unwrap();
        let aliases = all["aliases"].as_object().unwrap();
        assert_eq!(
            aliases.keys().collect::<Vec<_>>(),
            ["builtin:pivot_points", "builtin:rsi"]
        );
        assert_eq!(
            aliases["builtin:rsi"]["levels"],
            json!({"upper": "Upper Band"})
        );
        let indicators: Value =
            serde_json::from_str(&catalog.list_json(Some("indicator"))).unwrap();
        assert_eq!(indicators["aliases"], json!({}));
    }
}
