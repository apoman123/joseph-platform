// SPDX-License-Identifier: MIT
//! Staged installs with a supervised trial start and rollback.
//!
//! Verified update payloads are kept side by side under the updates
//! directory, one folder per version:
//!
//! ```text
//! <data dir>/updates/
//!   state.json             current, previous, trial and failed versions
//!   versions/0.1.0/<file>  the payload that is running now
//!   versions/0.2.0/<file>  the staged update
//! ```
//!
//! [`Installer::stage`] writes a verified payload and marks it as the
//! *trial* version; the current version is untouched. The running app then
//! starts the trial with [`supervise_trial`]: it launches the new payload
//! with a one-time token in its environment and waits for it to report a
//! healthy start ([`report_trial_healthy`], called by the new version once
//! its window and UI have loaded). If the new version exits, crashes or does
//! not report within the deadline, it is stopped, the trial is recorded as
//! failed (and never offered again) and the old version keeps running: that
//! is the rollback on a failed start. On success the trial becomes current,
//! the old current becomes previous, and older folders are pruned.
//!
//! A version that later fails to start on its own can be reverted with
//! [`Installer::roll_back`], which makes previous current again. Moving the
//! committed payload into place for the OS (replacing the AppImage file on
//! Linux or the app bundle on macOS, running the MSI on Windows) is in
//! [`super::package`].

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// The environment variable that carries the trial token to the new version.
pub const TRIAL_TOKEN_ENV: &str = "JOSEPH_DESKTOP_TRIAL_TOKEN";

/// The environment variable naming the file the new version writes the
/// token to once it has started healthily.
pub const TRIAL_REPORT_ENV: &str = "JOSEPH_DESKTOP_TRIAL_REPORT";

/// Why an install step failed.
#[derive(Debug, Error)]
pub enum InstallError {
    /// Reports a file system failure.
    #[error("update storage failed: {0}")]
    Io(#[from] io::Error),
    /// Reports an unreadable state file.
    #[error("the update state file is corrupt: {0}")]
    State(String),
    /// Reports a version or file name that could escape the updates folder.
    #[error("`{0}` is not a safe version or file name")]
    UnsafeName(String),
    /// Reports an operation that needs a trial when none is staged, or a
    /// trial that does not match.
    #[error("no trial of version `{0}` is staged")]
    NoTrial(String),
    /// Reports a rollback with no previous version kept.
    #[error("there is no previous version to roll back to")]
    NoPrevious,
}

/// The persisted install state.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstallState {
    /// Holds the version in use and its payload file name.
    pub current: Option<Installed>,
    /// Holds the version used before `current`, kept for rollback.
    pub previous: Option<Installed>,
    /// Holds the staged version awaiting a healthy trial start.
    pub trial: Option<Installed>,
    /// Holds versions whose trial failed or that were rolled back.
    #[serde(default)]
    pub failed: Vec<String>,
}

/// One version's payload in the updates folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Installed {
    /// Holds the version.
    pub version: String,
    /// Holds the payload's file name inside `versions/<version>/`.
    pub file: String,
}

/// Manages the updates folder.
#[derive(Clone, Debug)]
pub struct Installer {
    /// Holds the updates folder.
    root: PathBuf,
}

/// Checks that `name` is a single plain path component.
fn safe_component(name: &str) -> Result<&str, InstallError> {
    let ok = !name.is_empty()
        && name.len() <= 128
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'));
    if ok {
        Ok(name)
    } else {
        Err(InstallError::UnsafeName(name.to_string()))
    }
}

/// Writes `bytes` to `path` through a temporary file and a rename, so a
/// crash never leaves a half-written file behind.
fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension("partial");
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

impl Installer {
    /// Returns an installer over the updates folder `root` (created on
    /// first write).
    pub fn new(root: impl Into<PathBuf>) -> Installer {
        Installer { root: root.into() }
    }

    /// Returns the state file path.
    fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    /// Returns the folder of `version`.
    fn version_dir(&self, version: &str) -> Result<PathBuf, InstallError> {
        Ok(self.root.join("versions").join(safe_component(version)?))
    }

    /// Returns the payload path of `installed`.
    ///
    /// # Errors
    ///
    /// Returns [`InstallError::UnsafeName`] for names that are not plain
    /// path components.
    pub fn payload_path(&self, installed: &Installed) -> Result<PathBuf, InstallError> {
        Ok(self
            .version_dir(&installed.version)?
            .join(safe_component(&installed.file)?))
    }

