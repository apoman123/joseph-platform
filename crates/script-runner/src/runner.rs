// SPDX-License-Identifier: MIT
//! Wasmtime sandbox that loads guest modules and runs jobs.

use crate::error::RunError;
use crate::job::{Job, JobOutput, Language, Limits, Provenance};
use joseph_script_sdk::backtest::RunSettings;
use joseph_script_sdk::wire::{Bar, GuestOutput, Manifest, Simulation};
use joseph_script_sdk::{ABI_VERSION, Role};
use serde::Serialize;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread::{self, JoinHandle};
use std::time::Duration;
use wasmtime::{
    Config, Engine, ExternType, FuncType, Instance, Linker, Memory, Module, OptLevel,
    ResourceLimiter, Store, Trap, TypedFunc,
};

/// Interval between epoch ticks, the granularity of wall-clock limits.
const EPOCH_TICK: Duration = Duration::from_millis(5);

/// Fuel budget for reading a module's manifest.
const DESCRIBE_FUEL: u64 = 200_000_000;

/// Fuel budget for reading a panic message after a trap.
const PANIC_FUEL: u64 = 10_000_000;

/// Longest panic message read back from a guest, in bytes.
const MAX_PANIC_BYTES: usize = 4_096;

/// Most table elements a guest may grow to.
const MAX_TABLE_ELEMENTS: usize = 100_000;

/// Exports the ABI requires, with their parameter and result types
/// (`i` for `i32`, `I` for `i64`).
const REQUIRED_EXPORTS: [(&str, &str, &str); 5] = [
    ("joseph_abi_version", "", "i"),
    ("joseph_alloc", "i", "i"),
    ("joseph_describe", "", "I"),
    ("joseph_run", "ii", "I"),
    ("joseph_panic_message", "", "I"),
];

/// Store data enforcing the memory and table caps of one instance.
struct Guard {
    /// Limits of the job running in the store.
    limits: Limits,
    /// Whether a memory growth was refused.
    denied: bool,
}

impl ResourceLimiter for Guard {
    /// Allows growing a memory to `desired` bytes within the cap and
    /// records a refusal; `_current` and `_maximum` are not needed.
    fn memory_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let allowed = desired <= self.limits.memory_bytes;
        self.denied |= !allowed;
        Ok(allowed)
    }

    /// Allows growing a table to `desired` elements within the cap;
    /// `_current` and `_maximum` are not needed.
    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= MAX_TABLE_ELEMENTS)
    }

    /// Returns one instance per store.
    fn instances(&self) -> usize {
        1
    }

    /// Returns the table cap per store.
    fn tables(&self) -> usize {
        4
    }

    /// Returns one memory per store.
    fn memories(&self) -> usize {
        1
    }
}

/// The job document written into guest memory; the borrowed twin of
/// [`joseph_script_sdk::wire::GuestInput`].
#[derive(Serialize)]
struct GuestInputRef<'a> {
    /// ABI version.
    abi: u32,
    /// Role to run.
    role: Role,
    /// Input overrides.
    params: &'a Map<String, Value>,
    /// Bars, oldest first.
    bars: &'a [Bar],
    /// The bar magnifier's lower-timeframe bars inside each chart bar.
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    intrabars: &'a [Vec<Bar>],
    /// Declared additional series, by alias.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    extra_series: &'a BTreeMap<String, Vec<Bar>>,
    /// Declared calendar periods, by period.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    periods: &'a BTreeMap<String, Vec<(i64, i64)>>,
    /// Instrument id.
    instrument_id: &'a str,
    /// Source resolution.
    timeframe: &'a str,
    /// Filter snapshot.
    snapshot: &'a Map<String, Value>,
    /// Simulated account settings.
    simulation: &'a Simulation,
    /// Broker settings, when the host resolved them.
    #[serde(skip_serializing_if = "Option::is_none")]
    strategy_settings: Option<&'a RunSettings>,
}

/// A validated guest module and its manifest, ready to run jobs.
///
/// Compiling is the expensive step; keep one per script version and run
/// every job of that version on it. Each job gets a fresh instance.
#[derive(Clone)]
pub struct GuestModule {
    /// Compiled module.
    module: Module,
    /// `sha256:` digest of the module bytes.
    digest: String,
    /// What the module declares.
    manifest: Manifest,
}

