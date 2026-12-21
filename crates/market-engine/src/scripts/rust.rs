// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Tenant Rust scripts: the Rust half of the authoring half of the Python
//! service's `scripts/service.py`.
//!
//! A tenant Rust version carries Rust source under `language: "rust"`.
//! Accepting one follows the platform's existing patterns:
//!
//! - the request is checked with the Python `ScriptInput` bounds (the
//!   fields a Rust version may not carry are refused, as for Pine);
//! - validation is compilation: the source is built into
//!   `wasm32-unknown-unknown` by the build sandbox
//!   ([`joseph_script_runner::sandbox`]) and the module is loaded by the
//!   Wasm runner, which checks its exports, imports and declaration;
//! - the version's settings come from the module's declaration, as the
//!   Pine compiler's declaration does for a Pine version;
//! - the compiled artifact is stored under the version's content hash and
//!   feeds the existing Wasm run paths, so a Rust version runs like a
//!   catalog Wasm module (fuel, wall clock, memory and size bounds, no
//!   host imports) without the Docker runtime;
//! - the version identity is the SHA-256 of the stored content, as the
//!   Python service's `repository.content_hash` does.
//!
//! The sandbox is opt-in like the Docker runtime: with no
//! `JOSEPH_SCRIPT_RUST_DIR` the service reports [`RUNTIME_OFF`] for a Rust
//! version instead of compiling anything.

use super::{
    Resolved, Source, cache,
    tenant::TenantScript,
    wasm::{self, WasmScript},
};
use crate::api::error::V1Error;
use joseph_script_runner::{
    Limits, Runner,
    guest_build::Toolchain,
    sandbox::{self, SandboxSettings},
};
use joseph_script_sdk::wire::Manifest;
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};
use tokio::sync::Semaphore;

/// Message of a tenant Rust run without the build sandbox.
pub const RUNTIME_OFF: &str = "enable the Rust script sandbox: set JOSEPH_SCRIPT_RUST_DIR to a \
     writable directory, keep a Rust toolchain with the wasm32-unknown-unknown target available \
     and point JOSEPH_SCRIPT_RUST_SDK at the joseph-script-sdk crate; see \
     docs/scripting/RUST_SCRIPTS.md";
/// Directory of the build sandbox's modules, work and target
/// (`JOSEPH_SCRIPT_RUST_DIR`); unset disables tenant Rust scripts.
pub const DIR_ENV: &str = "JOSEPH_SCRIPT_RUST_DIR";
/// The `joseph-script-sdk` crate directory the guests depend on
/// (`JOSEPH_SCRIPT_RUST_SDK`); defaults to the repository's copy found
/// from the executable.
pub const SDK_ENV: &str = "JOSEPH_SCRIPT_RUST_SDK";
/// Root of the single-use build work directories
/// (`JOSEPH_SCRIPT_RUST_BUILD_DIR`); defaults to `<dir>/build`.
pub const BUILD_ENV: &str = "JOSEPH_SCRIPT_RUST_BUILD_DIR";
/// The rustup toolchain that compiles the guests
/// (`JOSEPH_SCRIPT_RUST_TOOLCHAIN`); defaults to the service's own cargo.
pub const TOOLCHAIN_ENV: &str = "JOSEPH_SCRIPT_RUST_TOOLCHAIN";
/// Wall-clock limit of one build, in seconds
/// (`JOSEPH_SCRIPT_RUST_TIMEOUT_S`), 10 to 1800, default 300.
pub const TIMEOUT_ENV: &str = "JOSEPH_SCRIPT_RUST_TIMEOUT_S";
/// Parallel builds in flight (`JOSEPH_SCRIPT_RUST_WORKERS`), 1 to 16,
/// default 2.
pub const WORKERS_ENV: &str = "JOSEPH_SCRIPT_RUST_WORKERS";
/// Address-space backstop per build process, in MiB
/// (`JOSEPH_SCRIPT_RUST_MEMORY_MB`), default 4096.
pub const MEMORY_ENV: &str = "JOSEPH_SCRIPT_RUST_MEMORY_MB";

/// Most compiled tenant modules kept in memory.
const MAX_MODULES: usize = 64;
/// Most characters one tenant source may hold, as the Python
/// `ScriptInput.source` bound.
const MAX_SOURCE_CHARS: usize = 65_536;
/// The script roles the Python `ScriptKind` accepts; the Rust SDK exports
/// all but `library`, refused below.
const KINDS: [&str; 5] = ["indicator", "strategy", "library", "filter", "alert"];
/// The body keys a Rust version may carry; the declaration-derived ones
/// are overwritten from the module on save.
const ALLOWED: [&str; 20] = [
    "script_id",
    "kind",
    "name",
    "source",
    "overlay",
    "defaults",
    "expected_version",
    "declared",
    "inputs",
    "libraries",
    "module",
    "modules",
    "short_title",
    "description",
    "category",
    "requests",
    "periods",
    "metrics",
    "strategy",
    "language",
];

