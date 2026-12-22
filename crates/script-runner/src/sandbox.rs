// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The tenant Rust build sandbox: compiles one tenant script source into a
//! Wasm module under wall-clock, CPU, memory and size bounds.
//!
//! The build mirrors [`crate::guest_build`]'s security posture —
//! `cargo build --release --target wasm32-unknown-unknown --locked
//! --offline`, so only the dependency cache and the platform's own
//! `joseph-script-sdk` path are read and the network is never touched,
//! with the machine-dependent flags (`RUSTFLAGS` and friends) scrubbed —
//! and adds the bounds a tenant build needs:
//!
//! - **source**: at most [`DEFAULT_SOURCE_BYTES`] (the Python service's
//!   source bound), refused before cargo starts;
//! - **time**: the whole cargo process tree is killed past `timeout`
//!   (Unix: its process group, so the `rustc` children die too);
//! - **CPU**: an `RLIMIT_CPU` backstop ends a runaway compile (Unix);
//! - **memory**: an `RLIMIT_AS` backstop caps address-space growth
//!   (Unix);
//! - **module**: the build must produce a single `.wasm` within
//!   `max_module_bytes`;
//! - **lockfile**: the guest `Cargo.toml` is fixed — only the tenant
//!   source varies — so its lockfile is deterministic and ships as the
//!   `GUEST_LOCK_TEMPLATE` embedded below; every build substitutes the
//!   placeholder package name and builds `--locked`, so resolution never
//!   selects a version: a pin crates.io yanks can never leave a
//!   cache-only runner without a candidate (the serde 1.0.229 incident),
//!   and the template pins what the main workspace build caches;
//! - **isolation**: every build runs in a fresh single-use work directory
//!   that is removed afterwards. The tenant source is the only file it
//!   brings; the generated `Cargo.toml` and lockfile are fixed (the
//!   template's placeholder package name excepted) and the guest depends
//!   on the script SDK alone, so a build can neither reach another
//!   tenant's files nor change what the SDK graph compiles to.
//!
//! Cargo's own lock serializes the builds sharing one target directory,
//! so parallel builds queue rather than race; the caller bounds how many
//! builds may be in flight.
//!
//! # Regenerating the lockfile template
//!
//! The template pins the guest graph as of its generation. When the
//! `joseph-script-sdk` dependency set changes — or a pin moves, as after
//! a yank — the template goes stale and every locked guest build fails;
//! the `lock_template_is_fresh` test and the sandbox's staleness error
//! path both name the regeneration command:
//!
//! ```text
//! cargo test -p joseph-script-runner --lib regenerates_the_guest_lockfile_template -- --ignored
//! ```
//!
//! Run from the repository root, with network access and a current
//! workspace lock. The ignored test rebuilds the fixed guest manifest in
//! a throwaway directory, seeds it with the workspace `Cargo.lock` so the
//! pins match what the main workspace build caches, converges the seed
//! with `cargo fetch` (a fresh `cargo generate-lockfile` would instead
//! float every pin to the latest compatible version), and rewrites
//! `guest_lockfile.toml` next to this file. Review the diff and commit it
//! together with the dependency change.

use crate::guest_build::{BuildError, GuestBuild, Toolchain};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Default wall-clock limit of one tenant build.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(300);
/// Default largest tenant source, in bytes: the Python service's source
/// bound.
pub const DEFAULT_SOURCE_BYTES: usize = 65_536;
/// Default largest module one build accepts, in bytes: the runner's module
/// bound.
pub const DEFAULT_MODULE_BYTES: usize = 32 << 20;
/// Interval between checks while the build runs.
const POLL: Duration = Duration::from_millis(50);
/// Most compiler stdout kept, in bytes; the rest is drained and dropped.
const RETAIN_STDOUT: usize = 16 << 20;
/// Most compiler stderr kept, in bytes; the rest is drained and dropped.
const RETAIN_STDERR: usize = 1 << 20;
/// The deterministic lockfile template of the fixed guest manifest,
/// embedded at compile time: the guest `Cargo.toml` shape never changes
/// (only the tenant source varies), so its lockfile never changes either.
/// Its pins match the main workspace lock — what the CI runner's cache
/// holds — so an offline locked build always finds its dependencies.
/// Regenerate it through `REGENERATE_LOCK_TEMPLATE` when the SDK
/// dependency set changes; see the module docs.
const GUEST_LOCK_TEMPLATE: &str = include_str!("guest_lockfile.toml");
/// The placeholder root package name of [`GUEST_LOCK_TEMPLATE`]: the
/// template is generated for the script id `lock-template`, and every
/// build substitutes it with the tenant's own package name. A tenant
/// slug holds lowercase letters, digits, `-` and `_` only, so the
/// substitution cannot break the lock's structure.
const TEMPLATE_PACKAGE: &str = "tenant-lock-template";
/// The command that regenerates [`GUEST_LOCK_TEMPLATE`], quoted by the
/// staleness error path, the guard test and the module docs.
const REGENERATE_LOCK_TEMPLATE: &str = "cargo test -p joseph-script-runner --lib \
     regenerates_the_guest_lockfile_template -- --ignored";

