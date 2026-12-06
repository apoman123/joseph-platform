// SPDX-License-Identifier: MIT
//! Offline PAPER market fill through the HTTP market gateway: Rust Execution
//! (`JOSEPH_MARKET_GATEWAY=http`) prices and fills a PAPER market order from
//! a Rust Market server whose Bybit ticker snapshot and on-demand live order
//! book come from a local mock of the venue's REST and WebSocket APIs.

use axum::{
    Json, Router,
    extract::{
        WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    response::Response,
    routing::get,
};
use joseph_contracts::{MarketType, Venue};
use joseph_execution_engine::{
    app::{Engine, Overrides},
    config::Settings,
};
use joseph_market_core::{BookRouter, BookSettings, Clock, Market, MarketRouter};
use joseph_market_engine::{
    SystemClock,
    api::{
        V1Options,
        instruments::{Listing, StaticDirectory},
    },
    router_with,
};
use joseph_market_feeds::{
    BybitBook, BybitEndpoints,
    bybit_ticker::{BybitTicker, BybitTickerEndpoints},
};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::net::TcpListener;

/// The traded instrument.
const BTC: &str = "bybit:perp:BTCUSDT";
/// Bearer token of tenant A in the Execution test settings.
const TOKEN: &str = "token-tenant-a";
/// Tenant A's PAPER account.
const ACCOUNT: &str = "acct-paper-tenant-a";

/// Serves `app` on a local port and returns its base URL.
async fn serve(app: Router) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    base
}

/// Returns the current UTC time in milliseconds.
fn now_ms() -> u64 {
    SystemClock.now_ms()
}

/// Answers the v5 linear ticker as Bybit documents it.
async fn ticker() -> Json<Value> {
    Json(json!({
        "retCode": 0, "retMsg": "OK", "time": now_ms(),
        "result": {"category": "linear", "list": [{
            "symbol": "BTCUSDT", "lastPrice": "45980.40", "indexPrice": "45992.31",
            "markPrice": "45981.25", "prevPrice24h": "46501.90", "price24hPcnt": "-0.011214",
            "highPrice24h": "46650.00", "lowPrice24h": "45200.00", "openInterest": "53214.207",
            "turnover24h": "8123456789.1234", "volume24h": "176543.21",
            "fundingRate": "0.0001", "nextFundingTime": "1796572800000",
            "bid1Price": "45980.3", "bid1Size": "2.1", "ask1Price": "45980.4", "ask1Size": "1.7"
        }]}
    }))
}

/// Accepts an order-book subscription.
async fn stream(upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(book_session)
}

/// Builds an `orderbook.200.BTCUSDT` push of `kind` with update ID `u`.
fn book_push(kind: &str, u: u64) -> String {
    json!({
        "topic": "orderbook.200.BTCUSDT", "type": kind, "ts": now_ms(),
        "data": {"s": "BTCUSDT", "u": u, "seq": u,
                 "b": [["45980.3", "2.100"], ["45980.0", "5.000"]],
                 "a": [["45980.4", "1.700"], ["45981.0", "6.000"]]}
    })
    .to_string()
}

/// Sends the snapshot after the subscription, then a delta every 200 ms.
async fn book_session(mut socket: WebSocket) {
    let Some(Ok(Message::Text(_))) = socket.recv().await else {
        return;
    };
    let ack = json!({"success": true, "ret_msg": "", "conn_id": "mock", "op": "subscribe"});
    if socket.send(Message::text(ack.to_string())).await.is_err() {
        return;
    }
    let mut u = 1;
    if socket
        .send(Message::text(book_push("snapshot", u)))
        .await
        .is_err()
    {
        return;
    }
    loop {
        tokio::time::sleep(Duration::from_millis(200)).await;
        u += 1;
        if socket
            .send(Message::text(book_push("delta", u)))
            .await
            .is_err()
        {
            return;
        }
    }
}

/// Returns the Python Market service's catalog row of the instrument.
fn listing() -> Listing {
    let row = json!({
        "instrument_id": BTC,
        "key": {"venue": "bybit", "market_type": "perp", "venue_market_id": "BTCUSDT",
                "canonical_base": "BTC", "quote": "USDT", "settlement": "USDT",
                "instrument_version": 1},
        "display_symbol": "BTCUSDT", "tick_size": "0.1", "lot_size": "0.001",
        "min_qty": "0.001", "max_qty": "1500", "min_notional": "5",
        "contract_multiplier": "1", "linear": true, "status": "TRADING",
        "funding_interval_hours": 8.0, "max_leverage": "150", "asset_class": "CRYPTO",
        "source": "bybit.rest", "as_of_ms": 1_796_573_366_267_u64, "calendar": "24x7",
        "listing_exchange": null, "tick_ladder": [], "price_limit_pct": null,
        "board_lot": null, "name": null, "local_name": null
    });
    Listing::parse_list(&json!({"instruments": [row]}).to_string())
        .unwrap()
        .remove(0)
}

