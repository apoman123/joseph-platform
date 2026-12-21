// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Wasm catalog scripts: Rust scripts built with `joseph-script-sdk` and run
//! by `joseph-script-runner`, installed next to the built-in and plugin
//! classes the way Python installs plugin packages.
//!
//! Every `*.wasm` file in `JOSEPH_SCRIPT_WASM_DIR` is one script, loaded at
//! start, in file-name order. Its id is `plugin:wasm:<declaration id>`, so it
//! never shadows a built-in, a Python plugin or a tenant script. Like a
//! Python plugin it is listed with `origin` `plugin`, its file as `package`
//! and the SDK version as `package_version`; its source is protected and its
//! `source_hash` is the SHA-256 of the module, so any rebuilt module is a new
//! version. `JOSEPH_SCRIPT_PLUGINS_DISABLED` and
//! `JOSEPH_SCRIPT_PLUGINS_REQUIRED` apply to these ids too. A file that fails
//! to load is skipped and reported in the catalog's `failures` with the
//! entry point `wasm`.
//!
//! Runs take the bundle the Python classes take: the host maps its bars,
//! inputs, snapshot and simulation to a runner job on a blocking thread and
//! maps the result back to the Python runner's result shape. Rust scripts
//! declare additional series and calendar periods like the Python classes:
//! the host fetches the declared series into the bundle's `extra_series`
//! and computes the period bounds, and the job carries both to the guest.

use super::catalog::CatalogEntry;
use joseph_script_runner::{GuestModule, Job, Limits, RunError, Runner};
use joseph_script_sdk::{
    Role,
    wire::{Bar, RunResult, Simulation},
};
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, collections::HashSet, fmt, path::Path, sync::Arc};

/// Entry-point name of Wasm catalog scripts in ids and failures.
pub const ENTRY: &str = "wasm";
/// Directory of the modules.
pub const DIR_ENV: &str = "JOSEPH_SCRIPT_WASM_DIR";

/// A loaded module and the runner that runs it.
#[derive(Clone)]
pub struct WasmScript {
    /// Compiled module.
    pub module: GuestModule,
    /// Shared Wasmtime runner.
    pub runner: Arc<Runner>,
}

impl fmt::Debug for WasmScript {
    /// Writes the module digest.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "WasmScript({})", self.module.digest())
    }
}

/// What a job names: the catalog id, role and module hash of a script.
#[derive(Clone, Debug)]
pub struct Identity {
    /// Catalog id.
    pub script_id: String,
    /// Role.
    pub kind: String,
    /// Module hash.
    pub source_hash: String,
}

impl Identity {
    /// Returns the identity of `entry`.
    pub fn of(entry: &CatalogEntry) -> Self {
        Self {
            script_id: entry.script_id.clone(),
            kind: entry.kind.clone(),
            source_hash: entry.source_hash.clone(),
        }
    }
}

/// The scripts of a module directory and the files that failed.
#[derive(Debug, Default)]
pub struct Loaded {
    /// Entries in file-name order.
    pub entries: Vec<CatalogEntry>,
    /// `{entry_point, distribution, reason}` of each skipped file.
    pub failures: Vec<Value>,
}

/// Returns the JSON text of `value`.
fn text(value: &Value) -> String {
    value.to_string()
}

/// Returns a declared bound as Python keeps it: an integer when the input's
/// default is an integer and the bound is whole.
pub(crate) fn bound(value: &Value, integral: bool) -> Value {
    match value.as_f64() {
        Some(number) if integral && number.fract() == 0.0 && number.abs() < 9.0e15 => {
            json!(number as i64)
        }
        _ => value.clone(),
    }
}

/// Returns the `CatalogInput` JSON object text of declared `inputs`, in
/// declaration order, and the same inputs as a map.
fn inputs(declared: &[(String, joseph_script_sdk::Input)]) -> (String, Map<String, Value>) {
    let mut parts = Vec::new();
    let mut map = Map::new();
    for (name, input) in declared {
        let mut spec = serde_json::to_value(input).unwrap_or_default();
        let integral = spec["default"].is_i64() || spec["default"].is_u64();
        for field in ["minimum", "maximum", "step"] {
            spec[field] = bound(&spec[field], integral);
        }
        let ordered: Vec<String> = [
            "default", "title", "minimum", "maximum", "options", "step", "group", "tooltip",
        ]
        .iter()
        .map(|field| format!("{}:{}", text(&json!(field)), text(&spec[*field])))
        .collect();
        parts.push(format!("{}:{{{}}}", text(&json!(name)), ordered.join(",")));
        map.insert(name.clone(), spec);
    }
    (format!("{{{}}}", parts.join(",")), map)
}