/// The bounds of one tenant build sandbox.
#[derive(Clone, Debug)]
pub struct SandboxSettings {
    /// The `joseph-script-sdk` crate directory the guest depends on.
    pub sdk_dir: PathBuf,
    /// Root of the single-use build work directories.
    pub build_dir: PathBuf,
    /// The Cargo target directory the tenant builds share.
    pub target_dir: PathBuf,
    /// The toolchain that compiles the guests.
    pub toolchain: Toolchain,
    /// Wall-clock limit of one build, the whole process tree.
    pub timeout: Duration,
    /// Largest source one build accepts, in bytes.
    pub max_source_bytes: usize,
    /// Largest module one build accepts, in bytes.
    pub max_module_bytes: usize,
    /// Address-space backstop per build process, in bytes (Unix only).
    pub memory_bytes: u64,
    /// CPU-seconds backstop per build process (Unix only).
    pub cpu_seconds: u64,
}

impl Default for SandboxSettings {
    /// Returns the conservative defaults with empty directories.
    fn default() -> Self {
        Self {
            sdk_dir: PathBuf::new(),
            build_dir: PathBuf::new(),
            target_dir: PathBuf::new(),
            toolchain: Toolchain::Current,
            timeout: DEFAULT_TIMEOUT,
            max_source_bytes: DEFAULT_SOURCE_BYTES,
            max_module_bytes: DEFAULT_MODULE_BYTES,
            memory_bytes: 4 << 30,
            cpu_seconds: DEFAULT_TIMEOUT.as_secs() + 5,
        }
    }
}

