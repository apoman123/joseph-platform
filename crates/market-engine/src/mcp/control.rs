// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The opt-in browser-control WebSocket at `/v1/terminal/control`, the port
//! of the Python service's `joseph/mcp/terminal.py` `TerminalHub.connect`:
//! an origin-checked connection authenticates its first frame with an
//! ordinary user token, registers with the terminal-sessions [`Hub`] and
//! then exchanges bounded state and result messages while the hub drives
//! actions. Never executes arbitrary JavaScript; pending actions fail
//! without automatic retries when the browser disconnects.

use super::sessions::{Hub, Session};
use crate::api::auth::{Authenticator, Principal};
use axum::{
    Router,
    extract::ws::{CloseFrame, Message, Utf8Bytes, WebSocket, WebSocketUpgrade},
    http::{HeaderMap, StatusCode, header::ORIGIN},
    response::IntoResponse,
    routing::get,
};
use serde_json::{Value, json};
use std::{sync::Arc, time::Duration};
use tokio::sync::mpsc::UnboundedReceiver;

/// Path of the browser-control WebSocket, as the terminal UI dials it.
pub const CONTROL_PATH: &str = "/v1/terminal/control";
/// Longest wait for the authentication frame, the Python `wait_for(..., 5)`.
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest idle wait between browser messages, the Python
/// `wait_for(..., 60)`.
const FRAME_TIMEOUT: Duration = Duration::from_secs(60);
/// Largest accepted authentication frame, in characters.
const MAX_AUTH_CHARS: usize = 4096;
/// Largest accepted browser message, in UTF-8 bytes.
const MAX_MESSAGE_BYTES: usize = 8_000_000;
/// The WebSocket close code Python sends for every validation failure.
const POLICY_VIOLATION: u16 = 1008;

/// Everything the control connection needs: the hub it registers with, the
/// ordinary-user authenticator and the browser origin allowlist.
#[derive(Clone)]
pub struct ControlConfig {
    /// Terminal-sessions hub receiving the registered browser.
    pub hub: Arc<Hub>,
    /// Ordinary-user authenticator; service tokens are never accepted.
    pub authenticator: Arc<dyn Authenticator>,
    /// Allowed browser origins; a missing or foreign origin is refused.
    pub origins: Vec<String>,
}

/// Returns the router serving the browser-control WebSocket. The route
/// authenticates its first frame, so it never reads the `Authorization`
/// header like the ordinary `/v1/` routes do.
pub fn control_router(config: ControlConfig) -> Router {
    Router::new().route(
        CONTROL_PATH,
        get(move |headers: HeaderMap, ws: WebSocketUpgrade| {
            let config = config.clone();
            async move {
                // The Python hub closes with 1008 before accepting; a
                // browser sees the refused handshake and keeps reconnecting.
                let allowed = headers
                    .get(ORIGIN)
                    .and_then(|value| value.to_str().ok())
                    .is_some_and(|origin| config.origins.iter().any(|entry| entry == origin));
                if !allowed {
                    return StatusCode::FORBIDDEN.into_response();
                }
                ws.on_upgrade(move |socket| control(socket, config))
                    .into_response()
            }
        }),
    )
}

/// Runs one authenticated browser connection until it disconnects, then
/// removes the session and fails its outstanding requests, as the Python
/// `connect` cleanup does.
async fn control(socket: WebSocket, config: ControlConfig) {
    let mut socket = socket;
    let raw = match tokio::time::timeout(FIRST_FRAME_TIMEOUT, socket.recv()).await {
        Ok(Some(Ok(Message::Text(text)))) => text.as_str().to_owned(),
        _ => {
            close_policy(&mut socket).await;
            return;
        }
    };
    let principal = match authenticate_first_frame(&raw, &config) {
        Ok(principal) => principal,
        Err(()) => {
            close_policy(&mut socket).await;
            return;
        }
    };
    let registration = match config.hub.register(&principal) {
        Ok(registration) => registration,
        Err(_) => {
            // Capacity: the Python hub raises and the connection closes.
            close_policy(&mut socket).await;
            return;
        }
    };
    let session = registration.session.clone();
    let mut frames = registration.frames;
    let connected = json!({"type": "connected", "session_id": session.session_id()});
    if socket
        .send(Message::text(connected.to_string()))
        .await
        .is_err()
    {
        config.hub.disconnect(&session);
        return;
    }
    pump(&mut socket, &mut frames, &session).await;
    config.hub.disconnect(&session);
}

