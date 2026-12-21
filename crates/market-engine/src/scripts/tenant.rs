// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant scripts: a port of the authoring half of the Python service's
//! `scripts/service.py` and `scripts/repository.py`.
//!
//! A tenant script is Python source a tenant saved as immutable versions in
//! the Python service's `python_script_versions` and `python_script_heads`
//! tables. The Rust service owns the routes, tenancy, version locking,
//! library pins and imports; the Python worker validates source and request
//! bodies with the Python service's own models (it parses source, never runs
//! it), and the source itself runs only in the Docker runner
//! ([`super::docker`]).

use super::{ScriptsHost, models::parse_body, require_write};
use crate::api::{auth::Principal, error::V1Error};
use joseph_market_store::{ScriptSave, ScriptStore, SqlStore};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    future::Future,
    pin::Pin,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// Message of a tenant script run without the isolated runtime.
pub const RUNTIME_OFF: &str =
    "enable JOSEPH_SCRIPT_RUNTIME=docker and build the runner image; see README";
/// Most library versions one resolved graph may hold.
const GRAPH_NODES: usize = 64;
/// Most source bytes one resolved graph may hold.
const GRAPH_BYTES: usize = 1_000_000;
/// Deepest library import chain.
const GRAPH_DEPTH: usize = 16;
/// Largest import, in source bytes.
const IMPORT_BYTES: u64 = 4_000_000;

/// A stored tenant version: its `ScriptVersion` JSON text and the parsed
/// body.
#[derive(Clone, Debug)]
pub struct TenantScript {
    /// Stored JSON text, as served.
    pub text: String,
    /// Parsed body.
    pub body: Value,
}

impl TenantScript {
    /// Parses stored `text`.
    fn parse(text: String) -> Result<Self, V1Error> {
        let body = serde_json::from_str(&text).map_err(super::activations::internal)?;
        Ok(Self { text, body })
    }

    /// Returns text field `name`.
    pub fn text_field(&self, name: &str) -> &str {
        self.body[name].as_str().unwrap_or_default()
    }

    /// Returns the immutable version number.
    pub fn version(&self) -> i64 {
        self.body["version"].as_i64().unwrap_or_default()
    }
}

/// Returns the store of `host`, or 422 `UNSUPPORTED` without a database.
pub fn store(host: &ScriptsHost) -> Result<&Arc<SqlStore>, V1Error> {
    host.store.as_ref().ok_or_else(|| {
        V1Error::unsupported("tenant scripts need a database; set JOSEPH_RUST_DATABASE_URL")
    })
}

/// Reads `version` of `script_id` of `tenant_id`, or its latest visible
/// version (Python `ScriptRepository.get`).
///
/// # Errors
///
/// 404 `script version not found` when absent, archived without a pinned
/// version, or another tenant's.
pub async fn get(
    host: &ScriptsHost,
    tenant_id: &str,
    script_id: &str,
    version: Option<i64>,
) -> Result<TenantScript, V1Error> {
    let text = store(host)?
        .script_version(tenant_id, script_id, version)
        .await
        .map_err(super::activations::internal)?
        .ok_or_else(|| V1Error::not_found("script version not found"))?;
    TenantScript::parse(text)
}

/// Lists the visible scripts of `tenant_id`, or the versions of
/// `script_id`, as stored JSON texts (Python `ScriptRepository.list`).
pub async fn list(
    host: &ScriptsHost,
    tenant_id: &str,
    script_id: Option<&str>,
    limit: u64,
    offset: u64,
) -> Result<Vec<String>, V1Error> {
    store(host)?
        .script_versions(tenant_id, script_id, limit, offset)
        .await
        .map_err(super::activations::internal)
}

/// Archives `script_id` of `principal`, keeping pinned versions (Python
/// `archive_script`).
pub async fn archive(
    host: &ScriptsHost,
    principal: &Principal,
    script_id: &str,
) -> Result<(), V1Error> {
    require_write(principal)?;
    let archived = store(host)?
        .archive_script(&principal.tenant_id, script_id)
        .await
        .map_err(super::activations::internal)?;
    if archived {
        Ok(())
    } else {
        Err(V1Error::not_found("script not found"))
    }
}