/// Starts the Rust Market server over the mock venue at `venue`.
async fn market(venue: &str) -> String {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let book = Arc::new(
        BybitBook::new(
            BybitEndpoints {
                rest: venue.to_owned(),
                spot_ws: format!("{}/v5/public/spot", venue.replace("http", "ws")),
                linear_ws: format!("{}/v5/public/linear", venue.replace("http", "ws")),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let ticker = Arc::new(
        BybitTicker::new(
            BybitTickerEndpoints {
                rest: venue.to_owned(),
            },
            clock.clone(),
        )
        .unwrap(),
    );
    let books = BookRouter::new().route(Venue::Bybit, MarketType::Perp, book);
    let market = Market::new(Arc::new(MarketRouter::new()), clock.clone())
        .with_books(Arc::new(books), BookSettings::default());
    let options = V1Options {
        venues: vec![Venue::Bybit],
        instruments: Arc::new(StaticDirectory::new(vec![listing()])),
        venue_snapshots: vec![(Venue::Bybit, ticker)],
        ..V1Options::default()
    };
    serve(router_with(
        market,
        clock,
        PathBuf::from("missing"),
        false,
        options,
    ))
    .await
}

/// Starts Rust Execution with the HTTP market gateway on `market`.
async fn execution(market: String) -> String {
    let engine = tokio::task::spawn_blocking(move || {
        let mut settings = Settings::for_tests();
        settings.market_gateway = "http".into();
        settings.market_url = market;
        let engine = Engine::build(settings, Overrides::default()).unwrap();
        engine.accounts.ensure_paper_account("tenant-a").unwrap();
        Arc::new(engine)
    })
    .await
    .unwrap();
    serve(joseph_execution_engine::api::router(engine)).await
}

/// A PAPER market buy of 0.01 BTC fills at the mock venue's best ask.
#[tokio::test(flavor = "multi_thread")]
async fn fills_a_paper_market_order_through_the_http_gateway() {
    let venue = serve(
        Router::new()
            .route("/v5/market/tickers", get(ticker))
            .route("/v5/public/linear", get(stream)),
    )
    .await;
    let market = market(&venue).await;
    let client = reqwest::Client::new();
    let snapshot: Value = client
        .get(format!("{market}/v1/market/snapshot?instrument_id={BTC}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(snapshot["best_bid"], "45980.3", "{snapshot}");
    assert_eq!(snapshot["mark"], "45981.25");
    assert_eq!(snapshot["feed_state"], "POLL");
    let unlisted = client
        .get(format!(
            "{market}/v1/market/snapshot?instrument_id=bybit:perp:ETHUSDT"
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(unlisted.status().as_u16(), 404);
    let unlisted: Value = unlisted.json().await.unwrap();
    assert_eq!(unlisted["code"], "NOT_FOUND", "{unlisted}");
    let execution = execution(market.clone()).await;
    let intent = json!({
        "account_id": ACCOUNT, "instrument_id": BTC, "side": "buy",
        "position_effect": "open", "order_type": "market", "quantity_base": "0.01",
        "time_in_force": "IOC", "reduce_only": false, "margin_mode": "cross",
        "leverage": "1", "mode": "PAPER", "source": "MANUAL_TICKET"
    });
    let accepted: Value = client
        .post(format!("{execution}/v1/orders/intents"))
        .bearer_auth(TOKEN)
        .header("Idempotency-Key", "offline-fill-1")
        .json(&intent)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(accepted["risk"]["decision"], "ALLOW", "{accepted}");
    let mut state = Value::Null;
    for _ in 0..50 {
        let orders: Value = client
            .get(format!("{execution}/v1/orders?account_id={ACCOUNT}"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        state = orders["orders"][0]["state"].clone();
        if state == "FILLED" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(state, "FILLED");
    let book: Value = client
        .get(format!(
            "{market}/v1/market/orderbook?instrument_id={BTC}&depth=5"
        ))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(book["source"], "bybit.ws", "{book}");
}
