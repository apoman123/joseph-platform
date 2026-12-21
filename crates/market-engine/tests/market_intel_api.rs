// SPDX-License-Identifier: MIT
//! The market-intel API (`/v1/news`, `/v1/news/sentiment`,
//! `/v1/options/chain`, `/v1/options/unusual-activity`,
//! `/v1/overview/bitcoin-pulse`, `/v1/quotes/extended-hours`) on a
//! fixture-driven app, replaying the Python service's
//! `tests/integration/api/test_us_markets_api.py`,
//! `tests/unit/market_data/test_marketaux.py` and the pulse cases of
//! `tests/unit/market_data/test_overview.py`: the routes run over
//! scripted provider fixtures (no live network) and answer the same
//! status codes, bodies and field orders.

mod support;

use axum::{Router, extract::FromRef};
use futures_util::future::BoxFuture;
use jiff::Timestamp;
use joseph_contracts::{FeedState, Instrument};
use joseph_market_core::{
    Market, MarketError,
    snapshot::{MarketSnapshot, SnapshotPort},
};
use joseph_market_engine::api::{
    V1, V1Options,
    auth::{AuthPolicy, StaticTokens},
    market_intel::{
        MarketIntel,
        alpaca::{AlpacaFeed, AlpacaHttp, ProviderError},
        news::{NewsClient, NewsConfig, ScriptedNews},
        pulse::{GlobalMarketSummary, GlobalMarkets},
        routes as market_intel_routes,
        us_markets::UsMarketsService,
    },
};
use reqwest::{Client, StatusCode};
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    str::FromStr,
    sync::{Arc, Mutex, atomic::Ordering},
};
use support::{TestClock, serve};

/// Tuesday 2026-12-15T22:00:00Z in epoch milliseconds: 17:00 New York,
/// after the close and inside the post-market (the Python integration
/// fixture's clock).
fn now_ms() -> u64 {
    ms_of("2026-12-15T22:00:00Z")
}

/// Wednesday 2026-12-16T12:00:00Z in epoch milliseconds: the news
/// fixture's clock.
fn news_now_ms() -> u64 {
    ms_of("2026-12-16T12:00:00Z")
}

/// Epoch milliseconds of an RFC-3339 text.
fn ms_of(text: &str) -> u64 {
    Timestamp::from_str(text).unwrap().as_millisecond() as u64
}

/// The bearer token of the authenticated caller.
const TOKEN: &str = "alpha";
/// The contracts master list key (host + path).
const CONTRACTS_KEY: &str = "paper-api.alpaca.markets/v2/options/contracts";
/// The chain snapshots key of the SPY fixture.
const CHAIN_KEY: &str = "data.alpaca.markets/v1beta1/options/snapshots/SPY";
/// The stock snapshots key.
const SNAPSHOTS_KEY: &str = "data.alpaca.markets/v2/stocks/snapshots";
/// The SPY trades key.
const TRADES_KEY: &str = "data.alpaca.markets/v2/stocks/SPY/trades";

/// The app state: the v1 services behind the market-intel routes.
#[derive(Clone)]
struct TestState {
    /// The shared v1 services.
    v1: Arc<V1>,
}

impl FromRef<TestState> for Arc<V1> {
    /// Returns the v1 services of the state.
    fn from_ref(state: &TestState) -> Self {
        state.v1.clone()
    }
}

/// One scripted Alpaca reply: a handler of the request query.
type AlpacaHandler = Arc<dyn Fn(&[(String, String)]) -> Result<Value, ProviderError> + Send + Sync>;

/// The scripted Alpaca transport: replies per `host+path`, the last
/// entry of each sequence repeating, and every request recorded.
#[derive(Default)]
struct FixtureAlpaca {
    /// Reply handlers per `host+path`, in call order.
    routes: HashMap<String, Vec<AlpacaHandler>>,
    /// Calls served per key.
    served: Mutex<HashMap<String, usize>>,
    /// Recorded `host+path?query` strings in request order.
    requests: Mutex<Vec<String>>,
}

impl FixtureAlpaca {
    /// Registers one reply for `key`.
    fn with_route(mut self, key: &str, handler: AlpacaHandler) -> Self {
        self.routes.entry(key.to_owned()).or_default().push(handler);
        self
    }

    /// Registers one fixed JSON reply for `key`.
    fn with_json(self, key: &str, payload: Value) -> Self {
        self.with_route(key, Arc::new(move |_| Ok(payload.clone())))
    }

    /// Answers one read of `host` + `path`.
    async fn get(
        &self,
        host: &str,
        path: &str,
        query: &[(String, String)],
    ) -> Result<Value, ProviderError> {
        let key = format!("{host}{path}");
        let query_text: Vec<String> = query
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        self.requests
            .lock()
            .unwrap()
            .push(format!("{key}?{}", query_text.join("&")));
        let Some(handlers) = self.routes.get(&key).cloned() else {
            return Err(ProviderError::Http {
                status: 404,
                message: format!("unmocked {key}"),
            });
        };
        let index = {
            let mut served = self.served.lock().unwrap();
            let entry = served.entry(key).or_insert(0);
            let index = *entry;
            *entry += 1;
            index
        };
        let handler = &handlers[index.min(handlers.len() - 1)];
        handler(query)
    }
}

impl AlpacaHttp for FixtureAlpaca {
    /// Reads the Market Data API host.
    fn data_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>> {
        Box::pin(self.get("data.alpaca.markets", path, query))
    }

    /// Reads the Trading API host.
    fn trading_get<'a>(
        &'a self,
        path: &'a str,
        query: &'a [(String, String)],
    ) -> BoxFuture<'a, Result<Value, ProviderError>> {
        Box::pin(self.get("paper-api.alpaca.markets", path, query))
    }
}

