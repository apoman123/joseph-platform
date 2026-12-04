// SPDX-License-Identifier: AGPL-3.0-only
//! The explicit user confirmation required before a side-effecting call.
//!
//! The Python server treats the user's explicit choice of write or trading
//! permission (a connection grant, or `--allow-write`/`--allow-trading` at
//! launch) as the confirmation for every later mutation. This server keeps
//! that model as [`ConfirmationPolicy::Grant`] and by default adds a per-call
//! confirmation through MCP elicitation, without changing any tool's input
//! schema:
//!
//! * clients on `2026-07-28` receive an `input_required` result carrying an
//!   `elicitation/create` form and an opaque `requestState`; they retry the
//!   same call with the user's answer (multi round-trip requests);
//! * clients on earlier revisions receive a server-to-client
//!   `elicitation/create` request while the call waits;
//! * clients that cannot elicit receive a `confirmation_required` error.
//!
//! A confirmation is bound to the caller's credential, the tool and the exact
//! arguments, expires after five minutes and is used at most once.

use crate::{
    catalog::Operation,
    error::{ErrorKind, ToolError},
};
use rand::RngCore;
use rmcp::{
    RoleServer,
    model::{
        ElicitRequest, ElicitRequestParams, ElicitResult, ElicitationAction, InputRequest,
        InputRequests, InputRequiredResult, JsonObject, ProtocolVersion,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant},
};

/// Key of the confirmation form inside `inputRequests`/`inputResponses`.
pub const CONFIRM_KEY: &str = "confirm";
/// How long an issued confirmation stays valid.
const CONFIRMATION_TTL: Duration = Duration::from_secs(300);
/// Most outstanding confirmations kept; the oldest are dropped first.
const MAX_PENDING: usize = 256;
/// Longest argument preview shown to the user.
const MAX_PREVIEW_CHARS: usize = 2_000;

/// How side-effecting calls are confirmed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ConfirmationPolicy {
    /// Every side-effecting call asks the user through elicitation.
    #[default]
    PerCall,
    /// The launch-time write/trade grant is the confirmation, as in Python.
    Grant,
}

/// Result of the confirmation step for one call.
#[derive(Debug)]
pub enum Outcome {
    /// The user confirmed this call, or the policy does not ask.
    Confirmed,
    /// The client must ask the user and retry with the answer.
    InputRequired(Box<InputRequiredResult>),
}

/// The call being confirmed.
pub struct Call<'a> {
    /// Operation the call invokes.
    pub operation: &'a Operation,
    /// Tool arguments exactly as received.
    pub arguments: &'a JsonObject,
    /// Opaque fingerprint of the caller's credential.
    pub principal: &'a [u8; 32],
    /// `requestState` echoed by a 2026-07-28 client, if any.
    pub request_state: Option<&'a str>,
    /// The user's answer from a 2026-07-28 retry, if any.
    pub response: Option<&'a Value>,
}

/// One issued, not yet answered confirmation.
struct Pending {
    /// Digest of the credential, tool and arguments it covers.
    fingerprint: [u8; 32],
    /// When it stops being accepted.
    expires: Instant,
}

/// Issues and checks confirmations for every session of one server.
pub struct Confirmations {
    /// Selected policy.
    policy: ConfirmationPolicy,
    /// How long a legacy elicitation request may wait for the user.
    timeout: Duration,
    /// Outstanding 2026-07-28 confirmations keyed by request state.
    pending: Mutex<HashMap<String, Pending>>,
}

impl Confirmations {
    /// Creates a confirmation store with `policy`, waiting at most `timeout`
    /// for a legacy client's answer.
    pub fn new(policy: ConfirmationPolicy, timeout: Duration) -> Self {
        Self {
            policy,
            timeout,
            pending: Mutex::new(HashMap::new()),
        }
    }

    /// Returns the configured policy.
    pub fn policy(&self) -> ConfirmationPolicy {
        self.policy
    }

    /// Confirms `call` with the user reachable through `context`. Read-only
    /// operations and the grant policy need no confirmation. Returns a
    /// confirmation error when the client cannot ask or the user declines.
    pub async fn confirm(
        &self,
        context: &RequestContext<RoleServer>,
        call: Call<'_>,
    ) -> Result<Outcome, ToolError> {
        if call.operation.read_only || self.policy == ConfirmationPolicy::Grant {
            return Ok(Outcome::Confirmed);
        }
        let fingerprint = fingerprint(&call);
        if let Some(state) = call.request_state {
            return self.redeem(state, &fingerprint, call.response);
        }
        let can_elicit = context
            .client_capabilities()
            .is_some_and(|capabilities| capabilities.elicitation.is_some());
        if !can_elicit {
            return Err(ToolError::new(
                ErrorKind::ConfirmationRequired,
                format!(
                    "{} changes user state and needs the user's explicit confirmation, but this \
                     client does not support MCP elicitation. Use an elicitation-capable client, \
                     or restart the server with --confirm grant to treat the launch permission \
                     as the confirmation.",
                    call.operation.tool.name
                ),
            ));
        }
        let params = form(&call)?;
        if uses_input_required(context) {
            let state = self.issue(fingerprint);
            let request: ElicitRequest = serde_json::from_value(json!({
                "method": "elicitation/create",
                "params": params,
            }))
            .map_err(|_| internal())?;
            let mut requests = InputRequests::new();
            requests.insert(CONFIRM_KEY.to_owned(), InputRequest::Elicitation(request));
            return Ok(Outcome::InputRequired(Box::new(InputRequiredResult::new(
                Some(requests),
                Some(state),
            ))));
        }
        let params: ElicitRequestParams = serde_json::from_value(params).map_err(|_| internal())?;
        let answer = context
            .peer
            .create_elicitation_with_timeout(params, Some(self.timeout))
            .await
            .map_err(|_| {
                ToolError::new(
                    ErrorKind::ConfirmationRequired,
                    "The confirmation request failed or timed out; nothing was sent upstream.",
                )
            })?;
        decide(&answer)
    }