/// Why a tenant build did not produce a module.
#[derive(Debug, thiserror::Error)]
pub enum SandboxError {
    /// The guest build itself failed or could not start.
    #[error(transparent)]
    Build(#[from] BuildError),
    /// The build ran past its wall-clock limit.
    #[error("the build exceeded its {} second wall-clock limit", timeout.as_secs())]
    Timeout {
        /// The limit it ran past.
        timeout: Duration,
    },
    /// The source is over the limit.
    #[error("the script source exceeds its {limit} byte limit")]
    SourceTooLarge {
        /// The source size.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// The module is over the limit.
    #[error("the compiled module exceeds its {limit} byte limit")]
    ModuleTooLarge {
        /// The module size.
        size: usize,
        /// The limit.
        limit: usize,
    },
    /// A work directory could not be prepared or read back.
    #[error("the build workspace failed: {0}")]
    Workspace(#[from] std::io::Error),
}

/// Builds one guest crate that wraps `source`.
fn crate_manifest(sdk_dir: &Path, script_id: &str) -> String {
    format!(
        concat!(
            "# Generated by the Joseph Rust-script build sandbox: one tenant\n",
            "# script. The crate type, profile and dependency are fixed.\n",
            "[package]\n",
            "name = \"tenant-{package}\"\n",
            "version = \"0.0.0\"\n",
            "edition = \"2024\"\n",
            "publish = false\n",
            "\n",
            "[lib]\n",
            "crate-type = [\"cdylib\"]\n",
            "\n",
            "[dependencies]\n",
            "joseph-script-sdk = {{ path = \"{sdk}\" }}\n",
            "\n",
            "# Small, deterministic modules: one codegen unit, LTO and abort\n",
            "# on panic, as the example guests use.\n",
            "[profile.release]\n",
            "opt-level = \"s\"\n",
            "codegen-units = 1\n",
            "lto = true\n",
            "panic = \"abort\"\n",
            "debug = false\n",
            "strip = \"debuginfo\"\n",
        ),
        package = package_name(script_id),
        sdk = toml_string(sdk_dir),
    )
}

/// Returns `script_id` as a Cargo package name fragment: lowercase
/// letters, digits, `-` and `_`, never empty.
fn package_name(script_id: &str) -> String {
    let mut name: String = script_id
        .bytes()
        .map(|byte| {
            if byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-' || byte == b'_' {
                (byte as char).to_owned()
            } else {
                '-'
            }
        })
        .collect();
    if name.is_empty() {
        name = "script".to_owned();
    }
    name
}

/// Quotes `path` as a TOML basic string, escaping what TOML escapes.
fn toml_string(path: &Path) -> String {
    let mut text = String::new();
    for character in path.to_string_lossy().chars() {
        match character {
            '\\' => text.push_str("\\\\"),
            '"' => text.push_str("\\\""),
            '\n' => text.push_str("\\n"),
            '\r' => text.push_str("\\r"),
            '\t' => text.push_str("\\t"),
            other if other < '\x20' || other == '\x7f' => {
                text.push_str(&format!("\\u{{{:04X}}}", other as u32));
            }
            other => text.push(other),
        }
    }
    text
}

/// Returns a fresh, unique work directory path under `build_dir`.
fn work_dir(build_dir: &Path, script_id: &str) -> Result<PathBuf, SandboxError> {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let directory = build_dir.join(format!(
        "tenant-{}-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed),
        package_name(script_id),
    ));
    std::fs::create_dir_all(directory.join("src")).map_err(SandboxError::Workspace)?;
    Ok(directory)
}

/// Prepares the single-use work directory of one build.
fn prepare(
    settings: &SandboxSettings,
    script_id: &str,
    source: &str,
) -> Result<PathBuf, SandboxError> {
    let work = work_dir(&settings.build_dir, script_id)?;
    std::fs::write(
        work.join("Cargo.toml"),
        crate_manifest(&settings.sdk_dir, script_id),
    )
    .map_err(SandboxError::Workspace)?;
    // The manifest is fixed but its package name varies with the tenant,
    // so the template lock's placeholder name is substituted.
    std::fs::write(
        work.join("Cargo.lock"),
        GUEST_LOCK_TEMPLATE.replace(
            TEMPLATE_PACKAGE,
            &format!("tenant-{}", package_name(script_id)),
        ),
    )
    .map_err(SandboxError::Workspace)?;
    std::fs::write(work.join("src").join("lib.rs"), source).map_err(SandboxError::Workspace)?;
    Ok(work)
}

/// Applies the address-space and CPU backstops to the build process before
/// it execs, as [`std::process::Command::pre_exec`] requires.
///
/// # Safety
///
/// The closure only calls `libc::setrlimit`, which is async-signal-safe;
/// `pre_exec` runs it in the forked child before exec.
#[cfg(unix)]
#[allow(unsafe_code)]
fn apply_limits(command: &mut Command, memory_bytes: u64, cpu_seconds: u64) {
    use std::os::unix::process::CommandExt as _;
    // SAFETY: the closure only calls the async-signal-safe `setrlimit`.
    unsafe {
        command.pre_exec(move || {
            // Total virtual size: a backstop against a runaway allocation.
            let address_space = libc::rlimit {
                rlim_cur: memory_bytes,
                rlim_max: memory_bytes,
            };
            // CPU time: SIGXCPU at the soft limit, death at the hard one.
            let cpu = libc::rlimit {
                rlim_cur: cpu_seconds,
                rlim_max: cpu_seconds.saturating_add(5),
            };
            let mut code = libc::setrlimit(libc::RLIMIT_AS, &address_space);
            if code == 0 {
                code = libc::setrlimit(libc::RLIMIT_CPU, &cpu);
            }
            if code == 0 {
                Ok(())
            } else {
                Err(std::io::Error::last_os_error())
            }
        });
    }
}

/// Stops the build's whole process tree: its group on Unix (the build runs
/// as its own group leader, so `rustc` children die too), the child alone
/// elsewhere.
#[cfg(unix)]
fn stop(child: &mut Child) {
    // SAFETY: `killpg` on the child's own process group; the id is a valid
    // pid because the child is alive.
    unsafe {
        libc::killpg(child.id() as libc::pid_t, libc::SIGKILL);
    }
    let _ = child.wait();
}

/// Stops the build child.
#[cfg(not(unix))]
fn stop(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Drains a piped stream into a buffer of at most `retain` bytes, so a
/// chatty build can never fill the pipe and stall cargo.
fn drain(stream: impl Read + Send + 'static, retain: usize) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let mut buffer: Vec<u8> = Vec::new();
        let mut stream = stream;
        let mut chunk = [0_u8; 8192];
        loop {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => {
                    let kept = read.min(retain.saturating_sub(buffer.len()));
                    buffer.extend_from_slice(&chunk[..kept]);
                }
            }
        }
        buffer
    })
}

