// SPDX-License-Identifier: AGPL-3.0-only
//! Browser transport: same-origin `fetch` for Market's HTTP API, the market
//! stream WebSocket URL and the wall clock.

use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::Response;

/// Fetches the same-origin `path` and returns its body text, or a short
/// message with Market's error text or the HTTP status.
pub async fn fetch_text(path: &str) -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let response = JsFuture::from(window.fetch_with_str(path))
        .await
        .map_err(|_| "Market is unreachable".to_string())?;
    let response: Response = response
        .dyn_into()
        .map_err(|_| "unexpected fetch result".to_string())?;
    let text = match response.text() {
        Ok(promise) => JsFuture::from(promise)
            .await
            .ok()
            .and_then(|value| value.as_string())
            .unwrap_or_default(),
        Err(_) => String::new(),
    };
    if response.ok() {
        Ok(text)
    } else {
        let message = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|body| body.get("message")?.as_str().map(str::to_owned));
        Err(message.unwrap_or_else(|| format!("HTTP {}", response.status())))
    }
}

/// Returns the market stream URL on the page's host.
pub fn stream_url() -> String {
    let location = web_sys::window().map(|w| w.location());
    let secure = location
        .as_ref()
        .and_then(|l| l.protocol().ok())
        .is_some_and(|p| p == "https:");
    let host = location
        .and_then(|l| l.host().ok())
        .unwrap_or_else(|| "127.0.0.1:8040".into());
    format!(
        "{}://{host}/v1/stream/market",
        if secure { "wss" } else { "ws" }
    )
}

/// Returns the wall clock in UTC epoch milliseconds.
pub fn now_ms() -> i64 {
    js_sys::Date::now() as i64
}

/// Returns whether the browser runs on macOS (Cmd is the primary modifier).
pub fn is_mac() -> bool {
    web_sys::window()
        .and_then(|w| w.navigator().platform().ok())
        .is_some_and(|p| p.starts_with("Mac"))
}
