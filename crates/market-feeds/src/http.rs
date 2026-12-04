// SPDX-License-Identifier: AGPL-3.0-only
//! Bounded HTTP requests shared by the venue adapters.

use joseph_market_core::MarketError;
use reqwest::{StatusCode, header::HeaderMap};
use serde::de::DeserializeOwned;
use std::time::Duration;

/// Time limit for one REST request or WebSocket handshake.
pub(crate) const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Largest candle response body accepted from a venue.
pub(crate) const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Generic client name sent to venues that require a user agent.
const USER_AGENT: &str = concat!("joseph-market-feeds/", env!("CARGO_PKG_VERSION"));

/// A venue response whose status is neither a throttle nor a server failure.
pub(crate) struct Reply {
    /// HTTP status code, either 2xx or a 4xx code other than a throttle.
    pub status: u16,
    /// Response body of at most the requested size.
    pub body: Vec<u8>,
}

/// Builds a reusable public-data client with a timeout, no redirects and a
/// generic user agent. Returns Unavailable if the client cannot initialize.
pub(crate) fn client() -> Result<reqwest::Client, MarketError> {
    reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(USER_AGENT)
        .build()
        .map_err(|_| MarketError::Unavailable)
}

/// Classifies `status` and `headers` before a body is read. HTTP 429, 418
/// and any response carrying Retry-After return RateLimited; 5xx and other
/// non-client errors return Unavailable.
pub(crate) fn classify(status: StatusCode, headers: &HeaderMap) -> Result<(), MarketError> {
    if matches!(status.as_u16(), 418 | 429)
        || (!status.is_success() && headers.contains_key(reqwest::header::RETRY_AFTER))
    {
        return Err(MarketError::RateLimited);
    }
    if status.is_success() || status.is_client_error() {
        Ok(())
    } else {
        Err(MarketError::Unavailable)
    }
}

/// Sends `request` and reads at most `max_bytes` of its body. Returns
/// RateLimited or Unavailable as `classify` does, and Unavailable for
/// transport failures or an oversized body.
pub(crate) async fn send(
    request: reqwest::RequestBuilder,
    max_bytes: usize,
) -> Result<Reply, MarketError> {
    let mut response = request.send().await.map_err(|_| MarketError::Unavailable)?;
    classify(response.status(), response.headers())?;
    let status = response.status().as_u16();
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| MarketError::Unavailable)?
    {
        if body.len() + chunk.len() > max_bytes {
            return Err(MarketError::Unavailable);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(Reply { status, body })
}

/// Sends a provider `request` and decodes at most `max_bytes` of JSON.
/// Maps transport, status and schema failures to market errors.
pub(crate) async fn fetch_json<T: DeserializeOwned>(
    request: reqwest::RequestBuilder,
    max_bytes: usize,
) -> Result<T, MarketError> {
    let reply = send(request, max_bytes).await?;
    if !(200..300).contains(&reply.status) {
        return Err(MarketError::Unavailable);
    }
    serde_json::from_slice(&reply.body).map_err(|_| MarketError::Unavailable)
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderValue, RETRY_AFTER};

    /// Maps throttles, Retry-After hints and server failures.
    #[test]
    fn classifies_status_and_retry_after() {
        let none = HeaderMap::new();
        let mut retry = HeaderMap::new();
        retry.insert(RETRY_AFTER, HeaderValue::from_static("30"));
        assert!(classify(StatusCode::OK, &none).is_ok());
        assert!(classify(StatusCode::NOT_FOUND, &none).is_ok());
        for (status, headers) in [
            (StatusCode::TOO_MANY_REQUESTS, &none),
            (StatusCode::IM_A_TEAPOT, &none),
            (StatusCode::SERVICE_UNAVAILABLE, &retry),
            (StatusCode::FORBIDDEN, &retry),
        ] {
            assert!(matches!(
                classify(status, headers),
                Err(MarketError::RateLimited)
            ));
        }
        assert!(matches!(
            classify(StatusCode::BAD_GATEWAY, &none),
            Err(MarketError::Unavailable)
        ));
    }
}