/// Authenticates the first frame: at most [`MAX_AUTH_CHARS`] characters, a
/// JSON object whose `token` is an ordinary user credential.
fn authenticate_first_frame(raw: &str, config: &ControlConfig) -> Result<Principal, ()> {
    if raw.chars().count() > MAX_AUTH_CHARS {
        return Err(());
    }
    let parsed: Value = serde_json::from_str(raw).map_err(|_| ())?;
    if !parsed.is_object() {
        return Err(());
    }
    let token = match parsed.get("token") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) => Some(text.as_str()),
        // A non-string credential is never an ordinary user identity.
        Some(_) => return Err(()),
    };
    config.authenticator.authenticate(token).map_err(|_| ())
}

/// Forwards hub action frames to the browser and consumes its state and
/// result messages until one side fails, times out or disconnects. Every
/// protocol violation closes with the Python 1008 code.
async fn pump(
    socket: &mut WebSocket,
    frames: &mut UnboundedReceiver<Value>,
    session: &Arc<Session>,
) {
    loop {
        tokio::select! {
            received = tokio::time::timeout(FRAME_TIMEOUT, socket.recv()) => {
                match received {
                    Ok(Some(Ok(Message::Text(text)))) => {
                        if handle_message(text.as_str(), session).is_err() {
                            close_policy(socket).await;
                            break;
                        }
                    }
                    Ok(Some(Ok(Message::Close(_)))) | Ok(None) => break,
                    Ok(Some(Ok(Message::Ping(payload)))) => {
                        if socket.send(Message::Pong(payload)).await.is_err() {
                            break;
                        }
                    }
                    // A timeout, disconnect, binary frame or protocol
                    // error: Python closes with 1008 (a binary frame even
                    // crashes there; this is the bounded equivalent).
                    _ => {
                        close_policy(socket).await;
                        break;
                    }
                }
            }
            frame = frames.recv() => {
                match frame {
                    Some(value) => {
                        if socket.send(Message::text(value.to_string())).await.is_err() {
                            break;
                        }
                    }
                    None => break,
                }
            }
        }
    }
}

/// Applies one browser message: a `state` object replaces the session
/// state and a `result` completes its outstanding request; any other
/// message is ignored, as the Python loop does. A violation is `Err`.
fn handle_message(raw: &str, session: &Arc<Session>) -> Result<(), ()> {
    if raw.len() > MAX_MESSAGE_BYTES {
        return Err(());
    }
    let parsed: Value = serde_json::from_str(raw).map_err(|_| ())?;
    if !parsed.is_object() {
        return Err(());
    }
    match parsed.get("type").and_then(Value::as_str) {
        Some("state") => {
            let state = parsed.get("state").and_then(Value::as_object).ok_or(())?;
            session.set_state(state.clone());
        }
        Some("result") => {
            let request_id = python_str(parsed.get("request_id").unwrap_or(&Value::Null));
            session.resolve(&request_id, parsed);
        }
        _ => {}
    }
    Ok(())
}

/// Returns `value` formatted the way Python's `str()` formats a JSON
/// value, which is how the Python hub reads the result frame's id.
fn python_str(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// Sends the best-effort 1008 close frame the Python hub sends on every
/// validation failure.
async fn close_policy(socket: &mut WebSocket) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code: POLICY_VIOLATION,
            reason: Utf8Bytes::from_static(""),
        })))
        .await;
}
