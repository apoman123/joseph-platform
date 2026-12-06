// SPDX-License-Identifier: MIT
//! Supervised trial starts with fake "new version" binaries, and the update
//! flow from a local feed: signed manifest, consent, download, stage, trial
//! and rollback.
//!
//! The fake new version is a copy of this test binary that runs only the
//! ignored [`fake_version`] test, which behaves as [`FAKE_ENV`] says:
//! reports a healthy start, crashes or hangs. A real executable works the
//! same way on Linux, macOS and Windows.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use ed25519_dalek::SigningKey;
use joseph_terminal_desktop::update::install::{
    Installer, TrialOutcome, report_trial_healthy, supervise_trial, supervise_trial_process,
};
use joseph_terminal_desktop::update::{
    self, Artifact, CheckOutcome, MANIFEST_SCHEMA_VERSION, PRODUCT, UpdateError, UpdateManifest,
    UpdatePolicy,
};
use sha2::{Digest as _, Sha256};

/// Selects what the fake new version does: `healthy`, `crash` or `hang`.
const FAKE_ENV: &str = "JOSEPH_TEST_FAKE_VERSION";

/// The payload file name of the fake: an executable on every platform.
const PAYLOAD: &str = if cfg!(windows) {
    "joseph.exe"
} else {
    "joseph"
};

/// Runs as the fake new version when a test starts a copy of this binary
/// with [`FAKE_ENV`] set; does nothing when run by hand.
#[test]
#[ignore = "runs only as the fake new version the trial tests start"]
fn fake_version() {
    match std::env::var(FAKE_ENV).as_deref() {
        Ok("healthy") => {
            assert!(report_trial_healthy().expect("reports"), "not a trial");
            // Keep running as the new app until the test stops it.
            std::thread::sleep(Duration::from_secs(30));
        }
        Ok("crash") => std::process::exit(3),
        Ok("hang") => std::thread::sleep(Duration::from_secs(30)),
        _ => {}
    }
}

/// Returns this test binary, the fake new version's bytes.
fn fake_payload() -> Vec<u8> {
    fs::read(std::env::current_exe().expect("test binary")).expect("reads the test binary")
}

/// Returns the command that starts the staged fake at `path` as `mode`.
fn fake_command(path: &Path, mode: &str) -> Command {
    let mut command = Command::new(path);
    command
        .args(["fake_version", "--exact", "--ignored", "--test-threads=1"])
        .env(FAKE_ENV, mode)
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// Stops the healthy fake `process`, as the old version would exit.
fn stop_fake(process: Option<Child>) {
    let mut process = process.expect("a healthy trial keeps running");
    // It may have exited already; both calls are best effort.
    let _ = process.kill();
    let _ = process.wait();
}

/// Returns an installer in `dir` running 0.1.0 with the fake staged as 0.2.0.
fn staged(dir: &Path) -> (Installer, PathBuf) {
    let installer = Installer::new(dir.join("updates"));
    installer.adopt_running("0.1.0", PAYLOAD).expect("adopts");
    let path = installer
        .stage("0.2.0", PAYLOAD, &fake_payload())
        .expect("stages");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path)
            .expect("staged file")
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111, "staged payload is executable");
    }
    (installer, path)
}

/// Checks that a healthy trial is committed and keeps running.
#[test]
fn healthy_trial_is_committed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path());
    let (outcome, process) = supervise_trial_process(
        &installer,
        "0.2.0",
        fake_command(&path, "healthy"),
        Duration::from_secs(60),
    )
    .expect("supervises");
    stop_fake(process);
    assert_eq!(outcome, TrialOutcome::Healthy);
    let state = installer.state().expect("reads");
    assert_eq!(state.current.map(|c| c.version), Some("0.2.0".into()));
    assert_eq!(state.previous.map(|c| c.version), Some("0.1.0".into()));
}

/// Checks that a crashing trial is rolled back: current stays 0.1.0 and
/// 0.2.0 is recorded as failed and removed.
#[test]
fn crashing_trial_rolls_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path());
    let outcome = supervise_trial(
        &installer,
        "0.2.0",
        fake_command(&path, "crash"),
        Duration::from_secs(60),
    )
    .expect("supervises");
    assert_eq!(outcome, TrialOutcome::Exited(Some(3)));
    let state = installer.state().expect("reads");
    assert_eq!(state.current.map(|c| c.version), Some("0.1.0".into()));
    assert_eq!(state.trial, None);
    assert_eq!(state.failed, vec!["0.2.0".to_string()]);
    assert!(!path.exists(), "the failed version is removed");
}

