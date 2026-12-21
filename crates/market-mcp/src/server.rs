// SPDX-License-Identifier: MIT
//! The MCP server handler shared by the stdio and Streamable HTTP transports.
//!
//! A tool call runs these steps in order and stops at the first failure:
//! resolve the request credential and its grants, validate arguments
//! against the schema and the grants, confirm side effects with the user,
//! wait for a concurrency permit, then send exactly one upstream request.
//! Cancelling the call at any step drops the in-flight request.

use crate::{
    catalog::{Catalog, Operation},
    client::{ApiClient, ApiResponse},
    confirm::{CONFIRM_KEY, Call, ConfirmationPolicy, Confirmations, Outcome},
    error::{ErrorKind, ToolError},
    gate::{self, Grants},
    grants::VerifiedGrant,
    resources,
};
use axum::http::{header::AUTHORIZATION, request::Parts};
use base64::{Engine, engine::general_purpose::STANDARD};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        GetPromptRequestParams, GetPromptResponse, Implementation, ListPromptsResult,
        ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
        ReadResourceResponse, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use tokio::sync::Semaphore;

/// Server name, identical to the Python server's.
pub const SERVER_NAME: &str = "joseph-platform";
/// Instructions sent to clients at negotiation, identical to Python's.
const INSTRUCTIONS: &str = "Use authoritative Joseph capabilities. Respect read/write/trade grants \
     and all backend consent and preview gates.";
/// PNG file signature.
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Largest decoded browser screenshot returned as image content.
const MAX_SCREENSHOT_BYTES: usize = 6_000_000;
/// Prefix of a PNG data URL returned by browser screenshot actions.
const PNG_DATA_URL: &str = "data:image/png;base64,";

/// Operator choices that apply to every session.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Write and trade permissions granted at launch.
    pub grants: Grants,
    /// How side-effecting calls are confirmed.
    pub confirmation: ConfirmationPolicy,
    /// Most upstream requests in flight across all sessions.
    pub max_concurrent_calls: usize,
    /// Longest wait for a legacy client's confirmation answer.
    pub confirmation_timeout: Duration,
}

impl Default for Settings {
    /// Returns read-only grants, per-call confirmation, eight concurrent
    /// calls and a two-minute confirmation timeout.
    fn default() -> Self {
        Self {
            grants: Grants::default(),
            confirmation: ConfirmationPolicy::PerCall,
            max_concurrent_calls: 8,
            confirmation_timeout: Duration::from_secs(120),
        }
    }
}

/// State shared by every session of one server process.
pub struct Shared {
    /// Tool catalog derived from the API contracts.
    catalog: Catalog,
    /// Upstream API client.
    client: ApiClient,
    /// Launch grants.
    grants: Grants,
    /// Bounds concurrent upstream requests.
    permits: Semaphore,
    /// Outstanding confirmations.
    confirmations: Confirmations,
}

impl Shared {
    /// Creates shared state from `catalog`, `client` and operator `settings`.
    pub fn new(catalog: Catalog, client: ApiClient, settings: Settings) -> Arc<Self> {
        Arc::new(Self {
            catalog,
            client,
            grants: settings.grants,
            permits: Semaphore::new(settings.max_concurrent_calls.max(1)),
            confirmations: Confirmations::new(settings.confirmation, settings.confirmation_timeout),
        })
    }

    /// Returns the tool catalog.
    pub fn catalog(&self) -> &Catalog {
        &self.catalog
    }
}

/// Where a session's upstream credential comes from.
#[derive(Clone)]
pub enum Credential {
    /// One token for the whole process, read from the environment (stdio),
    /// with the launch grants.
    Fixed(Arc<str>),
    /// The connection grant of each HTTP request: the
    /// [`VerifiedGrant`] the transport's middleware verified from its
    /// `Authorization: Bearer` header, whose resolved user token and
    /// scopes the calls carry.
    HttpBearer,
}

impl std::fmt::Debug for Credential {
    /// Writes the credential source to `f` without the token.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Fixed(_) => f.write_str("Fixed(***)"),
            Self::HttpBearer => f.write_str("HttpBearer"),
        }
    }
}

/// The MCP handler for one session.
#[derive(Clone)]
pub struct JosephServer {
    /// Process-wide state.
    shared: Arc<Shared>,
    /// Source of the tenant token.
    credential: Credential,
}

impl JosephServer {
    /// Creates a handler over `shared` state taking tokens from `credential`.
    pub fn new(shared: Arc<Shared>, credential: Credential) -> Self {
        Self { shared, credential }
    }

