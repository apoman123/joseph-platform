// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! End-to-end update of real packages from a local feed, run by the
//! desktop workflow on Linux (AppImage), macOS (`.dmg`) and Windows
//! (`.msi`):
//!
//! ```text
//! JOSEPH_DESKTOP_PACKAGE_OLD=<0.1.0 package> JOSEPH_DESKTOP_PACKAGE_NEW=<0.2.0 package> \
//!   [JOSEPH_DESKTOP_VERSION_OLD=0.1.0 JOSEPH_DESKTOP_VERSION_NEW=0.2.0] \
//!   cargo test -p joseph-terminal-desktop --test package_update -- --ignored
//! ```
//!
//! The old package is installed (an AppImage file, an app bundle in a
//! temporary Applications folder, or the MSI through `msiexec`). A manifest
//! for the new package, signed with a key generated here, is served by a
//! local feed. The test then runs the shell's own update code: verify and
//! offer, download and check the digest, stage, start the new version as a
//! supervised trial (its page must report the new version), put it in
//! place, start the installed app, roll back to the old version, put that
//! in place and start it again.
//!
//! On Windows the old MSI is kept in the updates folder first, as it would
//! be had the old version come through the updater; a version installed by
//! hand has no kept MSI to roll back to.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use common::{PageServer, TrialProbe, app_at_url, stop};
use joseph_terminal_desktop::update::install::{Installer, TrialOutcome, supervise_trial_process};
use joseph_terminal_desktop::update::package::{self, Activation, Installation};
use joseph_terminal_desktop::update::{
    self, Artifact, CheckOutcome, MANIFEST_SCHEMA_VERSION, PRODUCT, UpdateManifest, UpdatePolicy,
};
use sha2::{Digest as _, Sha256};

/// How long a cold start of the app may take on a CI runner.
const START: Duration = Duration::from_secs(180);

/// Returns the path in the environment variable `name`.
fn env_path(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os(name).unwrap_or_else(|| panic!("set {name}")))
}

/// Returns the environment variable `name`, or `default`.
fn env_or(name: &str, default: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| default.to_string())
}

/// Installs the `old` package under `dir` and returns the installation.
fn install_old(old: &Path, dir: &Path) -> Installation {
    if cfg!(target_os = "macos") {
        let apps = dir.join("Applications");
        std::fs::create_dir_all(&apps).expect("mkdir");
        let bundle = apps.join("Joseph Terminal.app");
        package::extract_dmg_app(old, &bundle).expect("copies the app out of the old image");
        Installation::MacApp(bundle)
    } else if cfg!(windows) {
        let log = dir.join("install-old.log");
        let status = Command::new("msiexec")
            .arg("/i")
            .arg(old)
            .args(["/qn", "/norestart", "/l*v"])
            .arg(&log)
            .status()
            .expect("runs msiexec");
        assert!(
            status.success(),
            "msiexec /i {old:?}: {status}; log {log:?}"
        );
        Installation::Msi
    } else {
        let file = dir.join("Joseph_Terminal.AppImage");
        std::fs::copy(old, &file).expect("copies the AppImage");
        Installation::AppImage(file)
    }
}

/// Returns the executable of the installed app.
fn installed_program(installation: &Installation) -> PathBuf {
    match installation {
        Installation::AppImage(file) => file.clone(),
        Installation::MacApp(bundle) => package::bundle_executable(bundle),
        Installation::Msi => {
            let root = PathBuf::from(
                std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into()),
            );
            root.join("Joseph Terminal")
                .join(format!("{}.exe", package::MAIN_BINARY))
        }
    }
}

/// Returns the installed version as the platform records it: the bundle's
/// `CFBundleShortVersionString` on macOS, the MSI's `DisplayVersion` on
/// Windows; `None` on Linux, whose AppImage carries no version outside.
fn recorded_version(installation: &Installation) -> Option<String> {
    let output = match installation {
        Installation::AppImage(_) => return None,
        Installation::MacApp(bundle) => Command::new("plutil")
            .args(["-extract", "CFBundleShortVersionString", "raw", "-o", "-"])
            .arg(bundle.join("Contents").join("Info.plist"))
            .output(),
        Installation::Msi => Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                "(Get-ItemProperty 'HKLM:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*', \
                 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\*' -ErrorAction SilentlyContinue | \
                 Where-Object DisplayName -eq 'Joseph Terminal').DisplayVersion",
            ])
            .output(),
    }
    .expect("reads the installed version");
    Some(String::from_utf8_lossy(&output.stdout).trim().to_string())
}

/// Puts `installed` in place and waits for an installer process to finish.
fn activate(
    installer: &Installer,
    installation: &Installation,
    installed: &update::install::Installed,
) {
    match package::activate(installer, installation, installed).expect("activates") {
        Activation::Done => {}
        Activation::Installing(mut child) => {
            let status = child.wait().expect("waits for the installer");
            assert!(
                matches!(status.code(), Some(0 | 3010)),
                "installer of {}: {status}",
                installed.version
            );
        }
    }
}

