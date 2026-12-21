// Copyright 2026 apoman123
// SPDX-License-Identifier: MIT
//! Verification half of the MCP connection credentials: the port of the
//! Python service's `joseph/mcp/auth.py` `resolve` and `verify_token`,
//! which the `/mcp` endpoint runs before every protocol request. The
//! management half (issuance, listing, revocation) lives in
//! [`super::connections`]; both halves share one [`ConnectionStore`] and
//! resolve the same signing key, so a grant issued through the management
//! routes verifies here.

use super::connections::{ConnectionStore, McpStoreError};
use super::random_bytes;
use crate::api::auth::TokenListError;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use ring::hmac;
use serde_json::{Map, Value};
use std::{
    fmt,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

/// One configured upstream user identity, the `JOSEPH_RUST_DEV_TOKENS`
/// entry the Python `Authority.resolve` maps verified claims to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DevToken {
    /// The raw upstream bearer token text.
    pub token: String,
    /// Tenant the identity acts for.
    pub tenant_id: String,
    /// User the identity belongs to.
    pub user_id: String,
}

/// Parses comma-separated `token:tenant:user` entries in `raw`, with the
/// exact rules of the engine's `StaticTokens::parse`: entries are trimmed,
/// empty entries are skipped and every kept entry needs three nonempty
/// parts.
pub fn parse_dev_tokens(raw: &str) -> Result<Vec<DevToken>, TokenListError> {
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
        tokens.push(DevToken {
            token: (*token).to_owned(),
            tenant_id: (*tenant_id).to_owned(),
            user_id: (*user_id).to_owned(),
        });
    }
    Ok(tokens)
}

/// The verified identity of one `/mcp` request: the upstream credential
/// [`McpVerifier::resolve`] found for the token's owner plus the scopes
/// the token carries.
#[derive(Clone)]
pub struct VerifiedMcp {
    /// The upstream user token every forwarded call carries.
    pub user_token: String,
    /// The `scope` claim of the verified token.
    pub scopes: Vec<String>,
    /// The `jti` claim, the connection the token was issued as.
    pub client_id: String,
    /// The `sub` claim, the user the connection belongs to.
    pub subject: String,
    /// The `exp` claim in epoch seconds.
    pub expires_at: i64,
}

impl fmt::Debug for VerifiedMcp {
    /// Writes the identity without the upstream credential.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("VerifiedMcp")
            .field("scopes", &self.scopes)
            .field("client_id", &self.client_id)
            .field("subject", &self.subject)
            .field("expires_at", &self.expires_at)
            .finish_non_exhaustive()
    }
}

/// Failure of the verifier configuration; the messages mirror the
/// management `AuthorityError` so both halves fail identically.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum VerifyError {
    /// The configured URL contains whitespace.
    #[error("MCP public URL cannot contain whitespace")]
    WhitespaceUrl,
    /// The configured URL is not a canonical HTTP(S) endpoint.
    #[error("MCP public URL must be a canonical HTTP(S) endpoint")]
    InvalidUrl,
    /// The explicit signing key is shorter than 32 bytes.
    #[error("MCP signing key must contain at least 32 bytes")]
    ShortSigningKey,
    /// The `_FILE` variant of the signing key names an unreadable file;
    /// the message names the variable, never its content.
    #[error("{0}_FILE is not readable")]
    UnreadableKeyFile(String),
    /// The grant storage failed.
    #[error(transparent)]
    Store(#[from] McpStoreError),
}

/// Verifies resource-scoped MCP bearer tokens, the Python
/// `Authority.verify_token` port: HS256 signature, audience and issuer,
/// the required claims, expiry, the unrevoked stored grant with matching
/// scopes and the still-configured owner.
pub struct McpVerifier {
    /// Grant storage shared with the management routes.
    store: Arc<dyn ConnectionStore>,
    /// Canonical public MCP URL used as both token audience and issuer.
    resource: String,
    /// HMAC-SHA256 signing material of the resource.
    key: String,
    /// Upstream identities the verified owner resolves to.
    dev_tokens: Vec<DevToken>,
}