    /// Reads the state; a missing file is the empty state.
    ///
    /// # Errors
    ///
    /// Returns [`InstallError::Io`] or [`InstallError::State`].
    pub fn state(&self) -> Result<InstallState, InstallError> {
        match fs::read(self.state_path()) {
            Ok(bytes) => {
                serde_json::from_slice(&bytes).map_err(|e| InstallError::State(e.to_string()))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(InstallState::default()),
            Err(e) => Err(e.into()),
        }
    }

    /// Writes `state`.
    fn save(&self, state: &InstallState) -> Result<(), InstallError> {
        fs::create_dir_all(&self.root)?;
        let bytes =
            serde_json::to_vec_pretty(state).map_err(|e| InstallError::State(e.to_string()))?;
        write_atomic(&self.state_path(), &bytes)?;
        Ok(())
    }

    /// Records the running build as `version` with payload `file` when the
    /// state has no current version yet (first run after a fresh install).
    ///
    /// # Errors
    ///
    /// Returns an [`InstallError`] when the state cannot be read or written.
    pub fn adopt_running(&self, version: &str, file: &str) -> Result<(), InstallError> {
        let mut state = self.state()?;
        if state.current.is_none() {
            state.current = Some(Installed {
                version: safe_component(version)?.to_string(),
                file: safe_component(file)?.to_string(),
            });
            self.save(&state)?;
        }
        Ok(())
    }

    /// Writes the verified `payload` of `version` as `file` and makes it the
    /// trial version, replacing any earlier trial. Returns the payload path.
    /// Callers pass only bytes checked with [`super::verify_artifact`].
    ///
    /// # Errors
    ///
    /// Returns an [`InstallError`] for unsafe names or storage failures.
    pub fn stage(
        &self,
        version: &str,
        file: &str,
        payload: &[u8],
    ) -> Result<PathBuf, InstallError> {
        self.stage_with(version, file, |path| {
            write_atomic(path, payload)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
            }
            Ok(())
        })
    }

    /// Creates the folder of `version`, lets `fill` write the payload `file`
    /// (a file or a folder, such as a macOS app bundle) at the path it is
    /// given, and makes `version` the trial, replacing any earlier trial.
    /// Returns the payload path. A failed `fill` stages nothing.
    ///
    /// # Errors
    ///
    /// Returns an [`InstallError`] for unsafe names, storage failures or the
    /// error of `fill`.
    pub fn stage_with(
        &self,
        version: &str,
        file: &str,
        fill: impl FnOnce(&Path) -> io::Result<()>,
    ) -> Result<PathBuf, InstallError> {
        let installed = Installed {
            version: safe_component(version)?.to_string(),
            file: safe_component(file)?.to_string(),
        };
        let dir = self.version_dir(version)?;
        fs::create_dir_all(&dir)?;
        let path = self.payload_path(&installed)?;
        if let Err(error) = fill(&path) {
            // A version that is not current, previous or trial is unused.
            let state = self.state()?;
            if ![&state.current, &state.previous, &state.trial]
                .into_iter()
                .flatten()
                .any(|i| i.version == installed.version)
            {
                let _ = fs::remove_dir_all(&dir);
            }
            return Err(error.into());
        }
        let mut state = self.state()?;
        state.trial = Some(installed);
        self.save(&state)?;
        Ok(path)
    }

    /// Makes the trial of `version` current after a healthy start, keeps the
    /// old current as previous and deletes older version folders.
    ///
    /// # Errors
    ///
    /// Returns [`InstallError::NoTrial`] when `version` is not the trial.
    pub fn commit_trial(&self, version: &str) -> Result<InstallState, InstallError> {
        let mut state = self.state()?;
        let trial = state
            .trial
            .take()
            .filter(|t| t.version == version)
            .ok_or_else(|| InstallError::NoTrial(version.to_string()))?;
        state.previous = state.current.take();
        state.current = Some(trial);
        self.save(&state)?;
        self.prune(&state)?;
        Ok(state)
    }

    /// Records that the trial of `version` failed: it is removed, listed as
    /// failed so it is not offered again, and current stays as it was.
    ///
    /// # Errors
    ///
    /// Returns [`InstallError::NoTrial`] when `version` is not the trial.
    pub fn fail_trial(&self, version: &str) -> Result<InstallState, InstallError> {
        let mut state = self.state()?;
        if state.trial.as_ref().is_none_or(|t| t.version != version) {
            return Err(InstallError::NoTrial(version.to_string()));
        }
        state.trial = None;
        if !state.failed.iter().any(|v| v == version) {
            state.failed.push(version.to_string());
        }
        self.save(&state)?;
        self.prune(&state)?;
        Ok(state)
    }

