// SPDX-License-Identifier: MIT
//! Deriv listed underlyings from the `active_symbols` request over the
//! public market-data WebSocket, as the Python adapter's `parse_symbol`
//! lists them: the forex, commodities, indices and cryptocurrency markets,
//! pair symbols split into base and quote, everything else quoted against
//! `PTS`, and synthetic-index markets left out. Deriv quotes are reference
//! prices, so the listing carries no volume terms.

use super::{Body, VenueListing, nonzero, optional_decimal, pow10, required, text, truthy};
use crate::deriv::Pool;
use futures_util::future::BoxFuture;
use joseph_contracts::{MarketType, Venue};
use joseph_market_core::{Clock, MarketError};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::sync::Arc;

/// Public, unauthenticated market-data WebSocket.
pub const DEFAULT_WS_URL: &str = "wss://api.derivws.com/trading/v1/options/ws/public";

/// Returns the asset class of a listed Deriv `market`, or None for a
/// market that is not listed (Python's `_MARKETS`).
fn market_class(market: &str) -> Option<&'static str> {
    match market {
        "forex" | "commodities" | "indices" => Some("RWA"),
        "cryptocurrency" => Some("CRYPTO"),
        _ => None,
    }
}

/// Returns the base and quote of a Deriv underlying `symbol` named `name`
/// (Python's `split_symbol`): a `frx` or `cry` prefix followed by a
/// six-letter currency pair, else a `BASE/QUOTE` name of two three-letter
/// codes, else the symbol against `PTS` (index points).
fn split_symbol(symbol: &str, name: &str) -> (String, String) {
    if (symbol.starts_with("frx") || symbol.starts_with("cry")) && symbol.chars().count() == 9 {
        // The prefix is three ASCII characters, so the split stays aligned.
        let mut chars = symbol.chars();
        let base: String = chars.by_ref().take(6).skip(3).collect();
        let quote: String = chars.collect();
        return (base.to_uppercase(), quote.to_uppercase());
    }
    if let Some((left, right)) = name.split_once('/') {
        let (left, right) = (left.trim(), right.trim());
        if left.chars().count() == 3
            && right.chars().count() == 3
            && left
                .chars()
                .chain(right.chars())
                .all(|letter| letter.is_alphabetic())
        {
            return (left.to_uppercase(), right.to_uppercase());
        }
    }
    (symbol.to_uppercase(), "PTS".into())
}

/// Fails with the error a Deriv reply carries, as Python's `check`.
fn check(reply: &Value) -> Result<(), MarketError> {
    match truthy(reply.get("error")) {
        None => Ok(()),
        Some(_) => {
            if text(reply.pointer("/error/code")) == "InvalidSymbol" {
                Err(MarketError::NotFound("deriv does not list the symbol"))
            } else {
                Err(MarketError::Unavailable)
            }
        }
    }
}

/// Converts one `active_symbols` entry `row` fetched at `now_ms`, or
/// returns None for a market that is not listed. Python reads the current
/// field names first and the earlier ones as fallbacks.
pub fn parse_row(row: &Value, now_ms: u64) -> Result<Option<Value>, MarketError> {
    let Some(asset) = market_class(&text(row.get("market"))) else {
        return Ok(None);
    };
    let symbol = match truthy(row.get("underlying_symbol")) {
        Some(value) => text(Some(value)),
        None => required(row, "symbol")?,
    };
    let name = [row.get("underlying_symbol_name"), row.get("display_name")]
        .into_iter()
        .find_map(truthy)
        .map_or_else(|| symbol.clone(), |value| text(Some(value)));
    let (base, quote) = split_symbol(&symbol, &name);
    let pip = match truthy(row.get("pip_size")) {
        Some(value) => optional_decimal(Some(value))?,
        None => optional_decimal(row.get("pip"))?,
    };
    Ok(Some(
        Body {
            venue: Venue::Deriv,
            market_type: MarketType::Spot,
            venue_market_id: symbol.clone(),
            canonical_base: base,
            quote: quote.clone(),
            settlement: quote,
            display_symbol: name.clone(),
            // Reference quotes publish no lot or notional terms.
            tick_size: nonzero(pip).unwrap_or(pow10(-2)?),
            lot_size: Decimal::ONE,
            min_qty: Decimal::ONE,
            max_qty: None,
            min_notional: None,
            contract_multiplier: Decimal::ONE,
            linear: true,
            status: if truthy(row.get("is_trading_suspended")).is_some() {
                "HALTED"
            } else {
                "TRADING"
            },
            funding_interval_hours: None,
            max_leverage: None,
            asset_class: asset,
            source: "deriv.ws",
            as_of_ms: now_ms,
            name: Some(name),
        }
        .into_value(),
    ))
}

