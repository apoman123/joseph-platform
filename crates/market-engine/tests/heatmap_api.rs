// SPDX-License-Identifier: MIT
//! The heatmap API (`/v1/heatmap`, `/v1/heatmap/catalog`) on a v1 app,
//! replaying the Python service's `tests/integration/api/test_heatmap_api.py`
//! and `tests/unit/market_data/test_heatmap_service.py` cases: the
//! catalogue and data sets follow the contract, bad parameters answer 422,
//! every route demands a bearer token, the entitled boards keep their
//! tenant gating, the S&P 500 keeps the licensed file over the Yahoo
//! board, crypto coins never invent charts or windows, and slow sources
//! answer pending then fill from the stale-while-revalidate cache.

mod support;

use axum::Router;
use futures_util::future::BoxFuture;
use joseph_contracts::Venue;
use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1, V1Options,
        auth::{AuthPolicy, StaticTokens},
        error,
        instruments::{Listing, StaticDirectory},
    },
    demo::{self, DemoVenue},
    heatmap::{
        Coin, CoinSource, Entitlements, HeatmapError, HeatmapService, HeatmapSources,
        LicensedSp500, SourceCache,
    },
};
use reqwest::Client;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};
use support::{Contracts, TestClock, serve};

/// The fixed clock every snapshot is served at (Python's `_NOW`).
const NOW_MS: u64 = 1_795_277_530_000;

/// A fixed provider board that records whether it was read, like the
/// Python tests' fake overview ports.
struct FakeBoard<B> {
    board: B,
    calls: AtomicUsize,
}

impl<B> FakeBoard<B> {
    /// Builds a provider serving `board`.
    fn new(board: B) -> Self {
        Self {
            board,
            calls: AtomicUsize::new(0),
        }
    }

    /// Returns the snapshots served so far.
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl<B: Clone + Send + Sync + 'static> joseph_market_engine::heatmap::OverviewPort
    for FakeBoard<B>
{
    /// The board type of the fake.
    type Board = B;

    /// Serves the fixed board and records the read.
    fn snapshot(&self) -> BoxFuture<'_, Result<B, HeatmapError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move { Ok(self.board.clone()) })
    }

    /// Records nothing; present for the trait.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// Parses a decimal the way the fixtures spell it.
fn dec(text: &str) -> Decimal {
    text.parse().unwrap()
}

/// Builds a mock listing of `id` with base `base` and quote `quote`.
fn listing(id: &str, base: &str, quote: &str) -> Listing {
    Listing::from_contract(json!({
        "instrument_id": id,
        "key": {"canonical_base": base, "quote": quote},
        "display_symbol": format!("{base}{quote}"),
        "status": "TRADING",
        "asset_class": "CRYPTO",
    }))
    .unwrap()
}

/// Starts an app serving the heatmap routes over `sources`, with the
/// DEMO venue, the directory listings and the tenant tokens; returns the
/// base URL.
async fn start(
    sources: Option<HeatmapSources>,
    entitlements: Entitlements,
    venues: Vec<Venue>,
    listings: Vec<Listing>,
    budget_s: f64,
) -> String {
    let clock = TestClock::at(NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let directory = Arc::new(StaticDirectory::new(listings));
    let service = HeatmapService::new(
        directory.clone(),
        venues.clone(),
        clock.clone(),
        sources,
        budget_s,
        entitlements,
    );
    let options = V1Options {
        venues,
        auth: AuthPolicy {
            authenticator: Arc::new(
                StaticTokens::parse("alpha:tenant-01:user-01,beta:tenant-02:user-02").unwrap(),
            ),
            required: false,
        },
        instruments: directory,
        heatmap: Some(Arc::new(service)),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let v1 = V1::new(market, clock, options);
    let app = Router::new()
        .merge(joseph_market_engine::heatmap::routes::<Arc<V1>>())
        .fallback(error::not_found)
        .with_state(v1);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Starts an app over the Python service's DEMO defaults: no sources,
/// the mock venue and no entitlements.
async fn start_demo() -> String {
    start(
        None,
        Entitlements::default(),
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await
}

/// Connects to the served app.
fn client() -> Client {
    Client::new()
}

/// Sends `GET path` with the optional bearer token.
async fn get(base: &str, path: &str, token: Option<&str>) -> (u16, Value) {
    let mut request = client().get(format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    let parsed = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).unwrap()
    };
    (status, parsed)
}

/// One crypto coin row of the Python service's fixtures.
fn coin(id: &str, symbol: &str, cap: &str) -> Coin {
    Coin {
        id: id.to_owned(),
        symbol: symbol.to_owned(),
        name: id.to_owned(),
        price: Some(dec("10")),
        market_cap: Some(dec(cap)),
        fd_market_cap: Some(dec(cap)),
        volume: Some(dec("1000")),
        high_24h: Some(dec("11")),
        low_24h: Some(dec("9")),
        changes: [
            ("1h", "1.5"),
            ("24h", "2.5"),
            ("7d", "3.5"),
            ("30d", "4.5"),
            ("1y", "5.5"),
        ]
        .into_iter()
        .map(|(window, value)| (window.to_owned(), dec(value)))
        .collect(),
        as_of_ms: Some(NOW_MS),
    }
}

/// A preset CoinGecko source; `slow` gates the pages behind `open` like
/// the Python test's `gate`.
struct FakeCoins {
    top: Vec<Coin>,
    stable: Vec<Coin>,
    defi: Vec<Coin>,
    calls: AtomicUsize,
    slow: bool,
    open: AtomicBool,
}

impl FakeCoins {
    /// Builds a source whose pages answer immediately.
    fn new(top: Vec<Coin>, stable: Vec<Coin>, defi: Vec<Coin>) -> Self {
        Self {
            top,
            stable,
            defi,
            calls: AtomicUsize::new(0),
            slow: false,
            open: AtomicBool::new(true),
        }
    }
}

impl CoinSource for FakeCoins {
    /// Serves the preset page of the requested category.
    fn markets<'a>(
        &'a self,
        category: Option<&'a str>,
        _pages: u32,
    ) -> BoxFuture<'a, Result<Vec<Coin>, HeatmapError>> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Box::pin(async move {
            // The Python test's gate: the load waits for the release.
            while self.slow && !self.open.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            Ok(match category {
                Some("stablecoins") => self.stable.clone(),
                Some("decentralized-finance-defi") => self.defi.clone(),
                _ => self.top.clone(),
            })
        })
    }