impl GuestModule {
    /// Returns the module's manifest: role, SDK version and declaration.
    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// Returns the `sha256:` digest of the module bytes.
    pub fn digest(&self) -> &str {
        &self.digest
    }
}

/// Background thread advancing the engine epoch.
struct Ticker {
    /// Dropping it stops the thread.
    stop: Option<Sender<()>>,
    /// The ticking thread.
    handle: Option<JoinHandle<()>>,
}

impl Drop for Ticker {
    /// Stops and joins the ticking thread.
    fn drop(&mut self) {
        self.stop.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Runs guest scripts in Wasmtime with CPU, time, memory and size limits.
///
/// Guests get no imports at all: no WASI, so no files, clock, randomness,
/// environment or network. Each job runs in a fresh store and instance that
/// is dropped afterwards, so no state survives between jobs or tenants. The
/// runner is `Send + Sync`; run jobs from several threads at once.
pub struct Runner {
    /// Shared compilation and execution engine.
    engine: Engine,
    /// Limits applied to every job.
    limits: Limits,
    /// Epoch ticker for wall-clock limits.
    _ticker: Ticker,
}

/// Returns the epoch ticks that make up the wall-clock limit `timeout`.
fn deadline_ticks(timeout: Duration) -> u64 {
    let ticks = timeout.as_nanos().div_ceil(EPOCH_TICK.as_nanos());
    u64::try_from(ticks).unwrap_or(u64::MAX).max(1)
}

/// Returns an engine error for `error`.
fn engine_error(error: impl std::fmt::Display) -> RunError {
    RunError::Engine(error.to_string())
}

/// Returns `function_type` as a compact signature of parameter and result
/// letters (`i` for `i32`, `I` for `i64`, `?` otherwise).
fn signature(function_type: &FuncType) -> (String, String) {
    let letter = |value: wasmtime::ValType| {
        if value.is_i32() {
            'i'
        } else if value.is_i64() {
            'I'
        } else {
            '?'
        }
    };
    (
        function_type.params().map(letter).collect(),
        function_type.results().map(letter).collect(),
    )
}

impl Runner {
    /// Returns a runner applying `limits` to every job.
    pub fn new(limits: Limits) -> Result<Self, RunError> {
        let mut config = Config::new();
        config
            .consume_fuel(true)
            .epoch_interruption(true)
            .cranelift_opt_level(OptLevel::Speed)
            .cranelift_nan_canonicalization(true)
            .relaxed_simd_deterministic(true);
        let engine = Engine::new(&config).map_err(engine_error)?;
        let (stop, signal) = mpsc::channel::<()>();
        let ticking = engine.clone();
        let handle = thread::Builder::new()
            .name("script-epoch".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = signal.recv_timeout(EPOCH_TICK) {
                    ticking.increment_epoch();
                }
            })
            .map_err(engine_error)?;
        Ok(Self {
            engine,
            limits,
            _ticker: Ticker {
                stop: Some(stop),
                handle: Some(handle),
            },
        })
    }

    /// Returns the limits applied to every job.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// Compiles and validates the module `wasm` and reads its manifest.
    pub fn load(&self, wasm: &[u8]) -> Result<GuestModule, RunError> {
        if wasm.len() > self.limits.module_bytes {
            return Err(RunError::ModuleTooLarge {
                size: wasm.len(),
                limit: self.limits.module_bytes,
            });
        }
        let module = Module::new(&self.engine, wasm)
            .map_err(|error| RunError::InvalidModule(format!("{error:#}")))?;
        if let Some(import) = module.imports().next() {
            return Err(RunError::ForbiddenImport {
                module: import.module().to_owned(),
                name: import.name().to_owned(),
            });
        }
        if !matches!(module.get_export("memory"), Some(ExternType::Memory(_))) {
            return Err(RunError::MissingExport("memory"));
        }
        for (name, params, results) in REQUIRED_EXPORTS {
            match module.get_export(name) {
                Some(ExternType::Func(function_type))
                    if signature(&function_type) == (params.to_owned(), results.to_owned()) => {}
                _ => return Err(RunError::MissingExport(name)),
            }
        }
        let (mut store, instance) = self.instantiate(&module, self.limits, DESCRIBE_FUEL)?;
        let version: TypedFunc<(), u32> =
            self.function(&mut store, &instance, "joseph_abi_version")?;
        let version = version
            .call(&mut store, ())
            .map_err(|error| self.classify(&mut store, &instance, error, DESCRIBE_FUEL))?;
        if version != ABI_VERSION {
            return Err(RunError::AbiMismatch {
                subject: "the module",
                expected: ABI_VERSION,
                found: version,
            });
        }
        let describe: TypedFunc<(), u64> =
            self.function(&mut store, &instance, "joseph_describe")?;
        let packed = describe
            .call(&mut store, ())
            .map_err(|error| self.classify(&mut store, &instance, error, DESCRIBE_FUEL))?;
        let bytes = self.read(&mut store, &instance, packed, self.limits.output_bytes)?;
        let manifest: Manifest = serde_json::from_slice(&bytes)
            .map_err(|error| RunError::MalformedOutput(error.to_string()))?;
        if manifest.abi != ABI_VERSION {
            return Err(RunError::AbiMismatch {
                subject: "the module",
                expected: ABI_VERSION,
                found: manifest.abi,
            });
        }
        manifest
            .declaration
            .validate()
            .map_err(|error| RunError::Script {
                kind: error.kind(),
                message: error.to_string(),
            })?;
        let digest = Sha256::digest(wasm)
            .iter()
            .fold(String::from("sha256:"), |mut text, byte| {
                text.push_str(&format!("{byte:02x}"));
                text
            });
        Ok(GuestModule {
            module,
            digest,
            manifest,
        })
    }

    /// Runs `job` on `module` in a fresh instance under the runner's limits.
    pub fn run(&self, module: &GuestModule, job: &Job) -> Result<JobOutput, RunError> {
        self.run_with_limits(module, job, self.limits)
    }

    /// Runs `job` on `module` in a fresh instance under `limits` instead of
    /// the runner's own, such as a tighter budget for previews.
    pub fn run_with_limits(
        &self,
        module: &GuestModule,
        job: &Job,
        limits: Limits,
    ) -> Result<JobOutput, RunError> {
        if job.language != Language::Rust {
            return Err(RunError::UnsupportedLanguage {
                language: job.language.name(),
            });
        }
        if job.abi_version != ABI_VERSION {
            return Err(RunError::AbiMismatch {
                subject: "the job",
                expected: ABI_VERSION,
                found: job.abi_version,
            });
        }
        let manifest = &module.manifest;
        if job.sdk_version != manifest.sdk_version {
            return Err(RunError::SdkMismatch {
                job: job.sdk_version.clone(),
                module: manifest.sdk_version.clone(),
            });
        }
        if job.role != manifest.role {
            return Err(RunError::RoleMismatch {
                job: job.role,
                module: manifest.role,
            });
        }
        let input = serde_json::to_vec(&GuestInputRef {
            abi: ABI_VERSION,
            role: job.role,
            params: &job.params,
            bars: &job.bars,
            intrabars: &job.intrabars,
            extra_series: &job.extra_series,
            periods: &job.periods,
            instrument_id: &job.instrument_id,
            timeframe: &job.timeframe,
            snapshot: &job.snapshot,
            simulation: &job.simulation,
            strategy_settings: job.strategy_settings.as_ref(),
        })
        .map_err(|error| {
            RunError::MalformedOutput(format!("the job cannot be serialized: {error}"))
        })?;
        let length = u32::try_from(input.len())
            .ok()
            .filter(|_| input.len() <= limits.input_bytes)
            .ok_or(RunError::InputTooLarge {
                size: input.len(),
                limit: limits.input_bytes,
            })?;
        let fuel = limits.fuel;
        let (mut store, instance) = self.instantiate(&module.module, limits, fuel)?;
        let alloc: TypedFunc<u32, u32> = self.function(&mut store, &instance, "joseph_alloc")?;
        let pointer = alloc
            .call(&mut store, length)
            .map_err(|error| self.classify(&mut store, &instance, error, fuel))?;
        self.memory(&mut store, &instance)?
            .write(&mut store, pointer as usize, &input)
            .map_err(|_| {
                RunError::MalformedOutput(
                    "joseph_alloc returned a buffer outside guest memory".to_owned(),
                )
            })?;
        drop(input);
        let run: TypedFunc<(u32, u32), u64> = self.function(&mut store, &instance, "joseph_run")?;
        let packed = run
            .call(&mut store, (pointer, length))
            .map_err(|error| self.classify(&mut store, &instance, error, fuel))?;
        let fuel_used = fuel.saturating_sub(store.get_fuel().unwrap_or(0));
        let reply = self.read(&mut store, &instance, packed, limits.output_bytes)?;
        let output: GuestOutput = serde_json::from_slice(&reply)
            .map_err(|error| RunError::MalformedOutput(error.to_string()))?;
        if output.abi != ABI_VERSION {
            return Err(RunError::AbiMismatch {
                subject: "the module",
                expected: ABI_VERSION,
                found: output.abi,
            });
        }
        if !output.ok {
            let error = output.error.ok_or_else(|| {
                RunError::MalformedOutput("a failed reply carries no error".to_owned())
            })?;
            return Err(RunError::Script {
                kind: error.kind,
                message: error.message,
            });
        }
        let result = output.result.ok_or_else(|| {
            RunError::MalformedOutput("a finished reply carries no result".to_owned())
        })?;
        Ok(JobOutput {
            provenance: Provenance {
                script_id: job.script_id.clone(),
                version: job.version,
                source_hash: job.source_hash.clone(),
                role: job.role,
                language: job.language,
                sdk_version: manifest.sdk_version.clone(),
                abi_version: manifest.abi,
                module_digest: module.digest.clone(),
                fuel_used,
            },
            result,
        })
    }

    /// Returns a fresh store with `fuel` and the wall-clock deadline, and an
    /// instance of `module` in it.
    fn instantiate(
        &self,
        module: &Module,
        limits: Limits,
        fuel: u64,
    ) -> Result<(Store<Guard>, Instance), RunError> {
        let mut store = Store::new(
            &self.engine,
            Guard {
                limits,
                denied: false,
            },
        );
        store.limiter(|guard| guard);
        store.set_fuel(fuel).map_err(engine_error)?;
        store.set_epoch_deadline(deadline_ticks(limits.timeout));
        let linker = Linker::new(&self.engine);
        match linker.instantiate(&mut store, module) {
            Ok(instance) => Ok((store, instance)),
            Err(_) if store.data().denied => Err(RunError::MemoryLimit {
                limit: limits.memory_bytes,
            }),
            Err(error) => Err(RunError::InvalidModule(format!("{error:#}"))),
        }
    }

    /// Returns the typed export `name` of `instance` in `store`.
    fn function<Params, Results>(
        &self,
        store: &mut Store<Guard>,
        instance: &Instance,
        name: &'static str,
    ) -> Result<TypedFunc<Params, Results>, RunError>
    where
        Params: wasmtime::WasmParams,
        Results: wasmtime::WasmResults,
    {
        instance
            .get_typed_func(store, name)
            .map_err(|_| RunError::MissingExport(name))
    }

    /// Returns the exported memory of `instance` in `store`.
    fn memory(&self, store: &mut Store<Guard>, instance: &Instance) -> Result<Memory, RunError> {
        instance
            .get_memory(store, "memory")
            .ok_or(RunError::MissingExport("memory"))
    }

    /// Copies the reply at the `packed` location out of guest memory,
    /// refusing replies longer than `limit` bytes.
    fn read(
        &self,
        store: &mut Store<Guard>,
        instance: &Instance,
        packed: u64,
        limit: usize,
    ) -> Result<Vec<u8>, RunError> {
        let pointer = (packed >> 32) as usize;
        let length = (packed & 0xffff_ffff) as usize;
        if length > limit {
            return Err(RunError::OutputLimit {
                size: length,
                limit,
            });
        }
        let memory = self.memory(store, instance)?;
        pointer
            .checked_add(length)
            .and_then(|end| memory.data(&*store).get(pointer..end))
            .map(<[u8]>::to_vec)
            .ok_or_else(|| {
                RunError::MalformedOutput("the reply lies outside guest memory".to_owned())
            })
    }

    /// Turns a failed guest call into a typed error, reading the guest's
    /// panic message for aborts; `fuel` is the budget of the call.
    fn classify(
        &self,
        store: &mut Store<Guard>,
        instance: &Instance,
        error: wasmtime::Error,
        fuel: u64,
    ) -> RunError {
        let limits = store.data().limits;
        if store.data().denied {
            return RunError::MemoryLimit {
                limit: limits.memory_bytes,
            };
        }
        match error.downcast_ref::<Trap>() {
            Some(Trap::OutOfFuel) => RunError::FuelExhausted { fuel },
            Some(Trap::Interrupt) => RunError::Timeout {
                limit: limits.timeout,
            },
            Some(Trap::UnreachableCodeReached) => match self.panic_message(store, instance) {
                Some(message) => RunError::GuestPanic(message),
                None => {
                    RunError::GuestTrap("the script aborted (unreachable code reached)".to_owned())
                }
            },
            Some(trap) => RunError::GuestTrap(trap.to_string()),
            None => RunError::Engine(format!("{error:#}")),
        }
    }

    /// Returns the guest's recorded panic message, if it left one.
    fn panic_message(&self, store: &mut Store<Guard>, instance: &Instance) -> Option<String> {
        store.set_fuel(PANIC_FUEL).ok()?;
        store.set_epoch_deadline(deadline_ticks(store.data().limits.timeout));
        let message: TypedFunc<(), u64> = self
            .function(store, instance, "joseph_panic_message")
            .ok()?;
        let packed = message.call(&mut *store, ()).ok()?;
        let bytes = self.read(store, instance, packed, MAX_PANIC_BYTES).ok()?;
        let text = String::from_utf8_lossy(&bytes).trim().to_owned();
        (!text.is_empty()).then_some(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use joseph_script_sdk::wire::GuestInput;

    /// Checks that the borrowed job document reads back as the SDK's
    /// owned guest input, so the two stay in step.
    #[test]
    fn borrowed_job_document_matches_the_sdk_shape() {
        let bars = vec![Bar::new(1, 1.0, 2.0, 0.5, 1.5, 3.0)];
        let intrabars = vec![vec![Bar::new(1, 1.0, 1.5, 0.8, 1.2, 1.0)]];
        let mut extra_series = BTreeMap::new();
        extra_series.insert("htf".into(), vec![Bar::new(2, 1.5, 2.5, 1.0, 2.0, 4.0)]);
        let mut periods = BTreeMap::new();
        periods.insert("1d".into(), vec![(0, 86_400_000)]);
        let mut params = Map::new();
        params.insert("length".into(), Value::from(3));
        let json = serde_json::to_vec(&GuestInputRef {
            abi: ABI_VERSION,
            role: Role::Alert,
            params: &params,
            bars: &bars,
            intrabars: &intrabars,
            extra_series: &extra_series,
            periods: &periods,
            instrument_id: "test:spot:AAA",
            timeframe: "1m",
            snapshot: &Map::new(),
            simulation: &Simulation::default(),
            strategy_settings: None,
        })
        .expect("serializes");
        let input: GuestInput = serde_json::from_slice(&json).expect("parses");
        assert_eq!(input.bars, bars);
        assert_eq!(input.intrabars, intrabars);
        assert_eq!(input.extra_series, extra_series);
        assert_eq!(input.periods, periods);
        assert_eq!(input.role, Role::Alert);
        assert_eq!(input.params, params);
        assert_eq!(input.timeframe, "1m");
    }

    /// Checks that a runner starts, reports its limits and stops cleanly.
    #[test]
    fn runner_starts_and_stops() {
        let limits = Limits {
            timeout: Duration::from_millis(12),
            ..Limits::default()
        };
        let runner = Runner::new(limits).expect("engine starts");
        assert_eq!(runner.limits(), limits);
        assert_eq!(deadline_ticks(runner.limits().timeout), 3);
        assert!(matches!(
            runner.load(b"\0asm"),
            Err(RunError::InvalidModule(_))
        ));
        let oversized = Runner::new(Limits {
            module_bytes: 2,
            ..Limits::default()
        })
        .expect("engine starts");
        assert!(matches!(
            oversized.load(b"\0asm"),
            Err(RunError::ModuleTooLarge { size: 4, limit: 2 })
        ));
    }
}
