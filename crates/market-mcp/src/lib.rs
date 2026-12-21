// SPDX-License-Identifier: MIT
//! Joseph's MCP server over the Market and Execution HTTP APIs.
//!
//! The server exposes the same tools, resources and prompts as the Python
//! server in `joseph-market-engine/src/joseph/mcp`, derived from the same
//! OpenAPI contracts, and forwards each call to the fixed upstream origin
//! with the calling tenant's credential: an ordinary user token on stdio,
//! and on Streamable HTTP the stored user token a verified connection
//! grant ([`grants`]) resolves to, never the raw MCP bearer. It never
//! talks to market data providers or brokers directly.
//!
//! Transports: stdio ([`serve_stdio`]) and Streamable HTTP
//! ([`http::router`]), both built on the official `rmcp` SDK.

pub mod catalog;
pub mod client;
pub mod confirm;
pub mod error;
pub mod gate;
pub mod grants;
pub mod http;
pub mod resources;
pub mod server;

use rmcp::{ServiceExt, service::ServerInitializeError};
use server::{Credential, JosephServer, Shared};
use std::sync::Arc;
use thiserror::Error;

/// Why the stdio transport stopped abnormally.
#[derive(Debug, Error)]
pub enum StdioError {
    /// The client did not complete MCP initialization.
    #[error("MCP initialization failed: {0}")]
    Initialize(#[from] Box<ServerInitializeError>),
    /// The session task failed.
    #[error("MCP session failed: {0}")]
    Session(#[from] tokio::task::JoinError),
}

/// Serves one MCP session over stdin/stdout with the tenant `token` until
/// the client closes stdin. Returns an error if initialization fails.
pub async fn serve_stdio(shared: Arc<Shared>, token: &str) -> Result<(), StdioError> {
    let server = JosephServer::new(shared, Credential::Fixed(Arc::from(token)));
    let running = server
        .serve(rmcp::transport::stdio())
        .await
        .map_err(Box::new)?;
    running.waiting().await?;
    Ok(())
}