/// Settings of the tenant Rust sandbox, read from the service's variables.
#[derive(Clone, Debug)]
pub struct Settings {
    /// Whether tenant Rust source may be accepted and run.
    pub enabled: bool,
    /// Root of the build sandbox: its `modules`, `build` and `target`
    /// directories.
    pub dir: PathBuf,
    /// The `joseph-script-sdk` crate directory the guests depend on.
    pub sdk_dir: PathBuf,
    /// Root of the single-use build work directories.
    pub build_dir: PathBuf,
    /// The Cargo target directory the tenant builds share.
    pub target_dir: PathBuf,
    /// The toolchain that compiles the guests.
    pub toolchain: Toolchain,
    /// Wall-clock limit of one build.
    pub timeout: Duration,
    /// Parallel builds in flight.
    pub workers: usize,
    /// Largest source one build accepts, in bytes.
    pub max_source_bytes: usize,
    /// Largest module one build accepts, in bytes.
    pub max_module_bytes: usize,
    /// Address-space backstop per build process, in bytes.
    pub memory_bytes: u64,
    /// CPU-seconds backstop per build process.
    pub cpu_seconds: u64,
}

impl Default for Settings {
    /// Returns the disabled defaults: no directories, the service's own
    /// toolchain and the conservative bounds.
    fn default() -> Self {
        Self {
            enabled: false,
            dir: PathBuf::new(),
            sdk_dir: PathBuf::new(),
            build_dir: PathBuf::new(),
            target_dir: PathBuf::new(),
            toolchain: Toolchain::Current,
            timeout: sandbox::DEFAULT_TIMEOUT,
            workers: 2,
            max_source_bytes: sandbox::DEFAULT_SOURCE_BYTES,
            max_module_bytes: sandbox::DEFAULT_MODULE_BYTES,
            memory_bytes: 4 << 30,
            cpu_seconds: sandbox::DEFAULT_TIMEOUT.as_secs() + 5,
        }
    }
}

impl Settings {
    /// Reads the settings with `lookup` (an environment reader).
    ///
    /// # Errors
    ///
    /// Returns why a value is invalid: a missing or nonexistent SDK
    /// directory, a timeout that is not a number of seconds, or a worker
    /// count outside 1 to 16.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let value = |name: &str| lookup(name).filter(|text| !text.trim().is_empty());
        let Some(dir) = value(DIR_ENV).map(PathBuf::from) else {
            return Ok(Self::default());
        };
        let sdk_dir = match value(SDK_ENV) {
            Some(text) => PathBuf::from(text),
            None => default_sdk_dir()
                .ok_or("JOSEPH_SCRIPT_RUST_SDK must name the joseph-script-sdk crate directory")?,
        };
        if !sdk_dir.join("Cargo.toml").is_file() {
            return Err(format!(
                "{} does not name the joseph-script-sdk crate directory",
                sdk_dir.display()
            ));
        }
        let timeout: u64 = match value(TIMEOUT_ENV) {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SCRIPT_RUST_TIMEOUT_S must be a number of seconds")?,
            None => sandbox::DEFAULT_TIMEOUT.as_secs(),
        };
        let workers: usize = match value(WORKERS_ENV) {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SCRIPT_RUST_WORKERS must be between 1 and 16")?,
            None => 2,
        };
        if !(1..=16).contains(&workers) {
            return Err("JOSEPH_SCRIPT_RUST_WORKERS must be between 1 and 16".into());
        }
        let memory_mb: u64 = match value(MEMORY_ENV) {
            Some(text) => text
                .trim()
                .parse()
                .map_err(|_| "JOSEPH_SCRIPT_RUST_MEMORY_MB must be a number")?,
            None => 4096,
        };
        let timeout = Duration::from_secs(timeout.clamp(10, 1800));
        Ok(Self {
            enabled: true,
            dir: dir.clone(),
            sdk_dir,
            build_dir: value(BUILD_ENV)
                .map(PathBuf::from)
                .unwrap_or_else(|| dir.join("build")),
            target_dir: dir.join("target"),
            toolchain: match value(TOOLCHAIN_ENV) {
                Some(name) => Toolchain::Pinned(name),
                None => Toolchain::Current,
            },
            timeout,
            workers,
            max_source_bytes: sandbox::DEFAULT_SOURCE_BYTES,
            max_module_bytes: sandbox::DEFAULT_MODULE_BYTES,
            memory_bytes: memory_mb.saturating_mul(1 << 20),
            cpu_seconds: timeout.as_secs() + 5,
        })
    }

    /// Reads the settings from the process environment.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    /// Returns the path of the artifact of the version whose content hash
    /// hex is `key`.
    pub fn module_path(&self, key: &str) -> PathBuf {
        self.dir.join("modules").join(format!("{key}.wasm"))
    }
}