/// A scripted snapshot source for the Bitcoin pulse.
struct FixtureSnapshots {
    /// The reply every instrument reads.
    reply: Mutex<Result<MarketSnapshot, MarketError>>,
}

impl FixtureSnapshots {
    /// Creates the source over one canned reply.
    fn new(reply: Result<MarketSnapshot, MarketError>) -> Arc<Self> {
        Arc::new(Self {
            reply: Mutex::new(reply),
        })
    }
}

impl SnapshotPort for FixtureSnapshots {
    /// Answers with the canned reply.
    fn snapshot<'a>(
        &'a self,
        _instrument: &'a Instrument,
    ) -> BoxFuture<'a, Result<MarketSnapshot, MarketError>> {
        Box::pin(async move {
            let reply = self.reply.lock().unwrap();
            match &*reply {
                Ok(snapshot) => Ok(clone_snapshot(snapshot)),
                Err(err) => Err(clone_market_error(err)),
            }
        })
    }
}

/// Clones a market snapshot field by field (the fixture's canned row).
fn clone_snapshot(snapshot: &MarketSnapshot) -> MarketSnapshot {
    MarketSnapshot {
        instrument: snapshot.instrument.clone(),
        feed_state: snapshot.feed_state,
        source: snapshot.source.clone(),
        as_of_ms: snapshot.as_of_ms,
        last: snapshot.last,
        mark: snapshot.mark,
        index: snapshot.index,
        best_bid: snapshot.best_bid,
        best_ask: snapshot.best_ask,
        turnover_24h_quote: snapshot.turnover_24h_quote,
        volume_24h_base: snapshot.volume_24h_base,
        change_24h_pct: snapshot.change_24h_pct,
        funding: snapshot.funding.clone(),
        open_interest: snapshot.open_interest.clone(),
    }
}

/// Clones a market error the fixture can hand out again.
fn clone_market_error(err: &MarketError) -> MarketError {
    match err {
        MarketError::NotFound(message) => MarketError::NotFound(message),
        MarketError::RateLimited => MarketError::RateLimited,
        _ => MarketError::Unavailable,
    }
}

/// A scripted CoinGecko global-summary source.
struct FixtureCoins {
    /// The reply every call reads.
    reply: Mutex<Result<GlobalMarketSummary, MarketError>>,
}

impl FixtureCoins {
    /// Creates the source over one canned reply.
    fn new(reply: Result<GlobalMarketSummary, MarketError>) -> Arc<Self> {
        Arc::new(Self {
            reply: Mutex::new(reply),
        })
    }
}

impl GlobalMarkets for FixtureCoins {
    /// Answers with the canned reply.
    fn global_market(&self) -> BoxFuture<'_, Result<GlobalMarketSummary, MarketError>> {
        Box::pin(async move {
            let reply = self.reply.lock().unwrap();
            match &*reply {
                Ok(summary) => Ok(*summary),
                Err(err) => Err(clone_market_error(err)),
            }
        })
    }
}

/// Builds the US-markets service over the fixture transport.
fn us_service(alpaca: FixtureAlpaca, clock: Arc<TestClock>) -> Arc<UsMarketsService> {
    Arc::new(UsMarketsService::new(
        Arc::new(alpaca),
        clock,
        AlpacaFeed::Iex,
    ))
}

/// Builds the news client over the scripted transport.
fn news_client(news: Arc<ScriptedNews>, clock: Arc<TestClock>, budget: i64) -> Arc<NewsClient> {
    Arc::new(NewsClient::new(
        NewsConfig {
            api_key: Some("test-key".to_owned()),
            daily_budget: budget,
        },
        news,
        clock,
    ))
}

/// Serves the market-intel routes on `clock` with `intel` and the
/// optional snapshot source; returns the base URL.
async fn start(
    clock: Arc<TestClock>,
    intel: Option<MarketIntel>,
    snapshots: Option<Arc<FixtureSnapshots>>,
) -> String {
    let market = Market::new(
        Arc::new(support::ScriptedProvider::default()),
        clock.clone(),
    );
    let options = V1Options {
        auth: AuthPolicy {
            authenticator: Arc::new(StaticTokens::parse("alpha:tenant-a:user-a").unwrap()),
            required: false,
        },
        snapshots: snapshots.map(|fixtures| fixtures as Arc<dyn SnapshotPort>),
        market_intel: intel.map(Arc::new),
        ..V1Options::default()
    };
    let v1 = V1::new(market, clock, options);
    let app = Router::new()
        .merge(market_intel_routes())
        .with_state(TestState { v1 });
    let (addr, _handle) = serve(app).await;
    format!("http://{addr}")
}

