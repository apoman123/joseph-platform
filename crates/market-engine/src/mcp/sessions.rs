// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Opt-in user-scoped browser control; never executes arbitrary
//! JavaScript: the port of the Python Market service's
//! `joseph/mcp/terminal.py` (`TerminalAction`, `Session`, `TerminalHub`
//! and the `/v1/terminal` session routes) with the same bodies, status
//! codes, messages and bounds.
//!
//! Sessions are ephemeral in-process state, not persisted across restart,
//! scoped to both tenant and user, and capped at 100. The browser
//! connection itself (`/v1/terminal/control`, first-frame authentication,
//! origin allowlist) is mounted by the composition root; this hub owns the
//! session registry, the state snapshots and the bounded action dispatch:
//! a request is forwarded as one `action` frame and awaited once for up to
//! 30 seconds, never retried.

use super::{uuid4_bytes, uuid4_hex};
use crate::api::{auth::Principal, error::V1Error};
use axum::http::StatusCode;
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    collections::HashMap,
    fmt,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Most browser sessions the hub holds at once (Python `>= 100`).
pub const MAX_SESSIONS: usize = 100;
/// Most outstanding requests of one session (Python `>= 8`).
pub const MAX_PENDING: usize = 8;
/// Largest serialized action, in characters (Python `> 2_000_000`).
pub const MAX_ACTION_CHARS: usize = 2_000_000;
/// How long one action waits for the browser acknowledgment.
pub const ACK_TIMEOUT: Duration = Duration::from_secs(30);
/// Message of the refusal of a session the caller does not own.
const NO_OWNED_SESSION: &str =
    "no owned browser session; enable MCP browser control in the terminal";
/// Message of the failure of a request the browser never answered.
const ACTION_TIMEOUT: &str = "browser action timed out; completion is uncertain, \
                              inspect browser state before retrying";
/// Message of the failure of a request whose browser disconnected.
const BROWSER_DISCONNECTED: &str = "browser disconnected; inspect state before retrying a mutation";
/// The pydantic `literal_error` message of the operation allowlist.
const OPERATION_MESSAGE: &str = "Input should be 'command', 'workspace', 'drawing', \
                                 'replay', 'viewport', 'replay_trade', 'theme', \
                                 'export', 'screenshot' or 'template'";

/// The registered browser operations (`TerminalAction.operation`).
const OPERATIONS: [&str; 10] = [
    "command",
    "workspace",
    "drawing",
    "replay",
    "viewport",
    "replay_trade",
    "theme",
    "export",
    "screenshot",
    "template",
];

/// One explicit operation on a connected, user-enabled browser
/// (`TerminalAction`, pydantic `extra="forbid", strict=True`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TerminalAction {
    /// Registered command, validated workspace replacement, drawing edit,
    /// replay, viewport, replay trade, theme, export or screenshot
    /// operation.
    pub operation: String,
    /// Exact registered command id, required for command operations.
    pub command_id: Option<String>,
    /// JSON arguments for the selected operation, never source code.
    pub arguments: Map<String, Value>,
}

