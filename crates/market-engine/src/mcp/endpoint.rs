// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! The MCP protocol endpoint at `/mcp` and its public protected-resource
//! metadata, mounted on the market origin beside the management routes.
//!
//! The endpoint reuses the [`joseph_market_mcp`] crate's catalog, gate,
//! upstream client, error shaping and resources instead of re-declaring
//! them, but runs its own [`EngineServer`] handler because the Python
//! semantics are per-request: every call takes its write/trade grants
//! from the verified MCP token's `scope` claim and carries the upstream
//! user credential [`verify::McpVerifier`] resolved for the token's owner,
//! never the raw MCP bearer. The upstream Market calls go to this engine's
//! own origin (loopback), the faithful Rust equivalent of the Python
//! service's `httpx.ASGITransport(app=app)` market client.
//!
//! [`McpVerifier`] (`verify.rs`) runs the Python `verify_token`/`resolve`
//! port on every `/mcp` request; the refusal shapes mirror the Python MCP
//! SDK's bearer middleware.

use super::connections::ConnectionStore;
use super::control::{ControlConfig, control_router};
use super::sessions::Hub;
use super::verify::{McpVerifier, VerifiedMcp};
use crate::api::auth::Authenticator;
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header::WWW_AUTHENTICATE, request::Parts},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use joseph_market_mcp::{
    catalog::{Catalog, Operation},
    client::{ApiClient, ApiResponse},
    error::{ErrorKind, ToolError},
    gate::{self, Grants},
    http::MCP_PATH,
    resources,
    server::{SERVER_NAME, bearer},
};
use rmcp::{
    ErrorData as McpError, RoleServer, ServerHandler,
    model::{
        CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock,
        GetPromptRequestParams, GetPromptResponse, Implementation, ListPromptsResult,
        ListResourcesResult, ListToolsResult, PaginatedRequestParams, ReadResourceRequestParams,
        ReadResourceResponse, ServerCapabilities, ServerConfig, Tool,
    },
    service::RequestContext,
    transport::{
        StreamableHttpServerConfig, StreamableHttpService,
        streamable_http_server::session::local::LocalSessionManager,
    },
};
use serde_json::{Value, json};
use std::{fmt, sync::Arc, time::Duration};
use tokio::sync::Semaphore;

/// Server version, identical to the Python server's `version="1.0.0"`.
const SERVER_VERSION: &str = "1.0.0";
/// Instructions sent to clients at negotiation, identical to the Python
/// server's and the sibling crate's.
const INSTRUCTIONS: &str = "Use authoritative Joseph capabilities. Respect read/write/trade grants \
     and all backend consent and preview gates.";
/// Largest accepted POST body, leaving room for a two-MB tool input, as
/// the sibling crate's transport configures it.
const MAX_BODY_BYTES: usize = 4 * 1024 * 1024;
/// PNG file signature.
const PNG_MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
/// Largest decoded browser screenshot returned as image content.
const MAX_SCREENSHOT_BYTES: usize = 6_000_000;
/// Prefix of a PNG data URL returned by browser screenshot actions.
const PNG_DATA_URL: &str = "data:image/png;base64,";

/// Everything the endpoint needs beyond the engine's own state; the
/// composition root builds it from the environment and the same store the
/// management routes' [`super::connections::Authority`] uses.
pub struct EndpointConfig {
    /// Grant and signing-key storage shared with the management routes.
    pub store: Arc<dyn ConnectionStore>,
    /// Canonical public MCP URL (`JOSEPH_MCP_PUBLIC_URL`), the token
    /// audience and issuer.
    pub resource: String,
    /// Explicit signing key override (`JOSEPH_MCP_SIGNING_KEY`); `None`
    /// reads the stored or generated key like the authority does.
    pub signing_key: Option<String>,
    /// Upstream identities verified MCP owners resolve to.
    pub dev_tokens: Vec<super::verify::DevToken>,
    /// This engine's own reachable origin; every Market tool call is
    /// forwarded there with the resolved user credential.
    pub market_origin: String,
    /// Execution API origin (`JOSEPH_EXECUTION_URL`).
    pub execution_origin: String,
    /// Per-request upstream timeout; the Python gateway uses 45 seconds.
    pub timeout: Duration,
    /// Browser origins allowed on `/mcp` and the control WebSocket
    /// (`JOSEPH_CORS_ORIGINS`).
    pub cors_origins: Vec<String>,
    /// Additional allowed `Host` values for `/mcp`.
    pub allowed_hosts: Vec<String>,
    /// Most upstream requests in flight across all sessions.
    pub max_concurrent_calls: usize,
    /// Terminal hub for browser control; `None` disables the control
    /// WebSocket route.
    pub terminal_sessions: Option<Arc<Hub>>,
    /// Ordinary-user authenticator for the control WebSocket's first
    /// frame; `None` disables the control WebSocket route.
    pub authenticator: Option<Arc<dyn Authenticator>>,
}