/// Returns the repository's `crates/script-sdk` directory found by walking
/// up from the executable, or None when the executable does not sit inside
/// the repository.
fn default_sdk_dir() -> Option<PathBuf> {
    let mut directory = std::env::current_exe().ok()?.parent()?.to_owned();
    loop {
        let candidate = directory.join("crates").join("script-sdk");
        if candidate.join("Cargo.toml").is_file() {
            return Some(candidate);
        }
        directory = directory.parent()?.to_owned();
    }
}

/// Returns whether a stored script body is a Rust version.
pub fn is_rust_body(body: &Value) -> bool {
    body["language"] == "rust"
}

/// Returns whether a resolved script is a Rust version.
pub fn is_rust(script: &Resolved<'_>) -> bool {
    matches!(&script.source, Source::Tenant(version) if is_rust_body(&version.body))
}

/// Returns whether `id` matches the Python `ScriptId` pattern
/// `^[a-z][a-z0-9-]{0,62}$`.
fn valid_slug(id: &str) -> bool {
    let mut characters = id.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_lowercase())
        && id.len() <= 63
        && id
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Records the FastAPI type error of field `name` when it holds a value
/// that is neither null nor of the JSON type `test` admits.
fn typed(
    object: &Map<String, Value>,
    name: &str,
    test: impl Fn(&Value) -> bool,
    expected: &str,
    errors: &mut Vec<(String, String)>,
) {
    if let Some(value) = object.get(name)
        && !value.is_null()
        && !test(value)
    {
        errors.push((
            format!("body.{name}"),
            format!("Input should be a valid {expected}"),
        ));
    }
}

/// Checks a Rust request `body` with the Python `ScriptInput` bounds and
/// the rules a Rust version follows, and returns the checked request: its
/// consumed fields only.
///
/// # Errors
///
/// 422 `VALIDATION_FAILED` with the FastAPI field errors, or the plain
/// validation error of a field a Rust version may not use.
pub fn check(body: &Value) -> Result<Value, V1Error> {
    let Some(object) = body.as_object() else {
        return Err(V1Error::validation("The request is invalid.").with_field(
            "body",
            "Input should be a valid dictionary or instance of dict",
        ));
    };
    let mut errors: Vec<(String, String)> = Vec::new();
    // script_id: the tenant slug pattern.
    match object.get("script_id") {
        None => errors.push(("body.script_id".into(), "Field required".into())),
        Some(Value::String(id)) if valid_slug(id) => {}
        Some(Value::String(_)) => errors.push((
            "body.script_id".into(),
            "String should match pattern".into(),
        )),
        Some(_) => errors.push((
            "body.script_id".into(),
            "Input should be a valid string".into(),
        )),
    }
    // kind: one of the roles, `library` refused below.
    match object.get("kind") {
        None => errors.push(("body.kind".into(), "Field required".into())),
        Some(Value::String(kind)) if KINDS.contains(&kind.as_str()) => {}
        Some(Value::String(_)) => errors.push((
            "body.kind".into(),
            "Input should be 'indicator', 'strategy', 'library', 'filter' or 'alert'".into(),
        )),
        Some(_) => errors.push(("body.kind".into(), "Input should be a valid string".into())),
    }
    // name: 1 to 120 characters.
    match object.get("name") {
        None => errors.push(("body.name".into(), "Field required".into())),
        Some(Value::String(name)) => {
            let count = name.chars().count();
            if count == 0 {
                errors.push((
                    "body.name".into(),
                    "String should have at least 1 character".into(),
                ))
            } else if count > 120 {
                errors.push((
                    "body.name".into(),
                    "String should have at most 120 characters".into(),
                ))
            }
        }
        Some(_) => errors.push(("body.name".into(), "Input should be a valid string".into())),
    }
    // source: 1 to 65,536 characters.
    match object.get("source") {
        None => errors.push(("body.source".into(), "Field required".into())),
        Some(Value::String(source)) => {
            let count = source.chars().count();
            if count == 0 {
                errors.push((
                    "body.source".into(),
                    "String should have at least 1 character".into(),
                ))
            } else if count > MAX_SOURCE_CHARS {
                errors.push((
                    "body.source".into(),
                    "String should have at most 65536 characters".into(),
                ))
            }
        }
        Some(_) => errors.push((
            "body.source".into(),
            "Input should be a valid string".into(),
        )),
    }
    typed(object, "overlay", Value::is_boolean, "boolean", &mut errors);
    typed(
        object,
        "defaults",
        Value::is_object,
        "dictionary or instance of dict",
        &mut errors,
    );
    match object.get("expected_version") {
        None | Some(Value::Null) => {}
        Some(Value::Number(number)) if number.as_i64().is_some_and(|value| value >= 1) => {}
        Some(Value::Number(_)) => errors.push((
            "body.expected_version".into(),
            "Input should be greater than or equal to 1".into(),
        )),
        Some(_) => errors.push((
            "body.expected_version".into(),
            "Input should be a valid integer".into(),
        )),
    }
    for (name, expected) in [
        ("modules", "dictionary or instance of dict"),
        ("libraries", "dictionary or instance of dict"),
        ("inputs", "dictionary or instance of dict"),
        ("requests", "dictionary or instance of dict"),
        ("strategy", "dictionary or instance of dict"),
    ] {
        typed(object, name, Value::is_object, expected, &mut errors);
    }
    typed(object, "periods", Value::is_array, "list", &mut errors);
    typed(object, "metrics", Value::is_array, "list", &mut errors);
    typed(
        object,
        "declared",
        Value::is_boolean,
        "boolean",
        &mut errors,
    );
    // Unknown fields.
    for key in object.keys() {
        if !ALLOWED.contains(&key.as_str()) {
            errors.push((
                format!("body.{key}"),
                "Extra inputs are not permitted".into(),
            ));
        }
    }
    if !errors.is_empty() {
        let mut error = V1Error::validation("The request is invalid.");
        for (field, message) in errors {
            error = error.with_field(field, message);
        }
        return Err(error);
    }
    // The fields a Rust version may not use, as Pine's structure check.
    if object
        .get("modules")
        .is_some_and(|modules| !modules.as_object().is_none_or(Map::is_empty))
        || object.get("module").is_some_and(|module| !module.is_null())
    {
        return Err(V1Error::validation(
            "Rust scripts cannot bundle helper modules",
        ));
    }
    if object
        .get("requests")
        .is_some_and(|requests| !requests.as_object().is_none_or(Map::is_empty))
    {
        return Err(V1Error::validation(
            "Rust scripts read other series with Declaration::request; remove requests",
        ));
    }
    if object
        .get("periods")
        .is_some_and(|periods| !periods.as_array().is_none_or(Vec::is_empty))
    {
        return Err(V1Error::validation(
            "Rust scripts declare periods with Declaration::period; remove periods",
        ));
    }
    if object
        .get("libraries")
        .is_some_and(|libraries| !libraries.as_object().is_none_or(Map::is_empty))
    {
        return Err(V1Error::validation(
            "Rust scripts cannot pin libraries; a guest imports the script SDK alone",
        ));
    }
    if object.get("kind").and_then(Value::as_str) == Some("library") {
        return Err(V1Error::validation(
            "Rust scripts have no library role; indicators, strategies, filters and alerts can be written in Rust",
        ));
    }
    Ok(json!({
        "script_id": object["script_id"],
        "kind": object["kind"],
        "name": object["name"],
        "source": object["source"],
        "overlay": object.get("overlay").and_then(Value::as_bool).unwrap_or(true),
        "defaults": object.get("defaults").cloned().unwrap_or_else(|| Value::Object(Map::new())),
        "expected_version": object.get("expected_version").cloned().unwrap_or(Value::Null),
    }))
}

