// SPDX-License-Identifier: MIT
//! Builds guest crates into Wasm modules with a pinned toolchain.
//!
//! The build runs `cargo build --target wasm32-unknown-unknown --release`,
//! by default `--locked --offline` so it uses only the lockfile and
//! dependencies already present (vendored or in the Cargo cache) and never
//! reaches the network. Flags that would make the output depend on the
//! machine (`RUSTFLAGS` and friends, a global target directory or build
//! target) are removed from the environment.

use serde::Deserialize;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Target triple of guest modules.
pub const GUEST_TARGET: &str = "wasm32-unknown-unknown";

/// Toolchain that builds guest modules by default: the workspace MSRV that
/// CI pins.
pub const PINNED_TOOLCHAIN: &str = "1.88.0";

/// Environment variables that could change the build or its output.
const SCRUBBED_ENV: [&str; 8] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_RUSTFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_TARGET_DIR",
    "CARGO_BUILD_TARGET_DIR",
    "CARGO_TARGET_WASM32_UNKNOWN_UNKNOWN_RUSTFLAGS",
    "RUSTDOCFLAGS",
];

/// Most bytes of compiler output kept in a [`BuildError::Failed`].
const MAX_LOG_BYTES: usize = 8_000;

/// Which Rust toolchain builds the guest.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Toolchain {
    /// A rustup toolchain, such as `1.88.0`, run as `cargo +<name>`.
    Pinned(String),
    /// The toolchain running the caller: `$CARGO` and its sibling `rustc`
    /// inside a Cargo build or test, otherwise `cargo` on `PATH`.
    Current,
}

/// A request to build one guest crate or workspace.
#[derive(Clone, Debug)]
pub struct GuestBuild {
    /// `Cargo.toml` of the guest crate or guest workspace.
    pub manifest_path: PathBuf,
    /// Packages to build; empty builds the whole guest workspace.
    pub packages: Vec<String>,
    /// Toolchain to build with.
    pub toolchain: Toolchain,
    /// Directory for build outputs.
    pub target_dir: PathBuf,
    /// Whether to forbid network access (`--offline`).
    pub offline: bool,
    /// Whether the lockfile must already be complete (`--locked`).
    pub locked: bool,
}

impl GuestBuild {
    /// Returns an offline, locked build of `manifest_path` into `target_dir`
    /// with [`PINNED_TOOLCHAIN`].
    pub fn new(manifest_path: impl Into<PathBuf>, target_dir: impl Into<PathBuf>) -> Self {
        Self {
            manifest_path: manifest_path.into(),
            packages: Vec::new(),
            toolchain: Toolchain::Pinned(PINNED_TOOLCHAIN.to_owned()),
            target_dir: target_dir.into(),
            offline: true,
            locked: true,
        }
    }

    /// Returns this build restricted to `package`, added to any others.
    pub fn package(mut self, package: impl Into<String>) -> Self {
        self.packages.push(package.into());
        self
    }

    /// Returns this build with `toolchain`.
    pub fn toolchain(mut self, toolchain: Toolchain) -> Self {
        self.toolchain = toolchain;
        self
    }

    /// Returns this build with network access allowed when `offline` is
    /// false.
    pub fn offline(mut self, offline: bool) -> Self {
        self.offline = offline;
        self
    }

    /// Returns the command that runs this build.
    pub fn command(&self) -> Command {
        let mut command;
        match &self.toolchain {
            Toolchain::Pinned(name) => {
                command = Command::new("cargo");
                command.arg(format!("+{name}"));
                command.env_remove("RUSTUP_TOOLCHAIN");
                command.env_remove("RUSTC");
            }
            Toolchain::Current => {
                let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
                command = Command::new(&cargo);
                if let Some(rustc) = sibling_rustc(Path::new(&cargo)) {
                    command.env("RUSTC", rustc);
                }
            }
        }
        command
            .arg("build")
            .arg("--release")
            .arg("--target")
            .arg(GUEST_TARGET)
            .arg("--message-format=json-render-diagnostics")
            .arg("--manifest-path")
            .arg(&self.manifest_path)
            .arg("--target-dir")
            .arg(&self.target_dir);
        if self.packages.is_empty() {
            command.arg("--workspace");
        }
        for package in &self.packages {
            command.arg("--package").arg(package);
        }
        if self.offline {
            command.arg("--offline");
        }
        if self.locked {
            command.arg("--locked");
        }
        for name in SCRUBBED_ENV {
            command.env_remove(name);
        }
        command
    }
}