/// Sends `GET path` with the optional bearer token.
async fn get(base: &str, path: &str, token: Option<&str>) -> (StatusCode, Value) {
    let mut request = Client::new().get(format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    (status, body)
}

/// Sends `GET path?query` with the optional bearer token.
async fn get_query(
    base: &str,
    path: &str,
    query: &[(&str, &str)],
    token: Option<&str>,
) -> (StatusCode, Value) {
    let mut request = Client::new().get(format!("{base}{path}")).query(query);
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status();
    let body: Value = response.json().await.unwrap();
    (status, body)
}

// ---------------------------------------------------------------------------
// Option chain and unusual activity (test_us_markets_api.py)
// ---------------------------------------------------------------------------

/// Builds one contract master-list row.
fn master_row(symbol: &str, expiry: &str, side: &str, strike: &str, oi: Option<&str>) -> Value {
    let mut row = json!({
        "symbol": symbol,
        "expiration_date": expiry,
        "type": side,
        "strike_price": strike,
    });
    if let Some(oi) = oi {
        row["open_interest"] = json!(oi);
    }
    row
}

/// Builds one chain snapshot.
fn chain_row(
    last: Option<Value>,
    bid: Value,
    ask: Value,
    volume: Option<i64>,
    iv: Option<Value>,
) -> Value {
    let mut row = json!({});
    if let Some(last) = last {
        row["latestTrade"] = json!({"p": last, "t": "2026-12-15T21:09:10.4Z"});
    }
    if bid.as_f64().unwrap_or(0.0) > 0.0 || ask.as_f64().unwrap_or(0.0) > 0.0 {
        row["latestQuote"] = json!({"bp": bid, "bs": 10, "ap": ask, "as": 10});
    }
    if let Some(volume) = volume {
        row["dailyBar"] = json!({"v": volume, "c": 1.0, "t": "2026-12-15T05:00:00Z"});
    }
    if let Some(iv) = iv {
        row["impliedVolatility"] = iv;
    }
    row
}

/// The stock snapshots reply of the underlying: SPY last 689.42, close 697.43.
fn underlying() -> Value {
    json!({
        "snapshots": {
            "SPY": {
                "latestTrade": {"p": 689.42, "t": "2026-12-15T21:19:54Z"},
                "prevDailyBar": {"c": 697.43, "t": "2026-12-14T05:00:00Z"}
            }
        }
    })
}

/// The SPY contract master list of the chain fixture.
fn spy_contracts() -> Value {
    json!({"option_contracts": [
        master_row("SPY261216C00550000", "2026-12-16", "call", "550", Some("10")),
        master_row("SPY261216C00690000", "2026-12-16", "call", "690", Some("100")),
        master_row("SPY261216P00680000", "2026-12-16", "put", "680", Some("50"))
    ]})
}

/// The SPY chain snapshots of the 2026-12-16 expiry.
fn spy_chains() -> Value {
    json!({"snapshots": {
        "SPY261216C00550000": chain_row(
            Some(json!(139.4)),
            json!(138.85),
            json!(139.4),
            Some(500),
            Some(json!(0.3372))
        ),
        "SPY261216C00690000": chain_row(None, json!(0.0), json!(0.55), None, None),
        "SPY261216P00680000": chain_row(
            Some(json!(0.35)),
            json!(0.0),
            json!(0.0),
            Some(120),
            None
        )
    }})
}

/// The chain route serves the nearest expiry, merging and sorting.
#[tokio::test]
async fn chain_serves_the_nearest_expiry() {
    let clock = TestClock::at(now_ms());
    let alpaca = FixtureAlpaca::default()
        .with_json(CONTRACTS_KEY, spy_contracts())
        .with_route(CHAIN_KEY, Arc::new(|_| Ok(spy_chains())))
        .with_json(SNAPSHOTS_KEY, underlying());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "spy")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["symbol"], "SPY");
    assert_eq!(body["requested_expiry"], "2026-12-16");
    assert_eq!(body["available_expiries"], json!(["2026-12-16"]));
    assert_eq!(body["call_count"], 2);
    assert_eq!(body["put_count"], 1);
    assert_eq!(body["calls"][0]["strike"], 550.0);
    assert_eq!(body["calls"][1]["strike"], 690.0);
    assert_eq!(body["calls"][0]["open_interest"], 10);
    assert_eq!(body["calls"][0]["in_the_money"], true);
    assert_eq!(body["calls"][0]["last_price"], 139.4);
    assert_eq!(body["calls"][0]["bid"], 138.85);
    assert_eq!(body["calls"][0]["volume"], 500);
    assert_eq!(body["calls"][0]["implied_volatility"], 0.3372);
    assert_eq!(body["calls"][0]["expiration"], "2026-12-16");
    assert_eq!(body["calls"][1]["last_price"], Value::Null);
    assert_eq!(body["calls"][1]["volume"], 0);
    assert_eq!(body["calls"][1]["open_interest"], 100);
    assert_eq!(body["calls"][1]["in_the_money"], false);
    assert_eq!(body["puts"][0]["last_price"], 0.35);
    // The 680 put is out of the money at the 689.42 underlying price.
    assert_eq!(body["puts"][0]["in_the_money"], false);
    assert_eq!(body["underlying_price"], 689.42);
    assert_eq!(body["underlying_change_pct"], -1.15);
    assert_eq!(body["source"], "alpaca");
    assert!(body.get("note").is_none());
}

/// An expiry the master list lacks answers 404 naming the nearest.
#[tokio::test]
async fn chain_unknown_expiry_answers_404() {
    let clock = TestClock::at(now_ms());
    let alpaca = FixtureAlpaca::default()
        .with_json(CONTRACTS_KEY, spy_contracts())
        .with_json(SNAPSHOTS_KEY, underlying());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "SPY"), ("expiry", "2030-01-02")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "NOT_FOUND");
    assert!(body["message"].as_str().unwrap().contains("2026-12-16"));
}

/// A 403 on the master list answers 503 with the key hint.
#[tokio::test]
async fn chain_contracts_rejection_answers_503() {
    let clock = TestClock::at(now_ms());
    let alpaca = FixtureAlpaca::default().with_route(CONTRACTS_KEY, {
        Arc::new(|_| {
            Err(ProviderError::Http {
                status: 403,
                message: "alpaca rejected /v2/options/contracts with HTTP 403".to_owned(),
            })
        })
    });
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "SPY")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "VENUE_UNAVAILABLE");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("check the Alpaca keys")
    );
    assert_eq!(body["retryable"], false);
}