/// Returns the first `limit` characters of `text`.
fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// A compiled tenant module: its bytes and what it declares.
#[derive(Clone)]
pub struct Compiled {
    /// The module bytes.
    pub wasm: Arc<[u8]>,
    /// The module's manifest: role, SDK version and declaration.
    pub manifest: Manifest,
}

/// Applies a compiled module's declaration to the checked request, as the
/// Pine compiler's declaration applies to a Pine version (Python
/// `pine.apply_declaration`): the name, overlay, inputs, defaults,
/// requests, periods, metrics and strategy properties come from the
/// module; the defaults keep the values the author set for declared
/// inputs.
///
/// # Errors
///
/// 422 when the module exports another role than the script's kind.
pub fn declare(script: &Value, compiled: &Compiled) -> Result<Value, V1Error> {
    let manifest = &compiled.manifest;
    let role = manifest.role.name();
    let kind = script["kind"].as_str().unwrap_or_default();
    if role != kind {
        return Err(V1Error::validation(format!(
            "{kind} scripts must export the {role} role"
        )));
    }
    let declaration = &manifest.declaration;
    let title = declaration.title.trim();
    let name = if title.is_empty() {
        script["name"].as_str().unwrap_or_default().to_owned()
    } else {
        clip(title, 120)
    };
    let mut inputs = Map::new();
    let mut defaults = Map::new();
    for (input_id, input) in &declaration.inputs {
        let mut spec = serde_json::to_value(input).unwrap_or_default();
        let integral = spec["default"].is_i64() || spec["default"].is_u64();
        for field in ["minimum", "maximum", "step"] {
            spec[field] = wasm::bound(&spec[field], integral);
        }
        let default = spec["default"].clone();
        defaults.insert(
            input_id.clone(),
            script["defaults"].get(input_id).cloned().unwrap_or(default),
        );
        inputs.insert(input_id.clone(), spec);
    }
    let mut requests = Map::new();
    for (alias, request) in &declaration.requests {
        requests.insert(
            alias.clone(),
            serde_json::to_value(request).unwrap_or_default(),
        );
    }
    let metrics: Vec<String> = serde_json::to_value(&declaration.metrics)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let mut body = script.clone();
    let object = body.as_object_mut().expect("object");
    object.insert("name".into(), json!(name));
    object.insert("overlay".into(), json!(declaration.overlay));
    object.insert(
        "short_title".into(),
        json!(clip(&declaration.short_title, 40)),
    );
    object.insert(
        "description".into(),
        json!(clip(&declaration.description, 500)),
    );
    object.insert("category".into(), json!(clip(&declaration.category, 60)));
    object.insert("inputs".into(), Value::Object(inputs));
    object.insert("defaults".into(), Value::Object(defaults));
    object.insert("requests".into(), Value::Object(requests));
    object.insert("periods".into(), json!(declaration.periods));
    object.insert("metrics".into(), json!(metrics));
    if declaration.properties.is_empty() {
        object.remove("strategy");
    } else {
        object.insert("strategy".into(), json!(declaration.properties));
    }
    object.insert("libraries".into(), json!({}));
    object.insert("modules".into(), json!({}));
    object.insert("module".into(), Value::Null);
    object.insert("declared".into(), json!(true));
    object.insert("language".into(), json!("rust"));
    object.remove("expected_version");
    Ok(body)
}

