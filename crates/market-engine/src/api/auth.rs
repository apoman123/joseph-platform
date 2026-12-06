// SPDX-License-Identifier: MIT
//! Bearer-token authentication with the Python Market service's interface.
//!
//! An [`Authenticator`] resolves a token to a tenant-scoped [`Principal`].
//! [`StaticTokens`] reads the `token:tenant:user` list format of
//! `JOSEPH_DEV_TOKENS` and compares tokens in constant time; an identity
//! provider would implement the same port. [`AuthPolicy`] decides whether
//! the v1 routes require a principal. It is off by default, because the
//! helper listens on loopback behind the Market service.

use super::error::V1Error;
use axum::{
    extract::{Request, State},
    http::header,
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::{collections::BTreeSet, fmt, sync::Arc};

/// Message for a request that carries no credentials.
pub const SIGN_IN: &str = "Sign in to use this endpoint.";
/// Message for an unknown or expired token.
pub const INVALID_TOKEN: &str = "The session token is invalid or expired.";
/// Message for a malformed `Authorization` header.
pub const BEARER_ONLY: &str = "Use an Authorization: Bearer <token> header.";

/// Authenticated caller and the tenant whose data it may read.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Principal {
    /// Tenant the caller acts for.
    pub tenant_id: String,
    /// User the token belongs to.
    pub user_id: String,
    /// Granted scopes such as `market:read`.
    pub scopes: BTreeSet<String>,
}

/// Failure to authenticate a request.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum AuthError {
    /// No token or header was supplied.
    #[error("{SIGN_IN}")]
    Missing,
    /// The header is not `Bearer <token>`.
    #[error("{BEARER_ONLY}")]
    Malformed,
    /// The token is unknown or expired.
    #[error("{INVALID_TOKEN}")]
    Invalid,
}

impl From<AuthError> for V1Error {
    /// Maps `err` to a 401 `UNAUTHENTICATED` response.
    fn from(err: AuthError) -> Self {
        V1Error::unauthenticated(err.to_string())
    }
}

/// Port that resolves bearer tokens to principals.
pub trait Authenticator: Send + Sync {
    /// Returns whether any credential is configured.
    fn enabled(&self) -> bool;

    /// Authenticates the raw `token` text without the `Bearer` prefix.
    fn authenticate(&self, token: Option<&str>) -> Result<Principal, AuthError>;

    /// Authenticates an `Authorization` `header` value such as `Bearer abc`.
    fn authenticate_header(&self, header: Option<&str>) -> Result<Principal, AuthError> {
        let header = header
            .filter(|value| !value.is_empty())
            .ok_or(AuthError::Missing)?;
        let (scheme, value) = header.split_once(' ').unwrap_or((header, ""));
        if !scheme.eq_ignore_ascii_case("bearer") || value.trim().is_empty() {
            return Err(AuthError::Malformed);
        }
        self.authenticate(Some(value.trim()))
    }
}

/// One static development token.
#[derive(Clone)]
struct StaticToken {
    /// Opaque bearer token text.
    token: String,
    /// Tenant the token authenticates as.
    tenant_id: String,
    /// User the token authenticates as.
    user_id: String,
}

/// Static bearer tokens in the `JOSEPH_DEV_TOKENS` format.
#[derive(Clone, Default)]
pub struct StaticTokens {
    /// Accepted tokens in configuration order.
    tokens: Vec<StaticToken>,
}

/// Reason a static token list is malformed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("token entries must be token:tenant:user")]
pub struct TokenListError;

impl StaticTokens {
    /// Parses comma-separated `token:tenant:user` entries in `raw`, skipping
    /// empty entries. Returns an error for an entry without three nonempty parts.
    pub fn parse(raw: &str) -> Result<Self, TokenListError> {
        let mut tokens = Vec::new();
        for entry in raw
            .split(',')
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
        {
            let parts: Vec<&str> = entry.split(':').collect();
            let [token, tenant_id, user_id] = parts.as_slice() else {
                return Err(TokenListError);
            };
            if token.is_empty() || tenant_id.is_empty() || user_id.is_empty() {
                return Err(TokenListError);
            }
            tokens.push(StaticToken {
                token: (*token).to_owned(),
                tenant_id: (*tenant_id).to_owned(),
                user_id: (*user_id).to_owned(),
            });
        }
        Ok(Self { tokens })
    }
}

impl fmt::Debug for StaticTokens {
    /// Writes the tenants and users to `formatter` with every token redacted.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_list()
            .entries(
                self.tokens
                    .iter()
                    .map(|entry| format!("***:{}:{}", entry.tenant_id, entry.user_id)),
            )
            .finish()
    }
}

/// Compares `left` and `right` in time that depends only on their lengths.
fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    let mut diff = left.len() ^ right.len();
    for (index, byte) in left.iter().enumerate() {
        diff |= usize::from(byte ^ right.get(index).copied().unwrap_or(0));
    }
    diff == 0
}

impl Authenticator for StaticTokens {
    /// Returns whether any token is configured.
    fn enabled(&self) -> bool {
        !self.tokens.is_empty()
    }