/// The activity route ranks by volume over open interest.
#[tokio::test]
async fn unusual_activity_ranks_contracts() {
    let clock = TestClock::at(now_ms());
    let contracts = json!({"option_contracts": [
        master_row("SPY261216C00550000", "2026-12-16", "call", "550", Some("10")),
        master_row("SPY261216P00680000", "2026-12-16", "put", "680", Some("50")),
        master_row("SPY261223C00700000", "2026-12-23", "call", "700", Some("5"))
    ]});
    let chains: HashMap<String, Value> = HashMap::from([
        (
            "2026-12-16".to_owned(),
            json!({"snapshots": {
                "SPY261216C00550000": chain_row(
                    Some(json!(55.4)),
                    json!(0.0),
                    json!(0.0),
                    Some(500),
                    None
                ),
                "SPY261216P00680000": chain_row(
                    Some(json!(0.35)),
                    json!(0.0),
                    json!(0.0),
                    Some(120),
                    None
                )
            }}),
        ),
        (
            "2026-12-23".to_owned(),
            json!({"snapshots": {
                "SPY261223C00700000": chain_row(
                    Some(json!(11.7)),
                    json!(0.0),
                    json!(0.0),
                    Some(300),
                    None
                )
            }}),
        ),
    ]);
    let alpaca = FixtureAlpaca::default()
        .with_json(CONTRACTS_KEY, contracts)
        .with_route(CHAIN_KEY, {
            let chains = chains.clone();
            Arc::new(move |query: &[(String, String)]| {
                let expiry = query
                    .iter()
                    .find(|(name, _)| name == "expiration_date")
                    .map(|(_, value)| value.clone())
                    .unwrap_or_default();
                Ok(chains
                    .get(&expiry)
                    .cloned()
                    .unwrap_or(json!({"snapshots": {}})))
            })
        })
        .with_json(SNAPSHOTS_KEY, underlying());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/unusual-activity",
        &[
            ("symbol", "SPY"),
            ("top_n", "5"),
            ("min_volume", "100"),
            ("expiries", "2"),
        ],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["symbol"], "SPY");
    assert_eq!(
        body["expiries_scanned"],
        json!(["2026-12-16", "2026-12-23"])
    );
    assert_eq!(body["total_call_volume"], 800);
    assert_eq!(body["total_put_volume"], 120);
    assert_eq!(body["put_call_volume_ratio"], 0.15);
    assert_eq!(
        body["filter"],
        json!({"min_volume": 100, "top_n": 5, "expiries_checked": 2})
    );
    let ranked = body["unusual"].as_array().unwrap();
    assert_eq!(ranked.len(), 3);
    assert_eq!(ranked[0]["contract_symbol"], "SPY261223C00700000");
    assert_eq!(ranked[1]["contract_symbol"], "SPY261216C00550000");
    assert_eq!(ranked[2]["contract_symbol"], "SPY261216P00680000");
    assert_eq!(ranked[0]["v_oi_ratio"], 60.0);
    assert!((ranked[0]["strike_vs_spot_pct"].as_f64().unwrap() - 1.53).abs() < 0.01);
    assert_eq!(ranked[0]["open_interest"], 5);
    assert_eq!(body["source"], "alpaca");
}

/// An underlying the master list lacks answers 404.
#[tokio::test]
async fn unusual_activity_without_contracts_answers_404() {
    let clock = TestClock::at(now_ms());
    let alpaca = FixtureAlpaca::default().with_json(CONTRACTS_KEY, json!({"option_contracts": []}));
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/unusual-activity",
        &[("symbol", "NOPE")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["code"], "NOT_FOUND");
    assert!(body["message"].as_str().unwrap().contains("NOPE"));
}

/// Contracts without any chain snapshot answer 422 MISSING_DATA.
#[tokio::test]
async fn unusual_activity_empty_chains_answer_422() {
    let clock = TestClock::at(now_ms());
    let contracts = json!({"option_contracts": [
        master_row("SPY261216C00550000", "2026-12-16", "call", "550", Some("10"))
    ]});
    let alpaca = FixtureAlpaca::default()
        .with_json(CONTRACTS_KEY, contracts)
        .with_json(CHAIN_KEY, json!({"snapshots": {}}))
        .with_json(SNAPSHOTS_KEY, underlying());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/options/unusual-activity",
        &[("symbol", "SPY")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(body["code"], "MISSING_DATA");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("expiries ['2026-12-16']")
    );
}

// ---------------------------------------------------------------------------
// Extended hours (test_us_markets_api.py + test_alpaca_extended_hours.py)
// ---------------------------------------------------------------------------

/// The extended-hours route reports the post-close blocks of the session.
#[tokio::test]
async fn extended_hours_serves_the_sessions() {
    let clock = TestClock::at(now_ms());
    let alpaca = FixtureAlpaca::default()
        .with_json(
            SNAPSHOTS_KEY,
            json!({"snapshots": {
                "SPY": {
                    "latestTrade": {"p": 687.661, "t": "2026-12-16T00:59:59.744Z"},
                    "dailyBar": {"c": 688.57, "t": "2026-12-15T05:00:00Z"},
                    "prevDailyBar": {"c": 697.43, "t": "2026-12-14T05:00:00Z"}
                }
            }}),
        )
        .with_json(
            TRADES_KEY,
            json!({"trades": [{"p": 702.22, "t": "2026-12-15T09:00:00.009177235Z"}]}),
        );
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(alpaca, clock)),
            None,
        )),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/quotes/extended-hours",
        &[("symbol", "SPY")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["symbol"], "SPY");
    assert_eq!(body["currency"], "USD");
    assert_eq!(body["exchange"], Value::Null);
    assert_eq!(body["market_state"], "POST");
    assert_eq!(body["previous_close"], 697.43);
    assert_eq!(
        body["regular"],
        json!({
            "price": 688.57,
            "as_of_utc": "2026-12-15 21:00 UTC",
            "change_pct": -1.27
        })
    );
    assert_eq!(body["pre_market"]["price"], 702.22);
    assert_eq!(body["pre_market"]["as_of_utc"], "2026-12-15 09:00 UTC");
    assert_eq!(body["pre_market"]["reference_close"], 697.43);
    assert_eq!(body["post_market"]["price"], 687.661);
    assert_eq!(body["post_market"]["as_of_utc"], "2026-12-16 00:59 UTC");
    assert_eq!(body["source"], "alpaca");
}