/// Returns the version identity: `sha256:` and the hex digest of the
/// canonical JSON of the script content, as the Python service's
/// `repository.content_hash` does.
pub fn content_hash(script: &Value) -> String {
    let text = serde_json::to_string(script).unwrap_or_default();
    let digest = Sha256::digest(text.as_bytes());
    let mut hash = String::from("sha256:");
    for byte in digest {
        hash.push_str(&format!("{byte:02x}"));
    }
    hash
}

/// Maps a sandbox failure to the API's error conventions: a compile
/// failure is a validation error carrying the compiler log's tail, a
/// setup problem is unsupported.
fn sandbox_error(err: sandbox::SandboxError) -> V1Error {
    match err {
        sandbox::SandboxError::Build(joseph_script_runner::guest_build::BuildError::Failed {
            log,
            ..
        }) => V1Error::validation(format!(
            "the Rust script failed to build:\n{}",
            clip(&log, 4_000)
        )),
        sandbox::SandboxError::Build(other) => V1Error::unsupported(other.to_string()),
        sandbox::SandboxError::Timeout { timeout } => V1Error::validation(format!(
            "the Rust build exceeded its {} second wall-clock limit",
            timeout.as_secs()
        )),
        sandbox::SandboxError::SourceTooLarge { .. } => {
            V1Error::validation("script source or dependency limit exceeded")
        }
        sandbox::SandboxError::ModuleTooLarge { .. } => {
            V1Error::validation("the compiled module exceeds its thirty-two MiB limit")
        }
        sandbox::SandboxError::Workspace(err) => storage_error(err),
    }
}

/// Maps a module load failure to the API's error conventions.
fn load_error(err: joseph_script_runner::RunError) -> V1Error {
    V1Error::validation(err.to_string())
}

/// Maps a host-side sandbox failure to the v1 500 response.
fn storage_error(err: impl std::fmt::Display) -> V1Error {
    eprintln!("the Rust script sandbox failed: {err}");
    V1Error::new(
        axum::http::StatusCode::INTERNAL_SERVER_ERROR,
        "INTERNAL",
        "An unexpected error occurred.",
        false,
    )
}

/// The build sandbox and the compiled-module cache of tenant Rust source,
/// held by [`super::ScriptsHost`].
pub struct Runtime {
    /// Settings.
    settings: Settings,
    /// The Wasm runner that loads and runs the tenant modules.
    runner: Option<Arc<Runner>>,
    /// Compiled modules by content hash.
    modules: Mutex<cache::Lru<String, Arc<WasmScript>>>,
    /// One permit per build in flight.
    permits: Semaphore,
}

impl Runtime {
    /// Creates a runtime with `settings`; the Wasm runner starts with it
    /// when the sandbox is enabled.
    pub fn new(settings: Settings) -> Arc<Self> {
        let runner = if settings.enabled {
            match Runner::new(Limits::default()) {
                Ok(runner) => Some(Arc::new(runner)),
                Err(err) => {
                    eprintln!("the Rust script sandbox is off: {err}");
                    None
                }
            }
        } else {
            None
        };
        let permits = Semaphore::new(settings.workers.clamp(1, 16));
        Arc::new(Self {
            settings,
            runner,
            modules: Mutex::default(),
            permits,
        })
    }

