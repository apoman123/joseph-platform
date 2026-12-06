// SPDX-License-Identifier: MIT
//! Deriv reference-quote snapshots, field for field as the Python adapter's
//! `fetch_snapshot`.
//!
//! A snapshot carries only the latest tick of `ticks_history` (`style`
//! `ticks`, `count` 1), labelled `POLL` from `deriv.history` at the receipt
//! time. Deriv publishes no bid, ask, mark or volume. Only underlyings of
//! the markets the Python service lists (forex, commodities, indices and
//! cryptocurrency, from `active_symbols`, loaded once and reloaded hourly)
//! are served; synthetic indices are not.
//! [Ticks history](https://developers.deriv.com/docs/data/ticks-history/)
//! · [Active symbols](https://developers.deriv.com/docs/data/active-symbols/)

use crate::{
    DerivEndpoints,
    deriv::{Pool, price, symbol, venue_error},
};
use futures_util::future::BoxFuture;
use joseph_contracts::{FeedState, Instrument};
use joseph_market_core::{
    Clock, MarketError,
    snapshot::{MarketSnapshot, SnapshotPort},
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

/// Age after which the listed underlyings are reloaded.
const CATALOG_TTL: Duration = Duration::from_secs(3_600);
/// Shortest interval between reloads caused by an unknown symbol.
const MISS_RELOAD: Duration = Duration::from_secs(60);
/// Deriv markets the Python service lists.
const MARKETS: [&str; 4] = ["forex", "commodities", "indices", "cryptocurrency"];
/// Provenance label of the snapshots.
const SOURCE: &str = "deriv.history";

/// Listed underlyings and their load time.
type Catalog = (Instant, HashSet<String>);

/// Deriv latest-tick snapshots over pooled request connections.
pub struct DerivTicker {
    /// Reused request/response connections.
    pool: Pool,
    /// UTC receipt clock.
    clock: Arc<dyn Clock>,
    /// Listed underlyings.
    catalog: Mutex<Option<Catalog>>,
}

impl DerivTicker {
    /// Uses the public WebSocket of `endpoints` and timestamps snapshots with
    /// `clock`. Connections open on first use.
    pub fn new(endpoints: DerivEndpoints, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self {
            pool: Pool::new(endpoints.ws),
            clock,
            catalog: Mutex::new(None),
        })
    }

    /// Sends `request` and returns its reply, or the error it carries.
    async fn call(&self, request: Value) -> Result<Value, MarketError> {
        let reply: Value = serde_json::from_str(&self.pool.request(request).await?)
            .map_err(|_| MarketError::Unavailable)?;
        if let Some(code) = reply.get("error").and_then(|error| error.get("code")) {
            // A symbol the venue rejects is an unlisted instrument, as
            // Python reports it.
            return Err(match venue_error(code.as_str().unwrap_or_default()) {
                MarketError::InvalidRequest(reason) => MarketError::NotFound(reason),
                other => other,
            });
        }
        Ok(reply)
    }

    /// Returns NotFound unless `native` is a listed underlying,
    /// loading the list when it is missing or old, and once more for an
    /// unknown symbol.
    async fn require(&self, native: &str) -> Result<(), MarketError> {
        let unlisted = || MarketError::NotFound("instrument is not listed by the venue");
        let cached = {
            let catalog = self.catalog.lock().unwrap_or_else(PoisonError::into_inner);
            catalog
                .as_ref()
                .map(|(at, rows)| (at.elapsed(), rows.contains(native)))
        };
        match cached {
            Some((age, true)) if age < CATALOG_TTL => return Ok(()),
            Some((age, false)) if age < MISS_RELOAD => return Err(unlisted()),
            _ => {}
        }
        let rows = parse_active_symbols(&self.call(json!({"active_symbols": "brief"})).await?)?;
        let found = rows.contains(native);
        *self.catalog.lock().unwrap_or_else(PoisonError::into_inner) = Some((Instant::now(), rows));
        if found { Ok(()) } else { Err(unlisted()) }
    }

    /// Fetches the snapshot of `instrument`.
    async fn fetch(&self, instrument: &Instrument) -> Result<MarketSnapshot, MarketError> {
        let native = symbol(instrument)?;
        self.require(native).await?;
        let reply = self
            .call(json!({"ticks_history": native, "style": "ticks", "end": "latest", "count": 1}))
            .await?;
        parse_ticks(instrument, &reply, self.clock.now_ms())
    }
}

impl SnapshotPort for DerivTicker {
    /// Returns the latest tick of a listed Deriv underlying.
    fn snapshot<'a>(
        &'a self,
        instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(self.fetch(instrument))
    }
}