impl fmt::Debug for McpVerifier {
    /// Writes the resource URL without the signing key or tokens.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("McpVerifier")
            .field("resource", &self.resource)
            .finish_non_exhaustive()
    }
}

impl McpVerifier {
    /// Builds the verifier over `store`, resolving the signing key exactly
    /// like the management `Authority::new`: an explicit `signing_key` of
    /// at least 32 bytes wins, else the stored key, else a fresh
    /// `token_urlsafe(48)`-shaped key persisted privately. Building it
    /// before or after the authority converges on the same key.
    pub async fn new(
        store: Arc<dyn ConnectionStore>,
        resource: &str,
        signing_key: Option<&str>,
        dev_tokens: Vec<DevToken>,
    ) -> Result<Self, VerifyError> {
        let resource = validate_resource(resource)?;
        let key = if let Some(key) = signing_key {
            if key.len() < 32 {
                return Err(VerifyError::ShortSigningKey);
            }
            key.to_owned()
        } else {
            match store.signing_key().await? {
                Some(stored) if !stored.is_empty() => stored,
                _ => {
                    let generated = URL_SAFE_NO_PAD.encode(random_bytes(48));
                    store.store_signing_key(&generated).await?;
                    generated
                }
            }
        };
        Ok(Self {
            store,
            resource,
            key,
            dev_tokens,
        })
    }

    /// Returns the canonical public MCP URL.
    pub fn resource(&self) -> &str {
        &self.resource
    }

    /// Returns the RFC 9728 protected-resource metadata path the Python
    /// SDK derives from the resource URL: `/.well-known/oauth-protected-
    /// resource` plus the resource path, empty when the URL has none.
    pub fn wellknown_path(&self) -> String {
        format!(
            "/.well-known/oauth-protected-resource{}",
            resource_path(&self.resource)
        )
    }

    /// Returns the absolute metadata URL the SDK puts into the
    /// `WWW-Authenticate` `resource_metadata` parameter.
    pub fn resource_metadata_url(&self) -> String {
        let (scheme, rest) = self
            .resource
            .split_once("://")
            .expect("the validated resource is an absolute URL");
        let (authority, path) = match rest.find('/') {
            Some(index) => rest.split_at(index),
            None => (rest, ""),
        };
        let _ = path;
        format!("{scheme}://{authority}{}", self.wellknown_path())
    }

    /// Resolves verified claims to an existing upstream user credential,
    /// the Python `resolve`: the first configured identity of the same
    /// tenant and user, or `None` when the owner was removed.
    fn resolve(&self, tenant_id: &str, user_id: &str) -> Option<String> {
        self.dev_tokens
            .iter()
            .find(|entry| entry.tenant_id == tenant_id && entry.user_id == user_id)
            .map(|entry| entry.token.clone())
    }

    /// Verifies signature, audience, expiry, revocation and current user
    /// mapping, the Python `verify_token`: `Some` identity or `None` for
    /// any invalid or revoked credential. Every failure mode of the Python
    /// `except` clause maps to `None`.
    pub async fn verify(&self, token: &str) -> Option<VerifiedMcp> {
        let claims = self.decode(token)?;
        let tenant_id = claims.get("tenant_id").and_then(Value::as_str)?;
        let user_id = claims.get("sub").and_then(Value::as_str)?;
        let connection_id = claims.get("jti").and_then(Value::as_str)?;
        let records = self.store.list(tenant_id, user_id).await.ok()?;
        let row = records
            .iter()
            .find(|record| record.connection_id == connection_id && !record.revoked)?;
        if row.expires_at <= now_secs() {
            return None;
        }
        let scope: Vec<String> = claims
            .get("scope")
            .and_then(Value::as_array)
            .map(|scopes| {
                scopes
                    .iter()
                    .map(|scope| scope.as_str().map(str::to_owned))
                    .collect::<Option<Vec<_>>>()
                    .unwrap_or_default()
            })
            .unwrap_or_default();
        if scope.join(" ") != row.scopes {
            return None;
        }
        let user_token = self.resolve(tenant_id, user_id)?;
        Some(VerifiedMcp {
            user_token,
            scopes: scope.clone(),
            client_id: connection_id.to_owned(),
            subject: user_id.to_owned(),
            expires_at: claims.get("exp")?.as_i64()?,
        })
    }