/// A script body the Python models accepted.
struct Checked {
    /// `ScriptInput` JSON in model order, as the worker wrote it.
    script_json: String,
    /// Parsed script.
    script: Value,
    /// `validate_source`'s message, if the source is invalid.
    source_error: Option<String>,
    /// The error's diagnostics, when it is a script source error.
    source_diagnostics: Option<Vec<Value>>,
}

/// Returns the FastAPI request validation error of the worker's `errors`.
fn field_errors(errors: &Value) -> V1Error {
    let mut error = V1Error::validation("The request is invalid.");
    for item in errors.as_array().into_iter().flatten() {
        let field: Vec<String> = item["loc"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|part| match part {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .collect();
        error = error.with_field(field.join("."), item["msg"].as_str().unwrap_or_default());
    }
    error
}

/// Validates a `ScriptInput` request `body` with the Python models.
async fn check(host: &ScriptsHost, body: &[u8]) -> Result<Checked, V1Error> {
    let data: Value = parse_body(body)?;
    let checked = host.driver("check_script", json!({"script": data})).await?;
    if !checked["errors"].is_null() {
        return Err(field_errors(&checked["errors"]));
    }
    let script_json = checked["script_json"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let script = serde_json::from_str(&script_json).map_err(super::activations::internal)?;
    Ok(Checked {
        script_json,
        script,
        source_error: checked["source_error"].as_str().map(str::to_owned),
        source_diagnostics: checked["source_diagnostics"].as_array().cloned(),
    })
}

/// Returns the source bytes of `script`: its source and helper modules.
fn source_bytes(script: &Value) -> usize {
    script["source"].as_str().map_or(0, str::len)
        + script["modules"]
            .as_object()
            .into_iter()
            .flatten()
            .map(|(_, text)| text.as_str().map_or(0, str::len))
            .sum::<usize>()
}

/// Resolves the pinned library graph of `script` for the runner (Python
/// `ScriptService.bundle`): every alias becomes the bundle of the pinned
/// owned library version, within sixty-four versions, one MB of source and
/// sixteen levels, without cycles.
pub fn bundle<'a>(
    host: &'a ScriptsHost,
    tenant_id: &'a str,
    script: &'a Value,
    seen: HashSet<(String, i64)>,
    budget: &'a mut (usize, usize),
) -> Pin<Box<dyn Future<Output = Result<Value, V1Error>> + Send + 'a>> {
    Box::pin(async move {
        budget.0 += 1;
        budget.1 += source_bytes(script);
        if budget.0 > GRAPH_NODES || budget.1 > GRAPH_BYTES {
            return Err(V1Error::validation(
                "resolved library graph exceeds its source budget",
            ));
        }
        if seen.len() >= GRAPH_DEPTH {
            return Err(V1Error::validation("library import depth exceeds sixteen"));
        }
        let mut libraries = Map::new();
        for (alias, reference) in script["libraries"].as_object().into_iter().flatten() {
            let library_id = reference["script_id"].as_str().unwrap_or_default();
            let version = reference["version"].as_i64().unwrap_or_default();
            let key = (library_id.to_owned(), version);
            if seen.contains(&key) || library_id == script["script_id"].as_str().unwrap_or_default()
            {
                return Err(V1Error::validation("circular library dependency"));
            }
            let library = get(host, tenant_id, library_id, Some(version)).await?;
            if library.text_field("kind") != "library" {
                return Err(V1Error::validation("only library scripts can be imported"));
            }
            let mut deeper = seen.clone();
            deeper.insert(key);
            let nested = bundle(host, tenant_id, &library.body, deeper, budget).await?;
            libraries.insert(alias.clone(), nested);
        }
        let mut data = script.clone();
        if let Some(object) = data.as_object_mut() {
            object.remove("expected_version");
            object.insert("libraries".into(), Value::Object(libraries));
        }
        Ok(data)
    })
}

/// Checks a script's source and pins (Python `validate`, after the body).
async fn validate_checked(
    host: &ScriptsHost,
    tenant_id: &str,
    checked: &Checked,
) -> Result<(), V1Error> {
    if let Some(message) = &checked.source_error {
        return Err(match &checked.source_diagnostics {
            Some(diagnostics) => V1Error::script(message.clone(), diagnostics.clone(), Value::Null),
            None => V1Error::validation(message.clone()),
        });
    }
    bundle(
        host,
        tenant_id,
        &checked.script,
        HashSet::new(),
        &mut (0, 0),
    )
    .await
    .map(|_| ())
}

/// `POST /v1/scripts/validate`: checks structure and pins without running
/// anything.
pub async fn validate(
    host: &ScriptsHost,
    principal: &Principal,
    body: &[u8],
) -> Result<Value, V1Error> {
    let data: Value = parse_body(body)?;
    if super::rust::is_rust_body(&data) {
        return validate_rust(host, &data).await;
    }
    let checked = check(host, body).await?;
    if super::pine::is_pine_body(&checked.script) {
        let (declared, warnings) = declare_pine(host, &principal.tenant_id, checked).await?;
        let mut reply = json!({
            "valid": true, "kind": declared.script["kind"], "executed": false,
            "language": "pine", "declaration": declared.script["pine"],
            "inputs": declared.script["inputs"],
        });
        if !warnings.is_empty() {
            reply["diagnostics"] = Value::Array(warnings);
        }
        return Ok(reply);
    }
    validate_checked(host, &principal.tenant_id, &checked).await?;
    Ok(json!({"valid": true, "kind": checked.script["kind"], "executed": false}))
}

/// Compiles a Pine version and takes its settings from its declarations
/// (Python `pine.declaration_of` and `pine.apply_declaration`); returns
/// the declared script and the compiler's warnings.
async fn declare_pine(
    host: &ScriptsHost,
    tenant_id: &str,
    checked: Checked,
) -> Result<(Checked, Vec<Value>), V1Error> {
    if let Some(message) = &checked.source_error {
        return Err(match &checked.source_diagnostics {
            Some(diagnostics) => V1Error::script(message.clone(), diagnostics.clone(), Value::Null),
            None => V1Error::validation(message.clone()),
        });
    }
    let declaration = super::pine::declaration(host, tenant_id, &checked.script).await?;
    let warnings = declaration["diagnostics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let declared = host
        .driver(
            "pine_declare",
            json!({"script_json": checked.script_json, "declaration": declaration}),
        )
        .await?;
    Ok((reparse(declared)?, warnings))
}

/// Compiles and saves one imported `.pine` file (Python
/// `_save_pine_imported`).
async fn save_pine_imported(
    host: &ScriptsHost,
    tenant_id: &str,
    base: ImportedScript,
    checked: Checked,
) -> ImportedScript {
    let outcome = ImportedScript {
        script_id: checked.script["script_id"].as_str().map(str::to_owned),
        error: None,
        ..base
    };
    let declared = async {
        let declaration = super::pine::declaration(host, tenant_id, &checked.script).await?;
        host.driver(
            "pine_declare",
            json!({"script_json": checked.script_json, "declaration": declaration}),
        )
        .await
    }
    .await;
    match declared {
        Ok(reply) => store_imported(host, tenant_id, outcome, reply).await,
        Err(err) => ImportedScript {
            error: Some(err.message().to_owned()),
            ..outcome
        },
    }
}

/// Reads the class declarations of `scripts` (each `script_id`, `kind`,
/// `source`, `module`) with the shared helper `modules` in the runner
/// (Python `describe`).
async fn describe(
    host: &ScriptsHost,
    scripts: Vec<Value>,
    modules: Map<String, Value>,
) -> Result<Vec<Value>, V1Error> {
    if !host.docker.enabled() {
        return Err(V1Error::unsupported(
            "reading script declarations needs the isolated runtime: enable \
             JOSEPH_SCRIPT_RUNTIME=docker and build the runner image; see README",
        ));
    }
    let count = scripts.len();
    let result = host
        .docker
        .run(&json!({"describe": {"modules": modules, "scripts": scripts}}))
        .await?;
    match result["scripts"].as_array() {
        Some(described) if described.len() == count => Ok(described
            .iter()
            .map(|item| {
                if item.is_object() {
                    item.clone()
                } else {
                    json!({})
                }
            })
            .collect()),
        _ => Err(V1Error::validation(
            "the runner returned malformed declarations",
        )),
    }
}

/// Applies a declared script's class declarations (Python `declare`).
async fn declare(host: &ScriptsHost, checked: Checked) -> Result<Checked, V1Error> {
    let script = &checked.script;
    let described = describe(
        host,
        vec![json!({
            "script_id": script["script_id"], "kind": script["kind"],
            "source": script["source"], "module": script["module"],
        })],
        script["modules"].as_object().cloned().unwrap_or_default(),
    )
    .await?;
    let first = &described[0];
    if let Some(error) = first.get("error").filter(|error| truthy(error)) {
        return Err(V1Error::validation(format!(
            "the script failed to load: {}",
            super::catalog::py_str(error)
        )));
    }
    let declared = host
        .driver(
            "declare",
            json!({"script_json": checked.script_json, "declarations": first.get("declarations")}),
        )
        .await?;
    reparse(declared)
}

/// Returns whether a JSON value is truthy in Python.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Number(number) => number.as_f64() != Some(0.0),
    }
}