/// Checks that the installed app is `version`, by the platform's record
/// (and, for the AppImage, the file) and by starting it on the probe page.
fn check_installed(
    installation: &Installation,
    package: &Path,
    version: &str,
    server: &PageServer,
    dir: &Path,
    run: &str,
) {
    match recorded_version(installation) {
        Some(recorded) => assert_eq!(recorded, version, "recorded version"),
        None => {
            let Installation::AppImage(file) = installation else {
                unreachable!("only the AppImage has no record");
            };
            assert_eq!(
                std::fs::read(file).expect("reads"),
                std::fs::read(package).expect("reads"),
                "the AppImage file is {version}"
            );
        }
    }
    let program = installed_program(installation);
    let probe = TrialProbe::new(dir, run);
    let mut command = app_at_url(&program, &server.page_url(run));
    // Started like a trial so no single-instance lock is in the way.
    probe.apply(&mut command);
    let mut child = command.spawn().expect("starts the installed app");
    let report = server.wait_report(run, START);
    probe.wait_healthy(&mut child, START);
    stop(child);
    println!("{run} report: {report}");
    common::check_desktop_facts(&report, version);
}

/// Updates the installed old package to the new one through a signed local
/// feed, then rolls back.
#[test]
#[ignore = "needs two built packages: set JOSEPH_DESKTOP_PACKAGE_OLD and _NEW"]
fn installed_package_updates_from_a_local_feed_and_rolls_back() {
    let old = env_path("JOSEPH_DESKTOP_PACKAGE_OLD");
    let new = env_path("JOSEPH_DESKTOP_PACKAGE_NEW");
    let old_version = env_or("JOSEPH_DESKTOP_VERSION_OLD", "0.1.0");
    let new_version = env_or("JOSEPH_DESKTOP_VERSION_NEW", "0.2.0");
    let dir = tempfile::tempdir().expect("temp dir");
    let installer = Installer::new(dir.path().join("updates"));

    let installation = install_old(&old, dir.path());
    package::keep_running(&installer, &installation, &old_version).expect("keeps the old version");
    if installation == Installation::Msi {
        let kept = dir
            .path()
            .join("updates")
            .join("versions")
            .join(&old_version)
            .join(package::MSI_FILE);
        std::fs::copy(&old, kept).expect("keeps the old MSI");
    }

    // The feed: a manifest for the new package signed with a test key.
    let new_bytes = std::fs::read(&new).expect("reads the new package");
    let key = update::generate_signing_key();
    let target = update::current_target();
    let manifest = UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        product: PRODUCT.into(),
        channel: "stable".into(),
        version: new_version.clone(),
        released_at_ms: 2_000,
        notes: "End-to-end test release".into(),
        artifacts: vec![Artifact {
            target: target.clone(),
            // Artifact URLs must be https; the download below is pointed at
            // the local feed after the offer is checked.
            url: "https://updates.joseph.invalid/package".into(),
            sha256: Sha256::digest(&new_bytes)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            size: new_bytes.len() as u64,
        }],
    };
    let envelope = update::sign_manifest(&serde_json::to_vec(&manifest).expect("json"), &key);
    let envelope_json = serde_json::to_string(&envelope).expect("json");
    let served = new_bytes.clone();
    let server = PageServer::start(
        Router::new()
            .route("/feed.json", get(move || async move { envelope_json }))
            .route("/package", get(move || async move { served })),
    );

    // Check, consent and download, as `update_check` and `update_install`.
    let policy = UpdatePolicy {
        trusted_keys: vec![key.verifying_key()],
        channel: "stable".into(),
        current_version: semver::Version::parse(&old_version).expect("semver"),
        target,
        last_seen_released_at_ms: None,
        skipped_versions: vec![],
    };
    let client = reqwest::Client::new();
    let bytes = server.runtime.block_on(async {
        let fetched = update::fetch_envelope(&client, &format!("{}/feed.json", server.base))
            .await
            .expect("fetches the feed");
        let CheckOutcome::Available(mut offer) = policy.evaluate(&fetched).expect("verifies")
        else {
            panic!("expected an offer of {new_version}");
        };
        assert_eq!(offer.version, new_version);
        offer.artifact.url = format!("{}/package", server.base);
        update::download_artifact(&client, &offer.accept())
            .await
            .expect("downloads and verifies")
    });

    // Stage and start the new version as a supervised trial.
    let program = package::stage(&installer, &installation, &new_version, &bytes).expect("stages");
    let trial = app_at_url(&program, &server.page_url("trial"));
    let (outcome, process) =
        supervise_trial_process(&installer, &new_version, trial, START).expect("supervises");
    assert_eq!(outcome, TrialOutcome::Healthy);
    let report = server.wait_report("trial", START);
    stop(process.expect("the trial keeps running"));
    println!("trial report: {report}");
    common::check_desktop_facts(&report, &new_version);

    // Put the committed version in place and start it.
    let state = installer.state().expect("state");
    assert_eq!(
        state.previous.as_ref().map(|p| p.version.as_str()),
        Some(old_version.as_str())
    );
    let committed = state.current.expect("committed");
    assert_eq!(committed.version, new_version);
    activate(&installer, &installation, &committed);
    check_installed(
        &installation,
        &new,
        &new_version,
        &server,
        dir.path(),
        "installed-new",
    );

    // Roll back to the kept old version and start it.
    installer.roll_back().expect("rolls back");
    let state = installer.state().expect("state");
    let previous = state.current.expect("current after rollback");
    assert_eq!(previous.version, old_version);
    assert!(state.failed.contains(&new_version));
    activate(&installer, &installation, &previous);
    check_installed(
        &installation,
        &old,
        &old_version,
        &server,
        dir.path(),
        "rolled-back",
    );
}