/// Returns the catalog `requests` JSON object text of declared `requests`,
/// in declaration order, and the same requests as a map. Each spec keeps
/// the shape Python's `Request.to_json` writes, so one `SeriesRequest`
/// parser reads both languages.
fn requests(declared: &[(String, joseph_script_sdk::Request)]) -> (String, Map<String, Value>) {
    let mut parts = Vec::new();
    let mut map = Map::new();
    for (alias, request) in declared {
        let spec = serde_json::to_value(request).unwrap_or_default();
        parts.push(format!("{}:{}", text(&json!(alias)), text(&spec)));
        map.insert(alias.clone(), spec);
    }
    (format!("{{{}}}", parts.join(",")), map)
}

/// Describes module `file` as a catalog entry, enabled unless `disabled`.
fn describe(file: &str, script: WasmScript, disabled: &HashSet<String>) -> CatalogEntry {
    let manifest = script.module.manifest();
    let declaration = &manifest.declaration;
    let script_id = format!("plugin:{ENTRY}:{}", declaration.id);
    let source_hash = script
        .module
        .digest()
        .trim_start_matches("sha256:")
        .to_owned();
    let title = if declaration.title.is_empty() {
        declaration.id.clone()
    } else {
        declaration.title.clone()
    };
    let short_title = if declaration.short_title.is_empty() {
        title.clone()
    } else {
        declaration.short_title.clone()
    };
    let metrics: Vec<String> = serde_json::to_value(&declaration.metrics)
        .ok()
        .and_then(|value| serde_json::from_value(value).ok())
        .unwrap_or_default();
    let (inputs_text, inputs) = inputs(&declaration.inputs);
    let (requests_text, requests) = requests(&declaration.requests);
    let enabled = !disabled.contains(&script_id);
    let head = [
        ("script_id", json!(script_id)),
        ("kind", json!(manifest.role.name())),
        ("origin", json!("plugin")),
        ("package", json!(file)),
        ("package_version", json!(manifest.sdk_version)),
        ("title", json!(title)),
        ("short_title", json!(short_title)),
        ("description", json!(declaration.description)),
        ("category", json!(declaration.category)),
        ("overlay", json!(declaration.overlay)),
    ]
    .iter()
    .map(|(key, value)| format!("{}:{}", text(&json!(key)), text(value)))
    .collect::<Vec<_>>()
    .join(",");
    let tail = format!(
        "\"requests\":{requests_text},\"source_available\":false,\"source_hash\":{},\"enabled\":{}",
        text(&json!(source_hash)),
        enabled
    );
    // A strategy lists its declared properties last, as the Python
    // catalog does, and only when it declares any.
    let metrics_text = if declaration.properties.is_empty() {
        text(&json!(metrics))
    } else {
        format!(
            "{},\"strategy\":{}",
            text(&json!(metrics)),
            text(&Value::Object(declaration.properties.clone()))
        )
    };
    let listed = format!("{{{head},\"inputs\":{inputs_text},{tail},\"metrics\":{metrics_text}}}");
    let detail = format!(
        "{{{head},\"inputs\":{inputs_text},{tail},\"source\":null,\"metrics\":{metrics_text}}}"
    );
    CatalogEntry {
        script_id,
        kind: manifest.role.name().to_owned(),
        origin: "plugin".into(),
        title,
        overlay: declaration.overlay,
        inputs,
        requests,
        source_hash,
        enabled,
        periods: declaration.periods.clone(),
        metrics,
        strategy: declaration.properties.clone(),
        language: "rust".into(),
        listed,
        detail,
        wasm: Some(Arc::new(script)),
    }
}

/// Loads every `*.wasm` module of `dir`; ids in `disabled` stay listed but
/// refuse to run, and `taken` ids (the Python catalog's) are refused as
/// duplicates.
///
/// # Errors
///
/// Returns why the directory or the Wasm engine is unusable.
pub fn load(dir: &Path, disabled: &[String], taken: &HashSet<String>) -> Result<Loaded, String> {
    let runner = Arc::new(
        Runner::new(Limits::default()).map_err(|err| format!("Wasm runtime failed: {err}"))?,
    );
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|err| format!("cannot read {}: {err}", dir.display()))?
        .filter_map(Result::ok)
        .map(|item| item.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "wasm"))
        .collect();
    files.sort();
    let disabled: HashSet<String> = disabled.iter().cloned().collect();
    let mut seen = taken.clone();
    let mut loaded = Loaded::default();
    for path in files {
        let file = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let outcome = std::fs::read(&path)
            .map_err(|err| format!("OSError: {err}"))
            .and_then(|bytes| {
                runner
                    .load(&bytes)
                    .map_err(|err| format!("{}: {err}", error_kind(&err)))
            });
        let failure =
            |reason: String| json!({"entry_point": ENTRY, "distribution": file, "reason": reason});
        match outcome {
            Ok(module) => {
                let entry = describe(
                    &file,
                    WasmScript {
                        module,
                        runner: runner.clone(),
                    },
                    &disabled,
                );
                if !seen.insert(entry.script_id.clone()) {
                    loaded.failures.push(failure(format!(
                        "ValidationFailedError: duplicate script id {}",
                        entry.script_id
                    )));
                    continue;
                }
                loaded.entries.push(entry);
            }
            Err(reason) => loaded.failures.push(failure(reason)),
        }
    }
    Ok(loaded)
}