    /// Returns the upstream credential and the grants of the request in
    /// `context`, or a permission error when the connection presented no
    /// credential. Stdio runs on the fixed token with the launch grants;
    /// the HTTP transport stores the [`VerifiedGrant`] its middleware
    /// verified, so every call carries the resolved user token and the
    /// write/trade scopes of the connection, never the raw MCP bearer.
    fn credentials(
        &self,
        context: &RequestContext<RoleServer>,
    ) -> Result<(Arc<str>, Grants), ToolError> {
        match &self.credential {
            Credential::Fixed(inner) => Ok((inner.clone(), self.shared.grants)),
            Credential::HttpBearer => {
                let verified = context
                    .extensions
                    .get::<Parts>()
                    .and_then(|parts| parts.extensions.get::<VerifiedGrant>())
                    .ok_or_else(|| {
                        ToolError::new(
                            ErrorKind::PermissionDenied,
                            "An authenticated MCP connection is required.",
                        )
                    })?;
                Ok((
                    Arc::from(verified.user_token.as_str()),
                    Grants {
                        write: verified.scopes.iter().any(|scope| scope == "write"),
                        trade: verified.scopes.iter().any(|scope| scope == "trade"),
                    },
                ))
            }
        }
    }

    /// Runs every step of `request` for `operation` after the tool lookup.
    async fn run(
        &self,
        operation: &Operation,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ToolError> {
        let (token, grants) = self.credentials(context)?;
        let arguments = request.arguments.clone().unwrap_or_default();
        let api_request = gate::prepare(operation, &arguments, grants)?;
        let principal: [u8; 32] = Sha256::digest(token.as_bytes()).into();
        let call = Call {
            operation,
            arguments: &arguments,
            principal: &principal,
            request_state: request.request_state.as_deref(),
            response: request
                .input_responses
                .as_ref()
                .and_then(|responses| responses.get(CONFIRM_KEY)),
        };
        if let Outcome::InputRequired(result) =
            self.shared.confirmations.confirm(context, call).await?
        {
            return Ok(CallToolResponse::InputRequired(*result));
        }
        let _permit = self.shared.permits.acquire().await.map_err(|_| {
            ToolError::new(
                ErrorKind::UpstreamUnavailable,
                "The server is shutting down.",
            )
        })?;
        let response = self
            .shared
            .client
            .send(api_request, &token)
            .await
            .map_err(|error| ToolError::from_upstream(error, !operation.read_only))?;
        Ok(CallToolResponse::Complete(success(
            operation, response, &token,
        )?))
    }
}

/// Returns the bearer token in `headers`, if present and non-empty.
pub fn bearer(headers: &axum::http::HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then(|| token.to_owned())
}

/// Builds the tool result for a successful upstream `response` to
/// `operation`, masking `token` in browser-reported errors.
fn success(
    operation: &Operation,
    response: ApiResponse,
    token: &str,
) -> Result<CallToolResult, ToolError> {
    let browser_action =
        operation.path.contains("/terminal/") && operation.path.ends_with("/actions");
    if browser_action && response.data.get("ok") == Some(&Value::Bool(false)) {
        let message = response
            .data
            .get("error")
            .map(|value| match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            })
            .unwrap_or_else(|| "browser action failed".into())
            .replace(token, "***");
        return Err(ToolError::new(
            ErrorKind::UpstreamRejected,
            message.chars().take(400).collect::<String>(),
        ));
    }
    let structured = json!({"status": response.status, "data": response.data});
    let content = match screenshot(&response.data)? {
        Some((caption, image)) => vec![
            ContentBlock::text(caption),
            ContentBlock::image(image, "image/png"),
        ],
        None => vec![ContentBlock::text(structured.to_string())],
    };
    let mut result = CallToolResult::success(content);
    result.structured_content = Some(structured);
    Ok(result)
}

/// Returns the caption and base64 PNG of a browser screenshot in `data`, or
/// `None` when the action returned no PNG. Malformed or oversized images are
/// errors.
fn screenshot(data: &Value) -> Result<Option<(String, String)>, ToolError> {
    let Some(artifact) = data
        .get("result")
        .filter(|row| row.get("mime_type").and_then(Value::as_str) == Some("image/png"))
    else {
        return Ok(None);
    };
    let Some(encoded) = artifact
        .get("data_url")
        .and_then(Value::as_str)
        .and_then(|url| url.strip_prefix(PNG_DATA_URL))
    else {
        return Ok(None);
    };
    let raw = STANDARD.decode(encoded).map_err(|_| {
        ToolError::new(
            ErrorKind::UpstreamRejected,
            "Browser screenshot is not valid base64",
        )
    })?;
    if !raw.starts_with(PNG_MAGIC) || raw.len() > MAX_SCREENSHOT_BYTES {
        return Err(ToolError::new(
            ErrorKind::UpstreamRejected,
            "Browser screenshot must be a bounded PNG",
        ));
    }
    let caption = match artifact.get("caption") {
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
        None => "Joseph chart screenshot".into(),
    };
    Ok(Some((caption, encoded.to_owned())))
}