/// Reads a worker reply carrying `script_json` or an `error`.
fn reparse(reply: Value) -> Result<Checked, V1Error> {
    if let Some(error) = reply["error"].as_str() {
        return Err(V1Error::validation(error.to_owned()));
    }
    let script_json = reply["script_json"].as_str().unwrap_or_default().to_owned();
    let script = serde_json::from_str(&script_json).map_err(super::activations::internal)?;
    Ok(Checked {
        script_json,
        script,
        source_error: None,
        source_diagnostics: None,
    })
}

/// Returns the current wall-clock time in UTC epoch milliseconds.
fn wall_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as i64)
}

/// Stores `checked` as a new version (Python `ScriptRepository.save`).
/// Returns the stored `ScriptVersion` JSON.
async fn persist(
    host: &ScriptsHost,
    tenant_id: &str,
    checked: &Checked,
    create: bool,
    expected: Option<i64>,
) -> Result<String, V1Error> {
    let script_id = checked.script["script_id"].as_str().unwrap_or_default();
    let prior = if create {
        None
    } else {
        Some(get(host, tenant_id, script_id, None).await?)
    };
    if let Some(prior) = &prior {
        if prior.text_field("kind") != checked.script["kind"].as_str().unwrap_or_default() {
            return Err(V1Error::validation(
                "a script's kind cannot change; create a new script",
            ));
        }
        if super::rust::is_rust_body(&prior.body) {
            return Err(V1Error::validation(
                "a script's language cannot change; create a new script",
            ));
        }
        if expected != Some(prior.version()) {
            return Err(V1Error::conflict(
                "script changed; reload its latest version before saving",
            ));
        }
    }
    let store = store(host)?;
    let version = match &prior {
        Some(prior) => prior.version() + 1,
        None => {
            store
                .latest_script_version(tenant_id, script_id)
                .await
                .map_err(super::activations::internal)?
                + 1
        }
    };
    let row = host
        .driver(
            "version",
            json!({"script_json": checked.script_json, "version": version,
                   "created_at_ms": wall_ms()}),
        )
        .await?;
    let body = row["body_json"].as_str().unwrap_or_default();
    let lock = if create { None } else { expected };
    match store
        .save_script(tenant_id, script_id, version, body, lock)
        .await
        .map_err(super::activations::internal)?
    {
        ScriptSave::Saved => Ok(body.to_owned()),
        ScriptSave::Stale => Err(V1Error::conflict("script changed; reload before saving")),
        ScriptSave::Exists => Err(V1Error::conflict("script or version already exists")),
    }
}

