// SPDX-License-Identifier: MIT
//! The Market service's browser CORS policy (`joseph.api.app`): allowed
//! origins get the Python headers, others none; preflights are answered
//! without reaching a route.

use axum::{Router, routing::get};
use joseph_market_engine::cors::{parse_origins, with_cors};
use reqwest::{Method, StatusCode};
use std::net::SocketAddr;
use tokio::net::TcpListener;

/// Serves a one-route app behind the policy for the default origins.
async fn serve() -> SocketAddr {
    let app = with_cors(
        Router::new().route("/health", get(|| async { "ok" })),
        parse_origins(None),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

#[tokio::test]
async fn allowed_origin_gets_the_python_headers() {
    let addr = serve().await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("http://{addr}/health"))
        .header("Origin", "http://localhost:3000")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let headers = response.headers();
    assert_eq!(
        headers["access-control-allow-origin"],
        "http://localhost:3000"
    );
    assert_eq!(
        headers["access-control-expose-headers"],
        "X-Trace-Id, Mcp-Session-Id"
    );
    assert_eq!(headers["vary"], "Origin");

    let preflight = client
        .request(Method::OPTIONS, format!("http://{addr}/v1/instruments"))
        .header("Origin", "http://127.0.0.1:3000")
        .header("Access-Control-Request-Method", "GET")
        .header("Access-Control-Request-Headers", "authorization")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::OK);
    let headers = preflight.headers();
    assert_eq!(
        headers["access-control-allow-origin"],
        "http://127.0.0.1:3000"
    );
    assert_eq!(
        headers["access-control-allow-methods"],
        "GET, POST, PUT, DELETE"
    );
    assert!(
        headers["access-control-allow-headers"]
            .to_str()
            .unwrap()
            .contains("Authorization")
    );
}

#[tokio::test]
async fn other_origins_and_plain_requests_get_no_cors_headers() {
    let addr = serve().await;
    let client = reqwest::Client::new();
    let response = client
        .get(format!("http://{addr}/health"))
        .header("Origin", "https://elsewhere.example")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(
        !response
            .headers()
            .contains_key("access-control-allow-origin")
    );

    let plain = client
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .unwrap();
    assert!(!plain.headers().contains_key("vary"));

    let preflight = client
        .request(Method::OPTIONS, format!("http://{addr}/health"))
        .header("Origin", "https://elsewhere.example")
        .header("Access-Control-Request-Method", "GET")
        .send()
        .await
        .unwrap();
    assert_eq!(preflight.status(), StatusCode::BAD_REQUEST);
    assert_eq!(preflight.text().await.unwrap(), "Disallowed CORS origin");
}
