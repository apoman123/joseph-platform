// SPDX-License-Identifier: MIT
//! The Alpaca HTTP seam of the market-intel module: the port of the
//! Python service's `alpaca.rest.AlpacaSource` reads plus the live
//! reqwest client behind it.
//!
//! The data API host serves the option snapshots, the stock snapshots,
//! the trades and the daily bars; the Trading API host (the paper one,
//! which serves the same public contract catalogue) serves the contract
//! master list. Both carry the `APCA-API-KEY-ID` / `APCA-API-SECRET-KEY`
//! headers. Status mapping mirrors the Python `VenueHttp`: 418/429 are
//! rate limits, 5xx and transport trouble are unavailable, other 4xx
//! carry the upstream status for the key-hint mapping.

use crate::api::error::V1Error;
use futures_util::future::BoxFuture;
use serde_json::Value;

/// Market Data API host serving the option and stock reads.
pub const DATA_URL: &str = "https://data.alpaca.markets";
/// Trading API host serving the contract master list.
///
/// The live host `api.alpaca.markets` rejected the verified keys with
/// HTTP 401 (no live-trading authorisation) while the paper host serves
/// the same public contract catalogue.
pub const TRADING_URL: &str = "https://paper-api.alpaca.markets";
/// Free options feed (`opra` needs a signed OPRA agreement).
pub const OPTION_FEED: &str = "indicative";
/// Provenance label of the responses.
pub const SOURCE: &str = "alpaca";
/// Request timeout of the live client.
const TIMEOUT_SECONDS: u64 = 30;

/// A failure of one Alpaca read, keeping the upstream status the Python
/// `VenueHttp` family distinguishes.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProviderError {
    /// The upstream answered with `status` (Python `HttpStatusError`).
    Http {
        /// HTTP status of the reply.
        status: u16,
        /// The provider's message.
        message: String,
    },
    /// Transport trouble, a 5xx or a malformed body (Python
    /// `VenueUnavailableError`).
    Unavailable {
        /// The provider's message.
        message: String,
    },
    /// The upstream asked clients to slow down (Python
    /// `RateLimitedError`).
    RateLimited {
        /// The provider's message.
        message: String,
    },
}

impl ProviderError {
    /// Maps the failure to the v1 error of the Python rendering: 4xx are
    /// never retryable, 5xx and rate limits are.
    pub fn to_v1(&self) -> V1Error {
        match self {
            Self::Http { message, .. } => V1Error::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "VENUE_UNAVAILABLE",
                message.clone(),
                false,
            ),
            Self::Unavailable { message } => V1Error::new(
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "VENUE_UNAVAILABLE",
                message.clone(),
                true,
            ),
            Self::RateLimited { message } => V1Error::new(
                axum::http::StatusCode::TOO_MANY_REQUESTS,
                "RATE_LIMITED",
                message.clone(),
                true,
            ),
        }
    }
}

/// One Alpaca REST read: a `GET` of `path` with the ordered `query`
/// parameters, answered with the decoded JSON body.
pub trait AlpacaHttp: Send + Sync {
    /// Reads `path` from the Market Data API host.
    fn data_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>>;

    /// Reads `path` from the Trading API host.
    fn trading_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>>;
}

/// The Alpaca stock data feed (`JOSEPH_ALPACA_FEED`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AlpacaFeed {
    /// Real time, IEX trades and quotes only (free).
    #[default]
    Iex,
    /// Real-time consolidated SIP tape (paid).
    Sip,
    /// 15-minute-delayed consolidated SIP tape (free).
    DelayedSip,
}

impl AlpacaFeed {
    /// Parses the lower-cased feed text; unknown feeds are rejected like
    /// the Python `Feed(value)` enum.
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_lowercase().as_str() {
            "iex" => Ok(Self::Iex),
            "sip" => Ok(Self::Sip),
            "delayed_sip" => Ok(Self::DelayedSip),
            other => Err(format!("'{other}' is not a valid Feed")),
        }
    }

    /// The feed text of the daily bars and the underlying snapshots:
    /// the consolidated `sip` unless the configuration is the free IEX.
    pub fn rest_feed(self) -> &'static str {
        if self == Self::Iex { "iex" } else { "sip" }
    }
}