impl fmt::Debug for EndpointConfig {
    /// Writes the configuration without the signing key or tokens.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EndpointConfig")
            .field("resource", &self.resource)
            .field("market_origin", &self.market_origin)
            .field("execution_origin", &self.execution_origin)
            .field("dev_token_count", &self.dev_tokens.len())
            .field("cors_origins", &self.cors_origins)
            .finish_non_exhaustive()
    }
}

/// Failure of the endpoint construction.
#[derive(Debug, thiserror::Error)]
pub enum EndpointError {
    /// The verifier configuration failed.
    #[error(transparent)]
    Verify(#[from] super::verify::VerifyError),
    /// The bundled API contracts are malformed.
    #[error(transparent)]
    Catalog(#[from] joseph_market_mcp::catalog::CatalogError),
    /// An upstream origin or timeout is invalid.
    #[error(transparent)]
    Client(#[from] joseph_market_mcp::client::ConfigError),
}

/// The constructed endpoint state shared by every request.
pub struct Endpoint {
    verifier: Arc<McpVerifier>,
    catalog: Catalog,
    client: ApiClient,
    permits: Semaphore,
    wellknown_path: String,
    metadata_url: String,
    hosts: Vec<String>,
    origins: Vec<String>,
    control: Option<ControlConfig>,
}

impl Endpoint {
    /// Validates the configuration, builds the verifier, catalog and
    /// upstream client, and derives the transport allowlists from the
    /// resource URL like the Python `install` does.
    pub async fn new(config: EndpointConfig) -> Result<Self, EndpointError> {
        let verifier = Arc::new(
            McpVerifier::new(
                config.store,
                &config.resource,
                config.signing_key.as_deref(),
                config.dev_tokens,
            )
            .await?,
        );
        let catalog = Catalog::bundled()?;
        let client = ApiClient::new(
            &config.market_origin,
            &config.execution_origin,
            config.timeout,
        )?;
        let resource = verifier.resource().to_owned();
        let (scheme, authority) = match resource.split_once("://") {
            Some((scheme, rest)) => {
                let authority = match rest.find('/') {
                    Some(index) => &rest[..index],
                    None => rest,
                };
                (Some(scheme), authority.to_owned())
            }
            None => (None, String::new()),
        };
        // The Python hosts: loopback names plus the public netloc; rmcp
        // matches a bare host at any port.
        let mut hosts = vec![
            "localhost".to_owned(),
            "127.0.0.1".to_owned(),
            "::1".to_owned(),
            "[::1]".to_owned(),
        ];
        if !authority.is_empty() {
            hosts.push(authority.clone());
        }
        hosts.extend(config.allowed_hosts);
        // The Python origins: the CORS list plus the public origin.
        let mut origins = config.cors_origins.clone();
        if let Some(scheme) = scheme {
            origins.push(format!("{scheme}://{authority}"));
        }
        let control = match (config.terminal_sessions, config.authenticator) {
            (Some(hub), Some(authenticator)) => Some(ControlConfig {
                hub,
                authenticator,
                origins: config.cors_origins.clone(),
            }),
            _ => None,
        };
        let wellknown_path = verifier.wellknown_path();
        let metadata_url = verifier.resource_metadata_url();
        Ok(Self {
            verifier,
            catalog,
            client,
            permits: Semaphore::new(config.max_concurrent_calls.max(1)),
            wellknown_path,
            metadata_url,
            hosts,
            origins,
            control,
        })
    }
}

/// Returns the router serving `/mcp`, the protected-resource metadata and
/// the browser-control WebSocket; merging it beside the v1 routes puts
/// the whole MCP surface on the market origin. The `/mcp` requests are
/// authenticated by the endpoint itself (MCP connection bearers, never
/// ordinary user tokens), so the router must be merged outside the v1
/// principal guard.
pub fn endpoint_router(endpoint: Endpoint) -> Router {
    let Endpoint {
        verifier,
        catalog,
        client,
        permits,
        wellknown_path,
        metadata_url,
        hosts,
        origins,
        control,
    } = endpoint;
    let resource = verifier.resource().to_owned();
    let server = EngineServer::new(Arc::new(ServerState {
        catalog,
        client,
        permits,
    }));
    // The Python transport: stateless HTTP with JSON responses, DNS
    // rebinding protection and a bounded body.
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .with_allowed_hosts(hosts)
        .with_allowed_origins(origins)
        .enforce_origin_validation()
        .with_max_request_body_bytes(MAX_BODY_BYTES);
    let service = StreamableHttpService::new(
        move || Ok(server.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let auth_state = Arc::new(AuthState {
        verifier: verifier.clone(),
        metadata_url,
    });
    let mut router = Router::new().nest_service(MCP_PATH, service).route(
        &wellknown_path,
        get(move || {
            let resource = resource.clone();
            async move {
                Json(json!({
                    "resource": resource,
                    "scopes_supported": ["read", "write", "trade"],
                    "bearer_methods_supported": ["header"],
                    "resource_name": "Joseph MCP (manual bearer grants)",
                }))
            }
        }),
    );
    if let Some(control) = control {
        router = router.merge(control_router(control));
    }
    router.layer(middleware::from_fn_with_state(auth_state, authenticate_mcp))
}

/// State of the `/mcp` authentication middleware.
#[derive(Clone)]
struct AuthState {
    verifier: Arc<McpVerifier>,
    metadata_url: String,
}

/// Verifies the MCP connection bearer of every `/mcp` request and stores
/// the resolved identity in the request extensions; the well-known
/// metadata and the first-frame-authenticated control WebSocket pass
/// through unauthenticated, exactly like the Python SDK guards only the
/// streamable application.
async fn authenticate_mcp(
    State(state): State<Arc<AuthState>>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    if path != MCP_PATH && !path.starts_with(&format!("{MCP_PATH}/")) {
        return next.run(request).await;
    }
    let Some(token) = bearer(request.headers()) else {
        return auth_refusal(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "Authentication required",
            &state.metadata_url,
        );
    };
    let Some(verified) = state.verifier.verify(&token).await else {
        return auth_refusal(
            StatusCode::UNAUTHORIZED,
            "invalid_token",
            "Authentication required",
            &state.metadata_url,
        );
    };
    if !verified.scopes.iter().any(|scope| scope == "read") {
        return auth_refusal(
            StatusCode::FORBIDDEN,
            "insufficient_scope",
            "Required scope: read",
            &state.metadata_url,
        );
    }
    request.extensions_mut().insert(verified);
    next.run(request).await
}

/// Returns the Python SDK's bearer refusal: the JSON error body and the
/// `WWW-Authenticate` header with the resource metadata URL.
fn auth_refusal(
    status: StatusCode,
    error: &str,
    description: &str,
    metadata_url: &str,
) -> Response {
    let mut response =
        Json(json!({"error": error, "error_description": description})).into_response();
    *response.status_mut() = status;
    let www_authenticate = format!(
        "Bearer error=\"{error}\", error_description=\"{description}\", resource_metadata=\"{metadata_url}\""
    );
    if let Ok(value) = HeaderValue::from_str(&www_authenticate) {
        response.headers_mut().insert(WWW_AUTHENTICATE, value);
    }
    response
}

/// Process-wide state of the protocol handler.
struct ServerState {
    catalog: Catalog,
    client: ApiClient,
    permits: Semaphore,
}

/// The MCP handler of one session: like the sibling crate's
/// `JosephServer`, but every call takes its grants and upstream
/// credential from the verified MCP connection instead of the process
/// launch and the raw bearer.
#[derive(Clone)]
struct EngineServer {
    inner: Arc<ServerState>,
}

impl EngineServer {
    /// Creates the handler over `inner` state.
    fn new(inner: Arc<ServerState>) -> Self {
        Self { inner }
    }

    /// Runs every step of `request` for `operation`: resolve the grants
    /// and credential from the verified connection, validate against the
    /// schema and grants, wait for a concurrency permit, then send exactly
    /// one upstream request with the resolved user credential.
    async fn run(
        &self,
        operation: &Operation,
        request: &CallToolRequestParams,
        context: &RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, ToolError> {
        let verified = context
            .extensions
            .get::<Parts>()
            .and_then(|parts| parts.extensions.get::<VerifiedMcp>())
            .ok_or_else(|| {
                ToolError::new(
                    ErrorKind::PermissionDenied,
                    "An authenticated MCP connection is required.",
                )
            })?;
        let arguments = request.arguments.clone().unwrap_or_default();
        let grants = Grants {
            write: verified.scopes.iter().any(|scope| scope == "write"),
            trade: verified.scopes.iter().any(|scope| scope == "trade"),
        };
        let api_request = gate::prepare(operation, &arguments, grants)?;
        // The Python gateway's replay-trade rule, which the shared gate
        // does not carry: replay trades stay paper-only without trade.
        if !grants.trade
            && operation.path.contains("/terminal/")
            && let Some(Value::Object(body)) = arguments.get("body")
            && body.get("operation").and_then(Value::as_str) == Some("replay_trade")
        {
            return Err(ToolError::new(
                ErrorKind::PermissionDenied,
                "Trading permission is required for replay trades; \
                 they remain paper-only and pass every preview and risk gate.",
            ));
        }
        let _permit = self.inner.permits.acquire().await.map_err(|_| {
            ToolError::new(
                ErrorKind::UpstreamUnavailable,
                "The server is shutting down.",
            )
        })?;
        let response = self
            .inner
            .client
            .send(api_request, &verified.user_token)
            .await
            .map_err(|error| ToolError::from_upstream(error, !operation.read_only))?;
        Ok(CallToolResponse::Complete(success(
            operation,
            response,
            &verified.user_token,
        )?))
    }
}

impl ServerHandler for EngineServer {
    /// Returns the server identity, instructions and tool, resource and
    /// prompt capabilities, as the Python server advertises them.
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_prompts()
                .build(),
        )
        .with_server_info(Implementation::new(SERVER_NAME, SERVER_VERSION))
        .with_instructions(INSTRUCTIONS)
    }

    /// Lists every catalog tool in one page; `_request` pagination is unused.
    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        Ok(ListToolsResult::with_all_items(self.inner.catalog.tools()))
    }

    /// Returns the definition of tool `name`, used for HTTP header checks.
    fn get_tool(&self, name: &str) -> Option<Tool> {
        self.inner
            .catalog
            .operation(name)
            .map(|operation| operation.tool.clone())
    }

    /// Runs tool `request` until it completes or `context` is cancelled.
    /// The Python protocol renders an unknown tool as an `isError` result,
    /// not a protocol error; every other failure is a structured `isError`
    /// result.
    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        let Some(operation) = self.inner.catalog.operation(&request.name) else {
            return Ok(CallToolResponse::Complete(
                ToolError::new(
                    ErrorKind::InvalidParams,
                    "Unknown tool; refresh the capability catalog.",
                )
                .into_result(),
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
        resources::read(&request.uri, &self.inner.catalog)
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

/// Builds the tool result for a successful upstream `response` to
/// `operation`, masking `token` in browser-reported errors. Mirrors the
/// sibling crate's private shaping: the Python protocol and gateway both
/// refuse a browser action reporting `ok: false`.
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
/// errors. Mirrors the sibling crate's private shaping of the Python
/// protocol's `_screenshot_result`.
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Checks that a browser refusal masks the credential and stays bounded.
    #[test]
    fn browser_failures_mask_the_credential() {
        let schema: serde_json::Map<String, Value> =
            json!({"type": "object"}).as_object().unwrap().clone();
        let operation = joseph_market_mcp::catalog::Operation {
            tool: Tool::new(
                "market_post_terminal_sessions_x_actions",
                "test",
                Arc::new(schema),
            ),
            service: joseph_market_mcp::catalog::Service::Market,
            method: reqwest::Method::POST,
            path: "/v1/terminal/sessions/{session_id}/actions".to_owned(),
            read_only: false,
            trading: false,
            validator: jsonschema::validator_for(&json!({})).unwrap(),
        };
        let response = ApiResponse {
            status: 200,
            data: json!({"ok": false, "error": "secret user-token exploded"}),
        };
        let error = success(&operation, response, "user-token").unwrap_err();
        assert_eq!(error.kind, ErrorKind::UpstreamRejected);
        assert!(!error.message.contains("user-token"));
        assert!(error.message.contains("***"));
    }

    /// Checks that screenshots must be real bounded PNG data.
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