    /// Returns whether tenant Rust source may be accepted and run.
    pub fn enabled(&self) -> bool {
        self.settings.enabled && self.runner.is_some()
    }

    /// Returns the sandbox bounds derived from the settings.
    fn sandbox_settings(&self) -> SandboxSettings {
        SandboxSettings {
            sdk_dir: self.settings.sdk_dir.clone(),
            build_dir: self.settings.build_dir.clone(),
            target_dir: self.settings.target_dir.clone(),
            toolchain: self.settings.toolchain.clone(),
            timeout: self.settings.timeout,
            max_source_bytes: self.settings.max_source_bytes,
            max_module_bytes: self.settings.max_module_bytes,
            memory_bytes: self.settings.memory_bytes,
            cpu_seconds: self.settings.cpu_seconds,
        }
    }

    /// Compiles module bytes and validates them against the ABI on a
    /// blocking thread.
    async fn load(
        runner: Arc<Runner>,
        wasm: Arc<[u8]>,
    ) -> Result<joseph_script_runner::GuestModule, V1Error> {
        tokio::task::spawn_blocking(move || runner.load(&wasm))
            .await
            .map_err(|_| V1Error::validation("RuntimeError: the Wasm runtime stopped"))?
            .map_err(load_error)
    }

    /// Compiles tenant `source` of `script_id` in the build sandbox and
    /// loads the module, which checks its exports, imports and declaration.
    ///
    /// # Errors
    ///
    /// The sandbox failure (a compile error is a validation error
    /// carrying the compiler log), or the module load failure.
    pub async fn compile(&self, script_id: &str, source: &str) -> Result<Compiled, V1Error> {
        let sandbox = self.sandbox_settings();
        let script_id = script_id.to_owned();
        let source = source.to_owned();
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| V1Error::unsupported(RUNTIME_OFF))?;
        let built = tokio::task::spawn_blocking(move || {
            sandbox::build_tenant_guest(&sandbox, &script_id, &source)
        })
        .await
        .map_err(|_| V1Error::validation("RuntimeError: the Rust build sandbox stopped"))?
        .map_err(sandbox_error)?;
        let wasm: Arc<[u8]> = Arc::from(built);
        let runner = self
            .runner
            .clone()
            .ok_or_else(|| V1Error::unsupported(RUNTIME_OFF))?;
        let module = Self::load(runner, wasm.clone()).await?;
        Ok(Compiled {
            wasm,
            manifest: module.manifest().clone(),
        })
    }

    /// Stores compiled module `wasm` under its version identity
    /// (`sha256:<hex>`), so runs read it back without rebuilding.
    ///
    /// # Errors
    ///
    /// A 500 when the artifact directory cannot be written.
    pub async fn store_artifact(&self, source_hash: &str, wasm: Arc<[u8]>) -> Result<(), V1Error> {
        let key = source_hash.trim_start_matches("sha256:");
        let directory = self.settings.dir.join("modules");
        let path = directory.join(format!("{key}.wasm"));
        tokio::task::spawn_blocking(move || {
            std::fs::create_dir_all(&directory)?;
            std::fs::write(&path, &*wasm)
        })
        .await
        .map_err(|_| V1Error::validation("RuntimeError: the Rust build sandbox stopped"))?
        .map_err(storage_error)?;
        Ok(())
    }

    /// Returns the cached module of `key`, marking it used.
    fn cached(&self, key: &str) -> Option<Arc<WasmScript>> {
        let key = key.to_owned();
        self.modules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&key)
            .cloned()
    }

    /// Remembers the module of `key`, evicting the oldest past the bound.
    fn remember(&self, key: &str, script: Arc<WasmScript>) {
        let mut modules = self.modules.lock().unwrap_or_else(PoisonError::into_inner);
        modules.insert(key.to_owned(), script, 1);
        while modules.len() > MAX_MODULES {
            modules.pop_oldest();
        }
    }

    /// Returns the compiled module of tenant version `script`: the cached
    /// one, the stored artifact, or a rebuild from its source when the
    /// artifact is gone or damaged.
    ///
    /// # Errors
    ///
    /// [`RUNTIME_OFF`] without the sandbox, the version's source hash
    /// validation error, or a build or load failure.
    pub async fn module(&self, script: &TenantScript) -> Result<Arc<WasmScript>, V1Error> {
        let hash = script.text_field("source_hash");
        let key: String = hash
            .trim_start_matches("sha256:")
            .chars()
            .filter(|character| character.is_ascii_hexdigit())
            .collect();
        if key.is_empty() {
            return Err(V1Error::validation(
                "the script version carries no source hash",
            ));
        }
        if let Some(cached) = self.cached(&key) {
            return Ok(cached);
        }
        let runner = self
            .runner
            .clone()
            .ok_or_else(|| V1Error::unsupported(RUNTIME_OFF))?;
        let path = self.settings.module_path(&key);
        let artifact: Option<Vec<u8>> =
            tokio::task::spawn_blocking(move || std::fs::read(&path).ok())
                .await
                .map_err(|_| V1Error::validation("RuntimeError: the Rust build sandbox stopped"))?;
        let module = match artifact {
            Some(bytes) => match Self::load(runner.clone(), Arc::from(bytes)).await {
                Ok(module) => module,
                Err(err) => {
                    // A damaged artifact is rebuilt from the source.
                    eprintln!(
                        "the Rust module {key} did not load ({}); rebuilding",
                        err.message()
                    );
                    self.rebuild(&key, script).await?
                }
            },
            None => self.rebuild(&key, script).await?,
        };
        let script = Arc::new(WasmScript { module, runner });
        self.remember(&key, script.clone());
        Ok(script)
    }

    /// Compiles `script`'s source, stores the artifact under `key` and
    /// loads the module.
    async fn rebuild(
        &self,
        key: &str,
        script: &TenantScript,
    ) -> Result<joseph_script_runner::GuestModule, V1Error> {
        let script_id = script.text_field("script_id").to_owned();
        let source = script.text_field("source").to_owned();
        let compiled = self.compile(&script_id, &source).await?;
        self.store_artifact(&format!("sha256:{key}"), compiled.wasm.clone())
            .await?;
        let runner = self
            .runner
            .clone()
            .ok_or_else(|| V1Error::unsupported(RUNTIME_OFF))?;
        Self::load(runner, compiled.wasm).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal Rust indicator source, as the docs' minimal example.
    const SOURCE: &str = "use joseph_script_sdk::{Context, Declaration, Indicator, Script, ScriptError, export_script};\n\
         #[derive(Default)]\npub struct Probe;\n\
         impl Script for Probe {\n\
         fn declaration() -> Declaration { Declaration::new(\"\").title(\"Probe\") }\n\
         }\n\
         impl Indicator for Probe {\n\
         fn on_bar(&mut self, ctx: &mut Context) -> Result<(), ScriptError> {\n\
         ctx.plot(\"P\", ctx.bar().close)\n\
         }\n\
         }\n\
         export_script!(indicator: Probe);\n";

    /// Returns a checked request of `id`.
    fn request(id: &str) -> Value {
        check(&json!({
            "script_id": id, "kind": "indicator", "name": "Probe",
            "language": "rust", "source": SOURCE,
        }))
        .expect("the request checks")
    }

    /// Checks the tenant slug pattern and the role list.
    #[test]
    fn checks_ids_and_kinds() {
        assert!(valid_slug("my-script"));
        assert!(valid_slug("a1"));
        assert!(!valid_slug("My-script"));
        assert!(!valid_slug("-script"));
        assert!(!valid_slug(&"a".repeat(64)));
        assert!(!valid_slug("plugin:x:y"));
    }

    /// Checks the FastAPI field errors of a malformed request.
    #[test]
    fn reports_field_errors_like_fastapi() {
        let error = check(&json!({
            "script_id": "Bad Id", "kind": "study", "name": "",
            "language": "rust", "source": 5, "overlay": "yes",
            "expected_version": 0, "pine": {},
        }))
        .unwrap_err();
        assert_eq!(error.message(), "The request is invalid.");
        let fields: Vec<(&str, &str)> = error
            .field_errors()
            .iter()
            .map(|(field, message)| {
                (
                    field.strip_prefix("body.").unwrap_or(field),
                    message.as_str(),
                )
            })
            .collect();
        assert!(fields.contains(&("script_id", "String should match pattern")));
        assert!(fields.contains(&(
            "kind",
            "Input should be 'indicator', 'strategy', 'library', 'filter' or 'alert'"
        )));
        assert!(fields.contains(&("name", "String should have at least 1 character")));
        assert!(fields.contains(&("source", "Input should be a valid string")));
        assert!(fields.contains(&("overlay", "Input should be a valid boolean")));
        assert!(fields.contains(&(
            "expected_version",
            "Input should be greater than or equal to 1"
        )));
        assert!(fields.contains(&("pine", "Extra inputs are not permitted")));
    }

    /// Checks the fields a Rust version may not use.
    #[test]
    fn refuses_the_fields_a_rust_version_cannot_use() {
        let base = json!({
            "script_id": "probe", "kind": "indicator", "name": "Probe",
            "language": "rust", "source": SOURCE,
        });
        for (field, value, message) in [
            (
                "modules",
                json!({"helper": "x"}),
                "Rust scripts cannot bundle helper modules",
            ),
            (
                "module",
                json!("pkg"),
                "Rust scripts cannot bundle helper modules",
            ),
            (
                "requests",
                json!({"htf": {}}),
                "Rust scripts read other series with Declaration::request; remove requests",
            ),
            (
                "periods",
                json!(["1d"]),
                "Rust scripts declare periods with Declaration::period; remove periods",
            ),
            (
                "libraries",
                json!({"me/lib/1": {"script_id": "lib", "version": 1}}),
                "Rust scripts cannot pin libraries; a guest imports the script SDK alone",
            ),
        ] {
            let mut body = base.clone();
            body[field] = value;
            assert_eq!(check(&body).unwrap_err().message(), message, "{field}");
        }
        let mut library = base.clone();
        library["kind"] = json!("library");
        assert!(
            check(&library)
                .unwrap_err()
                .message()
                .starts_with("Rust scripts have no library role")
        );
    }

    /// Checks the request keeps its consumed fields and drops the rest.
    #[test]
    fn keeps_only_the_consumed_fields() {
        let script = request("probe");
        assert_eq!(
            script,
            json!({
                "script_id": "probe", "kind": "indicator", "name": "Probe",
                "source": SOURCE, "overlay": true, "defaults": {},
                "expected_version": null,
            })
        );
    }

    /// Checks the content hash is the SHA-256 of the canonical JSON and
    /// stable, and changes with the source.
    #[test]
    fn hashes_the_content_like_python() {
        let script = request("probe");
        let hash = content_hash(&script);
        assert!(hash.starts_with("sha256:"));
        assert_eq!(hash.len(), "sha256:".len() + 64);
        assert_eq!(hash, content_hash(&request("probe")));
        let mut changed = script.clone();
        changed["source"] = json!(format!("{SOURCE}\n// a comment"));
        assert_ne!(content_hash(&changed), hash);
    }

    /// Checks the declaration applies to a compiled module: the role must
    /// match and the body takes the module's settings.
    #[test]
    fn declares_from_the_module() {
        let script = request("probe");
        // A manifest of a probe module with no declarations.
        let manifest: Manifest = serde_json::from_value(json!({
            "abi": 1, "sdk_version": "0.2.0", "role": "indicator",
            "declaration": {"id": "", "title": "Probe", "short_title": "",
                            "description": "", "category": "", "overlay": false,
                            "inputs": {}, "requests": {}, "periods": [],
                            "metrics": []},
        }))
        .expect("the manifest reads");
        let compiled = Compiled {
            wasm: Arc::from(Vec::<u8>::new()),
            manifest,
        };
        let declared = declare(&script, &compiled).expect("the declaration applies");
        assert_eq!(declared["language"], json!("rust"));
        assert_eq!(declared["overlay"], json!(false));
        assert_eq!(declared["name"], json!("Probe"));
        assert_eq!(declared["inputs"], json!({}));
        assert_eq!(declared["defaults"], json!({}));
        assert_eq!(declared["requests"], json!({}));
        assert_eq!(declared["periods"], json!([]));
        assert_eq!(declared["metrics"], json!([]));
        assert!(declared.get("strategy").is_none());
        assert!(declared.get("expected_version").is_none());
        // Another role than the kind is refused.
        let mut strategy = script.clone();
        strategy["kind"] = json!("strategy");
        assert_eq!(
            declare(&strategy, &compiled).unwrap_err().message(),
            "strategy scripts must export the indicator role"
        );
    }

    /// Checks the settings read from the environment: disabled without
    /// the directory, enabled with it, and invalid values refused.
    #[test]
    fn reads_the_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(key, _)| *key == name)
                    .map(|(_, value)| (*value).to_owned())
            }
        };
        let off = Settings::from_lookup(env(&[])).unwrap();
        assert!(!off.enabled);
        let on = Settings::from_lookup(env(&[
            ("JOSEPH_SCRIPT_RUST_DIR", "/tmp/rust-scripts"),
            (
                "JOSEPH_SCRIPT_RUST_SDK",
                concat!(env!("CARGO_MANIFEST_DIR"), "/../../crates/script-sdk"),
            ),
        ]))
        .unwrap();
        assert!(on.enabled);
        assert_eq!(on.dir, PathBuf::from("/tmp/rust-scripts"));
        assert_eq!(on.target_dir, PathBuf::from("/tmp/rust-scripts/target"));
        assert_eq!(
            on.module_path("abc"),
            PathBuf::from("/tmp/rust-scripts/modules/abc.wasm")
        );
        assert!(
            Settings::from_lookup(env(&[
                ("JOSEPH_SCRIPT_RUST_DIR", "/tmp/r"),
                ("JOSEPH_SCRIPT_RUST_WORKERS", "17"),
            ]))
            .is_err()
        );
        assert!(
            Settings::from_lookup(env(&[
                ("JOSEPH_SCRIPT_RUST_DIR", "/tmp/r"),
                ("JOSEPH_SCRIPT_RUST_SDK", "/no/such/sdk"),
            ]))
            .is_err()
        );
    }
}