impl TerminalAction {
    /// Applies the pydantic model's strict field checks to the decoded
    /// request body, collecting every violation in Python's order: the
    /// fields in definition order, then the forbidden extras. Returns 422
    /// `VALIDATION_FAILED` with one `body.<field>` entry per error.
    pub fn parse(body: &Map<String, Value>) -> Result<Self, V1Error> {
        let mut errors: Vec<(String, String)> = Vec::new();
        let operation = match body.get("operation") {
            None => {
                errors.push(("body.operation".into(), "Field required".into()));
                None
            }
            Some(Value::String(text)) if OPERATIONS.contains(&text.as_str()) => Some(text.clone()),
            Some(_) => {
                errors.push(("body.operation".into(), OPERATION_MESSAGE.into()));
                None
            }
        };
        let command_id = match body.get("command_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(text)) => {
                if text.chars().count() > 160 {
                    errors.push((
                        "body.command_id".into(),
                        "String should have at most 160 characters".into(),
                    ));
                    None
                } else {
                    Some(text.clone())
                }
            }
            Some(_) => {
                errors.push((
                    "body.command_id".into(),
                    "Input should be a valid string".into(),
                ));
                None
            }
        };
        let arguments = match body.get("arguments") {
            None => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => {
                errors.push((
                    "body.arguments".into(),
                    "Input should be a valid dictionary".into(),
                ));
                Map::new()
            }
        };
        for key in body.keys() {
            if !["operation", "command_id", "arguments"].contains(&key.as_str()) {
                errors.push((
                    format!("body.{key}"),
                    "Extra inputs are not permitted".into(),
                ));
            }
        }
        if !errors.is_empty() {
            let mut error = V1Error::validation("The request is invalid.");
            for (field, message) in errors {
                error = error.with_field(field, message);
            }
            return Err(error);
        }
        Ok(Self {
            operation: operation.unwrap_or_default(),
            command_id,
            arguments,
        })
    }

    /// Returns the normalized `model_dump_json` text the Python capacity
    /// check measures: the fields in declaration order with a null
    /// `command_id` when absent.
    fn dump(&self) -> String {
        let command_id = match &self.command_id {
            Some(text) => serde_json::to_string(text).unwrap_or_else(|_| "null".to_owned()),
            None => "null".to_owned(),
        };
        let arguments = serde_json::to_string(&self.arguments).unwrap_or_else(|_| "{}".to_owned());
        format!(
            "{{\"operation\":{},\"command_id\":{},\"arguments\":{}}}",
            serde_json::to_string(&self.operation).unwrap_or_default(),
            command_id,
            arguments
        )
    }

    /// Returns the `action` frame forwarded to the browser: the request id
    /// plus the action fields, as Python spreads `action.model_dump()`
    /// into the frame.
    fn frame(&self, request_id: &str) -> Value {
        json!({
            "type": "action",
            "request_id": request_id,
            "operation": self.operation,
            "command_id": self.command_id,
            "arguments": self.arguments,
        })
    }
}

/// Locks a mutex whose data is plain and never panics across the guard;
/// a poisoned lock still holds a consistent value here.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// An ephemeral browser session isolated by both tenant and user
/// (`Session`).
pub struct Session {
    /// Random browser-session identity, valid until disconnect.
    session_id: String,
    /// Authenticated browser owner, never an MCP service identity.
    tenant_id: String,
    /// Authenticated browser owner, never an MCP service identity.
    user_id: String,
    /// Explicit browser context without tokens, cookies or client objects.
    state: Mutex<Map<String, Value>>,
    /// Bounded outstanding request ids mapped to completion senders.
    pending: Mutex<HashMap<String, tokio::sync::oneshot::Sender<Value>>>,
    /// Outbound `action` frames for the browser connection.
    frames: tokio::sync::mpsc::UnboundedSender<Value>,
}

impl fmt::Debug for Session {
    /// Writes the identity, owner and counts without the state or the
    /// pending completions.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = lock(&self.state).len();
        let pending = lock(&self.pending).len();
        formatter
            .debug_struct("Session")
            .field("session_id", &self.session_id)
            .field("tenant_id", &self.tenant_id)
            .field("user_id", &self.user_id)
            .field("state_fields", &state)
            .field("pending", &pending)
            .finish()
    }
}

impl Session {
    /// Returns the opaque browser-session identity.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Returns the latest explicitly published state of the browser.
    pub fn state(&self) -> Map<String, Value> {
        lock(&self.state).clone()
    }

    /// Replaces the state with an explicitly published browser snapshot,
    /// as the `state` message does.
    pub fn set_state(&self, state: Map<String, Value>) {
        *lock(&self.state) = state;
    }

    /// Returns the number of outstanding requests.
    fn pending_len(&self) -> usize {
        lock(&self.pending).len()
    }