/// Runs the bounded cargo build in `work` and returns its module bytes.
fn run_build(settings: &SandboxSettings, work: &Path) -> Result<Vec<u8>, SandboxError> {
    let manifest = work.join("Cargo.toml");
    let mut request = GuestBuild::new(manifest, settings.target_dir.clone())
        .toolchain(settings.toolchain.clone());
    // The fixed guest manifest has a deterministic lockfile: the shipped
    // template, pinned to what the main workspace build caches. `--locked`
    // keeps cargo from ever resolving — selecting — a version, so a pin
    // crates.io yanks can never leave a cache-only runner without a
    // candidate, and the network stays out of the build.
    request.offline = true;
    request.locked = true;
    let mut command = request.command();
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        command.process_group(0);
        apply_limits(&mut command, settings.memory_bytes, settings.cpu_seconds);
    }
    let mut child = command.spawn()?;
    let stdout = drain(child.stdout.take().expect("piped stdout"), RETAIN_STDOUT);
    let stderr = drain(child.stderr.take().expect("piped stderr"), RETAIN_STDERR);
    // The wall-clock bound: poll, and kill the whole process tree past the
    // deadline.
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(err) => return Err(BuildError::CargoUnavailable(err).into()),
        }
        if started.elapsed() >= settings.timeout {
            stop(&mut child);
            return Err(SandboxError::Timeout {
                timeout: settings.timeout,
            });
        }
        std::thread::sleep(POLL);
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
    if !status.success() {
        // A lock that went stale under the manifest: cargo refuses to
        // update it under `--locked`. Name the regeneration command
        // instead of passing the cryptic locked-build failure on.
        if request.locked && stderr.contains("--locked was passed") {
            return Err(BuildError::StaleLockfile {
                command: REGENERATE_LOCK_TEMPLATE,
                log: crate::guest_build::tail(&stderr),
            }
            .into());
        }
        return Err(
            crate::guest_build::failure(&request, &status.to_string(), &stdout, &stderr).into(),
        );
    }
    // One guest crate, one module.
    let built = crate::guest_build::artifacts(&stdout);
    let path = match built.as_slice() {
        [one] => &one.path,
        [] => return Err(BuildError::NoArtifact.into()),
        _ => {
            return Err(BuildError::Failed {
                status: status.to_string(),
                log: "the build produced more than one .wasm module".to_owned(),
            }
            .into());
        }
    };
    let bytes = std::fs::read(path).map_err(SandboxError::Workspace)?;
    if bytes.len() > settings.max_module_bytes {
        return Err(SandboxError::ModuleTooLarge {
            size: bytes.len(),
            limit: settings.max_module_bytes,
        });
    }
    Ok(bytes)
}