/// Converts the `active_symbols` `reply` fetched at `now_ms`, listing the
/// rows Python lists and keeping the last row of a symbol.
pub fn parse(reply: &Value, now_ms: u64) -> Result<Vec<Value>, MarketError> {
    check(reply)?;
    let mut bodies = Vec::new();
    match truthy(reply.get("active_symbols")) {
        // Python's `reply.get("active_symbols") or []` lists nothing.
        None => {}
        Some(rows) => {
            let rows = rows.as_array().ok_or(MarketError::Unavailable)?;
            for row in rows {
                if let Some(body) = parse_row(row, now_ms)? {
                    bodies.push(body);
                }
            }
        }
    }
    Ok(super::unique(bodies))
}

/// One Deriv request answered over the market-data WebSocket.
pub trait Session: Send + Sync {
    /// Sends the JSON object `request` and returns the reply it answers.
    fn call(&self, request: Value) -> BoxFuture<'_, Result<Value, MarketError>>;
}

/// Deriv request/response over pooled WebSocket connections.
struct WsSession {
    /// Reused request/response connections.
    pool: Pool,
}

impl Session for WsSession {
    /// Sends `request` and returns the reply Deriv answers with.
    fn call(&self, request: Value) -> BoxFuture<'_, Result<Value, MarketError>> {
        Box::pin(async move {
            let reply: Value = serde_json::from_str(&self.pool.request(request).await?)
                .map_err(|_| MarketError::Unavailable)?;
            Ok(reply)
        })
    }
}

/// Lists Deriv's listed underlyings over the market-data WebSocket.
pub struct DerivListing {
    /// Request/response transport.
    session: Arc<dyn Session>,
    /// Fetch-time clock.
    clock: Arc<dyn Clock>,
}

impl DerivListing {
    /// Lists from the `url` WebSocket, stamping fetch times with `clock`.
    /// Connections open on first use; the Result matches the other venue
    /// constructors.
    pub fn new(url: impl Into<String>, clock: Arc<dyn Clock>) -> Result<Self, MarketError> {
        Ok(Self::with_session(
            Arc::new(WsSession {
                pool: Pool::new(url.into()),
            }),
            clock,
        ))
    }

    /// Lists through the `session` transport, stamping fetch times with
    /// `clock`.
    pub fn with_session(session: Arc<dyn Session>, clock: Arc<dyn Clock>) -> Self {
        Self { session, clock }
    }
}

impl VenueListing for DerivListing {
    /// Returns Deriv.
    fn venue(&self) -> Venue {
        Venue::Deriv
    }

    /// Requests the brief active symbols and parses them.
    fn list(&self) -> BoxFuture<'_, Result<Vec<Value>, MarketError>> {
        Box::pin(async move {
            let reply = self
                .session
                .call(json!({"active_symbols": "brief"}))
                .await?;
            parse(&reply, self.clock.now_ms())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::listings::golden::{NOW_MS, assert_matches};
    use axum::{
        Router,
        extract::{
            WebSocketUpgrade,
            ws::{Message, WebSocket},
        },
        response::Response,
        routing::get,
    };
    use std::sync::Mutex;

    /// Fixed clock of the goldens.
    struct Fixed;

    impl Clock for Fixed {
        /// Returns the goldens' fetch time.
        fn now_ms(&self) -> u64 {
            NOW_MS
        }
    }

    /// Synthetic `active_symbols` reply following Deriv's documented brief
    /// layout, covering the markets, the pair rules and the fallbacks.
    const REPLY: &str = r#"{"active_symbols": [
      {"underlying_symbol": "frxEURGBP", "underlying_symbol_name": "EUR/GBP",
       "market": "forex", "pip_size": "0.00001", "is_trading_suspended": false},
      {"underlying_symbol": "cryBTCUSD", "underlying_symbol_name": "BTC/USD",
       "market": "cryptocurrency", "pip_size": "0.01"},
      {"underlying_symbol": "frxXAUUSD", "underlying_symbol_name": "Gold/USD",
       "market": "commodities", "pip": "0.01", "is_trading_suspended": true},
      {"symbol": "frxUSDJPY", "display_name": "USD/JPY", "market": "forex", "pip_size": "0"},
      {"underlying_symbol": "frxUS100", "underlying_symbol_name": "US 100",
       "market": "indices"},
      {"underlying_symbol": "R_100", "underlying_symbol_name": "Volatility 100 Index",
       "market": "synthetic_index", "pip_size": "0.001"}
    ]}"#;