/// Names the kind of a runner failure, as Python names exception types.
fn error_kind(err: &RunError) -> &'static str {
    match err {
        RunError::Timeout { .. } => "Timeout",
        RunError::FuelExhausted { .. } => "FuelExhausted",
        RunError::MemoryLimit { .. } => "MemoryLimit",
        RunError::GuestPanic(_) => "GuestPanic",
        RunError::Script { .. } => "ScriptError",
        _ => "RunError",
    }
}

/// Returns the diagnostic of a failure `message` that reports a guest
/// panic in the script's own sources, such as `... panicked at
/// src/lib.rs:12:5:` followed by the panic message, or None.
///
/// Only a relative `.rs` location counts, which is how rustc names the
/// script crate's own files (`src/lib.rs`, or `<member>/src/lib.rs` in a
/// workspace); the standard library and registry dependencies have
/// absolute paths and no script line. The diagnostic's message is
/// `message` itself, so the error's single message repeats it.
pub fn panic_diagnostic(message: &str) -> Option<Value> {
    let (_, rest) = message.split_once("panicked at ")?;
    let location = rest.lines().next()?.trim_end_matches(':');
    let mut parts = location.rsplitn(3, ':');
    let column: u64 = parts.next()?.parse().ok()?;
    let line: u64 = parts.next()?.parse().ok()?;
    let file = parts.next()?;
    if file.starts_with('/')
        || file.contains("..")
        || !file.ends_with(".rs")
        || line == 0
        || column == 0
    {
        return None;
    }
    Some(json!({
        "severity": "error",
        "message": message.chars().take(1000).collect::<String>(),
        "line": line,
        "column": column,
        "end_line": null,
        "end_column": null,
        "code": "GuestPanic",
    }))
}

/// Returns the role of a script `kind`.
fn role(kind: &str) -> Result<Role, String> {
    Role::ALL
        .into_iter()
        .find(|role| role.name() == kind)
        .ok_or_else(|| format!("ValueError: Rust scripts have no {kind} role"))
}