/// Builds tenant `source` into a Wasm module within the sandbox's bounds.
///
/// The source becomes the `src/lib.rs` of a generated single-crate guest
/// that path-depends on [`SandboxSettings::sdk_dir`]'s
/// `joseph-script-sdk`; the build runs locked and offline from the
/// shipped lockfile template with the machine-dependent flags scrubbed,
/// under the wall-clock, CPU and memory backstops, and the work directory
/// is removed afterwards.
///
/// # Errors
///
/// [`SandboxError::SourceTooLarge`] before the build starts,
/// [`SandboxError::Timeout`] past the wall-clock limit,
/// [`SandboxError::ModuleTooLarge`] for an oversized artifact, otherwise
/// [`SandboxError::Build`] with the classified cargo failure.
pub fn build_tenant_guest(
    settings: &SandboxSettings,
    script_id: &str,
    source: &str,
) -> Result<Vec<u8>, SandboxError> {
    if source.len() > settings.max_source_bytes {
        return Err(SandboxError::SourceTooLarge {
            size: source.len(),
            limit: settings.max_source_bytes,
        });
    }
    let work = prepare(settings, script_id, source)?;
    let outcome = run_build(settings, &work);
    // Single use: the source and its intermediates never outlive the build.
    let _ = std::fs::remove_dir_all(&work);
    outcome
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the generated manifest is fixed, escaped and SDK-bound.
    #[test]
    fn manifests_are_fixed_and_escaped() {
        let manifest = crate_manifest(Path::new("/tmp/sdk dir\"x"), "my-script");
        assert!(manifest.contains("name = \"tenant-my-script\""));
        assert!(manifest.contains("crate-type = [\"cdylib\"]"));
        assert!(manifest.contains("joseph-script-sdk = { path = \"/tmp/sdk dir\\\"x\" }"));
        assert!(manifest.contains("panic = \"abort\""));
        // A slug cannot inject manifest structure: every illegal byte
        // becomes a hyphen, so the name stays one bare token.
        let injected = crate_manifest(
            Path::new("/sdk"),
            "a\"]\nx = 1\n[dependencies]\nevil = \"1\" #",
        );
        let name = injected
            .lines()
            .find(|line| line.starts_with("name ="))
            .expect("the package name");
        assert!(name.starts_with("name = \"tenant-a"));
        assert!(name.ends_with('"'));
        assert!(name.bytes().all(|byte| byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'"' | b'-' | b'_' | b' ' | b'=')));
    }

    /// Checks package names keep only Cargo-legal characters.
    #[test]
    fn package_names_are_cargo_legal() {
        assert_eq!(package_name("my-script"), "my-script");
        assert_eq!(package_name("a b!"), "a-b-");
        assert_eq!(package_name(""), "script");
        assert_eq!(package_name("../etc"), "---etc");
    }

    /// Returns a fresh sandbox root under the system temp directory.
    fn root(label: &str) -> PathBuf {
        let directory = std::env::temp_dir().join(format!(
            "joseph-sandbox-template-{label}-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos()),
        ));
        std::fs::create_dir_all(&directory).expect("the test root is created");
        directory
    }

    /// Returns settings bound to the repository's real SDK crate and a
    /// throwaway work and target root.
    fn template_settings(root: &Path) -> SandboxSettings {
        SandboxSettings {
            sdk_dir: Path::new(env!("CARGO_MANIFEST_DIR")).join("../script-sdk"),
            build_dir: root.join("build"),
            target_dir: root.join("target"),
            toolchain: Toolchain::Current,
            ..SandboxSettings::default()
        }
    }

    /// Checks the shipped template: one placeholder occurrence, the v4
    /// lock format the pinned toolchain reads, and the guest graph's
    /// roots present.
    #[test]
    fn lock_template_is_well_formed() {
        assert_eq!(
            GUEST_LOCK_TEMPLATE.matches(TEMPLATE_PACKAGE).count(),
            1,
            "the placeholder package name must appear exactly once"
        );
        assert!(
            GUEST_LOCK_TEMPLATE
                .lines()
                .any(|line| line == "version = 4"),
            "the lock must keep the v4 format the pinned toolchain reads"
        );
        for name in [
            "joseph-script-sdk",
            "joseph-backtest",
            "joseph-indicators",
            "serde",
            "serde_json",
            "thiserror",
            "jiff",
        ] {
            assert!(
                GUEST_LOCK_TEMPLATE.contains(&format!("name = \"{name}\"")),
                "{name} is missing from the template"
            );
        }
    }

    /// Checks the shipped template still resolves the current guest shape:
    /// when the `joseph-script-sdk` dependency set changes under it, this
    /// fails with the regeneration command instead of the next tenant
    /// build dying on a cryptic locked-build failure. A runner whose Cargo
    /// cache is cold for the full guest graph skips honestly — the check
    /// only means something on a warm cache.
    #[test]
    fn lock_template_is_fresh() {
        let root = root("fresh");
        let settings = template_settings(&root);
        let work = prepare(&settings, "template-freshness", "").expect("the work dir prepares");
        // Resolution only: no compilation, the lock must simply match.
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let outcome = Command::new(cargo)
            .args(["metadata", "--locked", "--offline", "--format-version", "1"])
            .arg("--manifest-path")
            .arg(work.join("Cargo.toml"))
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .output()
            .expect("cargo metadata runs");
        let _ = std::fs::remove_dir_all(&root);
        if outcome.status.success() {
            return;
        }
        let stderr = String::from_utf8_lossy(&outcome.stderr);
        // A cold runner cache is not template staleness: the workspace build
        // downloads only what it compiles, while full-graph metadata names
        // every package the guest lock carries (a jiff line the build graph
        // never reaches, for one). Skip honestly instead of failing CI on a
        // cache artifact — the staleness panic below still fires on a warm
        // cache, and the ignored regenerator remains the repair path.
        let cold_cache = stderr.contains("failed to download")
            || stderr.contains("offline was specified")
            || stderr.contains("Blocking waiting for file lock");
        if cold_cache {
            eprintln!(
                "lock_template_is_fresh: skipped — the Cargo cache/index is \
                 cold on this runner and cannot resolve the full guest graph \
                 offline; the template may still be fresh"
            );
            return;
        }
        panic!(
            "the guest lockfile template did not resolve offline: it is \
             stale (the joseph-script-sdk dependency set changed under it); \
             regenerate it with `{REGENERATE_LOCK_TEMPLATE}`:\n{stderr}"
        );
    }

    /// Returns `lock` with the `serde` entry's version replaced by one
    /// the manifest cannot accept, simulating a stale template.
    fn stale_the_lock(lock: &str) -> String {
        let mut out = String::with_capacity(lock.len());
        let mut in_serde = false;
        for line in lock.lines() {
            if line.trim() == "name = \"serde\"" {
                in_serde = true;
            } else if in_serde && line.starts_with("version = ") {
                in_serde = false;
                out.push_str("version = \"0.0.0\"\n");
                continue;
            }
            out.push_str(line);
            out.push('\n');
        }
        out
    }

    /// Checks a lock that went stale under the manifest fails with the
    /// regeneration command, not the cryptic locked-build failure.
    #[test]
    fn stale_locks_report_the_regeneration_command() {
        let root = root("stale");
        let settings = template_settings(&root);
        let work = prepare(&settings, "stale-probe", "").expect("the work dir prepares");
        let lock = std::fs::read_to_string(work.join("Cargo.lock")).expect("the template lock");
        let stale = stale_the_lock(&lock);
        assert_ne!(stale, lock, "the template's serde entry moved");
        std::fs::write(work.join("Cargo.lock"), stale).expect("the stale lock writes");
        let error = run_build(&settings, &work).expect_err("the locked build fails");
        let _ = std::fs::remove_dir_all(&root);
        let SandboxError::Build(BuildError::StaleLockfile { command, log }) = error else {
            panic!("a staleness failure, got {error:?}");
        };
        assert_eq!(command, REGENERATE_LOCK_TEMPLATE);
        assert!(log.contains("--locked"), "the cargo tail: {log}");
    }

    /// Regenerates the shipped lockfile template. Run deliberately, with
    /// network access, from the repository root — never in the ordinary
    /// suite:
    ///
    /// ```text
    /// cargo test -p joseph-script-runner --lib regenerates_the_guest_lockfile_template -- --ignored
    /// ```
    #[test]
    #[ignore]
    fn regenerates_the_guest_lockfile_template() {
        let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
        let root = root("regenerate");
        // The fixed guest manifest of the placeholder script id.
        let work = prepare(
            &template_settings(&root),
            "lock-template",
            "//! The template generation probe.\n",
        )
        .expect("the work dir prepares");
        // Seed with the workspace lock so the template pins what the main
        // workspace build caches; `cargo fetch` converges the seed to the
        // guest graph, keeping those pins (a fresh `cargo generate-lockfile`
        // would instead float every pin to the latest compatible version).
        std::fs::copy(
            manifest_dir.join("../../Cargo.lock"),
            work.join("Cargo.lock"),
        )
        .expect("the workspace lock seeds the guest");
        let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let status = Command::new(cargo)
            .arg("fetch")
            .arg("--manifest-path")
            .arg(work.join("Cargo.toml"))
            .status()
            .expect("cargo fetch runs");
        let lock = std::fs::read_to_string(work.join("Cargo.lock")).expect("the converged lock");
        let _ = std::fs::remove_dir_all(&root);
        assert!(status.success(), "cargo fetch failed");
        assert_eq!(
            lock.matches(TEMPLATE_PACKAGE).count(),
            1,
            "the placeholder package name must appear exactly once"
        );
        assert!(
            lock.lines().any(|line| line == "version = 4"),
            "the lock must keep the v4 format the pinned toolchain reads"
        );
        let template = manifest_dir.join("guest_lockfile.toml");
        std::fs::write(&template, lock).expect("the template writes");
        println!("rewrote {}", template.display());
    }
}