/// Every route answers 401 without the bearer token.
#[tokio::test]
async fn routes_require_the_bearer_token() {
    let clock = TestClock::at(now_ms());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(FixtureAlpaca::default(), clock)),
            None,
        )),
        None,
    )
    .await;
    for path in [
        "/v1/options/chain",
        "/v1/options/unusual-activity",
        "/v1/quotes/extended-hours",
        "/v1/news",
        "/v1/news/sentiment",
        "/v1/overview/bitcoin-pulse",
    ] {
        let (status, body) = get(&base, path, None).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED, "{path}");
        assert_eq!(body["code"], "UNAUTHENTICATED", "{path}");
    }
}

/// Bad symbols, expiries and bounds answer 422 before the provider.
#[tokio::test]
async fn routes_reject_malformed_queries() {
    let clock = TestClock::at(now_ms());
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(
            None,
            Some(us_service(FixtureAlpaca::default(), clock)),
            None,
        )),
        None,
    )
    .await;
    let bad_symbol = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "not a symbol!")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(bad_symbol.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(bad_symbol.1["code"], "VALIDATION_FAILED");
    // Pydantic checks the length before the pattern, like the probe run.
    assert_eq!(
        bad_symbol.1["field_errors"][0]["message"],
        "String should have at most 10 characters"
    );
    let bad_pattern = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "1bad")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(bad_pattern.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        bad_pattern.1["field_errors"][0]["message"],
        "String should match pattern '^[A-Za-z][A-Za-z0-9._-]{0,9}$'"
    );
    let bad_expiry = get_query(
        &base,
        "/v1/options/chain",
        &[("symbol", "SPY"), ("expiry", "tomorrow")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(bad_expiry.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        bad_expiry.1["field_errors"][0]["message"],
        "String should match pattern '^\\d{4}-\\d{2}-\\d{2}$'"
    );
    let bad_top_n = get_query(
        &base,
        "/v1/options/unusual-activity",
        &[("symbol", "SPY"), ("top_n", "0")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(bad_top_n.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        bad_top_n.1["field_errors"][0]["message"],
        "Input should be greater than or equal to 1"
    );
    let missing = get_query(&base, "/v1/options/chain", &[], Some(TOKEN)).await;
    assert_eq!(missing.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(missing.1["field_errors"][0]["message"], "Field required");
}

/// The unbound service explains the missing US venue on every route.
#[tokio::test]
async fn routes_answer_503_without_a_us_venue() {
    let base = start(TestClock::at(now_ms()), None, None).await;
    for path in [
        "/v1/options/chain",
        "/v1/options/unusual-activity",
        "/v1/quotes/extended-hours",
    ] {
        let (status, body) = get_query(&base, path, &[("symbol", "SPY")], Some(TOKEN)).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{path}");
        assert_eq!(body["code"], "VENUE_UNAVAILABLE", "{path}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("JOSEPH_ALPACA_KEY_ID"),
            "{path}"
        );
        assert_eq!(body["retryable"], false, "{path}");
    }
}

// ---------------------------------------------------------------------------
// News and sentiment (test_marketaux.py)
// ---------------------------------------------------------------------------

/// Builds one Marketaux article row.
fn article(
    title: &str,
    url: &str,
    description: Option<&str>,
    source: Option<&str>,
    entities: Option<Value>,
) -> Value {
    let mut row = json!({
        "title": title,
        "url": url,
        "published_at": "2026-12-16T09:00:00Z",
    });
    if let Some(description) = description {
        row["description"] = json!(description);
    }
    if let Some(source) = source {
        row["source"] = json!(source);
    }
    if let Some(entities) = entities {
        row["entities"] = entities;
    }
    row
}

/// Wraps article rows in the provider's reply envelope.
fn payload(articles: Vec<Value>) -> Result<Vec<Value>, MarketError> {
    Ok(articles)
}

/// The missing token answers 503 on both routes before any request.
#[tokio::test]
async fn news_answers_503_without_a_token() {
    let news = Arc::new(ScriptedNews::new(vec![]));
    let client = Arc::new(NewsClient::new(
        NewsConfig {
            api_key: None,
            daily_budget: 90,
        },
        news.clone(),
        TestClock::at(news_now_ms()),
    ));
    let base = start(
        TestClock::at(news_now_ms()),
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, body) = get(&base, "/v1/news", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(body["code"], "VENUE_UNAVAILABLE");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("JOSEPH_MARKETAUX_API_KEY")
    );
    assert_eq!(body["retryable"], false);
    let (status, _body) = get(&base, "/v1/news/sentiment?symbol=AAPL", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(news.recorded().is_empty());
}

/// Both routes serve from mocked provider replies over one fetch.
#[tokio::test]
async fn news_router_serves_news_and_sentiment() {
    let clock = TestClock::at(news_now_ms());
    let replies = vec![payload(vec![article(
        "AAPL beats estimates on iPhone demand",
        "https://example.test/aapl-beats",
        Some("Apple shares rose after the report."),
        Some("Reuters"),
        Some(json!([{"symbol": "AAPL", "sentiment_score": 0.1}])),
    )])];
    let news = Arc::new(ScriptedNews::new(replies));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/news",
        &[("symbol", "AAPL"), ("limit", "5")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], 1);
    assert_eq!(body["provider"], "marketaux");
    assert_eq!(body["symbol"], "AAPL");
    assert_eq!(body["category"], "stocks");
    assert_eq!(body["timestamp"], "2026-12-16T12:00:00+00:00");
    assert_eq!(body["note"], Value::Null);
    assert!(body["items"][0]["title"].as_str().unwrap().contains("AAPL"));
    let (status, report) = get_query(
        &base,
        "/v1/news/sentiment",
        &[("symbol", "AAPL")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["posts_analyzed"], 1);
    assert_eq!(report["sentiment_score"], 0.1);
    assert_eq!(report["sentiment_label"], "Bullish");
    assert_eq!(report["symbol"], "AAPL");
    assert_eq!(report["sources"], json!(["Marketaux news"]));
    assert_eq!(report["note"], Value::Null);
    // Both routes share one cached fetch per symbol.
    assert_eq!(news.recorded().len(), 1);
}

/// Invalid categories, limits and symbols are rejected before the provider.
#[tokio::test]
async fn news_router_rejects_bad_queries() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![payload(vec![])]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let category = get_query(&base, "/v1/news", &[("category", "sports")], Some(TOKEN)).await;
    assert_eq!(category.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        category.1["field_errors"][0]["message"],
        "Input should be 'crypto', 'stocks' or 'all'"
    );
    let limit = get_query(&base, "/v1/news", &[("limit", "0")], Some(TOKEN)).await;
    assert_eq!(limit.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        limit.1["field_errors"][0]["message"],
        "Input should be greater than or equal to 1"
    );
    let symbol = get_query(
        &base,
        "/v1/news/sentiment",
        &[("symbol", "not a ticker!")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(symbol.0, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(news.recorded().is_empty());
}

/// The news route sends the symbol filter and cleans the item markup.
#[tokio::test]
async fn news_sends_the_symbol_filter_and_cleans_items() {
    let clock = TestClock::at(news_now_ms());
    let dirty = article(
        "AAPL beats estimates",
        "https://example.test/a",
        Some("<p>Apple shares rose &amp; gained.</p>"),
        None,
        None,
    );
    let news = Arc::new(ScriptedNews::new(vec![payload(vec![dirty])]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, body) = get_query(
        &base,
        "/v1/news",
        &[("symbol", "aapl"), ("limit", "5")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recorded = news.recorded();
    let params = &recorded[0];
    let param = |key: &str| {
        params
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(param("symbols"), Some("AAPL"));
    assert_eq!(param("api_token"), Some("test-key"));
    assert_eq!(param("language"), Some("en"));
    assert_eq!(param("filter_entities"), Some("true"));
    assert_eq!(param("limit"), Some("3"));
    assert_eq!(body["count"], 1);
    assert_eq!(body["items"][0]["summary"], "Apple shares rose & gained.");
    assert_eq!(body["items"][0]["source"], "Marketaux");
    assert_eq!(body["symbol"], "aapl");
    assert_eq!(body["timestamp"], "2026-12-16T12:00:00+00:00");
}

/// Crypto tickers search by base; categories pick the fixed searches.
#[tokio::test]
async fn crypto_symbols_search_by_base() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![payload(vec![article(
        "t", "u", None, None, None,
    )])]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    get_query(
        &base,
        "/v1/news",
        &[("symbol", "BTCUSDT"), ("category", "crypto")],
        Some(TOKEN),
    )
    .await;
    get_query(&base, "/v1/news", &[("symbol", "MSFT")], Some(TOKEN)).await;
    get_query(&base, "/v1/news", &[("category", "crypto")], Some(TOKEN)).await;
    get_query(&base, "/v1/news", &[("category", "stocks")], Some(TOKEN)).await;
    let recorded = news.recorded();
    let param = |index: usize, key: &str| {
        recorded[index]
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_str())
    };
    assert_eq!(param(0, "search"), Some("BTC"));
    assert_eq!(param(1, "symbols"), Some("MSFT"));
    assert_eq!(param(2, "search"), Some("cryptocurrency OR bitcoin"));
    assert_eq!(param(3, "search"), None);
    assert_eq!(param(3, "symbols"), None);
}

/// An empty equity lookup retries once through the search text.
#[tokio::test]
async fn empty_equity_lookup_retries_as_text_search() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![
        payload(vec![]),
        payload(vec![article("t", "u", None, None, None)]),
    ]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, body) = get_query(&base, "/v1/news", &[("symbol", "NEWCOIN")], Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    let recorded = news.recorded();
    assert_eq!(recorded.len(), 2);
    assert!(
        recorded[0]
            .iter()
            .any(|(name, value)| name == "symbols" && value == "NEWCOIN")
    );
    assert!(
        recorded[1]
            .iter()
            .any(|(name, value)| name == "search" && value == "NEWCOIN")
    );
    assert_eq!(body["count"], 1);
    assert_eq!(body["note"], Value::Null);
}

/// Sentiment prefers the exact entity matches, then keywords.
#[tokio::test]
async fn sentiment_prefers_exact_entity_matches() {
    let clock = TestClock::at(news_now_ms());
    let rows = vec![
        article(
            "t1",
            "u1",
            None,
            None,
            Some(json!([
                {"symbol": "MSFT", "sentiment_score": -0.3},
                {"symbol": "AAPL", "sentiment_score": 0.6}
            ])),
        ),
        article(
            "AAPL supply recall drags",
            "u2",
            Some(""),
            None,
            Some(json!([])),
        ),
        article(
            "AAPL surge rally strong breakout",
            "u3",
            Some(""),
            None,
            None,
        ),
    ];
    let news = Arc::new(ScriptedNews::new(vec![payload(rows)]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, report) = get_query(
        &base,
        "/v1/news/sentiment",
        &[("symbol", "aapl")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["symbol"], "AAPL");
    assert_eq!(report["posts_analyzed"], 3);
    // (0.6 + 0.0 + 1.0) / 3 = 0.533 rounded to three decimals.
    assert!((report["sentiment_score"].as_f64().unwrap() - 0.533).abs() < 1e-9);
    assert_eq!(report["sentiment_label"], "Strongly Bullish");
    assert_eq!(report["bullish_count"], 2);
    assert_eq!(report["neutral_count"], 1);
    assert_eq!(report["bearish_count"], 0);
    assert_eq!(report["top_posts"][0]["sentiment"], "bullish");
    assert_eq!(report["sources"], json!(["Marketaux news"]));
}

/// The report's top list is capped at five articles.
#[tokio::test]
async fn sentiment_caps_the_top_list_at_five() {
    let clock = TestClock::at(news_now_ms());
    let rows: Vec<Value> = (0..6)
        .map(|index| article(&format!("Story {index} rally"), "u", Some(""), None, None))
        .collect();
    let news = Arc::new(ScriptedNews::new(vec![payload(rows)]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, report) = get_query(
        &base,
        "/v1/news/sentiment",
        &[("symbol", "AAPL")],
        Some(TOKEN),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{report}");
    assert_eq!(report["top_posts"].as_array().unwrap().len(), 5);
    assert_eq!(report["posts_analyzed"], 6);
}

/// Cached rows serve past the TTL; a spent budget notes stale and
/// unavailable, and the counter resets on the next UTC day.
#[tokio::test]
async fn cache_and_budget_serve_stale_and_unavailable_notes() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![payload(vec![article(
        "t", "u", None, None, None,
    )])]));
    let client = news_client(news.clone(), clock.clone(), 1);
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, first) = get_query(&base, "/v1/news", &[("symbol", "AAPL")], Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(first["note"], Value::Null);
    assert_eq!(news.recorded().len(), 1);
    // Age the cache past the four-hour TTL with the single budget spent.
    clock
        .0
        .store(news_now_ms() + 4 * 3_600 * 1000 + 1, Ordering::SeqCst);
    let (status, second) = get_query(&base, "/v1/news", &[("symbol", "AAPL")], Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(news.recorded().len(), 1);
    assert_eq!(second["count"], 1);
    assert!(second["note"].as_str().unwrap().contains("stale"));
    let (_status, third) = get_query(&base, "/v1/news", &[("symbol", "MSFT")], Some(TOKEN)).await;
    assert_eq!(third["count"], 0);
    assert_eq!(third["items"], json!([]));
    assert!(third["note"].as_str().unwrap().contains("unavailable"));
    clock.0.store(
        news_now_ms() + 4 * 3_600 * 1000 + 1 + 24 * 3_600 * 1000,
        Ordering::SeqCst,
    );
    let (_status, fourth) = get_query(&base, "/v1/news", &[("symbol", "MSFT")], Some(TOKEN)).await;
    assert_eq!(news.recorded().len(), 2);
    assert_eq!(fourth["count"], 1);
    assert_eq!(fourth["note"], Value::Null);
}

/// A failing provider without cache answers empty with a note.
#[tokio::test]
async fn provider_failure_without_cache_is_unavailable() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![Err(MarketError::Unavailable)]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock,
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (status, body) = get_query(&base, "/v1/news", &[("symbol", "AAPL")], Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["count"], 0);
    assert!(body["note"].as_str().unwrap().contains("unavailable"));
    assert_eq!(news.recorded().len(), 1);
}

/// A failing provider falls back to the cached rows as stale.
#[tokio::test]
async fn provider_failure_serves_stale_rows() {
    let clock = TestClock::at(news_now_ms());
    let news = Arc::new(ScriptedNews::new(vec![
        payload(vec![article("t", "u", None, None, None)]),
        Err(MarketError::Unavailable),
    ]));
    let client = news_client(news.clone(), clock.clone(), 90);
    let base = start(
        clock.clone(),
        Some(MarketIntel::new(Some(client), None, None)),
        None,
    )
    .await;
    let (_status, first) = get_query(&base, "/v1/news", &[("symbol", "AAPL")], Some(TOKEN)).await;
    assert_eq!(first["note"], Value::Null);
    clock
        .0
        .store(news_now_ms() + 4 * 3_600 * 1000 + 1, Ordering::SeqCst);
    let (_status, second) = get_query(&base, "/v1/news", &[("symbol", "AAPL")], Some(TOKEN)).await;
    assert_eq!(news.recorded().len(), 2);
    assert_eq!(second["count"], 1);
    assert!(second["note"].as_str().unwrap().contains("stale"));
}

// ---------------------------------------------------------------------------
// Bitcoin pulse (test_overview.py)
// ---------------------------------------------------------------------------

/// Builds the canned LIVE BTC snapshot of the pulse fixture.
fn btc_snapshot(
    last: &str,
    change: Option<&str>,
    turnover: Option<&str>,
    age_ms: u64,
) -> MarketSnapshot {
    let decimal = |text: Option<&str>| text.map(|text| Decimal::from_str(text).unwrap());
    MarketSnapshot {
        instrument: "binance:perp:BTCUSDT".parse::<Instrument>().unwrap(),
        feed_state: FeedState::Live,
        source: "test".to_owned(),
        as_of_ms: now_ms() - age_ms,
        last: decimal(Some(last)),
        mark: None,
        index: None,
        best_bid: None,
        best_ask: None,
        turnover_24h_quote: decimal(turnover),
        volume_24h_base: None,
        change_24h_pct: decimal(change),
        funding: None,
        open_interest: None,
    }
}

/// Builds the canned CoinGecko global summary.
fn global_summary() -> GlobalMarketSummary {
    let decimal = |text: &str| Decimal::from_str(text).unwrap();
    GlobalMarketSummary {
        btc_dominance: Some(decimal("53.4")),
        eth_dominance: Some(decimal("10.1")),
        total_market_cap_usd: Some(decimal("1693240143689.859")),
        total_market_cap_change_24h_usd: Some(decimal("-2.03")),
        total_volume_usd: Some(decimal("78730103304.82")),
        volume_change_24h_usd: Some(decimal("22.57")),
        active_cryptocurrencies: Some(20812),
        updated_at_ms: Some(1_797_200_000_000),
    }
}

/// The pulse classifies a falling BTC as HIGH_RISK with full context.
#[tokio::test]
async fn bitcoin_pulse_classifies_a_btc_dump() {
    let snapshots = FixtureSnapshots::new(Ok(btc_snapshot(
        "44934.1",
        Some("-6.2"),
        Some("81234567.89"),
        60_000,
    )));
    let coins = FixtureCoins::new(Ok(global_summary()));
    let base = start(
        TestClock::at(now_ms()),
        Some(MarketIntel::new(
            None,
            None,
            Some(coins as Arc<dyn GlobalMarkets>),
        )),
        Some(snapshots),
    )
    .await;
    let (status, pulse) = get(&base, "/v1/overview/bitcoin-pulse", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{pulse}");
    assert_eq!(pulse["errors"], json!([]));
    assert_eq!(pulse["assessment"]["label"], "HIGH_RISK");
    assert!(
        pulse["assessment"]["summary"]
            .as_str()
            .unwrap()
            .contains("down 6.2%")
    );
    assert_eq!(pulse["bitcoin"]["instrument_id"], "binance:perp:BTCUSDT");
    assert_eq!(pulse["bitcoin"]["price"], "44934.1");
    assert_eq!(pulse["bitcoin"]["change_24h_pct"], "-6.2");
    assert_eq!(pulse["bitcoin"]["volume_24h_usd"], "81234567.89");
    assert_eq!(pulse["bitcoin"]["feed_state"], "LIVE");
    assert_eq!(pulse["bitcoin"]["source"], "test");
    assert_eq!(pulse["bitcoin"]["stale"], true);
    assert_eq!(pulse["dominance"]["btc_pct"], "53.4");
    assert_eq!(pulse["dominance"]["eth_pct"], "10.1");
    assert_eq!(pulse["total_market"]["change_24h_pct"], "-2.03");
    assert_eq!(pulse["total_market"]["active_cryptocurrencies"], 20812);
    assert_eq!(
        pulse["total_market"]["updated_at_ms"],
        1_797_200_000_000_u64
    );
    assert_eq!(pulse["as_of_ms"], now_ms());
}

/// Both upstream failures are recorded and the pulse answers UNKNOWN.
#[tokio::test]
async fn bitcoin_pulse_degrades_without_sources() {
    let snapshots = FixtureSnapshots::new(Err(MarketError::NotFound("venue down")));
    let coins = FixtureCoins::new(Err(MarketError::RateLimited));
    let base = start(
        TestClock::at(now_ms()),
        Some(MarketIntel::new(
            None,
            None,
            Some(coins as Arc<dyn GlobalMarkets>),
        )),
        Some(snapshots),
    )
    .await;
    let (status, pulse) = get(&base, "/v1/overview/bitcoin-pulse", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{pulse}");
    assert_eq!(pulse["bitcoin"], Value::Null);
    assert_eq!(pulse["dominance"], Value::Null);
    assert_eq!(pulse["total_market"], Value::Null);
    assert_eq!(pulse["assessment"]["label"], "UNKNOWN");
    assert_eq!(
        pulse["assessment"]["summary"],
        "Some metrics missing; cannot classify."
    );
    assert_eq!(pulse["errors"].as_array().unwrap().len(), 2);
    assert!(
        pulse["errors"][0]
            .as_str()
            .unwrap()
            .starts_with("bitcoin quote:")
    );
    assert!(
        pulse["errors"][1]
            .as_str()
            .unwrap()
            .starts_with("CoinGecko global:")
    );
}

/// Without CoinGecko the pulse is a quote-only UNKNOWN with the note.
#[tokio::test]
async fn bitcoin_pulse_without_coingecko_is_unknown() {
    let snapshots = FixtureSnapshots::new(Ok(btc_snapshot("90000", Some("6.2"), None, 0)));
    let base = start(
        TestClock::at(now_ms()),
        Some(MarketIntel::new(None, None, None)),
        Some(snapshots),
    )
    .await;
    let (status, pulse) = get(&base, "/v1/overview/bitcoin-pulse", Some(TOKEN)).await;
    assert_eq!(status, StatusCode::OK, "{pulse}");
    assert_eq!(pulse["bitcoin"]["price"], "90000");
    assert_eq!(pulse["dominance"], Value::Null);
    assert_eq!(pulse["total_market"], Value::Null);
    assert_eq!(pulse["assessment"]["label"], "UNKNOWN");
    assert_eq!(
        pulse["errors"],
        json!(["CoinGecko global source is disabled"])
    );
}