    /// Golden bodies of the Python adapters for the sample above.
    const GOLDEN: &str = r#"{
  "as_of_ms": 1795277530000,
  "instruments": [
    {
      "instrument_id": "deriv:spot:frxEURGBP",
      "key": {
        "venue": "deriv",
        "market_type": "spot",
        "venue_market_id": "frxEURGBP",
        "canonical_base": "EUR",
        "quote": "GBP",
        "settlement": "GBP",
        "instrument_version": 1
      },
      "display_symbol": "EUR/GBP",
      "tick_size": "0.00001",
      "lot_size": "1",
      "min_qty": "1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": null,
      "max_leverage": null,
      "asset_class": "RWA",
      "source": "deriv.ws",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": "EUR/GBP",
      "local_name": null
    },
    {
      "instrument_id": "deriv:spot:cryBTCUSD",
      "key": {
        "venue": "deriv",
        "market_type": "spot",
        "venue_market_id": "cryBTCUSD",
        "canonical_base": "BTC",
        "quote": "USD",
        "settlement": "USD",
        "instrument_version": 1
      },
      "display_symbol": "BTC/USD",
      "tick_size": "0.01",
      "lot_size": "1",
      "min_qty": "1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": null,
      "max_leverage": null,
      "asset_class": "CRYPTO",
      "source": "deriv.ws",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": "BTC/USD",
      "local_name": null
    },
    {
      "instrument_id": "deriv:spot:frxXAUUSD",
      "key": {
        "venue": "deriv",
        "market_type": "spot",
        "venue_market_id": "frxXAUUSD",
        "canonical_base": "XAU",
        "quote": "USD",
        "settlement": "USD",
        "instrument_version": 1
      },
      "display_symbol": "Gold/USD",
      "tick_size": "0.01",
      "lot_size": "1",
      "min_qty": "1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "HALTED",
      "funding_interval_hours": null,
      "max_leverage": null,
      "asset_class": "RWA",
      "source": "deriv.ws",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": "Gold/USD",
      "local_name": null
    },
    {
      "instrument_id": "deriv:spot:frxUSDJPY",
      "key": {
        "venue": "deriv",
        "market_type": "spot",
        "venue_market_id": "frxUSDJPY",
        "canonical_base": "USD",
        "quote": "JPY",
        "settlement": "JPY",
        "instrument_version": 1
      },
      "display_symbol": "USD/JPY",
      "tick_size": "0.01",
      "lot_size": "1",
      "min_qty": "1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": null,
      "max_leverage": null,
      "asset_class": "RWA",
      "source": "deriv.ws",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": "USD/JPY",
      "local_name": null
    },
    {
      "instrument_id": "deriv:spot:frxUS100",
      "key": {
        "venue": "deriv",
        "market_type": "spot",
        "venue_market_id": "frxUS100",
        "canonical_base": "FRXUS100",
        "quote": "PTS",
        "settlement": "PTS",
        "instrument_version": 1
      },
      "display_symbol": "US 100",
      "tick_size": "0.01",
      "lot_size": "1",
      "min_qty": "1",
      "max_qty": null,
      "min_notional": null,
      "contract_multiplier": "1",
      "linear": true,
      "status": "TRADING",
      "funding_interval_hours": null,
      "max_leverage": null,
      "asset_class": "RWA",
      "source": "deriv.ws",
      "as_of_ms": 1795277530000,
      "calendar": "24x7",
      "listing_exchange": null,
      "tick_ladder": [],
      "price_limit_pct": null,
      "board_lot": null,
      "name": "US 100",
      "local_name": null
    }
  ]
}"#;

    /// Session answering from the recorded reply; `down` fails requests.
    struct Recorded {
        /// Whether requests fail.
        down: Mutex<bool>,
    }

    impl Session for Recorded {
        /// Returns the recorded reply to the brief active-symbols request.
        fn call(&self, request: Value) -> BoxFuture<'_, Result<Value, MarketError>> {
            let down = *self.down.lock().unwrap();
            let reply = if down || text(request.get("active_symbols")) != "brief" {
                Err(MarketError::Unavailable)
            } else {
                serde_json::from_str(REPLY).map_err(|_| MarketError::Unavailable)
            };
            Box::pin(async move { reply })
        }
    }

    /// Lists the sample underlyings like the Python adapter.
    #[tokio::test]
    async fn matches_python_goldens() {
        let session = Arc::new(Recorded {
            down: Mutex::new(false),
        });
        let listing = DerivListing::with_session(session.clone(), Arc::new(Fixed));
        let bodies = listing.list().await.unwrap();
        assert!(
            bodies
                .iter()
                .any(|body| body["instrument_id"] == "deriv:spot:frxEURGBP")
        );
        assert!(
            !bodies
                .iter()
                .any(|body| body["instrument_id"] == "deriv:spot:R_100")
        );
        assert_matches(&bodies, GOLDEN);
        // A failed request fails the listing, keeping the previous rows in
        // the catalog.
        *session.down.lock().unwrap() = true;
        assert!(listing.list().await.is_err());
    }

    /// Upgrades a connection and answers every request with the recorded
    /// reply.
    async fn session(mut socket: WebSocket) {
        while let Some(Ok(Message::Text(raw))) = socket.recv().await {
            let request: Value = serde_json::from_str(raw.as_str()).unwrap();
            let mut reply: Value = serde_json::from_str(REPLY).unwrap();
            reply["req_id"] = request["req_id"].clone();
            socket
                .send(Message::Text(reply.to_string().into()))
                .await
                .unwrap();
        }
    }

    /// Upgrades to the mock session.
    async fn upgrade(ws: WebSocketUpgrade) -> Response {
        ws.on_upgrade(session)
    }

    /// Lists over a local Deriv endpoint, proving the pooled WebSocket
    /// transport lists like Python.
    #[tokio::test]
    async fn lists_over_the_websocket() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = Router::new().route("/ws", get(upgrade));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let listing = DerivListing::new(format!("ws://{addr}/ws"), Arc::new(Fixed)).unwrap();
        let bodies = listing.list().await.unwrap();
        assert_matches(&bodies, GOLDEN);
        server.abort();
    }

    /// Rejects the error a reply carries and lists nothing for none.
    #[tokio::test]
    async fn rejects_error_replies() {
        let failed = parse(
            &json!({"error": {"code": "Unexpected", "message": "bad"}}),
            0,
        );
        assert!(matches!(failed, Err(MarketError::Unavailable)));
        let unknown = parse(&json!({"error": {"code": "InvalidSymbol"}}), 0);
        assert!(matches!(unknown, Err(MarketError::NotFound(_))));
        assert!(parse(&json!({}), 0).unwrap().is_empty());
        assert!(
            parse(&json!({"active_symbols": null}), 0)
                .unwrap()
                .is_empty()
        );
    }

    /// Splits pair symbols and quotes non-pairs against PTS.
    #[test]
    fn splits_symbols() {
        assert_eq!(
            split_symbol("frxEURGBP", "EUR/GBP"),
            ("EUR".into(), "GBP".into())
        );
        assert_eq!(
            split_symbol("cryBTCUSD", "BTC/USD"),
            ("BTC".into(), "USD".into())
        );
        assert_eq!(
            split_symbol("EURGBP", " EUR / GBP "),
            ("EUR".into(), "GBP".into())
        );
        assert_eq!(
            split_symbol("frxUS100", "US 100"),
            ("FRXUS100".into(), "PTS".into())
        );
        // A `frx` symbol of the wrong length falls through to the name.
        assert_eq!(
            split_symbol("frxXYZ", "ABC/XYZ"),
            ("ABC".into(), "XYZ".into())
        );
        assert_eq!(
            split_symbol("R_100", "Volatility 100"),
            ("R_100".into(), "PTS".into())
        );
    }
}