/// Returns the `rustc` next to the `cargo` binary at `cargo`, if present.
fn sibling_rustc(cargo: &Path) -> Option<PathBuf> {
    let directory = cargo
        .parent()
        .filter(|directory| !directory.as_os_str().is_empty())?;
    let rustc = directory.join(format!("rustc{}", std::env::consts::EXE_SUFFIX));
    rustc.is_file().then_some(rustc)
}

/// One built guest module.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GuestArtifact {
    /// Library target name, such as `guest_indicator_ema`.
    pub name: String,
    /// Path of the `.wasm` file.
    pub path: PathBuf,
}

/// Why a guest build failed.
#[derive(Debug, thiserror::Error)]
pub enum BuildError {
    /// Cargo could not be started.
    #[error("could not start cargo: {0}; install Rust with rustup")]
    CargoUnavailable(#[source] std::io::Error),
    /// The toolchain is not installed.
    #[error(
        "toolchain `{toolchain}` is not installed; run `rustup toolchain install {toolchain} --target {GUEST_TARGET}`"
    )]
    ToolchainMissing {
        /// The missing toolchain.
        toolchain: String,
    },
    /// The toolchain lacks the Wasm standard library.
    #[error(
        "the {GUEST_TARGET} target is not installed; run `rustup target add {GUEST_TARGET}{toolchain}`"
    )]
    TargetMissing {
        /// ` --toolchain <name>` for a pinned toolchain, else empty.
        toolchain: String,
    },
    /// An offline build lacks a dependency.
    #[error(
        "the offline build lacks a dependency; vendor the guest's dependencies or run `cargo fetch` for its lockfile first:\n{log}"
    )]
    DependenciesMissing {
        /// Tail of the compiler output.
        log: String,
    },
    /// The shipped guest lockfile template is stale: the dependency set
    /// changed under it, so `--locked` refused the build.
    #[error(
        "the guest lockfile template is stale: the joseph-script-sdk dependency set \
         changed under it, so `--locked` refused the build\nregenerate it with \
         `{command}` (the procedure: the script-runner sandbox module docs)\n\
         cargo said:\n{log}"
    )]
    StaleLockfile {
        /// The regeneration command, quoted from the sandbox module.
        command: &'static str,
        /// Tail of the cargo output.
        log: String,
    },
    /// Compilation failed.
    #[error("the guest failed to build (exit status {status}):\n{log}")]
    Failed {
        /// Exit status of cargo.
        status: String,
        /// Tail of the compiler output.
        log: String,
    },
    /// The build succeeded without producing a module.
    #[error("the build produced no .wasm module; guest crates need `crate-type = [\"cdylib\"]`")]
    NoArtifact,
}

/// One line of Cargo's JSON message stream.
#[derive(Deserialize)]
struct Message {
    /// Message kind, such as `compiler-artifact`.
    reason: String,
    /// The built target, for artifacts.
    #[serde(default)]
    target: Option<Target>,
    /// Output files, for artifacts.
    #[serde(default)]
    filenames: Vec<PathBuf>,
}

/// The target of a Cargo artifact message.
#[derive(Deserialize)]
struct Target {
    /// Target name.
    name: String,
    /// Crate types, such as `cdylib`.
    #[serde(default)]
    crate_types: Vec<String>,
}

/// Returns at most the last [`MAX_LOG_BYTES`] of `log`.
pub(crate) fn tail(log: &str) -> String {
    let start = log.len().saturating_sub(MAX_LOG_BYTES);
    let start = (start..=log.len())
        .find(|index| log.is_char_boundary(*index))
        .unwrap_or(0);
    log[start..].trim().to_owned()
}

/// Returns the `.wasm` modules listed in Cargo's JSON message `stdout`.
pub(crate) fn artifacts(stdout: &str) -> Vec<GuestArtifact> {
    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Message>(line).ok())
        .filter(|message| message.reason == "compiler-artifact")
        .filter_map(|message| {
            let target = message.target?;
            if !target.crate_types.iter().any(|kind| kind == "cdylib") {
                return None;
            }
            let path = message.filenames.into_iter().find(|path| {
                path.extension()
                    .is_some_and(|extension| extension == "wasm")
            })?;
            Some(GuestArtifact {
                name: target.name,
                path,
            })
        })
        .collect()
}