    /// Records the completion sender of `request_id`.
    fn insert_pending(&self, request_id: &str, sender: tokio::sync::oneshot::Sender<Value>) {
        lock(&self.pending).insert(request_id.to_owned(), sender);
    }

    /// Forgets the completion sender of `request_id`, so a late browser
    /// result changes nothing, as the Python `finally` does.
    fn remove_pending(&self, request_id: &str) {
        lock(&self.pending).remove(request_id);
    }

    /// Completes one outstanding request with the browser-reported
    /// message, as the `result` message does; an unknown or already
    /// finished request id changes nothing.
    pub fn resolve(&self, request_id: &str, message: Value) {
        if let Some(sender) = lock(&self.pending).remove(request_id) {
            let _ = sender.send(message);
        }
    }

    /// Fails every outstanding request, as the disconnect cleanup does:
    /// the awaiting caller answers the browser-disconnected error and no
    /// mutation is retried.
    pub fn fail_pending(&self) {
        for (_, sender) in lock(&self.pending).drain() {
            drop(sender);
        }
    }
}

/// A registered browser session and the frame channel its connection
/// consumes.
pub struct Registration {
    /// The registered session.
    pub session: Arc<Session>,
    /// `action` frames for the browser connection to forward.
    pub frames: tokio::sync::mpsc::UnboundedReceiver<Value>,
}

/// Failure to register a new browser session.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum HubError {
    /// The hub already holds the maximum number of sessions.
    #[error("browser session capacity reached")]
    Capacity,
}

/// One listed browser session: its identity and state snapshot.
#[derive(Clone, Debug, Serialize)]
pub struct SessionEntry {
    /// Opaque browser identity.
    pub session_id: String,
    /// Explicit capability/state snapshot without credentials.
    pub state: Map<String, Value>,
}

/// Body of `GET /v1/terminal/sessions`.
#[derive(Clone, Debug, Serialize)]
pub struct SessionList {
    /// User-owned browser identities in connection order.
    pub sessions: Vec<SessionEntry>,
}

/// Body of `GET /v1/terminal/sessions/{session_id}`.
#[derive(Clone, Debug, Serialize)]
pub struct SessionState {
    /// Opaque browser identity as requested.
    pub session_id: String,
    /// Workspace, drawings and registered capabilities without
    /// credentials.
    pub state: Map<String, Value>,
}

/// Coordinates explicit browser actions without replaying uncertain
/// mutations (`TerminalHub`). Sessions are ephemeral opt-in browser
/// sessions, not persisted across restart.
#[derive(Default)]
pub struct Hub {
    /// Registered sessions in connection order.
    sessions: Mutex<Vec<Arc<Session>>>,
    /// How long one action waits for the browser acknowledgment.
    ack_timeout: Duration,
}

impl fmt::Debug for Hub {
    /// Writes the session count without any session state.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sessions = lock(&self.sessions).len();
        formatter
            .debug_struct("Hub")
            .field("sessions", &sessions)
            .finish()
    }
}

