// SPDX-License-Identifier: AGPL-3.0-only
//! Contract validation against `joseph-terminal/packages/contracts/schemas`.
//!
//! Every `*.schema.json` file is registered under
//! `https://schemas.joseph.local/v1/<file>`, so relative references between
//! files resolve, and an instance is validated against
//! `<file>#/$defs/<definition>` (as `validate` in the Python `conftest`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};

use jsonschema::{Draft, Registry, Validator};
use serde_json::{Value, json};

use crate::error::HarnessError;

/// Base URI the schema files are served under.
pub const BASE_URI: &str = "https://schemas.joseph.local/v1/";

/// Validators for every contract definition, built on first use.
pub struct Contracts {
    /// Registry holding every schema file.
    registry: Registry<'static>,
    /// Validators already built, by `<file>#<definition>`.
    cache: Mutex<HashMap<String, Arc<Validator>>>,
}

impl std::fmt::Debug for Contracts {
    /// Formats the contracts without their schemas.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("Contracts").finish_non_exhaustive()
    }
}

impl Contracts {
    /// Loads every `*.schema.json` file of `dir`.
    ///
    /// # Errors
    ///
    /// Returns [`HarnessError::Schema`] for an unreadable or invalid file.
    pub fn load(dir: &Path) -> Result<Self, HarnessError> {
        let schema_error = |message: String| HarnessError::Schema {
            path: dir.to_path_buf(),
            message,
        };
        let mut files: Vec<_> = fs::read_dir(dir)
            .map_err(|err| schema_error(err.to_string()))?
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.ends_with(".schema.json"))
            })
            .collect();
        files.sort();
        let mut resources = Vec::with_capacity(files.len());
        for path in files {
            let text = fs::read_to_string(&path).map_err(|err| HarnessError::Schema {
                path: path.clone(),
                message: err.to_string(),
            })?;
            let contents: Value =
                serde_json::from_str(&text).map_err(|err| HarnessError::Schema {
                    path: path.clone(),
                    message: err.to_string(),
                })?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_owned();
            resources.push((format!("{BASE_URI}{name}"), contents));
        }
        if resources.is_empty() {
            return Err(schema_error("no *.schema.json files".into()));
        }
        let registry = Registry::new()
            .draft(Draft::Draft202012)
            .extend(resources)
            .and_then(|builder| builder.prepare())
            .map_err(|err| schema_error(err.to_string()))?;
        Ok(Self {
            registry,
            cache: Mutex::new(HashMap::new()),
        })
    }

    /// Returns the validator of `definition` in `schema_file`.
    fn validator(&self, schema_file: &str, definition: &str) -> Result<Arc<Validator>, String> {
        let key = format!("{schema_file}#{definition}");
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(validator) = cache.get(&key) {
            return Ok(Arc::clone(validator));
        }
        let reference = json!({"$ref": format!("{BASE_URI}{schema_file}#/$defs/{definition}")});
        let validator = jsonschema::options()
            .with_draft(Draft::Draft202012)
            .with_registry(&self.registry)
            .build(&reference)
            .map_err(|err| format!("{schema_file}#/$defs/{definition}: {err}"))?;
        let validator = Arc::new(validator);
        cache.insert(key, Arc::clone(&validator));
        Ok(validator)
    }

    /// Checks `instance` against `definition` of `schema_file`.
    ///
    /// # Errors
    ///
    /// Returns every validation error, one per line, or why the definition
    /// cannot be compiled.
    pub fn check(
        &self,
        schema_file: &str,
        definition: &str,
        instance: &Value,
    ) -> Result<(), String> {
        let validator = self.validator(schema_file, definition)?;
        let errors: Vec<String> = validator
            .iter_errors(instance)
            .map(|err| format!("{} at {}", err, err.instance_path()))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("\n"))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::default_root;

    /// Returns the contracts of this checkout.
    fn contracts() -> Contracts {
        let dir = default_root().join("joseph-terminal/packages/contracts/schemas");
        Contracts::load(&dir).expect("the contract schemas load")
    }

    /// Checks that the contract fixtures' valid signals pass and invalid ones fail.
    #[test]
    fn validates_signal_fixtures() {
        let contracts = contracts();
        let path =
            default_root().join("joseph-terminal/packages/contracts/fixtures/signal.fixture.json");
        let fixture: Value =
            serde_json::from_str(&fs::read_to_string(path).expect("fixture")).expect("JSON");
        let valid = fixture["valid"].as_array().expect("valid signals");
        assert!(!valid.is_empty());
        for signal in valid {
            contracts
                .check("signal.schema.json", "Signal", signal)
                .unwrap_or_else(|err| panic!("valid fixture rejected: {err}"));
        }
        let invalid = fixture["invalid"].as_array().expect("invalid signals");
        assert!(!invalid.is_empty());
        for signal in invalid {
            assert!(
                contracts
                    .check("signal.schema.json", "Signal", signal)
                    .is_err(),
                "invalid fixture accepted: {signal}"
            );
        }
    }

    /// Checks that cross-file references resolve (`ErrorResponse` in common).
    #[test]
    fn resolves_cross_file_references() {
        let contracts = contracts();
        assert!(
            contracts
                .check("common.schema.json", "ErrorResponse", &json!({"nope": 1}))
                .is_err()
        );
        assert!(
            contracts
                .check("market.schema.json", "NoSuchDefinition", &json!({}))
                .is_err()
        );
    }
}