/// `POST /v1/scripts` (`create`) or `POST /v1/scripts/{id}/versions`:
/// validates and saves an immutable version (Python `ScriptService.save`).
/// Returns the stored `ScriptVersion` JSON.
pub async fn save(
    host: &ScriptsHost,
    principal: &Principal,
    body: &[u8],
    path_id: Option<&str>,
) -> Result<String, V1Error> {
    let data: Value = parse_body(body)?;
    if super::rust::is_rust_body(&data) {
        return save_rust(host, principal, &data, path_id).await;
    }
    let checked = check(host, body).await?;
    if let Some(path_id) = path_id
        && checked.script["script_id"].as_str() != Some(path_id)
    {
        return Err(V1Error::validation("script_id does not match the path"));
    }
    require_write(principal)?;
    if super::pine::is_pine_body(&checked.script) {
        let expected = checked.script["expected_version"].as_i64();
        let (declared, _) = declare_pine(host, &principal.tenant_id, checked).await?;
        return persist(
            host,
            &principal.tenant_id,
            &declared,
            path_id.is_none(),
            expected,
        )
        .await;
    }
    validate_checked(host, &principal.tenant_id, &checked).await?;
    let expected = checked.script["expected_version"].as_i64();
    let declared = if checked.script["declared"] == true {
        declare(host, checked).await?
    } else {
        checked
    };
    persist(
        host,
        &principal.tenant_id,
        &declared,
        path_id.is_none(),
        expected,
    )
    .await
}

