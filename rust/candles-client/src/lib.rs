// SPDX-License-Identifier: AGPL-3.0-only
//! Read-only client for the authenticated Joseph v1 candle history API.

use futures_util::{StreamExt, stream};
use joseph_contracts::CandleBatch;
use reqwest::{Client, Url, header::HeaderValue};
use serde::Deserialize;
use std::time::Duration;
use thiserror::Error;

const PAGE_LIMIT: usize = 5_000;
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

/// Typed candle history for the full Market API, with exact decimal prices.
pub type History = CandleBatch<String, String, String>;

/// Requested history window for one canonical market instrument and timeframe.
#[derive(Clone, Debug)]
pub struct CandleRequest {
    /// Canonical `venue:market:symbol` ID accepted by the configured Market API.
    pub instrument_id: String,
    /// A Market timeframe token such as `1m`, `1h`, `1d` or `1M`.
    pub timeframe: String,
    /// Maximum number of bars to return. Must be positive.
    pub count: usize,
    /// Exclusive UTC epoch millisecond bound, or `None` for the newest bars.
    pub to_ms: Option<u64>,
    /// Keep a still-forming bar when present. False selects confirmed bars.
    pub include_open: bool,
}

/// Explains why a candle request could not be completed.
#[derive(Debug, Error)]
pub enum ClientError {
    /// The caller provided an invalid origin, timeout, header, or bar count.
    #[error("{0}")]
    Configuration(&'static str),
    /// The HTTP request or response body could not be transferred.
    #[error("Market transport: {0}")]
    Transport(#[from] reqwest::Error),
    /// Market returned a non-success HTTP status.
    #[error("Market HTTP {status} ({code}): {message}")]
    Http {
        /// Numeric HTTP status.
        status: u16,
        /// Market error code or `HTTP_ERROR` for an unstructured error.
        code: String,
        /// Market's explanation or the HTTP reason phrase.
        message: String,
    },
    /// A successful response cannot be decoded or is inconsistent with the query.
    #[error("invalid Market candle response: {0}")]
    InvalidResponse(&'static str),
    /// Paging encountered a different provider or adjustment basis.
    #[error("Market history source or adjustment changed during paging; retry the request")]
    HistoryChanged,
}

/// Reusable HTTP transport scoped to one Market API origin.
pub struct CandlesClient {
    /// Request transport with a bounded timeout and no redirects.
    http: Client,
    /// Absolute v1 history endpoint on the configured origin.
    endpoint: Url,
    /// Optional sensitive authorization header.
    authorization: Option<HeaderValue>,
}

impl CandlesClient {
    /// Creates a client for an HTTP(S) `origin` with optional bearer `token`
    /// and a positive per-request `timeout`. Returns configuration errors
    /// for an invalid origin or authorization value and transport errors
    /// if the HTTP client cannot initialize.
    pub fn new(origin: &str, token: Option<&str>, timeout: Duration) -> Result<Self, ClientError> {
        let mut endpoint = Url::parse(origin)
            .map_err(|_| ClientError::Configuration("expected an HTTP(S) Market origin"))?;
        if !matches!(endpoint.scheme(), "http" | "https")
            || endpoint.host().is_none()
            || endpoint.path() != "/"
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || timeout.is_zero()
        {
            return Err(ClientError::Configuration(
                "invalid Market origin or timeout",
            ));
        }
        endpoint.set_path("/v1/candles");
        let authorization = token
            .map(|token| -> Result<_, ClientError> {
                let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                    .map_err(|_| ClientError::Configuration("invalid Market bearer token"))?;
                value.set_sensitive(true);
                Ok(value)
            })
            .transpose()?;
        let http = Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::none())
            .build()?;
        Ok(Self {
            http,
            endpoint,
            authorization,
        })
    }

    /// Retrieves up to `request.count` candles in ascending time order.
    /// Pages backwards with exclusive bounds until the count or end of
    /// available history. Returns transport and Market errors, malformed
    /// response errors, or `HistoryChanged` if pages differ in price basis.
    pub async fn candles(&self, request: &CandleRequest) -> Result<History, ClientError> {
        if request.count == 0 {
            return Err(ClientError::Configuration(
                "candle count must be at least one",
            ));
        }
        let mut before = request.to_ms;
        let mut result: Option<History> = None;
        let mut descending = Vec::new();
        while descending.len() < request.count {
            let remaining = request.count - descending.len();
            let extra = usize::from(result.is_none() && !request.include_open);
            let limit = remaining.saturating_add(extra).min(PAGE_LIMIT);
            let mut page = self.page(request, limit, before).await?;
            before = page.candles.first().map(|bar| bar.start_ms);
            descending.extend(
                page.candles
                    .drain(..)
                    .rev()
                    .filter(|bar| request.include_open || bar.is_final),
            );
            if let Some(existing) = &mut result {
                if existing.source != page.source
                    || existing.price_adjustment != page.price_adjustment
                    || existing.price_adjustment_epoch_ms != page.price_adjustment_epoch_ms
                {
                    return Err(ClientError::HistoryChanged);
                }
                existing.complete &= page.complete;
                existing.gaps.extend(page.gaps);
            } else {
                result = Some(page);
            }
            if before.is_none() || before == Some(0) {
                break;
            }
        }
        let mut result = result.ok_or(ClientError::InvalidResponse("missing history"))?;
        descending.truncate(request.count);
        descending.reverse();
        result.candles = descending;
        result.gaps.sort_by_key(|gap| (gap.from_ms, gap.to_ms));
        result.gaps.dedup();
        Ok(result)
    }

    /// Retrieves independent `requests` concurrently with four active series
    /// at most. Returns a result for each request in the caller's order.
    pub async fn batch(&self, requests: &[CandleRequest]) -> Vec<Result<History, ClientError>> {
        stream::iter(requests)
            .map(|request| self.candles(request))
            .buffered(4)
            .collect()
            .await
    }

    /// Fetches one validated `request` page of up to `limit` rows before the
    /// exclusive UTC millisecond `before` bound. Returns transport, API and
    /// malformed response errors to the caller.
    async fn page(
        &self,
        request: &CandleRequest,
        limit: usize,
        before: Option<u64>,
    ) -> Result<History, ClientError> {
        let limit_text = limit.to_string();
        let mut query = self.http.get(self.endpoint.clone()).query(&[
            ("instrument_id", request.instrument_id.as_str()),
            ("tf", request.timeframe.as_str()),
            ("limit", &limit_text),
        ]);
        if let Some(end) = before {
            query = query.query(&[("to_ms", end)]);
        }
        if let Some(value) = &self.authorization {
            query = query.header(reqwest::header::AUTHORIZATION, value.clone());
        }
        let mut response = query
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await?;
        let status = response.status();
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if chunk.len() > MAX_RESPONSE_BYTES - bytes.len() {
                return Err(ClientError::InvalidResponse(
                    "response exceeded the size limit",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        if !status.is_success() {
            let error: ErrorBody = serde_json::from_slice(&bytes).unwrap_or_default();
            return Err(ClientError::Http {
                status: status.as_u16(),
                code: error.code.unwrap_or_else(|| "HTTP_ERROR".into()),
                message: error.message.unwrap_or_else(|| {
                    status
                        .canonical_reason()
                        .unwrap_or("request failed")
                        .to_owned()
                }),
            });
        }
        let batch: History = serde_json::from_slice(&bytes)
            .map_err(|_| ClientError::InvalidResponse("could not decode v1 candles"))?;
        if batch.schema_version != 1
            || batch.instrument_id != request.instrument_id
            || batch.timeframe != request.timeframe
            || batch.candles.len() > limit
            || batch
                .candles
                .windows(2)
                .any(|bars| bars[0].start_ms >= bars[1].start_ms)
            || batch.candles.iter().any(|bar| {
                bar.instrument_id != batch.instrument_id
                    || bar.timeframe != batch.timeframe
                    || bar.start_ms >= bar.end_ms
                    || before.is_some_and(|end| bar.start_ms >= end)
            })
            || batch.gaps.iter().any(|gap| gap.from_ms >= gap.to_ms)
        {
            return Err(ClientError::InvalidResponse(
                "identity, order, or bounds mismatch",
            ));
        }
        Ok(batch)
    }
}

/// The actionable fields of an optional Market v1 error envelope.
#[derive(Default, Deserialize)]
struct ErrorBody {
    /// Stable API code, when present.
    code: Option<String>,
    /// Operator-facing description of the refusal.
    message: Option<String>,
}