    /// Decodes and validates the HS256 token into its claims: the PyJWT
    /// `decode` port with `algorithms=["HS256"]`, `audience`/`issuer`
    /// bound to the resource and the `exp, iat, jti, sub, aud, iss`
    /// requirement. Any mismatch is `None`.
    fn decode(&self, token: &str) -> Option<Map<String, Value>> {
        let mut segments = token.split('.');
        let (header, payload, signature) = (segments.next()?, segments.next()?, segments.next()?);
        if segments.next().is_some()
            || header.is_empty()
            || payload.is_empty()
            || signature.is_empty()
        {
            return None;
        }
        let header_json: Value = serde_json::from_slice(&decode_segment(header)?).ok()?;
        if header_json.get("alg").and_then(Value::as_str) != Some("HS256") {
            return None;
        }
        // The signing input is the raw base64url segments, never the
        // parsed header value.
        let signing_input = format!("{header}.{payload}");
        let key = hmac::Key::new(hmac::HMAC_SHA256, self.key.as_bytes());
        hmac::verify(&key, signing_input.as_bytes(), &decode_segment(signature)?)
            .map_err(|_| ())
            .ok()?;
        let claims: Value = serde_json::from_slice(&decode_segment(payload)?).ok()?;
        let claims = claims.as_object()?.clone();
        for required in ["exp", "iat", "jti", "sub", "aud", "iss"] {
            if !claims.contains_key(required) {
                return None;
            }
        }
        match claims.get("aud") {
            Some(Value::String(audience)) if audience == &self.resource => {}
            Some(Value::Array(audiences))
                if audiences
                    .iter()
                    .any(|audience| audience.as_str() == Some(self.resource.as_str())) => {}
            _ => return None,
        }
        if claims.get("iss").and_then(Value::as_str) != Some(self.resource.as_str()) {
            return None;
        }
        let expires_at = match claims.get("exp")? {
            Value::Number(number) => number
                .as_i64()
                .or_else(|| number.as_u64().and_then(|value| i64::try_from(value).ok()))?,
            _ => return None,
        };
        if expires_at <= now_secs() {
            return None;
        }
        Some(claims)
    }
}

/// Returns the UTC epoch seconds, the time base of the Python issuance
/// and verification.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// Returns the path portion of the validated resource URL, empty when the
/// URL has none, as the Python SDK's `build_resource_metadata_url` reads
/// it.
fn resource_path(resource: &str) -> &str {
    let rest = match resource.split_once("://") {
        Some((_, rest)) => rest,
        None => return "",
    };
    match rest.find('/') {
        Some(index) => {
            let path = &rest[index..];
            if path == "/" { "" } else { path }
        }
        None => "",
    }
}

/// Decodes one unpadded base64url JWT segment, rejecting invalid
/// characters; PyJWT re-pads, so trailing padding is accepted too.
fn decode_segment(segment: &str) -> Option<Vec<u8>> {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let trimmed = segment.trim_end_matches('=');
    if trimmed.is_empty() || trimmed.len() % 4 == 1 {
        return None;
    }
    let mut bits = 0u32;
    let mut length = 0;
    let mut out = Vec::new();
    for character in trimmed.bytes() {
        let value = ALPHABET.iter().position(|entry| *entry == character)?;
        bits = (bits << 6) | value as u32;
        length += 6;
        if length >= 8 {
            length -= 8;
            out.push((bits >> length) as u8);
        }
    }
    Some(out)
}