    /// Returns the principal of the first token equal to `token`; every
    /// comparison is constant time. With no tokens every token is rejected.
    fn authenticate(&self, token: Option<&str>) -> Result<Principal, AuthError> {
        let candidate = token
            .filter(|value| !value.is_empty())
            .ok_or(AuthError::Missing)?;
        let mut found = None;
        for entry in &self.tokens {
            if constant_time_eq(candidate.as_bytes(), entry.token.as_bytes()) && found.is_none() {
                found = Some(entry);
            }
        }
        let entry = found.ok_or(AuthError::Invalid)?;
        Ok(Principal {
            tenant_id: entry.tenant_id.clone(),
            user_id: entry.user_id.clone(),
            scopes: ["market:read", "strategy:read", "strategy:write"]
                .into_iter()
                .map(str::to_owned)
                .collect(),
        })
    }
}

/// Whether the v1 routes require an authenticated principal.
#[derive(Clone)]
pub struct AuthPolicy {
    /// Token resolver for bearer headers and stream `?token=` parameters.
    pub authenticator: Arc<dyn Authenticator>,
    /// True when every v1 and internal route requires a principal.
    pub required: bool,
}

impl Default for AuthPolicy {
    /// Returns the loopback default: no tokens and no required principal.
    fn default() -> Self {
        Self {
            authenticator: Arc::new(StaticTokens::default()),
            required: false,
        }
    }
}

impl fmt::Debug for AuthPolicy {
    /// Writes whether authentication is required and configured to `formatter`.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("AuthPolicy")
            .field("required", &self.required)
            .field("enabled", &self.authenticator.enabled())
            .finish()
    }
}

/// Rejects a `/v1/` or `/internal/` `request` without a valid bearer header
/// when `policy` requires a principal, and stores the principal in the
/// request extensions. The market stream authenticates its own `?token=`.
pub async fn require_principal(
    State(policy): State<AuthPolicy>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path();
    let guarded =
        (path.starts_with("/v1/") || path.starts_with("/internal/")) && path != "/v1/stream/market";
    if policy.required && guarded {
        let header = request
            .headers()
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        match policy.authenticator.authenticate_header(header) {
            Ok(principal) => {
                request.extensions_mut().insert(principal);
            }
            Err(err) => return V1Error::from(err).into_response(),
        }
    }
    next.run(request).await
}

/// A caller authenticated by its bearer header, whatever the policy: the
/// private routes (scripts, scans, activations, signals) always require
/// one, as the Python service's `get_principal` dependency does. It is
/// resolved before the request body is read, so an anonymous request is a
/// 401 even when its body is invalid.
pub struct Authenticated(pub Principal);

impl<S> axum::extract::FromRequestParts<S> for Authenticated
where
    Arc<super::V1>: axum::extract::FromRef<S>,
    S: Send + Sync,
{
    type Rejection = V1Error;

    /// Returns the principal the policy middleware stored, or authenticates
    /// the `Authorization` header of `parts`.
    async fn from_request_parts(
        parts: &mut axum::http::request::Parts,
        state: &S,
    ) -> Result<Self, Self::Rejection> {
        if let Some(principal) = parts.extensions.get::<Principal>() {
            return Ok(Self(principal.clone()));
        }
        let v1 = <Arc<super::V1> as axum::extract::FromRef<S>>::from_ref(state);
        let header = parts
            .headers
            .get(header::AUTHORIZATION)
            .and_then(|value| value.to_str().ok());
        Ok(Self(v1.auth.authenticator.authenticate_header(header)?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parses entries, rejects malformed ones and redacts tokens in Debug.
    #[test]
    fn parses_the_dev_token_format() {
        let tokens = StaticTokens::parse(" alpha:t1:u1 ,, beta:t2:u2").unwrap();
        assert!(tokens.enabled());
        assert_eq!(format!("{tokens:?}"), "[\"***:t1:u1\", \"***:t2:u2\"]");
        assert_eq!(StaticTokens::parse("a:b").unwrap_err(), TokenListError);
        assert_eq!(StaticTokens::parse("a::c").unwrap_err(), TokenListError);
        assert!(!StaticTokens::parse("").unwrap().enabled());
    }

    /// Resolves tenants from tokens and headers with Python's messages.
    #[test]
    fn authenticates_tokens_and_headers() {
        let tokens = StaticTokens::parse("alpha:t1:u1,beta:t2:u2").unwrap();
        assert_eq!(tokens.authenticate(Some("beta")).unwrap().tenant_id, "t2");
        assert_eq!(tokens.authenticate(Some("alph")), Err(AuthError::Invalid));
        assert_eq!(tokens.authenticate(None), Err(AuthError::Missing));
        assert_eq!(
            tokens
                .authenticate_header(Some("bearer alpha"))
                .unwrap()
                .user_id,
            "u1"
        );
        assert_eq!(
            tokens.authenticate_header(Some("Basic alpha")),
            Err(AuthError::Malformed)
        );
        assert_eq!(
            tokens.authenticate_header(Some("Bearer ")),
            Err(AuthError::Malformed)
        );
        assert_eq!(AuthError::Invalid.to_string(), INVALID_TOKEN);
        assert!(StaticTokens::default().authenticate(Some("alpha")).is_err());
    }

    /// Compares byte strings of equal and unequal lengths.
    #[test]
    fn compares_in_constant_time() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"", b"a"));
    }
}
