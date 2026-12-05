// SPDX-License-Identifier: MIT
//! Yahoo HTTP transport: the two API hosts, the shared throttle and the
//! cookie and crumb session the batch-quote endpoint needs.
//!
//! Yahoo publishes no limits. The first HTTP 429 pauses every request for two
//! minutes, doubling on each further block up to fifteen; for a minute after
//! a pause requests leave at least half a second apart. At most four
//! requests are in flight. The host that answered last is asked first and
//! gets five seconds before the other host is tried; a refusal (4xx) is the
//! same on both hosts and is not retried there. A 401 or 403 on a request
//! that carries the crumb starts one new session and retries once.

use crate::http::{self, Reply};
use joseph_market_core::{Clock, MarketError};
use reqwest::header::{COOKIE, HeaderMap, SET_COOKIE};
use std::{
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::sync::Semaphore;

/// First pause after a throttle.
const PAUSE_FIRST_MS: u64 = 120_000;
/// Longest pause after repeated throttles.
const PAUSE_MAX_MS: u64 = 900_000;
/// Time after a pause during which requests are spaced out.
const EASE_MS: u64 = 60_000;
/// Spacing of requests while easing back in.
const EASE_GAP_MS: u64 = 500;
/// Requests in flight at once.
const MAX_IN_FLIGHT: usize = 4;
/// Time the preferred host gets before the other is asked.
const FIRST_HOST_TIMEOUT: Duration = Duration::from_secs(5);
/// Time limit of any other request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Largest response body accepted.
pub(crate) const MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Longest crumb accepted.
const MAX_CRUMB: usize = 64;
/// Browser-compatible client name; Yahoo refuses some generic agents.
const USER_AGENT: &str = concat!(
    "Mozilla/5.0 (compatible; joseph-market-feeds/",
    env!("CARGO_PKG_VERSION"),
    ")"
);

/// Error when Yahoo has no data for a ticker.
pub(crate) const NOT_FOUND: MarketError =
    MarketError::DataError("Yahoo has no data for this symbol; it may be delisted or renamed");
/// Error when Yahoo refuses a request's parameters.
pub(crate) const REFUSED: MarketError =
    MarketError::DataError("Yahoo refused the request (range or interval not served)");
/// Error when no session cookie or crumb could be obtained.
pub(crate) const NO_SESSION: MarketError =
    MarketError::DataError("Yahoo did not start a session (cookie and crumb)");

/// Locks `mutex`, recovering the data of a panicked holder.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Yahoo origins. Tests point every field at a local mock server.
#[derive(Clone, Debug)]
pub struct YahooEndpoints {
    /// Equivalent API hosts, tried in turn (`query1` and `query2`).
    pub hosts: Vec<String>,
    /// Pages that hand out the session cookie, tried in turn.
    pub session_urls: Vec<String>,
    /// Public S&P 500 constituent CSV (`datasets/s-and-p-500-companies`).
    pub sp500_members: String,
    /// Public NIFTY 500 constituent CSV published by NSE Indices.
    pub nifty500_members: String,
}

impl Default for YahooEndpoints {
    /// Returns the production origins.
    fn default() -> Self {
        Self {
            hosts: vec![
                "https://query1.finance.yahoo.com".into(),
                "https://query2.finance.yahoo.com".into(),
            ],
            session_urls: vec![
                "https://fc.yahoo.com".into(),
                "https://guce.yahoo.com/consent".into(),
            ],
            sp500_members: "https://cdn.jsdelivr.net/gh/datasets/s-and-p-500-companies@main/data/constituents.csv".into(),
            nifty500_members: "https://niftyindices.com/IndexConstituent/ind_nifty500list.csv".into(),
        }
    }
}

/// Shared pause after throttles and spacing while easing back in.
pub(crate) struct Throttle {
    /// Pause state.
    state: Mutex<ThrottleState>,
}

/// Mutable throttle state in UTC epoch milliseconds.
#[derive(Default)]
struct ThrottleState {
    /// No request is sent before this time.
    until_ms: u64,
    /// Throttles in a row, reset by an answer.
    strikes: u32,
    /// Next free send time while easing back in.
    next_ms: u64,
}

impl Throttle {
    /// Creates a throttle that has never paused.
    pub(crate) fn new() -> Self {
        Self {
            state: Mutex::default(),
        }
    }

    /// Returns how long to wait before sending at `now_ms`, or RateLimited
    /// while a pause lasts.
    pub(crate) fn hold(&self, now_ms: u64) -> Result<u64, MarketError> {
        let mut state = lock(&self.state);
        if now_ms < state.until_ms {
            return Err(MarketError::RateLimited);
        }
        if state.until_ms == 0 || now_ms >= state.until_ms + EASE_MS {
            return Ok(0);
        }
        let slot = state.next_ms.max(now_ms);
        state.next_ms = slot + EASE_GAP_MS;
        Ok((slot - now_ms).min(EASE_MS))
    }

    /// Records a throttle at `now_ms`: pauses everything for two minutes,
    /// doubling per throttle in a row up to fifteen. A throttle answered
    /// while already paused does not count again.
    pub(crate) fn limited(&self, now_ms: u64) {
        let mut state = lock(&self.state);
        if now_ms < state.until_ms {
            return;
        }
        let shift = state.strikes.min(3);
        state.strikes = state.strikes.saturating_add(1);
        state.until_ms = now_ms + (PAUSE_FIRST_MS << shift).min(PAUSE_MAX_MS);
        state.next_ms = state.until_ms;
    }

    /// Records an answer, which ends the run of throttles.
    pub(crate) fn answered(&self) {
        lock(&self.state).strikes = 0;
    }

    /// Returns the end of the current or last pause in UTC milliseconds.
    pub(crate) fn paused_until(&self) -> u64 {
        lock(&self.state).until_ms
    }
}

/// A session cookie and the crumb issued for it.
#[derive(Clone, Debug)]
struct Session {
    /// `Cookie` header value.
    cookie: String,
    /// Crumb query parameter.
    crumb: String,
}

/// Outcome of one request across the hosts.
enum Answer {
    /// A 2xx body.
    Body(Vec<u8>),
    /// HTTP 401 or 403.
    Refused,
}

/// Yahoo client shared by the chart port and the overview boards.
pub(crate) struct Client {
    /// HTTP client without redirects.
    pub(crate) http: reqwest::Client,
    /// Origins.
    pub(crate) endpoints: YahooEndpoints,
    /// UTC clock of the throttle.
    pub(crate) clock: Arc<dyn Clock>,
    /// Shared pause.
    pub(crate) throttle: Throttle,
    /// Index of the host that answered last.
    preferred: AtomicUsize,
    /// Current session, created on first use.
    session: tokio::sync::Mutex<Option<Session>>,
    /// In-flight request limit.
    permits: Semaphore,
}

/// Returns the `name=value` pairs of the `Set-Cookie` headers in `headers`
/// joined as a `Cookie` header value, or None when there are none.
fn cookies(headers: &HeaderMap) -> Option<String> {
    let pairs: Vec<&str> = headers
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(|value| value.split(';').next())
        .map(str::trim)
        .filter(|pair| {
            pair.split_once('=')
                .is_some_and(|(name, _)| !name.is_empty())
        })
        .collect();
    (!pairs.is_empty()).then(|| pairs.join("; "))
}

/// Returns the crumb in a getcrumb `body`, or None when it is not one.
fn crumb(body: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(body).ok()?.trim();
    let valid = !text.is_empty()
        && text.len() <= MAX_CRUMB
        && text.bytes().all(|byte| byte.is_ascii_graphic())
        && !text.starts_with(['{', '<']);
    valid.then(|| text.to_owned())
}

impl Client {
    /// Builds a client for `endpoints` paced by `clock`. Returns
    /// Unavailable if the HTTP client cannot initialize.
    pub(crate) fn new(
        endpoints: YahooEndpoints,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MarketError> {
        let http = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(USER_AGENT)
            .build()
            .map_err(|_| MarketError::Unavailable)?;
        Ok(Self {
            http,
            endpoints,
            clock,
            throttle: Throttle::new(),
            preferred: AtomicUsize::new(0),
            session: tokio::sync::Mutex::new(None),
            permits: Semaphore::new(MAX_IN_FLIGHT),
        })
    }

    /// Waits out the easing spacing, or returns RateLimited while paused.
    async fn hold(&self) -> Result<(), MarketError> {
        let wait = self.throttle.hold(self.clock.now_ms())?;
        if wait > 0 {
            tokio::time::sleep(Duration::from_millis(wait)).await;
        }
        Ok(())
    }

    /// Sends GET `path` with `query` to the hosts in turn, adding the
    /// session's cookie when `session` is set. Returns the 2xx body or
    /// Refused for 401/403; RateLimited after a throttle (which pauses every
    /// request); NOT_FOUND for 404, REFUSED for another 4xx; Unavailable
    /// when no host answers.
    async fn send_any(
        &self,
        path: &str,
        query: &[(&str, String)],
        session: Option<&Session>,
    ) -> Result<Answer, MarketError> {
        self.hold().await?;
        let hosts = &self.endpoints.hosts;
        let start = self.preferred.load(Ordering::Relaxed);
        for attempt in 0..hosts.len() {
            let index = (start + attempt) % hosts.len();
            let mut request = self
                .http
                .get(format!("{}{path}", hosts[index].trim_end_matches('/')))
                .query(query);
            if attempt == 0 && hosts.len() > 1 {
                request = request.timeout(FIRST_HOST_TIMEOUT);
            }
            if let Some(session) = session {
                request = request.header(COOKIE, &session.cookie);
            }
            match http::send(request, MAX_BODY_BYTES).await {
                Ok(Reply { status, body }) if (200..300).contains(&status) => {
                    self.preferred.store(index, Ordering::Relaxed);
                    self.throttle.answered();
                    return Ok(Answer::Body(body));
                }
                Ok(Reply {
                    status: 401 | 403, ..
                }) => return Ok(Answer::Refused),
                Ok(Reply { status: 404, .. }) => return Err(NOT_FOUND),
                Ok(_) => return Err(REFUSED),
                Err(MarketError::RateLimited) => {
                    self.throttle.limited(self.clock.now_ms());
                    return Err(MarketError::RateLimited);
                }
                Err(_) => {}
            }
        }
        Err(MarketError::Unavailable)
    }

    /// Reads GET `path` with `query` from Yahoo. With `crumb` the request
    /// carries the session cookie and crumb; a refused session is replaced
    /// once. Errors are those of `send_any`, plus NO_SESSION.
    pub(crate) async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
        crumb: bool,
    ) -> Result<Vec<u8>, MarketError> {
        let _permit = self
            .permits
            .acquire()
            .await
            .map_err(|_| MarketError::Unavailable)?;
        if !crumb {
            return match self.send_any(path, query, None).await? {
                Answer::Body(body) => Ok(body),
                Answer::Refused => Err(REFUSED),
            };
        }
        for attempt in 0..2 {
            let session = self.session(attempt > 0).await?;
            let mut params = query.to_vec();
            params.push(("crumb", session.crumb.clone()));
            if let Answer::Body(body) = self.send_any(path, &params, Some(&session)).await? {
                return Ok(body);
            }
        }
        Err(NO_SESSION)
    }

    /// Returns the current session, or starts one when there is none or
    /// `renew` is set.
    async fn session(&self, renew: bool) -> Result<Session, MarketError> {
        let mut held = self.session.lock().await;
        if renew {
            *held = None;
        }
        if let Some(session) = held.as_ref() {
            return Ok(session.clone());
        }
        let session = self.new_session().await?;
        *held = Some(session.clone());
        Ok(session)
    }

    /// Takes a cookie from the first session page that sets one and asks
    /// the hosts for its crumb. Returns RateLimited after a throttle and
    /// NO_SESSION when no cookie or crumb comes.
    async fn new_session(&self) -> Result<Session, MarketError> {
        let mut cookie = None;
        for url in &self.endpoints.session_urls {
            self.hold().await?;
            let Ok(response) = self.http.get(url).timeout(FIRST_HOST_TIMEOUT).send().await else {
                continue;
            };
            if response.status().as_u16() == 429 {
                self.throttle.limited(self.clock.now_ms());
                return Err(MarketError::RateLimited);
            }
            if let Some(found) = cookies(response.headers()) {
                cookie = Some(found);
                break;
            }
        }
        let cookie = cookie.ok_or(NO_SESSION)?;
        let hosts = &self.endpoints.hosts;
        let start = self.preferred.load(Ordering::Relaxed);
        for attempt in 0..hosts.len() {
            self.hold().await?;
            let host = hosts[(start + attempt) % hosts.len()].trim_end_matches('/');
            let request = self
                .http
                .get(format!("{host}/v1/test/getcrumb"))
                .header(COOKIE, &cookie);
            match http::send(request, 1024).await {
                Ok(Reply { status: 200, body }) => {
                    if let Some(crumb) = crumb(&body) {
                        self.throttle.answered();
                        return Ok(Session { cookie, crumb });
                    }
                }
                Err(MarketError::RateLimited) => {
                    self.throttle.limited(self.clock.now_ms());
                    return Err(MarketError::RateLimited);
                }
                _ => {}
            }
        }
        Err(NO_SESSION)
    }

    /// Reads a public text file at `url` (a constituent list) of at most
    /// `max_bytes`. Returns Unavailable unless it answers 200 with UTF-8.
    pub(crate) async fn text(&self, url: &str, max_bytes: usize) -> Result<String, MarketError> {
        let reply = http::send(self.http.get(url), max_bytes).await?;
        if reply.status != 200 {
            return Err(MarketError::Unavailable);
        }
        String::from_utf8(reply.body).map_err(|_| MarketError::Unavailable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    /// Pauses for two minutes, doubles on a repeated block, ignores answers
    /// that arrive while paused and spaces requests out afterwards.
    #[test]
    fn throttles_then_eases_back_in() {
        let throttle = Throttle::new();
        assert_eq!(throttle.hold(1_000).unwrap(), 0);
        throttle.limited(1_000);
        assert!(matches!(
            throttle.hold(1_000),
            Err(MarketError::RateLimited)
        ));
        throttle.limited(2_000);
        assert_eq!(throttle.paused_until(), 1_000 + PAUSE_FIRST_MS);
        let resumed = 1_000 + PAUSE_FIRST_MS;
        assert_eq!(throttle.hold(resumed).unwrap(), 0);
        assert_eq!(throttle.hold(resumed).unwrap(), EASE_GAP_MS);
        throttle.limited(resumed + 10);
        assert_eq!(throttle.paused_until(), resumed + 10 + 2 * PAUSE_FIRST_MS);
        throttle.answered();
        let later = throttle.paused_until() + EASE_MS;
        assert_eq!(throttle.hold(later).unwrap(), 0);
        throttle.limited(later);
        assert_eq!(throttle.paused_until(), later + PAUSE_FIRST_MS);
    }

    /// Joins cookie pairs and validates crumbs.
    #[test]
    fn reads_cookies_and_crumbs() {
        let mut headers = HeaderMap::new();
        headers.append(
            SET_COOKIE,
            HeaderValue::from_static("A1=abc; Domain=yahoo.com; Secure"),
        );
        headers.append(SET_COOKIE, HeaderValue::from_static("A3=def; Path=/"));
        assert_eq!(cookies(&headers).as_deref(), Some("A1=abc; A3=def"));
        assert_eq!(cookies(&HeaderMap::new()), None);
        assert_eq!(crumb(b" 6xY3iintMlG\n").as_deref(), Some("6xY3iintMlG"));
        assert_eq!(crumb(b"Too Many Requests"), None);
        assert_eq!(crumb(br#"{"finance":null}"#), None);
        assert_eq!(crumb(b""), None);
    }
}