/// Validates the public MCP URL like the Python constructor and the
/// management authority: no whitespace, a canonical `http`/`https`
/// endpoint without userinfo, query or fragment.
fn validate_resource(resource: &str) -> Result<String, VerifyError> {
    let resource = resource.trim();
    if resource.is_empty() || resource.chars().any(char::is_whitespace) {
        return Err(VerifyError::WhitespaceUrl);
    }
    let (scheme, rest) = resource
        .split_once("://")
        .filter(|(scheme, _)| *scheme == "http" || *scheme == "https")
        .ok_or(VerifyError::InvalidUrl)?;
    let (authority, path) = match rest.find('/') {
        Some(index) => rest.split_at(index),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.contains('@') || path.contains(['?', '#']) {
        return Err(VerifyError::InvalidUrl);
    }
    let host = authority
        .rsplit_once(':')
        .map(|(host, _)| host)
        .unwrap_or(authority);
    if host.is_empty() {
        return Err(VerifyError::InvalidUrl);
    }
    let _ = scheme;
    Ok(resource.to_owned())
}

#[cfg(test)]
mod tests {
    use super::super::connections::{ConnectionRecord, MemoryConnections};
    use super::*;

    /// Signs fixture claims like the Python issuance, for the unit tests.
    fn sign(key: &str, payload: &str) -> String {
        let header = URL_SAFE_NO_PAD.encode(b"{\"alg\":\"HS256\",\"typ\":\"JWT\"}");
        let claims = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let signing_input = format!("{header}.{claims}");
        let tag = hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, key.as_bytes()),
            signing_input.as_bytes(),
        );
        format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(tag.as_ref()))
    }

    /// Returns a grant row expiring far in the future.
    fn record(connection_id: &str, scopes: &str) -> ConnectionRecord {
        ConnectionRecord {
            connection_id: connection_id.to_owned(),
            tenant_id: "t1".to_owned(),
            user_id: "u1".to_owned(),
            name: "test".to_owned(),
            scopes: scopes.to_owned(),
            expires_at: now_secs() + 3600,
            revoked: false,
        }
    }

    /// Builds a verifier over one issued grant with read+write scopes.
    async fn verifier_with() -> (Arc<McpVerifier>, Arc<MemoryConnections>) {
        let store = Arc::new(MemoryConnections::default());
        store.insert(&record("conn-1", "read write")).await.unwrap();
        let verifier = McpVerifier::new(
            store.clone(),
            "http://localhost:8000/mcp",
            Some("unit-key-0123456789abcdef0123456789abcdef"),
            vec![DevToken {
                token: "user-token".to_owned(),
                tenant_id: "t1".to_owned(),
                user_id: "u1".to_owned(),
            }],
        )
        .await
        .unwrap();
        (Arc::new(verifier), store)
    }

    /// Returns the payload of a claims fixture with the given overrides.
    fn claims_json(scope: &str, expires_at: i64, issuer: &str) -> String {
        format!(
            "{{\"iss\":\"{issuer}\",\"aud\":\"{issuer}\",\"sub\":\"u1\",\"tenant_id\":\"t1\",\"jti\":\"conn-1\",\"scope\":[{scope}],\"iat\":{},\"exp\":{}}}",
            now_secs(),
            expires_at
        )
    }

    /// Verifies a well-formed token to the resolved user credential.
    #[tokio::test]
    async fn verifies_a_issued_grant() {
        let (verifier, _store) = verifier_with().await;
        let token = sign(
            "unit-key-0123456789abcdef0123456789abcdef",
            &claims_json(
                "\"read\",\"write\"",
                now_secs() + 3600,
                "http://localhost:8000/mcp",
            ),
        );
        let verified = verifier.verify(&token).await.expect("valid");
        assert_eq!(verified.user_token, "user-token");
        assert_eq!(verified.scopes, vec!["read", "write"]);
        assert_eq!(verified.client_id, "conn-1");
        assert_eq!(verified.subject, "u1");
    }

    /// Refuses every invalid credential with `None`, as the Python
    /// `except` clause does.
    #[tokio::test]
    async fn refuses_invalid_credentials() {
        let key = "unit-key-0123456789abcdef0123456789abcdef";
        let (verifier, _store) = verifier_with().await;
        let good = claims_json(
            "\"read\",\"write\"",
            now_secs() + 3600,
            "http://localhost:8000/mcp",
        );
        for token in [
            "not-a-token".to_owned(),
            sign("wrong-key-0123456789abcdef0123456789abcdef", &good),
            sign(
                key,
                &claims_json(
                    "\"read\",\"write\"",
                    now_secs() - 1,
                    "http://localhost:8000/mcp",
                ),
            ),
            sign(
                key,
                &claims_json("\"read\"", now_secs() + 3600, "http://localhost:8000/mcp"),
            ),
            sign(
                key,
                &claims_json("\"read\",\"write\"", now_secs() + 3600, "http://evil/other"),
            ),
            sign(
                key,
                &claims_json(
                    "\"read\",\"write\"",
                    now_secs() + 3600,
                    "http://localhost:8000/mcp",
                )
                .replace("\"jti\":\"conn-1\"", "\"jti\":\"absent\""),
            ),
            sign(
                key,
                &claims_json(
                    "\"read\",\"write\"",
                    now_secs() + 3600,
                    "http://localhost:8000/mcp",
                )
                .replace("\"sub\":\"u1\"", "\"sub\":\"other\""),
            ),
        ] {
            assert!(verifier.verify(&token).await.is_none(), "refused: {token}");
        }
    }

    /// Refuses a revoked or expired stored grant and an owner that is no
    /// longer configured.
    #[tokio::test]
    async fn refuses_revoked_rows_and_removed_owners() {
        let key = "unit-key-0123456789abcdef0123456789abcdef";
        let store = Arc::new(MemoryConnections::default());
        store.insert(&record("conn-1", "read write")).await.unwrap();
        let token = sign(
            key,
            &claims_json(
                "\"read\",\"write\"",
                now_secs() + 3600,
                "http://localhost:8000/mcp",
            ),
        );
        store.revoke("t1", "u1", "conn-1").await.unwrap();
        let verifier = McpVerifier::new(
            store.clone(),
            "http://localhost:8000/mcp",
            Some(key),
            vec![DevToken {
                token: "user-token".to_owned(),
                tenant_id: "t1".to_owned(),
                user_id: "u1".to_owned(),
            }],
        )
        .await
        .unwrap();
        assert!(verifier.verify(&token).await.is_none());
        // A live row whose owner left the configured identities: the
        // Python `resolve` raises and `verify_token` maps it to None.
        let live = MemoryConnections::default();
        live.insert(&record("conn-1", "read write")).await.unwrap();
        let no_owner = McpVerifier::new(
            Arc::new(live),
            "http://localhost:8000/mcp",
            Some(key),
            Vec::new(),
        )
        .await
        .unwrap();
        assert!(no_owner.verify(&token).await.is_none());
    }

    /// Derives the metadata path like the Python SDK's
    /// `build_resource_metadata_url`.
    #[test]
    fn derives_metadata_paths() {
        assert_eq!(resource_path("http://127.0.0.1:8040/mcp"), "/mcp");
        assert_eq!(resource_path("http://127.0.0.1:8040"), "");
        assert_eq!(resource_path("http://127.0.0.1:8040/"), "");
        assert_eq!(
            format!(
                "/.well-known/oauth-protected-resource{}",
                resource_path("http://h/mcp")
            ),
            "/.well-known/oauth-protected-resource/mcp"
        );
    }

    /// Rejects malformed resource URLs like the management authority.
    #[test]
    fn validates_resource_urls() {
        assert!(validate_resource("http://localhost:8000/mcp").is_ok());
        assert_eq!(
            validate_resource("http://localhost:8000 mcp"),
            Err(VerifyError::WhitespaceUrl)
        );
        assert_eq!(
            validate_resource("ftp://localhost/mcp"),
            Err(VerifyError::InvalidUrl)
        );
        assert_eq!(
            validate_resource("http://user@localhost/mcp"),
            Err(VerifyError::InvalidUrl)
        );
    }
}
