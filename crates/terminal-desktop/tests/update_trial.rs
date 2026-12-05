// SPDX-License-Identifier: AGPL-3.0-only
//! Supervised trial starts with fake "new version" binaries, and the update
//! flow from a local feed: signed manifest, consent, download, stage, trial.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use ed25519_dalek::SigningKey;
use joseph_terminal_desktop::update::install::{Installer, TrialOutcome, supervise_trial};
use joseph_terminal_desktop::update::{
    self, Artifact, CheckOutcome, MANIFEST_SCHEMA_VERSION, PRODUCT, UpdateError, UpdateManifest,
    UpdatePolicy,
};
use sha2::{Digest as _, Sha256};

/// A fake new version that reports a healthy start and keeps running.
const HEALTHY: &str = "#!/bin/sh\nprintf %s \"$JOSEPH_DESKTOP_TRIAL_TOKEN\" > \"$JOSEPH_DESKTOP_TRIAL_REPORT\"\nexec sleep 30\n";

/// A fake new version that crashes at start.
const CRASHING: &str = "#!/bin/sh\nexit 3\n";

/// A fake new version that hangs without ever reporting.
const HANGING: &str = "#!/bin/sh\nexec sleep 30\n";

/// Returns an installer in `dir` running 0.1.0 with `script` staged as 0.2.0.
fn staged(dir: &Path, script: &str) -> (Installer, PathBuf) {
    let installer = Installer::new(dir.join("updates"));
    installer.adopt_running("0.1.0", "joseph").expect("adopts");
    let path = installer
        .stage("0.2.0", "joseph", script.as_bytes())
        .expect("stages");
    let mode = fs::metadata(&path)
        .expect("staged file")
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0o111, "staged payload is executable");
    (installer, path)
}

/// Checks that a healthy trial is committed and keeps running.
#[test]
fn healthy_trial_is_committed() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path(), HEALTHY);
    let outcome = supervise_trial(
        &installer,
        "0.2.0",
        Command::new(&path),
        Duration::from_secs(20),
    )
    .expect("supervises");
    assert_eq!(outcome, TrialOutcome::Healthy);
    let state = installer.state().expect("reads");
    assert_eq!(state.current.map(|c| c.version), Some("0.2.0".into()));
    assert_eq!(state.previous.map(|c| c.version), Some("0.1.0".into()));
    // The fake keeps running as the new app; stop it.
    let _ = Command::new("pkill")
        .arg("-f")
        .arg(path.as_os_str())
        .status();
}

/// Checks that a crashing trial is rolled back: current stays 0.1.0 and
/// 0.2.0 is recorded as failed.
#[test]
fn crashing_trial_rolls_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path(), CRASHING);
    let outcome = supervise_trial(
        &installer,
        "0.2.0",
        Command::new(&path),
        Duration::from_secs(20),
    )
    .expect("supervises");
    assert_eq!(outcome, TrialOutcome::Exited(Some(3)));
    let state = installer.state().expect("reads");
    assert_eq!(state.current.map(|c| c.version), Some("0.1.0".into()));
    assert_eq!(state.trial, None);
    assert_eq!(state.failed, vec!["0.2.0".to_string()]);
}

/// Checks that a trial that never reports is stopped and rolled back.
#[test]
fn hanging_trial_times_out_and_rolls_back() {
    let dir = tempfile::tempdir().expect("temp dir");
    let (installer, path) = staged(dir.path(), HANGING);
    let outcome = supervise_trial(
        &installer,
        "0.2.0",
        Command::new(&path),
        Duration::from_millis(500),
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
/// signed with a generated test key, accept the offer, download and verify
/// the payload, stage it and run a healthy trial.
#[tokio::test(flavor = "multi_thread")]
async fn feed_to_trial() {
    let key: SigningKey = update::generate_signing_key();
    let payload = HEALTHY.as_bytes().to_vec();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let addr = listener.local_addr().expect("address");
    // Artifact URLs must be https; the test feed serves plain http, so the
    // offer is checked with an https URL and the download is redirected to
    // the local server below.
    let release = manifest(
        "linux-test",
        "https://updates.joseph.invalid/joseph",
        &payload,
    );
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
        target: "linux-test".into(),
        last_seen_released_at_ms: None,
        skipped_versions: vec![],
    };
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
    let installer = Installer::new(dir.path().join("updates"));
    installer.adopt_running("0.1.0", "joseph").expect("adopts");
    let path = installer.stage("0.2.0", "joseph", &bytes).expect("stages");
    let outcome = tokio::task::spawn_blocking(move || {
        let outcome = supervise_trial(
            &installer,
            "0.2.0",
            Command::new(&path),
            Duration::from_secs(20),
        );
        let _ = Command::new("pkill")
            .arg("-f")
            .arg(path.as_os_str())
            .status();
        outcome
    })
    .await
    .expect("joins")
    .expect("supervises");
    assert_eq!(outcome, TrialOutcome::Healthy);
}