/// Returns the underlyings of an `active_symbols` reply in the listed
/// markets, read from `underlying_symbol` or the earlier `symbol`.
pub(crate) fn parse_active_symbols(reply: &Value) -> Result<HashSet<String>, MarketError> {
    let rows = reply
        .get("active_symbols")
        .and_then(Value::as_array)
        .ok_or(MarketError::Unavailable)?;
    Ok(rows
        .iter()
        .filter(|row| {
            row.get("market")
                .and_then(Value::as_str)
                .is_some_and(|market| MARKETS.contains(&market))
        })
        .filter_map(|row| {
            row.get("underlying_symbol")
                .or_else(|| row.get("symbol"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

/// Builds the last-only snapshot of `instrument` from a `ticks_history`
/// reply received at `now_ms`; MissingData without a tick.
pub(crate) fn parse_ticks(
    instrument: &Instrument,
    reply: &Value,
    now_ms: u64,
) -> Result<MarketSnapshot, MarketError> {
    let last = reply
        .get("history")
        .and_then(|history| history.get("prices"))
        .and_then(Value::as_array)
        .and_then(|prices| prices.last())
        .ok_or(MarketError::MissingData("the venue sent no tick"))?;
    Ok(MarketSnapshot {
        instrument: instrument.clone(),
        feed_state: FeedState::Poll,
        source: SOURCE.into(),
        as_of_ms: now_ms,
        last: Some(price(last)?),
        mark: None,
        index: None,
        best_bid: None,
        best_ask: None,
        turnover_24h_quote: None,
        volume_24h_base: None,
        change_24h_pct: None,
        funding: None,
        open_interest: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        bitget_ticker::golden::{self, Fixed},
        snapshot_fixtures::cases,
    };
    use axum::{
        Router,
        extract::{
            State, WebSocketUpgrade,
            ws::{Message, WebSocket},
        },
        response::Response,
        routing::get,
    };

    /// Recorded `(request, reply)` pairs of one case.
    type Replies = Arc<Vec<(Value, Value)>>;

    /// Upgrades a mock Deriv connection.
    async fn upgrade(State(replies): State<Replies>, upgrade: WebSocketUpgrade) -> Response {
        upgrade.on_upgrade(move |socket| session(socket, replies))
    }

    /// Answers each request with its recorded reply and `req_id`, or with an
    /// error for a request the case does not hold.
    async fn session(mut socket: WebSocket, replies: Replies) {
        while let Some(Ok(Message::Text(raw))) = socket.recv().await {
            let mut request: Value = serde_json::from_str(raw.as_str()).unwrap();
            let id = request["req_id"].take();
            request.as_object_mut().unwrap().remove("req_id");
            let mut reply = replies
                .iter()
                .find(|(recorded, _)| *recorded == request)
                .map_or_else(
                    || json!({"error": {"code": "Unexpected", "message": request.to_string()}}),
                    |(_, reply)| reply.clone(),
                );
            reply["req_id"] = id;
            socket
                .send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
        }
    }

    /// Replays the Python goldens (recorded with WebSocket replies) through a
    /// local Deriv endpoint.
    #[tokio::test]
    async fn replays_python_goldens() {
        for (name, case) in cases("deriv") {
            let replies: Replies = Arc::new(
                case["ws"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| (item["request"].clone(), item["reply"].clone()))
                    .collect(),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            let app = Router::new().route("/ws", get(upgrade)).with_state(replies);
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let ticker = DerivTicker::new(
                DerivEndpoints {
                    ws: format!("ws://{addr}/ws"),
                },
                Arc::new(Fixed(case["now_ms"].as_u64().unwrap())),
            )
            .unwrap();
            let instrument: Instrument = case["instrument_id"].as_str().unwrap().parse().unwrap();
            golden::check(&name, &case, ticker.snapshot(&instrument).await);
            server.abort();
        }
    }

    /// Lists only the markets Python lists and reads both symbol fields.
    #[test]
    fn parses_active_symbols() {
        let reply = json!({"active_symbols": [
            {"market": "forex", "underlying_symbol": "frxEURUSD"},
            {"market": "commodities", "symbol": "frxXAUUSD"},
            {"market": "synthetic_index", "underlying_symbol": "R_100"},
        ]});
        let rows = parse_active_symbols(&reply).unwrap();
        assert!(rows.contains("frxEURUSD") && rows.contains("frxXAUUSD"));
        assert!(!rows.contains("R_100"));
        assert!(parse_active_symbols(&json!({})).is_err());
    }
}