impl Hub {
    /// Creates an empty control hub with the Python 30-second
    /// acknowledgment timeout.
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(Vec::new()),
            ack_timeout: ACK_TIMEOUT,
        }
    }

    /// Creates an empty control hub whose action acknowledgment timeout
    /// tests pin shorter than the Python 30 seconds.
    pub fn with_ack_timeout(ack_timeout: Duration) -> Self {
        Self {
            sessions: Mutex::new(Vec::new()),
            ack_timeout,
        }
    }

    /// Registers a first-frame-authenticated browser session of
    /// `principal` and returns it with its frame channel; at 100 sessions
    /// it answers [`HubError::Capacity`], which the browser connection
    /// renders by closing the socket.
    pub fn register(&self, principal: &Principal) -> Result<Registration, HubError> {
        let (frames, receiver) = tokio::sync::mpsc::unbounded_channel();
        let mut sessions = lock(&self.sessions);
        if sessions.len() >= MAX_SESSIONS {
            return Err(HubError::Capacity);
        }
        let session = Arc::new(Session {
            session_id: uuid4_hex(&uuid4_bytes()),
            tenant_id: principal.tenant_id.clone(),
            user_id: principal.user_id.clone(),
            state: Mutex::new(Map::new()),
            pending: Mutex::new(HashMap::new()),
            frames,
        });
        sessions.push(session.clone());
        Ok(Registration {
            session,
            frames: receiver,
        })
    }

    /// Removes a disconnected session and fails its outstanding requests,
    /// as the Python connect cleanup does.
    pub fn disconnect(&self, session: &Arc<Session>) {
        lock(&self.sessions).retain(|kept| !Arc::ptr_eq(kept, session));
        session.fail_pending();
    }

    /// Returns the sessions of `principal` in connection order, as the
    /// listing route renders them.
    pub fn listing(&self, principal: &Principal) -> SessionList {
        let sessions = lock(&self.sessions).clone();
        SessionList {
            sessions: sessions
                .iter()
                .filter(|session| {
                    session.tenant_id == principal.tenant_id && session.user_id == principal.user_id
                })
                .map(|session| SessionEntry {
                    session_id: session.session_id.clone(),
                    state: session.state(),
                })
                .collect(),
        }
    }

    /// Resolves a connected browser belonging to the same tenant and user;
    /// 404 when it is absent, disconnected or owned by another user.
    pub fn owned(&self, principal: &Principal, session_id: &str) -> Result<Arc<Session>, V1Error> {
        lock(&self.sessions)
            .iter()
            .find(|session| {
                session.session_id == session_id
                    && session.tenant_id == principal.tenant_id
                    && session.user_id == principal.user_id
            })
            .cloned()
            .ok_or_else(|| V1Error::not_found(NO_OWNED_SESSION))
    }

    /// Reads the latest explicitly published state of an owned browser.
    pub fn state(&self, principal: &Principal, session_id: &str) -> Result<SessionState, V1Error> {
        let session = self.owned(principal, session_id)?;
        Ok(SessionState {
            session_id: session_id.to_owned(),
            state: session.state(),
        })
    }

    /// Requests one bounded browser action without retrying on timeout:
    /// 403 without the `strategy:write` scope for a scoped principal, 404
    /// for an unowned session, 409 past the pending or size capacity, 422
    /// `MISSING_DATA` on disconnect or timeout, 500 when the browser
    /// connection is already gone. The browser-reported completion or
    /// error is returned as received.
    pub async fn execute(
        &self,
        principal: &Principal,
        session_id: &str,
        action: &TerminalAction,
    ) -> Result<Value, V1Error> {
        if !principal.scopes.is_empty() && !principal.scopes.contains("strategy:write") {
            return Err(V1Error::forbidden(
                "strategy:write is required for terminal control",
            ));
        }
        let session = self.owned(principal, session_id)?;
        let dump = action.dump();
        if session.pending_len() >= MAX_PENDING || dump.chars().count() > MAX_ACTION_CHARS {
            return Err(V1Error::conflict(
                "browser control request capacity exceeded",
            ));
        }
        let request_id = uuid4_hex(&uuid4_bytes());
        let (sender, receiver) = tokio::sync::oneshot::channel();
        session.insert_pending(&request_id, sender);
        if session.frames.send(action.frame(&request_id)).is_err() {
            // The browser connection is gone; Python's send raises and
            // the generic handler renders the 500.
            session.remove_pending(&request_id);
            eprintln!("terminal control frame lost: the browser connection is gone");
            return Err(V1Error::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "INTERNAL",
                "Something went wrong on our side.",
                true,
            ));
        }
        let result = tokio::select! {
            received = receiver => match received {
                Ok(message) => Ok(message),
                Err(_) => Err(V1Error::missing_data(BROWSER_DISCONNECTED)),
            },
            _ = tokio::time::sleep(self.ack_timeout) => Err(V1Error::missing_data(ACTION_TIMEOUT)),
        };
        session.remove_pending(&request_id);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns a principal of `tenant_id`/`user_id` with `scopes`.
    fn principal(tenant_id: &str, user_id: &str, scopes: &[&str]) -> Principal {
        Principal {
            tenant_id: tenant_id.to_owned(),
            user_id: user_id.to_owned(),
            scopes: scopes.iter().map(|scope| (*scope).to_owned()).collect(),
        }
    }

    /// Parses `json` into a `TerminalAction`, failing the test on a decode
    /// error.
    fn parse_action(json: &str) -> Result<TerminalAction, V1Error> {
        TerminalAction::parse(&serde_json::from_str(json).unwrap())
    }

    /// Returns the contract `field_errors` of the refusal of `json`.
    async fn field_errors_of(json: &str) -> Vec<Value> {
        let error = parse_action(json).unwrap_err();
        assert_eq!(error.code(), "VALIDATION_FAILED");
        let response = axum::response::IntoResponse::into_response(error);
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        body["field_errors"].as_array().unwrap().clone()
    }

    /// Applies the pydantic strict rules in the Python field order.
    #[tokio::test]
    async fn validates_terminal_action_like_pydantic() {
        let parsed = parse_action(r#"{"operation":"theme"}"#).unwrap();
        assert_eq!(parsed.operation, "theme");
        assert_eq!(parsed.command_id, None);
        assert!(parsed.arguments.is_empty());
        assert_eq!(
            field_errors_of("{}").await,
            vec![json!({"field": "body.operation", "message": "Field required"})]
        );
        for invalid in [
            r#"{"operation":"js"}"#,
            r#"{"operation":5}"#,
            r#"{"operation":null}"#,
        ] {
            assert_eq!(
                field_errors_of(invalid).await,
                vec![json!({"field": "body.operation", "message": OPERATION_MESSAGE})],
                "{invalid}"
            );
        }
        assert_eq!(
            OPERATION_MESSAGE,
            "Input should be 'command', 'workspace', 'drawing', 'replay', \
             'viewport', 'replay_trade', 'theme', 'export', 'screenshot' or 'template'",
            "the message matches pydantic 2.14.1 output"
        );
        assert_eq!(
            field_errors_of(r#"{"operation":"command","command_id":5}"#).await,
            vec![json!({
                "field": "body.command_id",
                "message": "Input should be a valid string"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"operation":"command","command_id":true}"#).await,
            vec![json!({
                "field": "body.command_id",
                "message": "Input should be a valid string"
            })]
        );
        assert_eq!(
            field_errors_of(&format!(
                r#"{{"operation":"command","command_id":"{}"}}"#,
                "x".repeat(161)
            ))
            .await,
            vec![json!({
                "field": "body.command_id",
                "message": "String should have at most 160 characters"
            })]
        );
        assert!(
            parse_action(r#"{"operation":"command","command_id":null}"#)
                .unwrap()
                .command_id
                .is_none()
        );
        assert_eq!(
            field_errors_of(r#"{"operation":"command","arguments":[1]}"#).await,
            vec![json!({
                "field": "body.arguments",
                "message": "Input should be a valid dictionary"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"operation":"command","zz":1}"#).await,
            vec![json!({
                "field": "body.zz",
                "message": "Extra inputs are not permitted"
            })]
        );
        assert_eq!(
            field_errors_of(r#"{"command_id":"x","zz":1}"#).await,
            vec![
                json!({"field": "body.operation", "message": "Field required"}),
                json!({
                    "field": "body.zz",
                    "message": "Extra inputs are not permitted"
                }),
            ]
        );
    }

    /// Dumps the action in the Python `model_dump_json` form.
    #[test]
    fn dumps_the_action_like_pydantic() {
        let action =
            parse_action(r#"{"operation":"command","command_id":"cmd-1","arguments":{"a":1}}"#)
                .unwrap();
        assert_eq!(
            action.dump(),
            r#"{"operation":"command","command_id":"cmd-1","arguments":{"a":1}}"#
        );
        let bare = parse_action(r#"{"operation":"theme"}"#).unwrap();
        assert_eq!(
            bare.dump(),
            r#"{"operation":"theme","command_id":null,"arguments":{}}"#
        );
    }

    /// Registers, lists, reads state and drives one action end to end.
    #[tokio::test]
    async fn drives_one_action_and_cleans_up() {
        let hub = Arc::new(Hub::with_ack_timeout(Duration::from_millis(200)));
        let owner = principal("t1", "u1", &["strategy:write"]);
        let registration = hub.register(&owner).unwrap();
        let session_id = registration.session.session_id.clone();
        assert_eq!(session_id.len(), 32);
        assert!(session_id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        let listed = hub.listing(&owner);
        assert_eq!(listed.sessions.len(), 1);
        assert_eq!(listed.sessions[0].session_id, session_id);
        assert!(listed.sessions[0].state.is_empty());
        // Another tenant or user sees nothing and owns nothing.
        assert!(hub.listing(&principal("t2", "u1", &[])).sessions.is_empty());
        assert!(hub.owned(&principal("t1", "u2", &[]), &session_id).is_err());
        // A browser publishes state and answers the action frame.
        registration
            .session
            .set_state(serde_json::from_str(r#"{"theme":"dark"}"#).unwrap());
        assert_eq!(
            hub.state(&owner, &session_id).unwrap().state["theme"],
            "dark"
        );
        let mut frames = registration.frames;
        let action = parse_action(r#"{"operation":"theme"}"#).unwrap();
        let task = {
            let (hub, owner, session_id, action) = (
                hub.clone(),
                owner.clone(),
                session_id.clone(),
                action.clone(),
            );
            tokio::spawn(async move { hub.execute(&owner, &session_id, &action).await })
        };
        let frame = tokio::time::timeout(Duration::from_secs(1), frames.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame["type"], "action");
        assert_eq!(frame["operation"], "theme");
        assert!(frame["request_id"].is_string());
        let request_id = frame["request_id"].as_str().unwrap().to_owned();
        registration
            .session
            .resolve(&request_id, json!({"type": "result", "ok": true}));
        assert_eq!(
            task.await.unwrap().unwrap(),
            json!({"type": "result", "ok": true})
        );
        // An already finished request id changes nothing.
        registration
            .session
            .resolve(&request_id, json!({"late": true}));
        // Disconnecting fails the outstanding requests and removes the
        // session.
        let waiting = {
            let (hub, owner, session_id, action) = (
                hub.clone(),
                owner.clone(),
                session_id.clone(),
                action.clone(),
            );
            tokio::spawn(async move { hub.execute(&owner, &session_id, &action).await })
        };
        let frame = tokio::time::timeout(Duration::from_secs(1), frames.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(frame["request_id"].is_string());
        hub.disconnect(&registration.session);
        let error = waiting.await.unwrap().unwrap_err();
        assert_eq!(error.code(), "MISSING_DATA");
        assert_eq!(error.message(), BROWSER_DISCONNECTED);
        assert!(hub.listing(&owner).sessions.is_empty());
        assert!(hub.owned(&owner, &session_id).is_err());
    }

    /// Times out an action the browser never answers, without retrying,
    /// and frees the pending slot.
    #[tokio::test]
    async fn times_out_an_unanswered_action() {
        let hub = Hub::with_ack_timeout(Duration::from_millis(50));
        let owner = principal("t1", "u1", &[]);
        let registration = hub.register(&owner).unwrap();
        let session_id = registration.session.session_id.clone();
        let action = parse_action(r#"{"operation":"theme"}"#).unwrap();
        let started = tokio::time::Instant::now();
        let error = hub.execute(&owner, &session_id, &action).await.unwrap_err();
        assert!(started.elapsed() >= Duration::from_millis(50));
        assert_eq!(error.code(), "MISSING_DATA");
        assert_eq!(error.message(), ACTION_TIMEOUT);
        assert_eq!(registration.session.pending_len(), 0, "the slot is freed");
        // The freed slot accepts another action, which times out too.
        let error = hub.execute(&owner, &session_id, &action).await.unwrap_err();
        assert_eq!(error.code(), "MISSING_DATA");
    }

    /// Refuses scoped callers, unknown sessions and capacity violations.
    #[tokio::test]
    async fn enforces_scopes_ownership_and_capacity() {
        let hub = Arc::new(Hub::with_ack_timeout(Duration::from_secs(30)));
        let owner = principal("t1", "u1", &[]);
        let registration = hub.register(&owner).unwrap();
        let session_id = registration.session.session_id.clone();
        let mut frames = registration.frames;
        let action = parse_action(r#"{"operation":"theme"}"#).unwrap();
        let reader = principal("t1", "u1", &["market:read"]);
        let refused = hub
            .execute(&reader, &session_id, &action)
            .await
            .unwrap_err();
        assert_eq!(refused.code(), "FORBIDDEN");
        assert_eq!(
            refused.message(),
            "strategy:write is required for terminal control"
        );
        let unknown = hub
            .execute(&owner, "00000000000000000000000000000000", &action)
            .await
            .unwrap_err();
        assert_eq!(unknown.code(), "NOT_FOUND");
        assert_eq!(unknown.message(), NO_OWNED_SESSION);
        // Eight pending requests fit; the ninth is refused. The browser
        // never answers, so the slots free only after the long timeout.
        let mut waiting = Vec::new();
        for _ in 0..MAX_PENDING {
            let (hub, owner, session_id, action) = (
                hub.clone(),
                owner.clone(),
                session_id.clone(),
                action.clone(),
            );
            waiting.push(tokio::spawn(async move {
                hub.execute(&owner, &session_id, &action).await
            }));
        }
        for _ in 0..MAX_PENDING {
            tokio::time::timeout(Duration::from_secs(1), frames.recv())
                .await
                .unwrap()
                .unwrap();
        }
        let full = hub.execute(&owner, &session_id, &action).await.unwrap_err();
        assert_eq!(full.code(), "CONFLICT");
        assert_eq!(full.message(), "browser control request capacity exceeded");
        drop(waiting);
    }

    /// Refuses an action whose serialized size exceeds two million
    /// characters.
    #[tokio::test]
    async fn refuses_an_oversized_action() {
        let hub = Hub::with_ack_timeout(Duration::from_millis(50));
        let owner = principal("t1", "u1", &[]);
        let registration = hub.register(&owner).unwrap();
        let session_id = registration.session.session_id.clone();
        let big = "x".repeat(MAX_ACTION_CHARS);
        let action = parse_action(&format!(
            r#"{{"operation":"command","arguments":{{"blob":"{big}"}}}}"#
        ))
        .unwrap();
        let error = hub.execute(&owner, &session_id, &action).await.unwrap_err();
        assert_eq!(error.code(), "CONFLICT");
        assert_eq!(error.message(), "browser control request capacity exceeded");
    }

    /// Refuses registration past the session capacity.
    #[test]
    fn refuses_registration_past_capacity() {
        let hub = Hub::new();
        let owner = principal("t1", "u1", &[]);
        let mut registrations = Vec::new();
        for _ in 0..MAX_SESSIONS {
            registrations.push(hub.register(&owner).unwrap());
        }
        assert!(matches!(hub.register(&owner), Err(HubError::Capacity)));
        assert_eq!(hub.listing(&owner).sessions.len(), MAX_SESSIONS);
        drop(registrations);
    }
}
