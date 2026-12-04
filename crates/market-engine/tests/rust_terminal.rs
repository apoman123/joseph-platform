// SPDX-License-Identifier: AGPL-3.0-only
//! The Rust/Wasm Terminal is served from `JOSEPH_RUST_TERMINAL_DIR` under
//! `/terminal/`, allowlisting the app's generated files.

use joseph_market_core::{Clock, Market};
use joseph_market_engine::{fixture::FixtureFeed, router, with_rust_terminal};
use reqwest::StatusCode;
use std::{path::PathBuf, sync::Arc};
use tokio::net::TcpListener;

/// Serves the app directory `dir` next to the fixture market and returns
/// the base URL.
async fn serve(dir: PathBuf) -> String {
    let feed = Arc::new(FixtureFeed::new());
    let clock: Arc<dyn Clock> = feed.clone();
    let app = router(
        Market::new(feed, clock.clone()),
        clock,
        PathBuf::new(),
        true,
    );
    let app = with_rust_terminal(app, dir);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// Serves the page and its assets with their media types, redirects the
/// bare path and refuses other files.
#[tokio::test]
async fn serves_the_app_files_only() {
    let dir = std::env::temp_dir().join(format!("joseph-terminal-app-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<!doctype html><title>T</title>").unwrap();
    std::fs::write(dir.join("terminal_app_bg.wasm"), b"\0asm").unwrap();
    std::fs::write(dir.join("secret.txt"), "no").unwrap();
    let base = serve(dir.clone()).await;
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();

    let page = client
        .get(format!("{base}/terminal/"))
        .send()
        .await
        .unwrap();
    assert_eq!(page.status(), StatusCode::OK);
    assert!(
        page.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/html")
    );
    assert!(page.text().await.unwrap().contains("<title>T</title>"));

    let wasm = client
        .get(format!("{base}/terminal/terminal_app_bg.wasm"))
        .send()
        .await
        .unwrap();
    assert_eq!(wasm.headers()["content-type"], "application/wasm");

    let bare = client.get(format!("{base}/terminal")).send().await.unwrap();
    assert_eq!(bare.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(bare.headers()["location"], "/terminal/");

    for missing in ["secret.txt", "app.css", "..%2Fsecret.txt"] {
        let response = client
            .get(format!("{base}/terminal/{missing}"))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{missing}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}
