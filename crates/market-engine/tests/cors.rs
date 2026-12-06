// SPDX-License-Identifier: MIT
//! The Market service's browser CORS policy (`joseph.api.app`): allowed
//! origins get the Python headers, others none; preflights are answered
//! without reaching a route. The market stream accepts the same origins.

use axum::{Router, routing::get};
use joseph_market_core::Market;
use joseph_market_engine::{
    api::V1Options,
    cors::{parse_origins, with_cors},
    fixture::FixtureFeed,
    router_with,
};
use reqwest::{Method, StatusCode};
use std::{net::SocketAddr, path::PathBuf, sync::Arc};
use tokio::net::TcpListener;
use tokio_tungstenite::{
    connect_async,
    tungstenite::{Error as WsError, client::IntoClientRequest, http::HeaderValue},
};

/// Serves the v1 API on the fixture feed with `origins` allowed on the
/// market stream.
async fn serve_stream(origins: Vec<String>) -> SocketAddr {
    let feed = Arc::new(FixtureFeed::new());
    let options = V1Options {
        stream_origins: origins,
        ..V1Options::default()
    };
    let app = router_with(
        Market::new(feed.clone(), feed.clone()),
        feed,
        PathBuf::new(),
        true,
        options,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// Opens the market stream with an `Origin` header and returns the upgrade
/// status (101 when the socket opened).
async fn stream_status(addr: SocketAddr, origin: &str) -> u16 {
    let mut request = format!("ws://{addr}/v1/stream/market")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("Origin", HeaderValue::from_str(origin).unwrap());
    match connect_async(request).await {
        Ok((_, response)) => response.status().as_u16(),
        Err(WsError::Http(response)) => response.status().as_u16(),
        Err(err) => panic!("unexpected error {err}"),
    }
}

#[tokio::test]
async fn market_stream_accepts_listed_and_same_origin_pages_only() {
    let addr = serve_stream(parse_origins(None)).await;
    // The Terminal's origin (JOSEPH_CORS_ORIGINS), as the Python service.
    assert_eq!(stream_status(addr, "http://localhost:3000").await, 101);
    // The service's own pages.
    assert_eq!(stream_status(addr, &format!("http://{addr}")).await, 101);
    // Any other page is refused before the upgrade.
    assert_eq!(stream_status(addr, "https://elsewhere.example").await, 403);

    let any = serve_stream(vec!["*".to_owned()]).await;
    assert_eq!(stream_status(any, "https://elsewhere.example").await, 101);
}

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