    /// Records nothing; present for the trait.
    fn close(&self) -> BoxFuture<'_, ()> {
        Box::pin(async {})
    }
}

/// The catalogue and data sets follow the contract, rejecting bad
/// parameters (Python's `test_heatmap_routes_follow_the_contract`).
#[tokio::test]
async fn heatmap_routes_follow_the_contract() {
    let contracts = Contracts::load();
    let members = tempfile_members(&[
        "AAPL,Apple,nasdaq,Information Technology,,3000000000000\nBRK.B,Berkshire Hathaway,nyse,Financials,Insurance,",
    ]);
    let base = start(
        Some(HeatmapSources {
            sp500: Some(Arc::new(joseph_market_engine::heatmap::LicensedSp500::new(
                &members,
            ))),
            ..HeatmapSources::default()
        }),
        Entitlements {
            sp500: vec!["tenant-01".to_owned()],
            ..Entitlements::default()
        },
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let (status, catalog) = get(&base, "/v1/heatmap/catalog", Some("alpha")).await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "HeatmapCatalog", &catalog);
    assert_eq!(catalog["defaults"]["stocks"], json!("us_sp500"));
    let (status, stocks) = get(&base, "/v1/heatmap", Some("alpha")).await;
    assert_eq!(status, 200);
    contracts.assert_valid("python-scripts", "HeatmapSnapshot", &stocks);
    assert_eq!(stocks["dataset"], json!("us_sp500"));
    assert_eq!(stocks["tiles"].as_array().unwrap().len(), 2);
    assert_eq!(stocks["tiles"][0]["key"], json!("AAPL"));
    for params in [
        "type=crypto&dataset=us_sp500",
        "type=bonds",
        "limit=0",
        "dataset=Bad%20Id",
    ] {
        let (status, body) = get(&base, &format!("/v1/heatmap?{params}"), Some("alpha")).await;
        assert_eq!(status, 422, "{params}: {body}");
        assert_eq!(body["code"], json!("VALIDATION_FAILED"), "{params}");
    }
    let (status, _) = get(&base, "/v1/heatmap", None).await;
    assert_eq!(status, 401);
    let (status, _) = get(&base, "/v1/heatmap/metadata", Some("alpha")).await;
    assert!(matches!(status, 404 | 405 | 422), "{status}");
}

/// The service refuses a data set of another family with the Python
/// message (Python's `test_rejects_data_sets_of_another_family`).
#[tokio::test]
async fn rejects_data_sets_of_another_family() {
    let base = start_demo().await;
    let (status, body) = get(
        &base,
        "/v1/heatmap?type=crypto&dataset=us_sp500",
        Some("alpha"),
    )
    .await;
    assert_eq!(status, 422);
    assert_eq!(
        body["message"],
        json!("unknown crypto heatmap data set 'us_sp500'")
    );
    let (status, body) = get(&base, "/v1/heatmap?type=stocks&dataset=nope", Some("alpha")).await;
    assert_eq!(status, 422);
    assert_eq!(
        body["message"],
        json!("unknown stocks heatmap data set 'nope'")
    );
}