/// Returns the job of `entry` over the bundle fields `data`.
fn job(entry: &Identity, script: &WasmScript, data: &Value) -> Result<Job, String> {
    let manifest = script.module.manifest();
    let mut job = Job::new(
        entry.script_id.clone(),
        0,
        entry.source_hash.clone(),
        role(&entry.kind)?,
    );
    job.sdk_version = manifest.sdk_version.clone();
    job.abi_version = manifest.abi;
    job.params = data["inputs"].as_object().cloned().unwrap_or_default();
    job.bars = data["bars"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|bar| serde_json::from_value::<Bar>(bar.clone()))
        .collect::<Result<_, _>>()
        .map_err(|err| format!("ValueError: invalid bar: {err}"))?;
    job.intrabars = data["intrabars"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|bars| {
            bars.as_array()
                .into_iter()
                .flatten()
                .map(|bar| serde_json::from_value::<Bar>(bar.clone()))
                .collect::<Result<Vec<_>, _>>()
        })
        .collect::<Result<_, _>>()
        .map_err(|err| format!("ValueError: invalid intrabar bar: {err}"))?;
    job.extra_series = data["extra_series"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(alias, bars)| {
            let series = bars
                .as_array()
                .into_iter()
                .flatten()
                .map(|bar| serde_json::from_value::<Bar>(bar.clone()))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| format!("ValueError: invalid extra series bar: {err}"))?;
            Ok((alias.clone(), series))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    job.periods = data["periods"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(tf, bounds)| {
            let rows = bounds
                .as_array()
                .into_iter()
                .flatten()
                .map(|pair| {
                    let pair = pair.as_array().ok_or("invalid period bounds")?;
                    let start = pair
                        .first()
                        .and_then(Value::as_i64)
                        .ok_or("invalid period start")?;
                    let next = pair
                        .get(1)
                        .and_then(Value::as_i64)
                        .ok_or("invalid period end")?;
                    Ok((start, next))
                })
                .collect::<Result<Vec<_>, &str>>()
                .map_err(|err| format!("ValueError: invalid period bounds: {err}"))?;
            Ok((tf.clone(), rows))
        })
        .collect::<Result<BTreeMap<_, _>, String>>()?;
    job.instrument_id = data["instrument_id"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    job.timeframe = data["timeframe"].as_str().unwrap_or_default().to_owned();
    job.snapshot = data["snapshot"].as_object().cloned().unwrap_or_default();
    job.simulation = Simulation {
        initial_equity: data["initial_equity"].as_f64().unwrap_or(10_000.0),
        commission_bps: data["commission_bps"].as_f64().unwrap_or_default(),
        slippage_bps: data["slippage_bps"].as_f64().unwrap_or_default(),
    };
    job.strategy_settings = match data.get("strategy_settings") {
        Some(settings) if !settings.is_null() => Some(
            serde_json::from_value(settings.clone())
                .map_err(|err| format!("ValueError: invalid strategy settings: {err}"))?,
        ),
        _ => None,
    };
    Ok(job)
}

/// Maps a runner result to the Python runner's result shape: plot points
/// without a color carry none, and a filter's decision is `matched`.
fn python_result(result: RunResult) -> Value {
    let mut value = serde_json::to_value(result).unwrap_or_default();
    for series in value["plots"].as_array_mut().into_iter().flatten() {
        for point in series["points"].as_array_mut().into_iter().flatten() {
            if point["color"] == "" {
                point["color"] = Value::Null;
            }
        }
    }
    if let Some(object) = value.as_object_mut() {
        object.remove("unavailable");
        if object.get("matched").is_some_and(Value::is_null) {
            object.remove("matched");
        }
    }
    value
}

/// Runs one job of `entry` on `data`.
fn run_one(entry: &Identity, script: &WasmScript, data: &Value) -> Result<RunResult, String> {
    let job = job(entry, script, data)?;
    script
        .runner
        .run(&script.module, &job)
        .map(|output| output.result)
        .map_err(|err| format!("{}: {err}", error_kind(&err)))
}

/// Runs Wasm catalog `entry` on `bundle` (Python `run_class`): one result,
/// or for scans (`symbols`) one decision per symbol. Returns the result or
/// the `Type: message` failure.
pub fn run(entry: &Identity, script: &WasmScript, bundle: &Value) -> Result<Value, String> {
    let Some(symbols) = bundle["symbols"].as_array() else {
        let result = run_one(entry, script, bundle)?;
        if let Some(reason) = &result.unavailable {
            return Err(format!("Unavailable: {reason}"));
        }
        return Ok(python_result(result));
    };
    let mut results = Vec::with_capacity(symbols.len());
    for symbol in symbols {
        let mut data = bundle.clone();
        if let (Some(target), Some(fields)) = (data.as_object_mut(), symbol.as_object()) {
            target.remove("symbols");
            target.extend(fields.clone());
        }
        let instrument_id = symbol["instrument_id"].clone();
        results.push(match run_one(entry, script, &data) {
            Ok(result) => match result.unavailable {
                Some(reason) => json!({"instrument_id": instrument_id, "matched": false,
                    "error": if reason.is_empty() { "required data unavailable".to_owned() } else { reason.chars().take(300).collect() },
                    "unavailable": true}),
                None => json!({"instrument_id": instrument_id,
                    "matched": result.matched.unwrap_or(false), "error": null}),
            },
            Err(error) => {
                json!({"instrument_id": instrument_id, "matched": false, "error": error})
            }
        });
    }
    Ok(json!({"results": results}))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Locates panics in the script crate's sources and ignores others.
    #[test]
    fn locates_panics_in_the_script_sources() {
        let message = "plugin:wasm:probe failed: GuestPanic: the script panicked: \
                       panicked at limits-probe/src/lib.rs:55:24:\nprobe panic";
        assert_eq!(
            panic_diagnostic(message),
            Some(json!({
                "severity": "error", "message": message, "line": 55, "column": 24,
                "end_line": null, "end_column": null, "code": "GuestPanic",
            }))
        );
        let own = panic_diagnostic("panicked at src/lib.rs:3:9:\nboom").unwrap();
        assert_eq!((&own["line"], &own["column"]), (&json!(3), &json!(9)));
        for other in [
            "panicked at /rustc/abc/library/core/src/option.rs:1:2:\nx",
            "panicked at /home/user/.cargo/registry/src/x/src/lib.rs:1:2:\nx",
            "panicked at src/../../outside.rs:1:2:\nx",
            "panicked at src/lib.rs:0:2:\nx",
            "panicked at src/lib.rs:x:2:\nx",
            "panicked at build.txt:1:2:\nx",
            "ValueError: boom",
        ] {
            assert_eq!(panic_diagnostic(other), None, "{other}");
        }
    }
}
