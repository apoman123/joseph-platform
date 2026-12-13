// SPDX-License-Identifier: MIT
//! Versioned script jobs, resource limits and job outputs.

use joseph_script_sdk::backtest::RunSettings;
use joseph_script_sdk::wire::{Bar, RunResult, Simulation};
use joseph_script_sdk::{ABI_VERSION, Role, SDK_VERSION};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::time::Duration;

/// Version of the [`Job`] document itself.
pub const JOB_FORMAT: u32 = 1;

/// Source language of a script version.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Python source run by the Python runner. Older jobs and stored
    /// versions without a language are Python.
    #[default]
    Python,
    /// Rust compiled to Wasm and run by this runner.
    Rust,
}

impl Language {
    /// Returns the stable lowercase name.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Rust => "rust",
        }
    }
}

/// One run of one immutable script version over one instrument's bars.
///
/// The identity fields (`script_id`, `version`, `source_hash`, `role`,
/// `language`, `sdk_version`, `abi_version`) select the build and are echoed
/// in the output's [`Provenance`]; together with the params and bars they
/// form the cache key of a result.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Job {
    /// Version of this document; [`JOB_FORMAT`].
    #[serde(default = "job_format")]
    pub format: u32,
    /// Tenant-local or catalog script slug.
    pub script_id: String,
    /// Immutable script version.
    pub version: u32,
    /// Content hash of the version's source, inputs and dependency pins.
    pub source_hash: String,
    /// Role the job runs.
    pub role: Role,
    /// Source language; Python when absent.
    #[serde(default)]
    pub language: Language,
    /// SDK version the version was built with.
    pub sdk_version: String,
    /// Host-guest ABI version the version was built for.
    pub abi_version: u32,
    /// Input values overriding the declared defaults.
    #[serde(default)]
    pub params: Map<String, Value>,
    /// Bars in time order, oldest first.
    #[serde(default)]
    pub bars: Vec<Bar>,
    /// Strategies: the bar magnifier's lower-timeframe bars inside each
    /// chart bar, aligned with `bars`; empty where the host fetched none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub intrabars: Vec<Vec<Bar>>,
    /// Additional series the script declared with `request`, by alias; the
    /// host fetches them before the run and the guest reads them with
    /// [`joseph_script_sdk::Context::request`]. Empty where the script
    /// declares no requests.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra_series: BTreeMap<String, Vec<Bar>>,
    /// Calendar periods the script declared (`1d`, `1w` or `1M`), by
    /// period, each bar's `[start, next start]` bounds in milliseconds.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub periods: BTreeMap<String, Vec<(i64, i64)>>,
    /// Canonical instrument being evaluated.
    #[serde(default)]
    pub instrument_id: String,
    /// Source resolution, such as "1h".
    #[serde(default)]
    pub timeframe: String,
    /// Filters: the instrument's market snapshot.
    #[serde(default)]
    pub snapshot: Map<String, Value>,
    /// Strategies: the original simulated account settings, used when
    /// `strategy_settings` is absent.
    #[serde(default)]
    pub simulation: Simulation,
    /// Strategies: the broker settings the host resolved for the run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strategy_settings: Option<RunSettings>,
}

/// Returns the current job format, the default of [`Job::format`].
fn job_format() -> u32 {
    JOB_FORMAT
}

impl Job {
    /// Returns a Rust job for `role` of `script_id` version `version` with
    /// `source_hash`, built with this SDK, without params or bars.
    pub fn new(
        script_id: impl Into<String>,
        version: u32,
        source_hash: impl Into<String>,
        role: Role,
    ) -> Self {
        Self {
            format: JOB_FORMAT,
            script_id: script_id.into(),
            version,
            source_hash: source_hash.into(),
            role,
            language: Language::Rust,
            sdk_version: SDK_VERSION.to_owned(),
            abi_version: ABI_VERSION,
            params: Map::new(),
            bars: Vec::new(),
            intrabars: Vec::new(),
            extra_series: BTreeMap::new(),
            periods: BTreeMap::new(),
            instrument_id: String::new(),
            timeframe: String::new(),
            snapshot: Map::new(),
            simulation: Simulation::default(),
            strategy_settings: None,
        }
    }

    /// Returns this job over `bars`.
    pub fn with_bars(mut self, bars: Vec<Bar>) -> Self {
        self.bars = bars;
        self
    }

    /// Returns this job with input `name` set to `value`.
    pub fn with_param(mut self, name: impl Into<String>, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }
}

/// Resource limits of one job.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Limits {
    /// Wasm fuel budget; roughly one unit per executed instruction.
    pub fuel: u64,
    /// Wall-clock limit, enforced with epoch interruption.
    pub timeout: Duration,
    /// Largest linear memory the guest may grow to, in bytes.
    pub memory_bytes: usize,
    /// Largest serialized job, in bytes.
    pub input_bytes: usize,
    /// Largest guest reply, in bytes.
    pub output_bytes: usize,
    /// Largest module, in bytes.
    pub module_bytes: usize,
}

impl Default for Limits {
    /// Returns the defaults matching the Python runner: ten seconds, 256 MiB,
    /// eight MB in and sixteen MB out, plus a five-billion fuel budget and
    /// a 32 MiB module.
    fn default() -> Self {
        Self {
            fuel: 5_000_000_000,
            timeout: Duration::from_secs(10),
            memory_bytes: 256 << 20,
            input_bytes: 8_000_000,
            output_bytes: 16_000_000,
            module_bytes: 32 << 20,
        }
    }
}

/// Where a result came from, for caches, audits and reproducibility.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Provenance {
    /// Script slug of the job.
    pub script_id: String,
    /// Script version of the job.
    pub version: u32,
    /// Source hash of the job.
    pub source_hash: String,
    /// Role run.
    pub role: Role,
    /// Language run.
    pub language: Language,
    /// SDK version of the module.
    pub sdk_version: String,
    /// ABI version of the module.
    pub abi_version: u32,
    /// `sha256:` digest of the module bytes.
    pub module_digest: String,
    /// Fuel the run consumed; deterministic for the same module and job.
    pub fuel_used: u64,
}

/// A finished job: its outputs and provenance.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobOutput {
    /// Where the result came from.
    pub provenance: Provenance,
    /// Plots, alerts, orders, fills, metrics and filter decision.
    pub result: RunResult,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a job without a language reads as Python and that new
    /// jobs pin this SDK and ABI.
    #[test]
    fn jobs_default_to_python_and_pin_the_sdk() {
        let job: Job = serde_json::from_str(
            r#"{"script_id":"s","version":1,"source_hash":"h","role":"filter","sdk_version":"0","abi_version":1}"#,
        )
        .expect("parses");
        assert_eq!((job.language, job.format), (Language::Python, JOB_FORMAT));
        let job = Job::new("s", 2, "h", Role::Indicator).with_param("length", 5);
        assert_eq!(job.language, Language::Rust);
        assert_eq!(job.sdk_version, SDK_VERSION);
        assert_eq!(job.params["length"], Value::from(5));
        assert_eq!(Language::Rust.name(), "rust");
    }
}