    /// Makes the previous version current again and records the abandoned
    /// one as failed. Returns the payload path to start.
    ///
    /// # Errors
    ///
    /// Returns [`InstallError::NoPrevious`] when no previous version is kept.
    pub fn roll_back(&self) -> Result<PathBuf, InstallError> {
        let mut state = self.state()?;
        let previous = state.previous.take().ok_or(InstallError::NoPrevious)?;
        if let Some(abandoned) = state.current.take()
            && !state.failed.contains(&abandoned.version)
        {
            state.failed.push(abandoned.version);
        }
        let path = self.payload_path(&previous)?;
        state.current = Some(previous);
        self.save(&state)?;
        Ok(path)
    }

    /// Deletes version folders that `state` no longer references. Pruning
    /// is best effort: a folder still in use (Windows keeps a running
    /// executable's file locked) is deleted by a later prune.
    fn prune(&self, state: &InstallState) -> Result<(), InstallError> {
        let keep: Vec<&str> = [&state.current, &state.previous, &state.trial]
            .into_iter()
            .flatten()
            .map(|i| i.version.as_str())
            .collect();
        let versions = self.root.join("versions");
        let entries = match fs::read_dir(&versions) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries.flatten() {
            let name = entry.file_name();
            if !keep.iter().any(|k| name.to_str() == Some(k)) {
                let _ = fs::remove_dir_all(entry.path());
            }
        }
        Ok(())
    }
}

/// How a supervised trial start ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrialOutcome {
    /// Reports a healthy start; the trial was committed.
    Healthy,
    /// Reports that the new version exited before reporting, with its exit
    /// code if any; the trial was recorded as failed.
    Exited(Option<i32>),
    /// Reports that the new version did not report in time and was stopped;
    /// the trial was recorded as failed.
    TimedOut,
}