impl ServerHandler for JosephServer {
    /// Returns the server identity, instructions and tool, resource and
    /// prompt capabilities.
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new(SERVER_NAME, env!("CARGO_PKG_VERSION")))
        .with_instructions(INSTRUCTIONS)
    }

    /// Lists every catalog tool in one page; `_request` pagination is unused.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.shared.catalog.tools()))
    }

    /// Returns the definition of tool `name`, used for HTTP header checks.
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.shared
            .catalog
            .operation(name)
            .map(|operation| operation.tool.clone())
    }

    /// Runs tool `request` until it completes or `context` is cancelled.
    /// Unknown tools are a protocol error; every other failure is a
    /// structured `isError` result.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(operation) = self.shared.catalog.operation(&request.name) else {
            return Err(McpError::invalid_params(
                format!("Unknown tool {}; refresh the tool list.", request.name),
                None,
            ));
        };
        let cancelled = context.ct.clone();
        let outcome = tokio::select! {
            biased;
            () = cancelled.cancelled() => {
                let message = if operation.read_only {
                    "The call was cancelled."
                } else {
                    "The call was cancelled. A mutation may already have reached the backend; \
                     reconcile its state before trying again."
                };
                Err(ToolError::new(ErrorKind::Cancelled, message))
            }
            outcome = self.run(operation, &request, &context) => outcome,
        };
        Ok(outcome.unwrap_or_else(|error| CallToolResponse::Complete(error.into_result())))
    }

    /// Lists the capability and SDK resources; `_request` pagination is unused.
    async fn list_resources(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListResourcesResult, McpError> {
        Ok(ListResourcesResult::with_all_items(resources::resources()))
    }

    /// Reads resource `request.uri`, or returns resource-not-found.
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, McpError> {
        resources::read(&request.uri, &self.shared.catalog)
            .map(ReadResourceResponse::Complete)
            .ok_or_else(|| McpError::resource_not_found("Unknown Joseph resource URI", None))
    }

    /// Lists the analysis prompts; `_request` pagination is unused.
    async fn list_prompts(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListPromptsResult, McpError> {
        Ok(ListPromptsResult::with_all_items(resources::prompts()))
    }

    /// Expands prompt `request.name` with its arguments, or returns invalid
    /// params for an unknown prompt.
    async fn get_prompt(
        &self,
        request: GetPromptRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetPromptResponse, McpError> {
        resources::prompt(&request.name, request.arguments.as_ref())
            .map(GetPromptResponse::Complete)
            .ok_or_else(|| McpError::invalid_params("Unknown Joseph prompt", None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderMap;

    /// Checks bearer parsing of the Authorization header.
    #[test]
    fn bearer_tokens_are_parsed() {
        let mut headers = HeaderMap::new();
        assert_eq!(bearer(&headers), None);
        headers.insert(AUTHORIZATION, "Bearer abc".parse().expect("header"));
        assert_eq!(bearer(&headers).as_deref(), Some("abc"));
        headers.insert(AUTHORIZATION, "Basic abc".parse().expect("header"));
        assert_eq!(bearer(&headers), None);
        headers.insert(AUTHORIZATION, "Bearer  ".parse().expect("header"));
        assert_eq!(bearer(&headers), None);
    }

    /// Checks that screenshots must be real PNG data.
    #[test]
    fn screenshots_must_be_png() {
        let fake = json!({"result": {"mime_type": "image/png", "data_url": format!("{PNG_DATA_URL}{}", STANDARD.encode(b"nope"))}});
        assert!(screenshot(&fake).is_err());
        let mut png = PNG_MAGIC.to_vec();
        png.extend_from_slice(b"rest");
        let real = json!({"result": {"mime_type": "image/png", "caption": "c", "data_url": format!("{PNG_DATA_URL}{}", STANDARD.encode(&png))}});
        assert_eq!(
            screenshot(&real)
                .expect("valid")
                .map(|(caption, _)| caption),
            Some("c".to_owned())
        );
        assert_eq!(screenshot(&json!({"ok": true})).expect("none"), None);
    }
}