/// `POST /v1/scripts/validate` for a Rust source version: compiles it in
/// the build sandbox without saving or running it (the Rust half of
/// [`validate`]).
async fn validate_rust(host: &ScriptsHost, data: &Value) -> Result<Value, V1Error> {
    let runtime = host.rust.clone();
    if !runtime.enabled() {
        return Err(V1Error::unsupported(super::rust::RUNTIME_OFF));
    }
    let script = super::rust::check(data)?;
    let script_id = script["script_id"].as_str().unwrap_or_default().to_owned();
    let source = script["source"].as_str().unwrap_or_default().to_owned();
    let compiled = runtime.compile(&script_id, &source).await?;
    let declared = super::rust::declare(&script, &compiled)?;
    Ok(json!({
        "valid": true, "kind": declared["kind"], "executed": false,
        "language": "rust",
        "declaration": serde_json::to_value(&compiled.manifest.declaration)
            .unwrap_or_default(),
        "inputs": declared["inputs"],
    }))
}

/// `POST /v1/scripts` or `POST /v1/scripts/{id}/versions` for a Rust
/// source version: checks the request, compiles it in the build sandbox,
/// takes its settings from the module's declaration and saves the version
/// (the Rust half of [`save`]).
async fn save_rust(
    host: &ScriptsHost,
    principal: &Principal,
    data: &Value,
    path_id: Option<&str>,
) -> Result<String, V1Error> {
    let runtime = host.rust.clone();
    if !runtime.enabled() {
        return Err(V1Error::unsupported(super::rust::RUNTIME_OFF));
    }
    let script = super::rust::check(data)?;
    if let Some(path_id) = path_id
        && script["script_id"].as_str() != Some(path_id)
    {
        return Err(V1Error::validation("script_id does not match the path"));
    }
    require_write(principal)?;
    let expected = script["expected_version"].as_i64();
    let script_id = script["script_id"].as_str().unwrap_or_default().to_owned();
    let source = script["source"].as_str().unwrap_or_default().to_owned();
    let compiled = runtime.compile(&script_id, &source).await?;
    let declared = super::rust::declare(&script, &compiled)?;
    persist_rust(
        host,
        &principal.tenant_id,
        &declared,
        &compiled,
        path_id.is_none(),
        expected,
    )
    .await
}