/// Returns a fresh random hex token for one trial.
fn trial_token() -> String {
    let mut bytes = [0u8; 16];
    rand_core::RngCore::fill_bytes(&mut rand_core::OsRng, &mut bytes);
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Stops `child` and reaps it.
fn stop(child: &mut Child) {
    // The child may already have exited; both calls are best effort.
    let _ = child.kill();
    let _ = child.wait();
}

/// Starts `command`, whose program was just written by [`Installer::stage`].
///
/// A process forked by another thread while the payload was still open for
/// writing keeps that descriptor until it calls `exec`, and Linux refuses to
/// run a file that is open for writing (`ETXTBSY`). The window is short, so a
/// few brief retries are enough.
fn spawn_fresh_payload(command: &mut Command) -> io::Result<Child> {
    let mut delay = Duration::from_millis(10);
    for _ in 0..6 {
        match command.spawn() {
            Err(err) if err.kind() == io::ErrorKind::ExecutableFileBusy => {
                std::thread::sleep(delay);
                delay *= 2;
            }
            spawned => return spawned,
        }
    }
    command.spawn()
}

/// Starts the staged trial of `version` with `command` (the new payload and
/// its arguments) and waits up to `deadline` for it to report a healthy
/// start. Commits the trial on success; otherwise stops the process and
/// records the trial as failed, leaving the current version in place. On
/// success the new process keeps running and the caller exits.
///
/// # Errors
///
/// Returns an [`InstallError`] when the process cannot be started or the
/// state cannot be updated.
pub fn supervise_trial(
    installer: &Installer,
    version: &str,
    command: Command,
    deadline: Duration,
) -> Result<TrialOutcome, InstallError> {
    // Dropping the handle leaves a healthy new version running.
    supervise_trial_process(installer, version, command, deadline).map(|(outcome, _)| outcome)
}

/// Does what [`supervise_trial`] does and also returns the new version's
/// process when its start was healthy, for callers (tests) that stop it.
///
/// # Errors
///
/// Returns an [`InstallError`] when the process cannot be started or the
/// state cannot be updated.
pub fn supervise_trial_process(
    installer: &Installer,
    version: &str,
    mut command: Command,
    deadline: Duration,
) -> Result<(TrialOutcome, Option<Child>), InstallError> {
    let state = installer.state()?;
    if state.trial.as_ref().is_none_or(|t| t.version != version) {
        return Err(InstallError::NoTrial(version.to_string()));
    }
    let token = trial_token();
    let report = installer.root.join(format!("trial-{token}.report"));
    command
        .env(TRIAL_TOKEN_ENV, &token)
        .env(TRIAL_REPORT_ENV, &report);
    let mut child = spawn_fresh_payload(&mut command)?;
    let started = Instant::now();
    let outcome = loop {
        if fs::read_to_string(&report).is_ok_and(|text| text.trim() == token) {
            break TrialOutcome::Healthy;
        }
        if let Some(status) = child.try_wait()? {
            // A report written just before exiting still counts as a start,
            // but an exited process cannot be the running app.
            break TrialOutcome::Exited(status.code());
        }
        if started.elapsed() >= deadline {
            stop(&mut child);
            break TrialOutcome::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    // The report file has served its purpose either way.
    let _ = fs::remove_file(&report);
    match outcome {
        TrialOutcome::Healthy => {
            installer.commit_trial(version)?;
            Ok((outcome, Some(child)))
        }
        TrialOutcome::Exited(_) | TrialOutcome::TimedOut => {
            installer.fail_trial(version)?;
            Ok((outcome, None))
        }
    }
}

/// Reports a healthy start to the supervising old version, when this
/// process was started as a trial. Call it once the window and the UI have
/// loaded. Returns whether this process was a trial.
///
/// # Errors
///
/// Returns an [`io::Error`] when the report file cannot be written.
pub fn report_trial_healthy() -> io::Result<bool> {
    let (Some(token), Some(path)) = (
        std::env::var_os(TRIAL_TOKEN_ENV),
        std::env::var_os(TRIAL_REPORT_ENV),
    ) else {
        return Ok(false);
    };
    fs::write(path, token.to_string_lossy().as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks stage, commit, prune and rollback on a temporary folder.
    #[test]
    fn stage_commit_and_roll_back() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installer = Installer::new(dir.path());
        installer
            .adopt_running("0.1.0", "joseph.bin")
            .expect("adopts");
        fs::create_dir_all(dir.path().join("versions/0.1.0")).expect("mkdir");
        fs::write(dir.path().join("versions/0.1.0/joseph.bin"), b"v1").expect("write");
        installer
            .stage("0.2.0", "joseph.bin", b"v2")
            .expect("stages");
        let state = installer.commit_trial("0.2.0").expect("commits");
        assert_eq!(
            state.current.as_ref().map(|c| c.version.as_str()),
            Some("0.2.0")
        );
        assert_eq!(
            state.previous.as_ref().map(|c| c.version.as_str()),
            Some("0.1.0")
        );
        installer
            .stage("0.3.0", "joseph.bin", b"v3")
            .expect("stages");
        installer.commit_trial("0.3.0").expect("commits");
        assert!(!dir.path().join("versions/0.1.0").exists(), "pruned");
        let path = installer.roll_back().expect("rolls back");
        assert_eq!(fs::read(path).expect("reads"), b"v2");
        let state = installer.state().expect("reads");
        assert_eq!(state.current.map(|c| c.version), Some("0.2.0".to_string()));
        assert_eq!(state.failed, vec!["0.3.0".to_string()]);
        assert!(matches!(
            installer.roll_back(),
            Err(InstallError::NoPrevious)
        ));
    }

    /// Checks that names that could leave the folder are refused.
    #[test]
    fn refuses_unsafe_names() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installer = Installer::new(dir.path());
        for bad in ["../x", "..", "a/b", "", "a\\b"] {
            assert!(matches!(
                installer.stage(bad, "f", b""),
                Err(InstallError::UnsafeName(_))
            ));
            assert!(matches!(
                installer.stage("1.0.0", bad, b""),
                Err(InstallError::UnsafeName(_))
            ));
        }
    }

    /// Checks that committing or failing a version that is not the trial
    /// is refused, and that a failed trial leaves current unchanged.
    #[test]
    fn trial_must_match() {
        let dir = tempfile::tempdir().expect("temp dir");
        let installer = Installer::new(dir.path());
        installer
            .adopt_running("0.1.0", "joseph.bin")
            .expect("adopts");
        assert!(matches!(
            installer.commit_trial("0.2.0"),
            Err(InstallError::NoTrial(_))
        ));
        installer
            .stage("0.2.0", "joseph.bin", b"v2")
            .expect("stages");
        let state = installer.fail_trial("0.2.0").expect("fails");
        assert_eq!(state.current.map(|c| c.version), Some("0.1.0".to_string()));
        assert_eq!(state.failed, vec!["0.2.0".to_string()]);
        assert!(!dir.path().join("versions/0.2.0").exists());
    }
}
