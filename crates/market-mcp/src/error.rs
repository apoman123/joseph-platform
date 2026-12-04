// SPDX-License-Identifier: AGPL-3.0-only
//! Structured tool errors returned to the agent.
//!
//! A failed tool call is a `CallToolResult` with `isError: true` whose single
//! text block is a JSON object:
//! `{"error": {"kind", "message", "retryable", "status"?, "code"?, "retry_after_s"?}}`.
//! The `kind` tells an agent whether to fix its arguments, ask the user for
//! permission, wait, or reconcile state. Messages never contain credentials.

use crate::client::UpstreamError;
use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;
use serde_json::json;

/// What went wrong, from the agent's point of view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The arguments do not match the input schema or were refused by the API.
    InvalidParams,
    /// The launch grants or the upstream credential do not allow the call.
    PermissionDenied,
    /// A side-effecting call needs the user's explicit confirmation, which
    /// this client cannot collect.
    ConfirmationRequired,
    /// The user declined or dismissed the confirmation.
    ConfirmationDeclined,
    /// The upstream service is rate limiting this tenant.
    RateLimited,
    /// The upstream service is unreachable, timed out or failed.
    UpstreamUnavailable,
    /// The upstream service refused the request for another reason.
    UpstreamRejected,
    /// The client cancelled the call before it completed.
    Cancelled,
}

/// One tool failure with the details an agent needs to react.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ToolError {
    /// Failure class.
    pub kind: ErrorKind,
    /// Actionable explanation without credentials.
    pub message: String,
    /// Whether repeating the identical call later can succeed.
    pub retryable: bool,
    /// Upstream HTTP status, when the API answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    /// Upstream API error code, when the API answered.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// Seconds to wait before retrying, from the API's `Retry-After`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after_s: Option<u64>,
}

impl ToolError {
    /// Returns a non-retryable error of `kind` explained by `message`.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            retryable: false,
            status: None,
            code: None,
            retry_after_s: None,
        }
    }

    /// Maps an upstream `error` to an agent-facing error. `mutation` marks
    /// calls that may have changed state and so are never marked retryable
    /// after an uncertain outcome.
    pub fn from_upstream(error: UpstreamError, mutation: bool) -> Self {
        let uncertain = if mutation {
            " Mutations were not retried; reconcile their state before trying again."
        } else {
            ""
        };
        match error {
            UpstreamError::Timeout => Self {
                retryable: !mutation,
                ..Self::new(
                    ErrorKind::UpstreamUnavailable,
                    format!("Backend timed out.{uncertain}"),
                )
            },
            UpstreamError::Unavailable => Self {
                retryable: !mutation,
                ..Self::new(
                    ErrorKind::UpstreamUnavailable,
                    format!("Backend unavailable.{uncertain}"),
                )
            },
            UpstreamError::Redirect => Self::new(
                ErrorKind::UpstreamRejected,
                "Backend redirects are refused; configure the service's canonical origin.",
            ),
            UpstreamError::TooLarge => Self::new(
                ErrorKind::UpstreamRejected,
                "Response exceeds sixteen MB; request a smaller result window.",
            ),
            UpstreamError::NotJson => Self::new(
                ErrorKind::UpstreamRejected,
                "Backend returned a non-JSON response.",
            ),
            UpstreamError::Status {
                status,
                code,
                message,
                retry_after_s,
            } => {
                let (kind, retryable) = match status {
                    401 | 403 => (ErrorKind::PermissionDenied, false),
                    429 => (ErrorKind::RateLimited, true),
                    400 | 422 => (ErrorKind::InvalidParams, false),
                    502..=504 => (ErrorKind::UpstreamUnavailable, !mutation),
                    _ => (ErrorKind::UpstreamRejected, false),
                };
                Self {
                    kind,
                    message: format!("{code}: {message}"),
                    retryable,
                    status: Some(status),
                    code: Some(code),
                    retry_after_s,
                }
            }
        }
    }

    /// Converts the error into an `isError` tool result whose text is the
    /// JSON error object.
    pub fn into_result(self) -> CallToolResult {
        let text = json!({ "error": self }).to_string();
        CallToolResult::error(vec![ContentBlock::text(text)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks the status mapping of upstream API errors.
    #[test]
    fn statuses_map_to_kinds() {
        let status = |status| UpstreamError::Status {
            status,
            code: "X".into(),
            message: "m".into(),
            retry_after_s: Some(3),
        };
        assert_eq!(
            ToolError::from_upstream(status(401), false).kind,
            ErrorKind::PermissionDenied
        );
        let limited = ToolError::from_upstream(status(429), true);
        assert_eq!(limited.kind, ErrorKind::RateLimited);
        assert_eq!(limited.retry_after_s, Some(3));
        assert!(limited.retryable);
        let timeout = ToolError::from_upstream(UpstreamError::Timeout, true);
        assert_eq!(timeout.kind, ErrorKind::UpstreamUnavailable);
        assert!(!timeout.retryable);
        assert!(timeout.message.contains("reconcile"));
    }
}