/// Without public sources every data set states why (Python's
/// `test_disabled_sources_report_unavailable`).
#[tokio::test]
async fn disabled_sources_report_unavailable() {
    let base = start_demo().await;
    let (_, catalog) = get(&base, "/v1/heatmap/catalog", Some("alpha")).await;
    let datasets = catalog["datasets"].as_array().unwrap();
    assert_eq!(datasets.len(), 15);
    assert!(
        datasets.iter().all(|row| row["available"] == json!(false)),
        "{catalog:#}"
    );
    let (_, snapshot) = get(&base, "/v1/heatmap?type=crypto", Some("alpha")).await;
    assert_eq!(snapshot["tiles"], json!([]));
    assert!(
        snapshot["source_errors"]["dataset"]
            .as_str()
            .unwrap()
            .contains("disabled")
    );
}

/// The ETF data set refuses without Alpaca keys and forces the AUM
/// reason (Python's `test_taiwan_etfs_by_turnover_and_asset_class`).
#[tokio::test]
async fn etfs_refuse_without_alpaca_and_report_aum() {
    let base = start_demo().await;
    let (_, catalog) = get(&base, "/v1/heatmap/catalog", Some("alpha")).await;
    assert_eq!(catalog["defaults"]["etfs"], json!("us_etfs"));
    let row = catalog["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("us_etfs"))
        .unwrap();
    assert_eq!(row["available"], json!(false));
    assert!(row["reason"].as_str().unwrap().contains("Alpaca"));
    let (_, snapshot) = get(&base, "/v1/heatmap?type=etfs", Some("alpha")).await;
    assert_eq!(snapshot["dataset"], json!("us_etfs"));
    assert_eq!(snapshot["tiles"], json!([]));
    assert!(
        snapshot["source_errors"]["dataset"]
            .as_str()
            .unwrap()
            .contains("Alpaca")
    );
    let aum = snapshot["size_metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("aum"))
        .unwrap();
    assert_eq!(
        aum["reason"],
        json!("fund assets under management are not available from free data sources")
    );
    assert!(
        snapshot["size_metrics"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["id"] != json!("market_cap"))
    );
}

/// The entitled Binance board serves only the configured tenant (Python's
/// `test_binance_spot_board_uses_tenant_entitlements`).
#[tokio::test]
async fn binance_spot_board_uses_tenant_entitlements() {
    let board = joseph_market_feeds::overview::SpotBoard {
        universe_count: 160,
        as_of_ms: NOW_MS,
        rows: vec![
            joseph_market_feeds::overview::SpotMember {
                symbol: "BTCUSDT".to_owned(),
                base_asset: "BTC".to_owned(),
                price: dec("300.5"),
                quote_volume_24h: dec("123456.78"),
                as_of_ms: NOW_MS,
                returns: [
                    ("change_1d", "2.4"),
                    ("perf_1w", "5.1"),
                    ("quote_volume_24h", "1"),
                    ("unknown_metric", "9"),
                ]
                .into_iter()
                .map(|(key, value)| (key, value.to_owned()))
                .collect(),
                spark: vec!["286".to_owned(), "290.11".to_owned(), "294".to_owned()],
                history_error: None,
            },
            joseph_market_feeds::overview::SpotMember {
                symbol: "牛来USDT".to_owned(),
                base_asset: "牛来".to_owned(),
                price: dec("0.02"),
                quote_volume_24h: dec("12345.6"),
                as_of_ms: NOW_MS,
                returns: [("change_1d", "1.5")]
                    .into_iter()
                    .map(|(k, v)| (k, v.to_owned()))
                    .collect(),
                spark: Vec::new(),
                history_error: None,
            },
        ],
    };
    let provider = Arc::new(FakeBoard::new(board));
    let base = start(
        Some(HeatmapSources {
            binance_spot: Some(provider.clone()),
            ..HeatmapSources::default()
        }),
        Entitlements {
            binance: vec!["tenant-01".to_owned()],
            ..Entitlements::default()
        },
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let dataset = "crypto_binance_usdt";
    let url = format!("/v1/heatmap?type=crypto&dataset={dataset}");
    let (status, hidden) = get(&base, "/v1/heatmap/catalog", Some("beta")).await;
    assert_eq!(status, 200);
    let row = hidden["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(dataset))
        .unwrap();
    assert_eq!(row["available"], json!(false));
    let (status, _) = get(&base, &url, Some("beta")).await;
    assert_eq!(status, 403);
    assert_eq!(provider.calls(), 0);
    let (_, visible) = get(&base, "/v1/heatmap/catalog", Some("alpha")).await;
    let row = visible["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!(dataset))
        .unwrap();
    assert_eq!(row["available"], json!(true));
    let (status, payload) = get(&base, &url, Some("alpha")).await;
    assert_eq!(status, 200);
    Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &payload);
    assert_eq!(payload["currency"], json!("USDT"));
    assert_eq!(payload["universe_count"], json!(160));
    assert_eq!(payload["default_size"], json!("quote_volume_24h"));
    assert_eq!(
        payload["tiles"][0]["metrics"],
        json!({
            "change_1d": "2.4",
            "perf_1w": "5.1",
            "quote_volume_24h": "123456.78",
        })
    );
    assert_eq!(
        payload["tiles"][0]["spark"],
        json!(["286", "290.11", "294"])
    );
    assert_eq!(payload["tiles"][0]["instrument_id"], json!(null));
    assert_eq!(
        payload["tiles"][0]["chart_unavailable_reason"],
        json!("Binance spot chart is unavailable for this pair")
    );
    assert_eq!(payload["tiles"][1]["symbol"], json!("牛来"));
    assert_eq!(payload["tiles"][1]["instrument_id"], json!(null));
    let (status, _) = get(&base, &url, Some("beta")).await;
    assert_eq!(status, 403);
    assert_eq!(provider.calls(), 1);
}

/// The NIFTY board keeps the sizing fallback out of the reported caps
/// (Python's `test_nifty_board_keeps_sizing_fallback_out_of_reported_caps`).
#[tokio::test]
async fn nifty_board_keeps_sizing_fallback_out_of_reported_caps() {
    for (second_cap, expected_size, expected_weight) in [
        (None, "mono", Value::Null),
        (Some("200"), "market_cap", json!("100")),
    ] {
        let rows: Vec<_> = [("AAA", Some("100")), ("BBB", second_cap), ("CCC", None)]
            .into_iter()
            .map(|(symbol, cap)| joseph_market_feeds::upstox::NiftyMember {
                symbol: symbol.to_owned(),
                instrument_id: None,
                name: symbol.to_owned(),
                industry: "Financial Services".to_owned(),
                price: Some(dec("100.5")),
                market_cap: cap.map(dec),
                as_of_ms: Some(NOW_MS),
                returns: [("change_1d", "0.5"), ("market_cap", "1")]
                    .into_iter()
                    .map(|(key, value)| (key, value.to_owned()))
                    .collect(),
                spark: vec!["99".to_owned(), "100".to_owned()],
                source_error: None,
            })
            .collect();
        let board = joseph_market_feeds::upstox::NiftyBoard {
            as_of_ms: NOW_MS,
            universe_count: 3,
            rows,
            pending: true,
            source: "upstox",
            delayed: false,
            membership: "Licensed NIFTY 500 constituent file".to_owned(),
        };
        let provider = Arc::new(FakeBoard::new(board));
        let base = start(
            Some(HeatmapSources {
                nifty: Some(provider.clone()),
                ..HeatmapSources::default()
            }),
            Entitlements {
                nifty: vec!["tenant-01".to_owned()],
                ..Entitlements::default()
            },
            vec![Venue::Mock],
            Vec::new(),
            5.0,
        )
        .await;
        let url = "/v1/heatmap?type=stocks&dataset=in_nifty500";
        let (status, _) = get(&base, url, Some("beta")).await;
        assert_eq!(status, 403, "{expected_size}");
        assert_eq!(provider.calls(), 0);
        let (status, board_body) = get(&base, url, Some("alpha")).await;
        assert_eq!(status, 200, "{expected_size}");
        Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &board_body);
        assert_eq!(board_body["currency"], json!("INR"), "{expected_size}");
        assert_eq!(board_body["universe_count"], json!(3));
        assert_eq!(board_body["pending"], json!(true));
        assert_eq!(board_body["default_size"], json!(expected_size));
        let missing = board_body["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tile| tile["key"] == json!("CCC"))
            .unwrap();
        assert!(missing["metrics"].get("market_cap").is_none());
        assert_eq!(missing["layout_weight"], expected_weight);
        assert_eq!(missing["metrics"], json!({"change_1d": "0.5"}));
        assert_eq!(missing["spark"], json!(["99", "100"]));
        let (status, _) = get(&base, url, Some("beta")).await;
        assert_eq!(status, 403);
        assert_eq!(provider.calls(), 1);
    }
}

/// The licensed S&P 500 file serves only its tenant (Python's
/// `test_licensed_sp500_board_uses_tenant_entitlements`).
#[tokio::test]
async fn licensed_sp500_board_uses_tenant_entitlements() {
    let members = tempfile_members(&[
        "AAPL,Apple,nasdaq,Information Technology,,3000000000000\nBRK.B,Berkshire Hathaway,nyse,Financials,Insurance,",
    ]);
    let base = start(
        Some(HeatmapSources {
            sp500: Some(Arc::new(joseph_market_engine::heatmap::LicensedSp500::new(
                &members,
            ))),
            ..HeatmapSources::default()
        }),
        Entitlements {
            sp500: vec!["tenant-01".to_owned()],
            ..Entitlements::default()
        },
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let url = "/v1/heatmap?type=stocks&dataset=us_sp500";
    let (_, hidden) = get(&base, "/v1/heatmap/catalog", Some("beta")).await;
    let row = hidden["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("us_sp500"))
        .unwrap();
    assert_eq!(row["available"], json!(false));
    assert_eq!(
        row["reason"],
        json!("S&P 500 overview is unavailable for this tenant")
    );
    assert_ne!(hidden["defaults"]["stocks"], json!("us_sp500"));
    let (status, refused) = get(&base, url, Some("beta")).await;
    assert_eq!(status, 403);
    assert_eq!(refused["code"], json!("FORBIDDEN"));
    let (status, fallback) = get(&base, "/v1/heatmap?type=stocks", Some("beta")).await;
    assert_eq!(status, 200);
    assert_ne!(fallback["dataset"], json!("us_sp500"));
    let (_, visible) = get(&base, "/v1/heatmap/catalog", Some("alpha")).await;
    let row = visible["datasets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == json!("us_sp500"))
        .unwrap();
    assert_eq!(row["available"], json!(true));
    assert_eq!(visible["defaults"]["stocks"], json!("us_sp500"));
    let (status, board) = get(&base, url, Some("alpha")).await;
    assert_eq!(status, 200);
    Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &board);
    assert_eq!(board["universe_count"], json!(2));
    assert_eq!(
        board["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tile| tile["symbol"].clone())
            .collect::<Vec<_>>(),
        [json!("AAPL"), json!("BRK.B")]
    );
    assert_eq!(
        board["tiles"][0]["metrics"]["market_cap"],
        json!("3000000000000")
    );
    assert!(
        board["provenance"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["source"] == json!("Licensed S&P 500 constituent file"))
    );
}

/// Without the licensed source the S&P 500 board is not gated (Python's
/// `test_sp500_tenants_without_the_file_leave_the_public_board_open`).
#[tokio::test]
async fn sp500_tenants_without_the_file_leave_the_public_board_open() {
    let base = start_demo().await;
    let (status, response) = get(
        &base,
        "/v1/heatmap?type=stocks&dataset=us_sp500",
        Some("beta"),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(response["dataset"], json!("us_sp500"));
}

/// The keyless S&P 500 board is labelled delayed and open to every
/// tenant (Python's `test_yahoo_sp500_board_is_delayed_and_open_without_alpaca`).
#[tokio::test]
async fn yahoo_sp500_board_is_delayed_and_open_without_alpaca() {
    let provider = Arc::new(FakeBoard::new(yahoo_sp500_board()));
    let base = start(
        Some(HeatmapSources {
            sp500_yahoo: Some(provider.clone()),
            ..HeatmapSources::default()
        }),
        Entitlements::default(),
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let url = "/v1/heatmap?type=stocks&dataset=us_sp500";
    for token in ["alpha", "beta"] {
        let (status, response) = get(&base, url, Some(token)).await;
        assert_eq!(status, 200, "{token}");
        if token == "beta" {
            Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &response);
            assert_eq!(response["universe_count"], json!(2));
            assert_eq!(response["default_size"], json!("market_cap"));
            let apple = &response["tiles"][0];
            assert_eq!(apple["symbol"], json!("AAPL"));
            assert_eq!(apple["price"], json!("230.35"));
            assert_eq!(
                apple["metrics"],
                json!({
                    "market_cap": "3500000000000",
                    "change_1d": "0.5",
                    "perf_1w": "1",
                    "perf_ytd": "12.5",
                    "perf_1y": "20",
                })
            );
            assert_eq!(apple["instrument_id"], json!(null));
            assert!(
                apple["chart_unavailable_reason"]
                    .as_str()
                    .unwrap()
                    .contains("Rust Market")
            );
            assert_eq!(
                response["tiles"][1]["layout_weight"],
                json!("3500000000000")
            );
            let prices = response["provenance"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["source"] == json!("Yahoo Finance (delayed)"))
                .unwrap();
            assert!(
                prices["note"]
                    .as_str()
                    .unwrap()
                    .contains("personal, non-commercial")
            );
            let reasons: Vec<&str> = response["color_metrics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["available"] == json!(false))
                .map(|row| row["id"].as_str().unwrap())
                .collect();
            assert!(reasons.contains(&"gap") && reasons.contains(&"perf_3m"));
        }
    }
    assert_eq!(provider.calls(), 1);
}

/// The licensed file's members, caps and entitlement win over the Yahoo
/// membership (Python's `test_licensed_sp500_wins_over_yahoo_membership`).
#[tokio::test]
async fn licensed_sp500_wins_over_yahoo_membership() {
    let members = tempfile_members(&["AAPL,Apple,nasdaq,Information Technology,,3000000000000\n"]);
    let yahoo = Arc::new(FakeBoard::new(yahoo_sp500_board()));
    let base = start(
        Some(HeatmapSources {
            sp500: Some(Arc::new(LicensedSp500::new(&members))),
            sp500_yahoo: Some(yahoo),
            ..HeatmapSources::default()
        }),
        Entitlements {
            sp500: vec!["tenant-01".to_owned()],
            ..Entitlements::default()
        },
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let url = "/v1/heatmap?type=stocks&dataset=us_sp500";
    let (status, _) = get(&base, url, Some("beta")).await;
    assert_eq!(status, 403);
    let (status, board) = get(&base, url, Some("alpha")).await;
    assert_eq!(status, 200);
    Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &board);
    assert_eq!(
        board["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tile| tile["symbol"].clone())
            .collect::<Vec<_>>(),
        [json!("AAPL")]
    );
    let apple = &board["tiles"][0];
    assert_eq!(apple["name"], json!("Apple"));
    assert_eq!(apple["metrics"]["market_cap"], json!("3000000000000"));
    assert_eq!(apple["metrics"]["change_1d"], json!("0.5"));
    let sources: Vec<&str> = board["provenance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["source"].as_str().unwrap())
        .collect();
    assert!(sources.contains(&"Licensed S&P 500 constituent file"));
    assert!(sources.contains(&"Yahoo Finance (delayed)"));
}

/// The Yahoo NIFTY board labels itself delayed and keeps the tenant
/// entitlement (Python's `test_yahoo_nifty_board_keeps_the_tenant_entitlement`).
#[tokio::test]
async fn yahoo_nifty_board_keeps_the_tenant_entitlement() {
    let board = joseph_market_feeds::upstox::NiftyBoard {
        as_of_ms: NOW_MS,
        universe_count: 1,
        rows: vec![joseph_market_feeds::upstox::NiftyMember {
            symbol: "M&M".to_owned(),
            instrument_id: Some("nse:stock:M_M".to_owned()),
            name: "Mahindra & Mahindra".to_owned(),
            industry: "Automobile and Auto Components".to_owned(),
            price: Some(dec("3000.5")),
            market_cap: Some(dec("3700000000000")),
            as_of_ms: Some(NOW_MS),
            returns: [("change_1d", "1.5"), ("perf_1y", "30")]
                .into_iter()
                .map(|(key, value)| (key, value.to_owned()))
                .collect(),
            spark: vec!["2950".to_owned(), "2956".to_owned()],
            source_error: None,
        }],
        pending: false,
        source: "yahoo",
        delayed: true,
        membership: "NIFTY 500 constituents from niftyindices.com".to_owned(),
    };
    let provider = Arc::new(FakeBoard::new(board));
    let base = start(
        Some(HeatmapSources {
            nifty: Some(provider.clone()),
            ..HeatmapSources::default()
        }),
        Entitlements {
            nifty: vec!["tenant-01".to_owned()],
            ..Entitlements::default()
        },
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let url = "/v1/heatmap?type=stocks&dataset=in_nifty500";
    let (status, _) = get(&base, url, Some("beta")).await;
    assert_eq!(status, 403);
    assert_eq!(provider.calls(), 0);
    let (status, board_body) = get(&base, url, Some("alpha")).await;
    assert_eq!(status, 200);
    Contracts::load().assert_valid("python-scripts", "HeatmapSnapshot", &board_body);
    let tile = &board_body["tiles"][0];
    assert_eq!(tile["symbol"], json!("M&M"));
    assert_eq!(tile["metrics"]["perf_1y"], json!("30"));
    assert!(
        tile["chart_unavailable_reason"]
            .as_str()
            .unwrap()
            .contains("Yahoo")
    );
    let sources: Vec<Value> = board_body["provenance"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["source"].clone())
        .collect();
    assert!(sources.contains(&json!("NIFTY 500 constituents from niftyindices.com")));
    let yahoo_row = board_body["provenance"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["source"] == json!("Yahoo Finance (delayed)"))
        .unwrap();
    assert!(yahoo_row["note"].as_str().unwrap().contains("Delayed"));
}

/// The crypto data sets exclude Bitcoin or stablecoins and never invent
/// charts or windows (Python's `test_crypto_data_sets`).
#[tokio::test]
async fn crypto_data_sets() {
    let base = start(
        Some(HeatmapSources {
            coins: Some(Arc::new(FakeCoins::new(
                vec![
                    coin("bitcoin", "BTC", "100"),
                    coin("ethereum", "ETH", "50"),
                    coin("tether", "USDT", "40"),
                ],
                vec![coin("tether", "USDT", "40"), coin("usd-coin", "USDC", "30")],
                vec![coin("st-eth", "STETH", "20")],
            ))),
            ..HeatmapSources::default()
        }),
        Entitlements::default(),
        vec![Venue::Mock],
        Vec::new(),
        5.0,
    )
    .await;
    let (_, snapshot) = get(&base, "/v1/heatmap?type=crypto", Some("alpha")).await;
    assert_eq!(snapshot["tiles"][0]["key"], json!("bitcoin"));
    let btc = &snapshot["tiles"][0];
    for metric in ["change_1d", "change_1h", "perf_1w", "perf_1m", "perf_1y"] {
        assert!(btc["metrics"].get(metric).is_some(), "{metric}");
    }
    assert!(btc["metrics"].get("volatility_1d").is_some());
    assert_eq!(
        btc["chart_unavailable_reason"],
        json!("No chart on configured venues")
    );
    let reasons: std::collections::BTreeSet<&str> = snapshot["color_metrics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["available"] == json!(false))
        .map(|row| row["id"].as_str().unwrap())
        .chain(
            snapshot["size_metrics"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["available"] == json!(false))
                .map(|row| row["id"].as_str().unwrap()),
        )
        .collect();
    assert_eq!(
        reasons,
        ["change_4h", "perf_3m", "perf_6m", "perf_ytd"]
            .into_iter()
            .collect()
    );
    assert_eq!(
        snapshot["groupings"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>(),
        [json!("none")]
    );
    let (_, ex_btc) = get(
        &base,
        "/v1/heatmap?type=crypto&dataset=crypto_ex_btc",
        Some("alpha"),
    )
    .await;
    assert!(
        ex_btc["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .all(|tile| tile["key"] != json!("bitcoin"))
    );
    let (_, ex_stable) = get(
        &base,
        "/v1/heatmap?type=crypto&dataset=crypto_ex_stable",
        Some("alpha"),
    )
    .await;
    let keys: Vec<Value> = ex_stable["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tile| tile["key"].clone())
        .collect();
    assert!(!keys.contains(&json!("tether")));
    assert!(!keys.contains(&json!("usd-coin")));
    assert!(keys.contains(&json!("bitcoin")));
    let (_, defi) = get(
        &base,
        "/v1/heatmap?type=crypto&dataset=crypto_defi",
        Some("alpha"),
    )
    .await;
    assert_eq!(defi["tiles"][0]["symbol"], json!("STETH"));
}

/// Crypto tiles open the charts of the enabled venues (Python's
/// `test_crypto_tiles_open_enabled_venue_charts`).
#[tokio::test]
async fn crypto_tiles_open_enabled_venue_charts() {
    let base = start(
        Some(HeatmapSources {
            coins: Some(Arc::new(FakeCoins::new(
                vec![coin("bitcoin", "BTC", "100"), coin("ethereum", "ETH", "50")],
                Vec::new(),
                Vec::new(),
            ))),
            ..HeatmapSources::default()
        }),
        Entitlements::default(),
        vec![Venue::Binance],
        vec![listing("binance:perp:BTCUSDT", "BTC", "USDT")],
        5.0,
    )
    .await;
    let (_, body) = get(&base, "/v1/heatmap?type=crypto", Some("alpha")).await;
    let tiles: std::collections::BTreeMap<String, Value> = body["tiles"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tile| (tile["key"].as_str().unwrap().to_owned(), tile.clone()))
        .collect();
    assert_eq!(
        tiles["bitcoin"]["instrument_id"],
        json!("binance:perp:BTCUSDT")
    );
    assert_eq!(tiles["bitcoin"]["chart_unavailable_reason"], json!(null));
    for tile in tiles.values() {
        if tile["instrument_id"].is_null() {
            assert_eq!(
                tile["chart_unavailable_reason"],
                json!("No chart on configured venues")
            );
        }
    }
}

/// A slow source answers pending within the budget, then the finished
/// load fills the next response (Python's
/// `test_slow_sources_answer_pending_then_fill`).
#[tokio::test]
async fn slow_sources_answer_pending_then_fill() {
    let source = Arc::new(FakeCoins {
        slow: true,
        open: AtomicBool::new(false),
        ..FakeCoins::new(vec![coin("bitcoin", "BTC", "5")], Vec::new(), Vec::new())
    });
    let base = start(
        Some(HeatmapSources {
            coins: Some(source.clone()),
            ..HeatmapSources::default()
        }),
        Entitlements::default(),
        vec![Venue::Mock],
        Vec::new(),
        0.05,
    )
    .await;
    let (status, first) = get(&base, "/v1/heatmap?type=crypto", Some("alpha")).await;
    assert_eq!(status, 200);
    assert_eq!(first["pending"], json!(true));
    assert_eq!(first["tiles"], json!([]));
    source.open.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (_, second) = get(&base, "/v1/heatmap?type=crypto", Some("alpha")).await;
    assert_eq!(second["pending"], json!(false));
    assert_eq!(
        second["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tile| tile["key"].clone())
            .collect::<Vec<_>>(),
        [json!("bitcoin")]
    );
}

/// The cache serves stale values and keeps errors beside them (Python's
/// `test_cache_serves_stale_values_and_keeps_errors`).
#[tokio::test]
async fn cache_serves_stale_values_and_keeps_errors() {
    for backoff_ms in [0u64, 30_000] {
        let clock = TestClock::at(0);
        let cache: SourceCache<i64> =
            SourceCache::with_backoff("test", clock.clone(), 1000, backoff_ms);
        let calls = Arc::new(AtomicUsize::new(0));
        let probe = calls.clone();
        let good: joseph_market_engine::heatmap::cache::LoadFn<i64> = Arc::new(move || {
            let calls = calls.clone();
            Box::pin(async move { Ok(calls.fetch_add(1, Ordering::SeqCst) as i64 + 1) })
        });
        let failing: joseph_market_engine::heatmap::cache::LoadFn<i64> =
            Arc::new(|| Box::pin(async move { Err(HeatmapError("down".to_owned())) }));
        let budget = Duration::from_secs(1);
        assert_eq!(cache.get(good.clone(), budget, None).await, Some(1));
        assert_eq!(cache.get(good.clone(), budget, None).await, Some(1));
        clock.0.fetch_add(1000, Ordering::SeqCst);
        assert_eq!(cache.get(failing.clone(), budget, None).await, Some(1));
        cache.wait_idle().await;
        assert_eq!(cache.error().as_deref(), Some("down"));
        assert_eq!(cache.value(), Some(1));
        if backoff_ms != 0 {
            clock.0.fetch_add(backoff_ms - 1, Ordering::SeqCst);
            assert_eq!(cache.get(good.clone(), budget, None).await, Some(1));
            cache.wait_idle().await;
            assert!(!cache.pending());
            assert_eq!(cache.error().as_deref(), Some("down"));
            assert_eq!(probe.load(Ordering::SeqCst), 1);
            clock.0.fetch_add(1, Ordering::SeqCst);
        }
        assert_eq!(cache.get(good.clone(), budget, None).await, Some(1));
        cache.wait_idle().await;
        assert_eq!(cache.value(), Some(2));
        assert_eq!(cache.error(), None);
        cache.close().await;
    }
}

/// The Yahoo S&P 500 board of the Python fixtures.
fn yahoo_sp500_board() -> joseph_market_feeds::yahoo::overview::Sp500Board {
    let rows = [("AAPL", Some("3500000000000")), ("BRK.B", None)]
        .into_iter()
        .map(
            |(symbol, cap)| joseph_market_feeds::yahoo::overview::Sp500Member {
                symbol: symbol.to_owned(),
                name: format!("{symbol} Corp"),
                sector: "Information Technology".to_owned(),
                industry: "Technology Hardware".to_owned(),
                exchange: Some(if symbol == "AAPL" { "Nasdaq" } else { "NYSE" }.to_owned()),
                instrument_id: Some(format!(
                    "{}:stock:{symbol}",
                    if symbol == "AAPL" { "nasdaq" } else { "nyse" }
                )),
                price: Some(dec("230.35")),
                market_cap: cap.map(dec),
                as_of_ms: Some(NOW_MS),
                returns: [
                    ("change_1d", "0.5"),
                    ("perf_1w", "1"),
                    ("perf_ytd", "12.5"),
                    ("perf_1y", "20"),
                    ("volume_1d", "99"),
                ]
                .into_iter()
                .map(|(key, value)| (key, value.to_owned()))
                .collect(),
                spark: vec!["229".to_owned(), "230.35".to_owned()],
                source_error: None,
            },
        )
        .collect();
    joseph_market_feeds::yahoo::overview::Sp500Board {
        as_of_ms: NOW_MS,
        universe_count: 2,
        rows,
        pending: false,
        source: "yahoo",
        delayed: true,
        membership: "S&P 500 constituents from datasets/s-and-p-500-companies".to_owned(),
    }
}

/// Writes a licensed membership CSV of `rows` and returns its path; each
/// call writes a unique file so parallel tests never share one.
fn tempfile_members(rows: &[&str]) -> PathBuf {
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    let path = std::env::temp_dir().join(format!(
        "heatmap_sp500_{}_{:?}.csv",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ));
    let mut text = String::from("Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n");
    for row in rows {
        text.push_str(row);
        text.push('\n');
    }
    std::fs::write(&path, text).unwrap();
    path
}
