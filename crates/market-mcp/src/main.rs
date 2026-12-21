// SPDX-License-Identifier: MIT
//! Runs Joseph's MCP server over stdio or Streamable HTTP.
//!
//! Stdout belongs to the protocol in stdio mode; diagnostics go to stderr
//! and never include a token.

use clap::{Args, Parser, Subcommand, ValueEnum};
use joseph_market_mcp::{
    catalog::Catalog,
    client::ApiClient,
    confirm::ConfirmationPolicy,
    gate::Grants,
    grants::{self, GrantVerifier},
    http::{self, HttpOptions, MCP_PATH},
    serve_stdio,
    server::{Settings, Shared},
};
use joseph_market_store::ConnectionStore;
use std::{env, net::SocketAddr, process::ExitCode, sync::Arc, time::Duration};
use tokio_util::sync::CancellationToken;

/// Environment variable holding the tenant token for stdio mode.
const TOKEN_ENV: &str = "JOSEPH_MCP_USER_TOKEN";

/// Command-line options.
#[derive(Parser)]
#[command(
    version,
    about = "Joseph MCP server over the Market and Execution HTTP APIs"
)]
struct Options {
    /// Settings shared by both transports.
    #[command(flatten)]
    common: Common,
    /// Transport to serve.
    #[command(subcommand)]
    transport: Transport,
}

/// Settings shared by both transports.
#[derive(Args)]
struct Common {
    /// Market API origin.
    #[arg(long, global = true, default_value = "http://localhost:8000")]
    market_url: String,
    /// Execution API origin.
    #[arg(long, global = true, default_value = "http://localhost:8100")]
    execution_url: String,
    /// Allow tools that change user state.
    #[arg(long, global = true)]
    allow_write: bool,
    /// Allow trading tools; requires --allow-write.
    #[arg(long, global = true)]
    allow_trading: bool,
    /// How side-effecting calls are confirmed with the user.
    #[arg(long, global = true, value_enum, default_value = "per-call")]
    confirm: Confirm,
    /// Most upstream requests in flight at once.
    #[arg(long, global = true, default_value = "8")]
    max_concurrent_calls: usize,
    /// Upstream request timeout in seconds.
    #[arg(long, global = true, default_value = "45")]
    timeout_secs: u64,
}

/// Confirmation policy choices.
#[derive(Clone, Copy, ValueEnum)]
enum Confirm {
    /// Ask the user through MCP elicitation for every side-effecting call.
    PerCall,
    /// Treat --allow-write/--allow-trading as the confirmation (Python behavior).
    Grant,
}

/// Transport choices.
#[derive(Subcommand)]
enum Transport {
    /// Serve one session over stdin/stdout using JOSEPH_MCP_USER_TOKEN.
    Stdio,
    /// Serve Streamable HTTP at /mcp; each request presents its own
    /// connection grant.
    Http {
        /// Listen address. Non-loopback addresses need --allow-remote.
        #[arg(long, default_value = "127.0.0.1:8765")]
        bind: SocketAddr,
        /// Permit a non-loopback listen address; terminate TLS in front of it.
        #[arg(long)]
        allow_remote: bool,
        /// Additional allowed Host header value. Repeatable.
        #[arg(long = "allowed-host")]
        allowed_hosts: Vec<String>,
        /// Allowed browser Origin, e.g. http://localhost:3000. Repeatable.
        #[arg(long = "allowed-origin")]
        allowed_origins: Vec<String>,
    },
}

/// Parses options, builds the server and runs the chosen transport.
/// Returns exit code 1 after a startup or session failure.
#[tokio::main]
async fn main() -> ExitCode {
    let options = Options::parse();
    match run(options).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("joseph-market-mcp: {message}");
            ExitCode::FAILURE
        }
    }
}

/// Runs the server described by `options` until the client or a signal
/// ends it. Returns a secret-free message on failure.
async fn run(options: Options) -> Result<(), String> {
    let common = options.common;
    if common.allow_trading && !common.allow_write {
        return Err("--allow-trading also requires --allow-write".into());
    }
    let settings = Settings {
        grants: Grants {
            write: common.allow_write,
            trade: common.allow_trading,
        },
        confirmation: match common.confirm {
            Confirm::PerCall => ConfirmationPolicy::PerCall,
            Confirm::Grant => ConfirmationPolicy::Grant,
        },
        max_concurrent_calls: common.max_concurrent_calls,
        ..Settings::default()
    };
    let catalog = Catalog::bundled().map_err(|error| error.to_string())?;
    let client = ApiClient::new(
        &common.market_url,
        &common.execution_url,
        Duration::from_secs(common.timeout_secs),
    )
    .map_err(|error| error.to_string())?;
    let shared = Shared::new(catalog, client, settings);
    match options.transport {
        Transport::Stdio => {
            let token = env::var(TOKEN_ENV).unwrap_or_default();
            if token.trim().is_empty() {
                return Err(format!("set {TOKEN_ENV} to an existing user token"));
            }
            serve_stdio(shared, token.trim())
                .await
                .map_err(|error| error.to_string())
        }
        Transport::Http {
            bind,
            allow_remote,
            allowed_hosts,
            allowed_origins,
        } => {
            if !bind.ip().is_loopback() && !allow_remote {
                return Err(format!(
                    "{bind} is not a loopback address; pass --allow-remote to listen on it"
                ));
            }
            // The HTTP transport verifies connection grants, so it reads
            // the same database the Market service issues and revokes
            // them in, and resolves them to the configured user
            // identities.
            let database_url = env::var("JOSEPH_RUST_DATABASE_URL")
                .unwrap_or_default()
                .trim()
                .to_owned();
            if database_url.is_empty() {
                return Err("the HTTP transport verifies connection grants; set \
                     JOSEPH_RUST_DATABASE_URL to the Market database"
                    .into());
            }
            let store: Arc<dyn ConnectionStore> = Arc::new(
                joseph_market_store::SqlConnections::connect(&database_url)
                    .await
                    .map_err(|error| error.to_string())?,
            );
            let dev_tokens =
                grants::parse_dev_tokens(&env::var("JOSEPH_RUST_DEV_TOKENS").unwrap_or_default())
                    .map_err(|error| error.to_string())?;
            let grants = GrantVerifier::from_env(store, dev_tokens)
                .await
                .map_err(|error| error.to_string())?;
            let shutdown = CancellationToken::new();
            let router = http::router(
                shared,
                &HttpOptions {
                    allowed_hosts,
                    allowed_origins,
                },
                Arc::new(grants),
                shutdown.clone(),
            );
            let listener = tokio::net::TcpListener::bind(bind)
                .await
                .map_err(|error| format!("cannot listen on {bind}: {error}"))?;
            let address = listener
                .local_addr()
                .map_err(|error| format!("cannot read the listen address: {error}"))?;
            eprintln!("joseph-market-mcp: serving http://{address}{MCP_PATH}");
            axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = tokio::signal::ctrl_c().await;
                    shutdown.cancel();
                })
                .await
                .map_err(|error| format!("HTTP server failed: {error}"))
        }
    }
}