/// The live Alpaca client over `reqwest`, with the Python `VenueHttp`
/// status mapping and the credentials headers.
pub struct AlpacaHttpLive {
    /// Shared HTTP client.
    client: reqwest::Client,
    /// `APCA-API-KEY-ID` header value.
    key_id: String,
    /// `APCA-API-SECRET-KEY` header value.
    secret_key: String,
}

impl AlpacaHttpLive {
    /// Creates the client over both Alpaca hosts with `key_id` and
    /// `secret_key` credentials.
    pub fn new(key_id: impl Into<String>, secret_key: impl Into<String>) -> Self {
        Self {
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(TIMEOUT_SECONDS))
                .build()
                .unwrap_or_default(),
            key_id: key_id.into(),
            secret_key: secret_key.into(),
        }
    }

    /// Performs one authenticated `GET` of `base` + `path`.
    async fn get(
        &self,
        base: &str,
        path: &str,
        query: &[(String, String)],
    ) -> Result<Value, ProviderError> {
        let url = format!("{base}{path}");
        let response = self
            .client
            .get(&url)
            .query(query)
            .header("APCA-API-KEY-ID", &self.key_id)
            .header("APCA-API-SECRET-KEY", &self.secret_key)
            .send()
            .await;
        let response = match response {
            Ok(response) => response,
            Err(err) if err.is_timeout() => {
                return Err(unavailable(format!("alpaca timed out on {path}")));
            }
            Err(err) => {
                return Err(unavailable(format!("alpaca unreachable: {err}")));
            }
        };
        let status = response.status().as_u16();
        // Binance answers 418 once an IP is banned for ignoring its 429s.
        if status == 418 || status == 429 {
            return Err(ProviderError::RateLimited {
                message: format!("alpaca rate limited {path}"),
            });
        }
        if status >= 500 {
            return Err(unavailable(format!(
                "alpaca returned HTTP {status} on {path}"
            )));
        }
        if status >= 400 {
            return Err(ProviderError::Http {
                status,
                message: format!("alpaca rejected {path} with HTTP {status}"),
            });
        }
        response
            .json()
            .await
            .map_err(|_| unavailable(format!("alpaca returned an invalid JSON body on {path}")))
    }
}

impl AlpacaHttp for AlpacaHttpLive {
    /// Reads the Market Data API host.
    fn data_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>> {
        Box::pin(self.get(DATA_URL, path, query))
    }

    /// Reads the Trading API host.
    fn trading_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>> {
        Box::pin(self.get(TRADING_URL, path, query))
    }
}

/// Builds an unavailable failure of the live client.
fn unavailable(message: String) -> ProviderError {
    ProviderError::Unavailable { message }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Maps the provider failures to the contract statuses.
    #[test]
    fn maps_provider_failures() {
        let http = ProviderError::Http {
            status: 403,
            message: "alpaca rejected /v2/options/contracts with HTTP 403".to_owned(),
        };
        let mapped = http.to_v1();
        assert_eq!(mapped.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(mapped.code(), "VENUE_UNAVAILABLE");
        let limited = ProviderError::RateLimited {
            message: "alpaca rate limited /v1beta1".to_owned(),
        };
        assert_eq!(
            limited.to_v1().status(),
            axum::http::StatusCode::TOO_MANY_REQUESTS
        );
        assert_eq!(limited.to_v1().code(), "RATE_LIMITED");
        let down = ProviderError::Unavailable {
            message: "alpaca unreachable".to_owned(),
        };
        assert_eq!(
            down.to_v1().status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE
        );
    }

    /// Parses the feed selection like the Python enum.
    #[test]
    fn parses_feeds() {
        assert_eq!(AlpacaFeed::parse(" SIP ").unwrap(), AlpacaFeed::Sip);
        assert_eq!(
            AlpacaFeed::parse("delayed_sip").unwrap(),
            AlpacaFeed::DelayedSip
        );
        assert_eq!(AlpacaFeed::default(), AlpacaFeed::Iex);
        assert_eq!(AlpacaFeed::Iex.rest_feed(), "iex");
        assert_eq!(AlpacaFeed::Sip.rest_feed(), "sip");
        assert!(AlpacaFeed::parse("nope").is_err());
    }
}
