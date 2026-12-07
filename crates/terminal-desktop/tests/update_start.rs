// SPDX-License-Identifier: MIT
//! The update check at start against a local signed feed: it runs only
//! when the user turned on automatic checks and never in a trial start.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use axum::Router;
use axum::routing::get;
use ed25519_dalek::SigningKey;
use joseph_terminal_desktop::settings::UpdateSettings;
use joseph_terminal_desktop::update::{
    self, Artifact, CheckOutcome, FeedCheck, MANIFEST_SCHEMA_VERSION, PRODUCT, UpdateManifest,
};

/// Serves a feed offering 0.2.0 signed with `key`; returns its URL and the
/// count of feed requests.
async fn feed(key: &SigningKey) -> (String, Arc<AtomicUsize>) {
    let release = UpdateManifest {
        schema_version: MANIFEST_SCHEMA_VERSION,
        product: PRODUCT.into(),
        channel: "stable".into(),
        version: "0.2.0".into(),
        released_at_ms: 2_000,
        notes: "Test release".into(),
        artifacts: vec![Artifact {
            target: update::current_target(),
            url: "https://updates.joseph.invalid/joseph".into(),
            sha256: "0".repeat(64),
            size: 1,
        }],
    };
    let envelope = update::sign_manifest(&serde_json::to_vec(&release).expect("json"), key);
    let body = serde_json::to_string(&envelope).expect("json");
    let hits = Arc::new(AtomicUsize::new(0));
    let counted = hits.clone();
    let app = Router::new().route(
        "/feed.json",
        get(move || {
            counted.fetch_add(1, Ordering::SeqCst);
            let body = body.clone();
            async move { body }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("binds");
    let addr = listener.local_addr().expect("address");
    tokio::spawn(async move { axum::serve(listener, app).await });
    (format!("http://{addr}/feed.json"), hits)
}

/// Checks that the start-up check offers the signed update when automatic
/// checks are on, and contacts nothing when they are off or in a trial.
#[tokio::test(flavor = "multi_thread")]
async fn start_check_runs_only_when_turned_on() {
    let key = update::generate_signing_key();
    let (url, hits) = feed(&key).await;
    let client = reqwest::Client::new();
    let current = semver::Version::new(0, 1, 0);
    let off = UpdateSettings {
        feed_url: Some(url.clone()),
        ..UpdateSettings::default()
    };
    let check = |settings: UpdateSettings, trial: bool| {
        let client = client.clone();
        let keys = vec![key.verifying_key()];
        let current = current.clone();
        async move { update::check_at_start(&client, &settings, trial, "", keys, current).await }
    };

    assert!(check(off.clone(), false).await.is_none());
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "off: the feed is not contacted"
    );

    let on = UpdateSettings {
        check_automatically: true,
        ..off
    };
    assert!(check(on.clone(), true).await.is_none());
    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "a trial start does not check"
    );

    let found = check(on.clone(), false)
        .await
        .expect("checks at start")
        .expect("verifies");
    let FeedCheck::Checked(CheckOutcome::Available(offer)) = found else {
        panic!("expected an offer, got {found:?}");
    };
    assert_eq!(offer.version, "0.2.0");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // A build without pinned keys or feed reports that instead.
    let unconfigured = UpdateSettings {
        feed_url: None,
        ..on
    };
    let found = update::check_at_start(&client, &unconfigured, false, "", vec![], current)
        .await
        .expect("checks at start")
        .expect("no error");
    assert_eq!(found, FeedCheck::NotConfigured);
}