/// Stores a compiled Rust version: its module artifact under the version
/// identity, then the version body, with the same locks as [`persist`].
async fn persist_rust(
    host: &ScriptsHost,
    tenant_id: &str,
    declared: &Value,
    compiled: &super::rust::Compiled,
    create: bool,
    expected: Option<i64>,
) -> Result<String, V1Error> {
    let script_id = declared["script_id"].as_str().unwrap_or_default();
    let prior = if create {
        None
    } else {
        Some(get(host, tenant_id, script_id, None).await?)
    };
    if let Some(prior) = &prior {
        if prior.text_field("kind") != declared["kind"].as_str().unwrap_or_default() {
            return Err(V1Error::validation(
                "a script's kind cannot change; create a new script",
            ));
        }
        if !super::rust::is_rust_body(&prior.body) {
            return Err(V1Error::validation(
                "a script's language cannot change; create a new script",
            ));
        }
        if expected != Some(prior.version()) {
            return Err(V1Error::conflict(
                "script changed; reload its latest version before saving",
            ));
        }
    }
    let store = store(host)?;
    let version = match &prior {
        Some(prior) => prior.version() + 1,
        None => {
            store
                .latest_script_version(tenant_id, script_id)
                .await
                .map_err(super::activations::internal)?
                + 1
        }
    };
    let source_hash = super::rust::content_hash(declared);
    // The artifact is stored before the version: a version never points
    // at a module that was never built. A failed save leaves an orphan
    // artifact, which the next save of the same content reuses.
    host.rust
        .store_artifact(&source_hash, compiled.wasm.clone())
        .await?;
    let mut body = declared.clone();
    if let Some(object) = body.as_object_mut() {
        object.insert("version".into(), json!(version));
        object.insert("source_hash".into(), json!(source_hash));
        object.insert("created_at_ms".into(), json!(wall_ms()));
    }
    let text = serde_json::to_string(&body).map_err(super::activations::internal)?;
    let lock = if create { None } else { expected };
    match store
        .save_script(tenant_id, script_id, version, &text, lock)
        .await
        .map_err(super::activations::internal)?
    {
        ScriptSave::Saved => Ok(text),
        ScriptSave::Stale => Err(V1Error::conflict("script changed; reload before saving")),
        ScriptSave::Exists => Err(V1Error::conflict("script or version already exists")),
    }
}

/// The outcome of one script file of an import (Python `ImportedScript`).
#[derive(Clone, Debug, Serialize)]
pub struct ImportedScript {
    /// The script file.
    pub path: String,
    /// Its role.
    pub kind: String,
    /// `created`, `updated`, `unchanged` or `failed`.
    pub status: &'static str,
    /// Saved script id.
    pub script_id: Option<String>,
    /// Display title, or the class name.
    pub name: String,
    /// Latest version after the import.
    pub version: Option<i64>,
    /// Bundled helper modules.
    pub modules: u64,
    /// Why it failed.
    pub error: Option<String>,
}