/// Classifies a failed guest build: which setup problem the toolchain
/// reports, else the compiler log's tail. Shared by [`build_guests`] and
/// the tenant build sandbox.
pub(crate) fn failure(
    request: &GuestBuild,
    status: &str,
    stdout: &str,
    stderr: &str,
) -> BuildError {
    let toolchain = match &request.toolchain {
        Toolchain::Pinned(name) => name.clone(),
        Toolchain::Current => String::new(),
    };
    if stderr.contains("is not installed") && stderr.contains("toolchain") && !toolchain.is_empty()
    {
        return BuildError::ToolchainMissing { toolchain };
    }
    if stderr.contains("may not be installed") || stderr.contains("can't find crate for `std`") {
        let toolchain = if toolchain.is_empty() {
            String::new()
        } else {
            format!(" --toolchain {toolchain}")
        };
        return BuildError::TargetMissing { toolchain };
    }
    let log = tail(&format!("{stderr}\n{}", diagnostics(stdout)));
    if request.offline && (stderr.contains("--offline") || stderr.contains("offline mode")) {
        return BuildError::DependenciesMissing { log };
    }
    BuildError::Failed {
        status: status.to_owned(),
        log,
    }
}

/// Builds `request` and returns its Wasm modules.
pub fn build_guests(request: &GuestBuild) -> Result<Vec<GuestArtifact>, BuildError> {
    let output = request
        .command()
        .output()
        .map_err(BuildError::CargoUnavailable)?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    if !output.status.success() {
        return Err(failure(
            request,
            &output.status.to_string(),
            &stdout,
            &stderr,
        ));
    }
    let built = artifacts(&stdout);
    if built.is_empty() {
        return Err(BuildError::NoArtifact);
    }
    Ok(built)
}

/// Returns the rendered compiler diagnostics in Cargo's JSON `stdout`.
fn diagnostics(stdout: &str) -> String {
    /// A compiler message carrying rendered text.
    #[derive(Deserialize)]
    struct Diagnostic {
        /// The compiler message.
        message: Option<Rendered>,
    }

    /// Rendered text of a compiler message.
    #[derive(Deserialize)]
    struct Rendered {
        /// Human-readable diagnostic.
        rendered: Option<String>,
    }

    stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Diagnostic>(line).ok())
        .filter_map(|diagnostic| diagnostic.message?.rendered)
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the pinned, offline and locked command line and that machine
    /// flags are scrubbed.
    #[test]
    fn builds_are_pinned_offline_and_locked() {
        let command = GuestBuild::new("guests/Cargo.toml", "target/guests")
            .package("guest-a")
            .command();
        let arguments: Vec<_> = command
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert_eq!(arguments[0], format!("+{PINNED_TOOLCHAIN}"));
        for expected in [
            "--release",
            GUEST_TARGET,
            "--offline",
            "--locked",
            "guest-a",
        ] {
            assert!(
                arguments.iter().any(|argument| argument == expected),
                "{expected}"
            );
        }
        assert!(!arguments.iter().any(|argument| argument == "--workspace"));
        let removed: Vec<_> = command
            .get_envs()
            .filter(|(_, value)| value.is_none())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        assert!(removed.iter().any(|name| name == "RUSTFLAGS"));
        let online = GuestBuild::new("Cargo.toml", "t")
            .offline(false)
            .toolchain(Toolchain::Current)
            .command();
        let arguments: Vec<_> = online
            .get_args()
            .map(|argument| argument.to_string_lossy().into_owned())
            .collect();
        assert!(arguments.iter().any(|argument| argument == "--workspace"));
        assert!(!arguments.iter().any(|argument| argument == "--offline"));
    }

    /// Checks that only cdylib `.wasm` files are reported as artifacts.
    #[test]
    fn artifacts_come_from_cdylib_messages() {
        let stdout = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"dep","crate_types":["lib"]},"filenames":["/t/libdep.rlib"]}"#,
            "\n",
            r#"{"reason":"compiler-artifact","target":{"name":"guest","crate_types":["cdylib"]},"filenames":["/t/guest.wasm"]}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        assert_eq!(
            artifacts(stdout),
            vec![GuestArtifact {
                name: "guest".into(),
                path: PathBuf::from("/t/guest.wasm"),
            }]
        );
        assert_eq!(tail("short"), "short");
    }
}
