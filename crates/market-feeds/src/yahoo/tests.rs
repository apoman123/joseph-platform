// SPDX-License-Identifier: MIT
//! Yahoo source tests against a local mock of Yahoo's documented and
//! observed reply shapes. Every value is synthetic; no test reaches the
//! network.

use super::*;
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use joseph_market_core::calendar::{XNSE, XNYS};
use serde_json::{Value, json};
use std::sync::atomic::{AtomicU64, AtomicUsize};

/// One hour in milliseconds.
const HOUR: u64 = 3_600_000;

/// Clock with a settable UTC time.
struct ManualClock(AtomicU64);

impl Clock for ManualClock {
    /// Returns the stored time.
    fn now_ms(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// Returns UTC epoch milliseconds of RFC 3339 `text`.
fn ms(text: &str) -> u64 {
    text.parse::<jiff::Timestamp>().unwrap().as_millisecond() as u64
}

/// Returns the session open of local `day` on `calendar`.
fn open(calendar: &ExchangeCalendar, day: &str) -> u64 {
    calendar.session(day.parse().unwrap()).unwrap().open_ms
}

/// Shared mock state: request counters and the session in force.
#[derive(Default)]
struct Mock {
    /// Chart requests answered.
    charts: AtomicUsize,
    /// Session pages served (each hands out a new cookie).
    sessions: AtomicUsize,
    /// Batch-quote requests answered.
    quotes: AtomicUsize,
    /// Answer every chart request with HTTP 429.
    throttle: std::sync::atomic::AtomicBool,
}

/// Hands out cookie `A1=s{n}` for the n-th session.
async fn consent(State(mock): State<Arc<Mock>>) -> Response {
    let n = mock
        .sessions
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        + 1;
    (
        StatusCode::FOUND,
        [(
            header::SET_COOKIE,
            format!("A1=s{n}; Domain=yahoo.com; Secure"),
        )],
    )
        .into_response()
}

/// Issues crumb `c{n}` for cookie `A1=s{n}`.
async fn getcrumb(headers: HeaderMap) -> Response {
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    match cookie.strip_prefix("A1=s") {
        Some(n) => format!("c{n}").into_response(),
        None => (StatusCode::UNAUTHORIZED, "Invalid Cookie").into_response(),
    }
}

/// Refuses the first session's crumb and answers synthetic quotes with the
/// second.
async fn quote(
    State(mock): State<Arc<Mock>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    mock.quotes
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let cookie = headers
        .get(header::COOKIE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default();
    if query.get("crumb").map(String::as_str) != Some("c2") || cookie != "A1=s2" {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({"finance": {"error": {"code": "Unauthorized"}}})),
        )
            .into_response();
    }
    let rows: Vec<Value> = query["symbols"]
        .split(',')
        .map(|symbol| {
            json!({"symbol": symbol, "exchange": if symbol == "AA" { "NYQ" } else if symbol.ends_with(".NS") { "NSI" } else { "NMS" },
                   "quoteType": "EQUITY", "regularMarketPrice": 100.0, "marketCap": 2.0e9,
                   "regularMarketTime": 1_781_000_000, "exchangeDataDelayedBy": 15, "priceHint": 2})
        })
        .collect();
    Json(json!({"quoteResponse": {"result": rows, "error": null}})).into_response()
}

/// Synthetic daily closes: a year ago, the prior year end, a month, a week,
/// yesterday and today, on `hour`:30 UTC stamps.
fn daily_points(stamp: &str) -> (Vec<u64>, Vec<f64>) {
    let days = [
        "2025-06-09",
        "2025-12-31",
        "2026-05-08",
        "2026-06-03",
        "2026-06-09",
        "2026-06-10",
    ];
    let times = days
        .iter()
        .map(|day| ms(&format!("{day}T{stamp}Z")) / 1_000)
        .collect();
    (times, vec![95.0, 96.0, 98.0, 99.0, 100.0, 110.0])
}

/// Answers sparks for every symbol asked.
async fn spark(Query(query): Query<HashMap<String, String>>) -> Json<Value> {
    let mut out = serde_json::Map::new();
    for symbol in query["symbols"].split(',') {
        if symbol == "TRENT.NS" {
            // Yahoo's partial adjustment: the 3:2 bonus of 4 June 2026 is
            // applied from 1 January 2026 only.
            let days = [
                "2025-12-31",
                "2026-01-01",
                "2026-06-03",
                "2026-06-04",
                "2026-06-09",
                "2026-06-10",
            ];
            let times: Vec<u64> = days
                .iter()
                .map(|day| ms(&format!("{day}T03:45:00Z")) / 1_000)
                .collect();
            out.insert(
                symbol.to_owned(),
                json!({"timestamp": times, "symbol": symbol,
                       "close": [4279.0, 2864.933, 2960.0, 2970.0, 2980.0, 3000.0],
                       "fulldayPrice": 3000.0, "fulldayChangePercent": 0.671}),
            );
            continue;
        }
        let stamp = if symbol.ends_with(".NS") {
            "03:45:00"
        } else {
            "13:30:00"
        };
        let (times, closes) = daily_points(stamp);
        out.insert(
            symbol.to_owned(),
            json!({"timestamp": times, "symbol": symbol, "close": closes, "dataGranularity": 300,
                   "fulldayPrice": 110.0, "fulldayChangePercent": 10.0, "chartPreviousClose": 95.0}),
        );
    }
    Json(Value::Object(out))
}

/// Answers charts: a partially adjusted NSE daily history, a US hourly
/// session and a not-found symbol.
async fn chart(
    State(mock): State<Arc<Mock>>,
    Path(ticker): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    mock.charts
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    if mock.throttle.load(std::sync::atomic::Ordering::Relaxed) {
        return (StatusCode::TOO_MANY_REQUESTS, "Too Many Requests").into_response();
    }
    let seconds = |text: &str| ms(text) / 1_000;
    let body = match (ticker.as_str(), query["interval"].as_str()) {
        ("EXAMPLE.NS" | "TRENT.NS", "1d") => {
            let days = [
                "2025-12-31",
                "2026-01-01",
                "2026-01-02",
                "2026-06-03",
                "2026-06-04",
                "2026-06-05",
            ];
            let times: Vec<u64> = days
                .iter()
                .map(|day| seconds(&format!("{day}T03:45:00Z")))
                .collect();
            json!({"chart": {"result": [{
                "meta": {"symbol": "EXAMPLE.NS", "exchangeName": "NSI", "priceHint": 2,
                         "dataGranularity": "1d", "exchangeTimezoneName": "Asia/Kolkata"},
                "timestamp": times,
                "events": {"splits": {"1": {"date": seconds("2026-06-04T03:45:00Z"),
                    "numerator": 3, "denominator": 2, "splitRatio": "3:2"}}},
                "indicators": {"quote": [{
                    "open": [4225.0, 2852.667, 2866.667, 2950.0, 2961.0, 2972.0],
                    "high": [4290.0, 2870.0, 2945.0, 2965.0, 2975.0, 2985.0],
                    "low": [4200.0, 2850.0, 2860.0, 2945.0, 2955.0, 2965.0],
                    "close": [4279.0, 2864.933, 2939.733, 2960.0, 2970.0, 2980.0],
                    "volume": [1000, 1500, 1500, 1500, 1500, 1500]}]}}], "error": null}})
        }
        ("EXMP", "60m") => {
            // Session hours, Yahoo's closing print at 16:00 and an off-grid "now" point.
            let stamps = [
                "13:30", "14:30", "15:30", "16:30", "17:30", "18:30", "19:30", "19:47", "20:00",
            ];
            let times: Vec<u64> = stamps
                .iter()
                .map(|time| seconds(&format!("2026-06-09T{time}:00Z")))
                .collect();
            let prices: Vec<f64> = (0..stamps.len())
                .map(|index| 100.0 + index as f64)
                .collect();
            let mut volume: Vec<u64> = vec![1_000; stamps.len()];
            volume[7] = 0;
            volume[8] = 0;
            json!({"chart": {"result": [{
                "meta": {"symbol": "EXMP", "priceHint": 2, "dataGranularity": "1h"},
                "timestamp": times,
                "indicators": {"quote": [{"open": prices, "high": prices, "low": prices,
                    "close": prices, "volume": volume}]}}], "error": null}})
        }
        ("EXMP", "1d") => {
            json!({"chart": {"result": [{"meta": {"symbol": "EXMP", "dataGranularity": "1d"},
            "timestamp": [], "indicators": {"quote": [{}]}}], "error": null}})
        }
        _ => {
            return (
                StatusCode::NOT_FOUND,
                Json(
                    json!({"chart": {"result": null, "error": {"code": "Not Found",
                    "description": "No data found, symbol may be delisted"}}}),
                ),
            )
                .into_response();
        }
    };
    Json(body).into_response()
}

/// Synthetic S&P 500 list of 400 two-letter tickers.
async fn sp500_list() -> String {
    let mut text =
        String::from("Symbol,Security,GICS Sector,GICS Sub-Industry,Headquarters Location\n");
    for index in 0..400 {
        let symbol: String = [b'A' + (index / 26) as u8, b'A' + (index % 26) as u8]
            .iter()
            .map(|byte| *byte as char)
            .collect();
        text.push_str(&format!(
            "{symbol},{symbol} Corp,Industrials,Machinery,\"Town, State\"\n"
        ));
    }
    text
}

/// Starts the mock and returns its state and origin.
async fn mock() -> (Arc<Mock>, String) {
    let state = Arc::new(Mock::default());
    let app = Router::new()
        .route("/consent", get(consent))
        .route("/v1/test/getcrumb", get(getcrumb))
        .route("/v7/finance/quote", get(quote))
        .route("/v8/finance/spark", get(spark))
        .route("/v8/finance/chart/{ticker}", get(chart))
        .route("/sp500.csv", get(sp500_list))
        .with_state(state.clone());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (state, origin)
}

/// Endpoints pointing every origin at `origin`.
fn endpoints(origin: &str) -> YahooEndpoints {
    YahooEndpoints {
        hosts: vec![origin.to_owned()],
        session_urls: vec![format!("{origin}/consent")],
        sp500_members: format!("{origin}/sp500.csv"),
        nifty500_members: format!("{origin}/missing.csv"),
    }
}

/// Builds a source on `origin` at UTC time `now`.
fn yahoo(origin: &str, now: u64) -> Yahoo {
    Yahoo::new(
        endpoints(origin),
        Arc::new(ManualClock(AtomicU64::new(now))),
    )
    .unwrap()
}

/// Builds a history window of `id` at `timeframe`.
fn window(id: &str, timeframe: Timeframe, from_ms: u64, to_ms: u64) -> HistoryWindow {
    HistoryWindow {
        series: Series {
            instrument: id.parse().unwrap(),
            timeframe,
        },
        from_ms,
        to_ms,
        limit: 1_000,
    }
}

/// Finishes a year-start partial adjustment on every page of a daily NSE
/// history, labels it delayed and reports the correction.
#[tokio::test]
async fn daily_history_is_corrected_and_labelled_delayed() {
    let (_mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T12:00:00Z"));
    let id = "nse:stock:EXAMPLE";
    let instrument: Instrument = id.parse().unwrap();
    assert_eq!(
        source.history_provenance(&Series {
            instrument: instrument.clone(),
            timeframe: Timeframe::Day
        }),
        (FeedState::Delayed, SOURCE)
    );
    assert_eq!(SOURCE.to_string(), "yahoo.rest.delayed");
    let early = source
        .history_coverage(window(
            id,
            Timeframe::Day,
            ms("2025-12-30T00:00:00Z"),
            ms("2026-01-01T00:00:00Z"),
        ))
        .await
        .unwrap();
    assert_eq!(early.candles.len(), 1);
    let first = &early.candles[0];
    assert_eq!(first.start_ms, open(&XNSE, "2025-12-31"));
    assert_eq!(first.close, "2852.66666667".parse::<Decimal>().unwrap());
    assert_eq!(first.base_volume, Decimal::from(1500));
    assert_eq!(first.feed_state, FeedState::Delayed);
    assert_eq!(first.source, SOURCE);
    assert!(first.is_final);
    assert!(!early.covered.is_empty());
    let late = source
        .history_coverage(window(
            id,
            Timeframe::Day,
            ms("2026-06-01T00:00:00Z"),
            ms("2026-06-06T00:00:00Z"),
        ))
        .await
        .unwrap();
    let closes: Vec<String> = late
        .candles
        .iter()
        .map(|bar| bar.close.to_string())
        .collect();
    assert_eq!(closes, ["2960", "2970", "2980"]);
    let report = source.corporate_report(&instrument).await.unwrap();
    assert_eq!(report.corrections.len(), 1);
    assert_eq!(report.corrections[0].evidence, Evidence::PartialSeam);
    assert_eq!(report.corrections[0].from_ms, open(&XNSE, "2026-01-01"));
    assert!(report.anomalies.is_empty());
    let factors = source
        .price_basis(
            &instrument,
            open(&XNSE, "2026-06-03"),
            open(&XNSE, "2026-06-05"),
        )
        .unwrap()
        .await
        .unwrap();
    assert_eq!(
        factors[&open(&XNSE, "2026-06-03")],
        Decimal::ONE / Decimal::new(15, 1)
    );
    assert_eq!(factors[&open(&XNSE, "2026-06-04")], Decimal::ONE);
    // Weeks are built from the corrected days on the exchange calendar.
    let weeks = source
        .history(window(
            id,
            Timeframe::Week,
            ms("2025-12-29T00:00:00Z"),
            ms("2026-01-05T00:00:00Z"),
        ))
        .await
        .unwrap();
    assert_eq!(weeks.len(), 1);
    assert_eq!(weeks[0].open, "2816.66666667".parse::<Decimal>().unwrap());
    assert_eq!(weeks[0].close, "2939.733".parse::<Decimal>().unwrap());
}

/// Keeps session-aligned hourly bars, drops the closing print and the
/// "now" point, and aggregates two-hour bars on the XNYS grid.
#[tokio::test]
async fn intraday_history_follows_the_session_grid() {
    let (_mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T16:00:00Z"));
    let day = XNYS.session("2026-06-09".parse().unwrap()).unwrap();
    let hours = source
        .history(window(
            "nasdaq:stock:EXMP",
            Timeframe::Hour,
            day.open_ms,
            day.close_ms,
        ))
        .await
        .unwrap();
    assert_eq!(hours.len(), 7);
    assert_eq!(hours.last().unwrap().end_ms, day.close_ms);
    assert!(
        hours
            .iter()
            .all(|bar| bar.is_final && bar.feed_state == FeedState::Delayed)
    );
    let two = source
        .history_coverage(window(
            "nasdaq:stock:EXMP",
            Timeframe::TwoHours,
            day.open_ms,
            day.close_ms,
        ))
        .await
        .unwrap();
    let starts: Vec<u64> = two.candles.iter().map(|bar| bar.start_ms).collect();
    assert_eq!(
        starts,
        [
            day.open_ms,
            day.open_ms + 2 * HOUR,
            day.open_ms + 4 * HOUR,
            day.open_ms + 6 * HOUR
        ]
    );
    assert_eq!(two.candles[0].close, Decimal::from(101));
    assert_eq!(two.covered, [(day.open_ms, day.close_ms)]);
    let capabilities = source
        .capabilities(&"nyse:etf:SPY".parse().unwrap())
        .unwrap();
    assert_eq!(capabilities.timeframes, Timeframe::KLINES);
    assert!(
        source
            .capabilities(&"binance:spot:BTCUSDT".parse().unwrap())
            .is_err()
    );
    assert_eq!(
        source.price_adjustment(&Series {
            instrument: "nyse:etf:SPY".parse().unwrap(),
            timeframe: Timeframe::Day
        }),
        PriceAdjustment::Split
    );
}

/// Serves one-minute history only for Yahoo's last week and leaves the
/// earlier span uncovered.
#[tokio::test]
async fn history_before_yahoos_depth_stays_uncovered() {
    let (mock, origin) = mock().await;
    let now = ms("2026-06-10T16:00:00Z");
    let source = yahoo(&origin, now);
    let fetched = source
        .history_coverage(window(
            "nasdaq:stock:ZZZZ",
            Timeframe::Minute,
            now - 40 * 86_400_000,
            now - 30 * 86_400_000,
        ))
        .await
        .unwrap();
    assert!(fetched.candles.is_empty() && fetched.covered.is_empty() && fetched.complete);
    assert_eq!(mock.charts.load(std::sync::atomic::Ordering::Relaxed), 0);
}

/// Maps an unknown symbol to a clear error and a throttle to a pause that
/// stops further requests.
#[tokio::test]
async fn maps_not_found_and_throttles() {
    let (mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T16:00:00Z"));
    let day = XNYS.session("2026-06-09".parse().unwrap()).unwrap();
    let missing = source
        .history(window(
            "nasdaq:stock:ZZZZ",
            Timeframe::FiveMinutes,
            day.open_ms,
            day.close_ms,
        ))
        .await;
    assert!(matches!(missing, Err(MarketError::DataError(message)) if message.contains("no data")));
    mock.throttle
        .store(true, std::sync::atomic::Ordering::Relaxed);
    let throttled = source
        .history(window(
            "nasdaq:stock:EXMP",
            Timeframe::Hour,
            day.open_ms,
            day.close_ms,
        ))
        .await;
    assert!(matches!(throttled, Err(MarketError::RateLimited)));
    let before = mock.charts.load(std::sync::atomic::Ordering::Relaxed);
    let paused = source
        .history(window(
            "nasdaq:stock:EXMP",
            Timeframe::Hour,
            day.open_ms,
            day.close_ms,
        ))
        .await;
    assert!(matches!(paused, Err(MarketError::RateLimited)));
    assert_eq!(
        mock.charts.load(std::sync::atomic::Ordering::Relaxed),
        before
    );
}

/// Asks the other host when the preferred one fails.
#[tokio::test]
async fn falls_back_to_the_other_host() {
    let (_mock, origin) = mock().await;
    let broken = Router::new().fallback(|| async { StatusCode::BAD_GATEWAY });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let bad = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, broken).await.unwrap() });
    let mut points = endpoints(&origin);
    points.hosts = vec![bad, origin.clone()];
    let source = Yahoo::new(
        points,
        Arc::new(ManualClock(AtomicU64::new(ms("2026-06-10T16:00:00Z")))),
    )
    .unwrap();
    let day = XNYS.session("2026-06-09".parse().unwrap()).unwrap();
    let hours = source
        .history(window(
            "nasdaq:stock:EXMP",
            Timeframe::Hour,
            day.open_ms,
            day.close_ms,
        ))
        .await
        .unwrap();
    assert_eq!(hours.len(), 7);
}

/// Replaces a refused session once and reads batch quotes with the new crumb.
#[tokio::test]
async fn renews_a_refused_session_once() {
    let (mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T16:00:00Z"));
    let quotes = source
        .quotes(&[
            "nasdaq:stock:AAPL".parse().unwrap(),
            "nse:stock:M_M".parse().unwrap(),
        ])
        .await
        .unwrap();
    assert_eq!(quotes.len(), 2);
    let mm = &quotes[&"nse:stock:M_M".parse::<Instrument>().unwrap()];
    assert_eq!(mm.symbol, "M&M.NS");
    assert_eq!(mm.market_cap, Some(Decimal::from(2_000_000_000)));
    assert_eq!(mock.sessions.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert_eq!(mock.quotes.load(std::sync::atomic::Ordering::Relaxed), 2);
}

/// Assembles the S&P 500 board from the live list, sparks and caps, with
/// every period, the delayed label and exchange-based instrument IDs.
#[tokio::test]
async fn assembles_the_sp500_board() {
    let (_mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T16:00:00Z"));
    let board = source.overview().sp500().await.unwrap();
    assert_eq!(board.universe_count, 400);
    assert!(board.delayed && board.source == "yahoo" && !board.pending);
    assert!(board.membership.contains("datasets/s-and-p-500-companies"));
    let aa = &board.rows[0];
    assert_eq!(aa.symbol, "AA");
    assert_eq!(aa.instrument_id.as_deref(), Some("nyse:stock:AA"));
    assert_eq!(aa.exchange.as_deref(), Some("NYSE"));
    assert_eq!(aa.price, Some(Decimal::from(110)));
    assert_eq!(aa.market_cap, Some(Decimal::from(2_200_000_000u64)));
    assert_eq!(aa.returns["change_1d"], "10");
    assert_eq!(aa.returns["perf_ytd"], "14.58333333");
    assert_eq!(aa.returns["perf_1y"], "15.78947368");
    assert!(aa.returns.contains_key("perf_1w") && aa.returns.contains_key("perf_1m"));
    assert_eq!(aa.spark, ["95", "96", "98", "99", "100"]);
    assert!(board.rows.iter().all(|row| row.source_error.is_none()));
    assert_eq!(
        board.rows[1].instrument_id.as_deref(),
        Some("nasdaq:stock:AB")
    );
}

/// Falls back to the shipped NIFTY 500 list when the publisher's file is
/// unreachable and takes Yahoo's day change for Indian prices.
#[tokio::test]
async fn nifty_board_falls_back_to_the_shipped_list() {
    let (_mock, origin) = mock().await;
    let source = yahoo(&origin, ms("2026-06-10T08:00:00Z"));
    let board = source.overview().nifty500().await.unwrap();
    assert!(board.universe_count >= 495);
    assert_eq!(board.source, "yahoo");
    assert!(board.delayed);
    assert!(board.membership.starts_with("Shipped"));
    let row = &board.rows[0];
    assert!(
        row.instrument_id
            .as_deref()
            .is_some_and(|id| id.starts_with("nse:stock:"))
    );
    assert_eq!(row.price, Some(Decimal::from(110)));
    assert_eq!(row.returns["change_1d"], "10");
    assert!(row.market_cap.is_some());
    // TRENT's year-start seam is finished before the returns are computed:
    // YTD is measured from 4279 / 1.5, not from the unadjusted 4279.
    let trent = board.rows.iter().find(|row| row.symbol == "TRENT").unwrap();
    assert!(
        trent.returns["perf_ytd"].starts_with("5.164"),
        "{:?}",
        trent.returns
    );
    assert_eq!(trent.spark[0], "2852.66666667");
    assert_eq!(trent.source_error, None);
}

/// Keeps Yahoo off unless the deployment opts in.
#[test]
fn yahoo_is_off_by_default() {
    let read = |value: Option<&str>| {
        YahooConfig::from_lookup(|name| {
            assert_eq!(name, "JOSEPH_YAHOO_ENABLED");
            value.map(str::to_owned)
        })
        .enabled
    };
    assert!(!read(None));
    assert!(!read(Some("")));
    assert!(!read(Some("false")));
    assert!(!read(Some("maybe")));
    assert!(read(Some(" TRUE ")));
    assert!(read(Some("1")));
    assert_eq!(YahooConfig::default(), YahooConfig { enabled: false });
}