/// `POST /v1/scripts/import`: saves the scripts among selected files as the
/// caller's own (Python `import_files`).
pub async fn import(
    host: &ScriptsHost,
    principal: &Principal,
    body: &[u8],
) -> Result<Value, V1Error> {
    let data: Value = parse_body(body)?;
    let analysis = host.driver("analyze_import", json!({"body": data})).await?;
    if !analysis["errors"].is_null() {
        return Err(field_errors(&analysis["errors"]));
    }
    require_write(principal)?;
    if analysis["bytes"].as_u64().unwrap_or_default() > IMPORT_BYTES {
        return Err(V1Error::validation(
            "selected files exceed four MB; select the scripts' folder without tests or \
             virtual environments",
        ));
    }
    let mut outcomes: BTreeMap<String, ImportedScript> = BTreeMap::new();
    let mut ready: Vec<(ImportedScript, Checked)> = Vec::new();
    for candidate in analysis["candidates"].as_array().into_iter().flatten() {
        let path = candidate["path"].as_str().unwrap_or_default().to_owned();
        let failed = ImportedScript {
            path: path.clone(),
            kind: candidate["kind"].as_str().unwrap_or_default().to_owned(),
            status: "failed",
            script_id: None,
            name: candidate["class_name"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            version: None,
            modules: candidate["modules"].as_u64().unwrap_or_default(),
            error: candidate["error"].as_str().map(str::to_owned),
        };
        match candidate["script_json"].as_str() {
            Some(text) if failed.error.is_none() => {
                let script = serde_json::from_str(text).map_err(super::activations::internal)?;
                let checked = Checked {
                    script_json: text.to_owned(),
                    script,
                    source_error: None,
                    source_diagnostics: None,
                };
                if super::pine::is_pine_body(&checked.script) {
                    let outcome =
                        save_pine_imported(host, &principal.tenant_id, failed, checked).await;
                    outcomes.insert(path, outcome);
                } else {
                    ready.push((failed, checked));
                }
            }
            _ => {
                outcomes.insert(path, failed);
            }
        }
    }
    if !ready.is_empty() {
        let mut shared = Map::new();
        for (_, checked) in &ready {
            if let Some(modules) = checked.script["modules"].as_object() {
                shared.extend(modules.clone());
            }
        }
        let scripts = ready
            .iter()
            .map(|(_, checked)| {
                json!({"script_id": "imported", "kind": checked.script["kind"],
                       "source": checked.script["source"], "module": checked.script["module"]})
            })
            .collect();
        let described = describe(host, scripts, shared).await?;
        for ((base, checked), item) in ready.into_iter().zip(described) {
            let outcome = save_imported(host, &principal.tenant_id, base, &checked, &item).await;
            outcomes.insert(outcome.path.clone(), outcome);
        }
    }
    let skipped = analysis["skipped"].clone();
    Ok(json!({
        "scripts": outcomes.into_values().collect::<Vec<_>>(),
        "skipped": if skipped.is_null() { json!([]) } else { skipped },
        "files": analysis["files"],
    }))
}

/// Saves one described script file of an import (Python
/// `_save_imported`).
async fn save_imported(
    host: &ScriptsHost,
    tenant_id: &str,
    base: ImportedScript,
    checked: &Checked,
    described: &Value,
) -> ImportedScript {
    let mut outcome = ImportedScript {
        kind: checked.script["kind"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        modules: checked.script["modules"]
            .as_object()
            .map_or(0, |modules| modules.len() as u64),
        error: None,
        ..base
    };
    let declared = match host
        .driver(
            "imported",
            json!({"script_json": checked.script_json, "described": described}),
        )
        .await
    {
        Ok(reply) => reply,
        Err(err) => {
            outcome.error = Some(err.message().to_owned());
            return outcome;
        }
    };
    store_imported(host, tenant_id, outcome, declared).await
}

/// Saves an imported script from a driver reply carrying its declared
/// `script_json` and `source_hash`, unless its latest version is the same
/// (Python `_store_imported`).
async fn store_imported(
    host: &ScriptsHost,
    tenant_id: &str,
    mut outcome: ImportedScript,
    declared: Value,
) -> ImportedScript {
    let source_hash = declared["source_hash"].as_str().map(str::to_owned);
    let declared = match reparse(declared) {
        Ok(declared) => declared,
        Err(err) => {
            outcome.error = Some(err.message().to_owned());
            return outcome;
        }
    };
    let script_id = declared.script["script_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    outcome.script_id = Some(script_id.clone());
    outcome.name = declared.script["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let saved = match get(host, tenant_id, &script_id, None).await {
        Err(err) if err.code() == "NOT_FOUND" => persist(host, tenant_id, &declared, true, None)
            .await
            .map(|body| ("created", body)),
        Err(err) => Err(err),
        Ok(prior) => {
            if prior.text_field("kind") != outcome.kind {
                outcome.error = Some(format!(
                    "your {} script {} already uses this id",
                    prior.text_field("kind"),
                    prior.text_field("script_id")
                ));
                return outcome;
            }
            if source_hash.as_deref() == Some(prior.text_field("source_hash")) {
                outcome.status = "unchanged";
                outcome.version = Some(prior.version());
                return outcome;
            }
            persist(host, tenant_id, &declared, false, Some(prior.version()))
                .await
                .map(|body| ("updated", body))
        }
    };
    match saved {
        Ok((status, body)) => {
            outcome.status = status;
            outcome.version = serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|body| body["version"].as_i64());
        }
        Err(err) => outcome.error = Some(err.message().to_owned()),
    }
    outcome
}