/// Checks that a trial that never reports is stopped and rolled back.
#[test]
fn hanging_trial_times_out_and_rolls_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path());
    let outcome = supervise_trial(
        &installer,
        "0.2.0",
        fake_command(&path, "hang"),
        Duration::from_millis(1500),
    )
    .expect("supervises");
    assert_eq!(outcome, TrialOutcome::TimedOut);
    let state = installer.state().expect("reads");
    assert_eq!(state.current.map(|c| c.version), Some("0.1.0".into()));
    assert_eq!(state.failed, vec!["0.2.0".to_string()]);
}

/// Returns a manifest for 0.2.0 whose artifact for `target` covers
/// `payload`, served at `url`.
fn manifest(target: &str, url: &str, payload: &[u8]) -> UpdateManifest {
    UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        product: PRODUCT.into(),
        channel: "stable".into(),
        version: "0.2.0".into(),
        released_at_ms: 2_000,
        notes: "Test release".into(),
        artifacts: vec![Artifact {
            target: target.into(),
            url: url.into(),
            sha256: Sha256::digest(payload)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect(),
            size: payload.len() as u64,
        }],
    }
}

/// Checks the full flow against a local feed: fetch and verify a manifest
/// signed with a generated test key (and refuse it under another key),
/// accept the offer, download and verify the payload, stage it, run a
/// healthy trial and roll back to the kept previous version.
#[tokio::test(flavor = "multi_thread")]
async fn feed_to_trial_and_roll_back() {
    let key: SigningKey = update::generate_signing_key();
    let payload = fake_payload();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let addr = listener.local_addr().expect("address");
    // Artifact URLs must be https; the test feed serves plain http, so the
    // offer is checked with an https URL and the download is redirected to
    // the local server below.
    let target = update::current_target();
    let release = manifest(&target, "https://updates.joseph.invalid/joseph", &payload);
    let envelope = update::sign_manifest(&serde_json::to_vec(&release).expect("json"), &key);
    let envelope_json = serde_json::to_string(&envelope).expect("json");
    let served = payload.clone();
    let app = Router::new()
        .route("/feed.json", get(move || async move { envelope_json }))
        .route("/joseph", get(move || async move { served }));
    tokio::spawn(async move { axum::serve(listener, app).await });

    let client = reqwest::Client::new();
    let fetched = update::fetch_envelope(&client, &format!("http://{addr}/feed.json"))
        .await
        .expect("fetches");
    let policy = UpdatePolicy {
        trusted_keys: vec![key.verifying_key()],
        channel: "stable".into(),
        current_version: semver::Version::new(0, 1, 0),
        target,
        last_seen_released_at_ms: None,
        skipped_versions: vec![],
    };
    let untrusted = UpdatePolicy {
        trusted_keys: vec![update::generate_signing_key().verifying_key()],
        ..policy.clone()
    };
    assert!(matches!(
        untrusted.evaluate(&fetched),
        Err(UpdateError::UnknownKey(_))
    ));
    let CheckOutcome::Available(mut offer) = policy.evaluate(&fetched).expect("verifies") else {
        panic!("expected an offer");
    };
    offer.artifact.url = format!("http://{addr}/joseph");
    let consented = offer.accept();
    let bytes = update::download_artifact(&client, &consented)
        .await
        .expect("downloads");

    let mut corrupted = consented.offer().artifact.clone();
    corrupted.sha256 = "0".repeat(64);
    assert!(matches!(
        update::verify_artifact(&bytes, &corrupted),
        Err(UpdateError::DigestMismatch)
    ));

    let dir = tempfile::tempdir().expect("temp dir");
    let root = dir.path().to_path_buf();
    let outcome = tokio::task::spawn_blocking(move || {
        let installer = Installer::new(root.join("updates"));
        // The running 0.1.0 keeps its payload for rollback.
        installer.adopt_running("0.1.0", PAYLOAD).expect("adopts");
        let kept = root.join("updates").join("versions").join("0.1.0");
        fs::create_dir_all(&kept).expect("mkdir");
        fs::write(kept.join(PAYLOAD), b"0.1.0 payload").expect("keeps 0.1.0");
        let path = installer.stage("0.2.0", PAYLOAD, &bytes).expect("stages");
        let (outcome, process) = supervise_trial_process(
            &installer,
            "0.2.0",
            fake_command(&path, "healthy"),
            Duration::from_secs(60),
        )
        .expect("supervises");
        stop_fake(process);
        let previous = installer.roll_back().expect("rolls back");
        assert_eq!(fs::read(previous).expect("reads"), b"0.1.0 payload");
        let state = installer.state().expect("reads");
        assert_eq!(state.current.map(|c| c.version), Some("0.1.0".into()));
        assert_eq!(state.failed, vec!["0.2.0".to_string()]);
        outcome
    })
    .await
    .expect("joins");
    assert_eq!(outcome, TrialOutcome::Healthy);
}