    /// Stores a new confirmation for `fingerprint` and returns its state.
    fn issue(&self, fingerprint: [u8; 32]) -> String {
        let mut bytes = [0_u8; 24];
        rand::rng().fill_bytes(&mut bytes);
        let state: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
        let now = Instant::now();
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner());
        pending.retain(|_, row| row.expires > now);
        if pending.len() >= MAX_PENDING
            && let Some(oldest) = pending
                .iter()
                .min_by_key(|(_, row)| row.expires)
                .map(|(key, _)| key.clone())
        {
            pending.remove(&oldest);
        }
        pending.insert(
            state.clone(),
            Pending {
                fingerprint,
                expires: now + CONFIRMATION_TTL,
            },
        );
        state
    }

    /// Consumes confirmation `state` for `fingerprint` and evaluates the
    /// user's `response`.
    fn redeem(
        &self,
        state: &str,
        fingerprint: &[u8; 32],
        response: Option<&Value>,
    ) -> Result<Outcome, ToolError> {
        let entry = self
            .pending
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .remove(state);
        let valid = entry
            .is_some_and(|row| row.expires > Instant::now() && &row.fingerprint == fingerprint);
        if !valid {
            return Err(ToolError::new(
                ErrorKind::ConfirmationRequired,
                "The confirmation expired or belongs to a different call; call the tool again \
                 without requestState.",
            ));
        }
        let answer = response
            .and_then(|value| serde_json::from_value::<ElicitResult>(value.clone()).ok())
            .ok_or_else(|| {
                ToolError::new(
                    ErrorKind::ConfirmationRequired,
                    "The retry carried no answer to the confirmation form.",
                )
            })?;
        decide(&answer)
    }
}

/// Returns true when the request negotiated `2026-07-28` or later, where
/// server-to-client requests are replaced by `input_required` results.
fn uses_input_required(context: &RequestContext<RoleServer>) -> bool {
    context
        .protocol_version()
        .is_some_and(|version| version.as_str() >= ProtocolVersion::V_2026_07_28.as_str())
}

/// Returns `Confirmed` only for an accepted form whose `confirm` is true.
fn decide(answer: &ElicitResult) -> Result<Outcome, ToolError> {
    let confirmed = answer.action == ElicitationAction::Accept
        && answer
            .content
            .as_ref()
            .and_then(|content| content.get(CONFIRM_KEY))
            .and_then(Value::as_bool)
            == Some(true);
    if confirmed {
        Ok(Outcome::Confirmed)
    } else {
        Err(ToolError::new(
            ErrorKind::ConfirmationDeclined,
            "The user did not confirm this call; nothing was sent upstream. Do not retry \
             unless the user asks again.",
        ))
    }
}

/// Returns the elicitation form parameters describing `call` to the user.
fn form(call: &Call<'_>) -> Result<Value, ToolError> {
    let operation = call.operation;
    let mut arguments = Value::Object(call.arguments.clone()).to_string();
    if arguments.chars().count() > MAX_PREVIEW_CHARS {
        arguments = arguments
            .chars()
            .take(MAX_PREVIEW_CHARS)
            .collect::<String>()
            + "…";
    }
    let effect = if operation.trading {
        "It can change orders, positions, risk or trading consent."
    } else {
        "It changes your Joseph data."
    };
    let message = format!(
        "Allow the agent to call {name}: {method} {path} on the {service} API? {effect}\nArguments: {arguments}",
        name = operation.tool.name,
        method = operation.method,
        path = operation.path,
        service = operation.service,
    );
    Ok(json!({
        "mode": "form",
        "message": message,
        "requestedSchema": {
            "type": "object",
            "properties": {
                CONFIRM_KEY: {
                    "type": "boolean",
                    "title": "Run this call",
                    "description": "Confirm this one call. Later calls ask again.",
                    "default": false
                }
            },
            "required": [CONFIRM_KEY]
        }
    }))
}

/// Returns the digest binding a confirmation to the caller, tool and arguments.
fn fingerprint(call: &Call<'_>) -> [u8; 32] {
    let mut digest = Sha256::new();
    digest.update(call.principal);
    digest.update(call.operation.tool.name.as_bytes());
    digest.update([0]);
    digest.update(Value::Object(call.arguments.clone()).to_string().as_bytes());
    digest.finalize().into()
}

/// Returns the error for a form that could not be encoded, which would be a
/// bug in this module.
fn internal() -> ToolError {
    ToolError::new(
        ErrorKind::ConfirmationRequired,
        "The confirmation form could not be built; nothing was sent upstream.",
    )
}
