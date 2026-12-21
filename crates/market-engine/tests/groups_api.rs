// SPDX-License-Identifier: MIT
//! The instrument-group API (`/v1/instrument-groups`) on the DEMO app,
//! replaying the Python service's `tests/integration/api/test_instrument_groups_api.py`
//! case for case: the catalogue lists the crate's presets next to the
//! caller's groups, static and filter presets resolve through the real
//! resolver over the mock venue, dynamic presets answer `MISSING_DATA`
//! without runtime sources, and the user-group CRUD is revision-safe,
//! tenant-scoped and durable in the database.

mod support;

use joseph_market_core::Market;
use joseph_market_engine::{
    api::{
        V1Options,
        auth::{AuthPolicy, StaticTokens},
        instruments::{Listing, StaticDirectory},
    },
    app_with,
    demo::{self, DemoVenue},
    groups::Groups,
};
use joseph_market_store::SqlStore;
use reqwest::{Client, Method};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};
use support::{TestClock, serve};

/// The fixed clock every group is created at.
const NOW_MS: u64 = 1_766_000_000_000;
/// The mock perp instruments the DEMO registry lists.
const BTC: &str = "mock:perp:BTCUSD";
/// The second mock perp instrument.
const ETH: &str = "mock:perp:ETHUSD";
/// The third mock perp instrument.
const SOL: &str = "mock:perp:SOLUSD";
/// The crypto-majors preset's fixed members.
const MAJORS: [&str; 3] = [
    "binance:spot:BTCUSDT",
    "binance:spot:ETHUSDT",
    "binance:spot:SOLUSDT",
];
/// The crate's presets in declaration order.
const PRESETS: [&str; 7] = [
    "crypto-majors",
    "crypto-top-n",
    "sp500",
    "us-equities",
    "tw-equities",
    "perps",
    "treasury-rates",
];

/// Builds a mock perp listing of `id`.
fn listing(id: &str) -> Listing {
    let symbol = id.rsplit(':').next().unwrap();
    Listing::from_contract(json!({
        "instrument_id": id,
        "key": {"canonical_base": symbol.trim_end_matches("USD")},
        "display_symbol": symbol,
        "status": "TRADING",
        "asset_class": "CRYPTO",
    }))
    .unwrap()
}

/// Serves the DEMO venue with the instrument-group API on `store` at the
/// fixed clock with pinned group IDs; returns the base URL.
async fn start(store: Arc<SqlStore>) -> String {
    let clock = TestClock::at(NOW_MS);
    let venue = Arc::new(DemoVenue::new(clock.clone(), demo::STREAM_INTERVAL));
    let directory = Arc::new(StaticDirectory::new(vec![
        listing(BTC),
        listing(ETH),
        listing(SOL),
    ]));
    let numbers = Arc::new(AtomicU64::new(1));
    let groups = Groups::with_ids(
        store,
        clock.clone(),
        directory,
        None,
        None,
        Arc::new(move || format!("ug_{:016}", numbers.fetch_add(1, Ordering::SeqCst))),
    );
    let options = V1Options {
        venues: vec![joseph_contracts::Venue::Mock],
        auth: AuthPolicy {
            authenticator: Arc::new(
                StaticTokens::parse("alpha:tenant-01:user-01,beta:tenant-02:user-02").unwrap(),
            ),
            required: false,
        },
        groups: Some(Arc::new(groups)),
        ..V1Options::default()
    };
    let market = Market::new(venue, clock.clone());
    let (app, _) = app_with(market, clock, PathBuf::new(), true, options);
    let (addr, _) = serve(app).await;
    format!("http://{addr}")
}

/// Connects to the served app.
fn client() -> Client {
    Client::new()
}

/// Sends `method path` with the optional token and JSON body.
async fn send(
    base: &str,
    method: Method,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let mut request = client().request(method, format!("{base}{path}"));
    if let Some(token) = token {
        request = request.bearer_auth(token);
    }
    if let Some(body) = body {
        request = request.json(&body);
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

/// Creates a user group and checks the 201.
async fn create(base: &str, token: &str, body: Value) -> Value {
    let (status, created) = send(
        base,
        Method::POST,
        "/v1/instrument-groups",
        Some(token),
        Some(body),
    )
    .await;
    assert_eq!(status, 201, "{created}");
    created
}

/// Lists the presets and the caller's groups; the catalogue shape.
#[tokio::test]
async fn catalogue_lists_the_presets_and_the_callers_groups() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let (status, listed) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups",
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    let ids: Vec<&str> = listed["presets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|preset| preset["group_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, PRESETS);
    assert_eq!(listed["user_groups"], json!([]));
    assert!(listed["as_of_ms"].is_number());
}

/// Resolves a static preset and the perp filter through the resolver.
#[tokio::test]
async fn resolve_runs_the_real_resolver_over_the_mock_venue() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let (status, majors) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups/crypto-majors/instruments",
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(majors["group_id"], json!("crypto-majors"));
    assert_eq!(majors["members"], json!(MAJORS));
    assert_eq!(majors["rule"]["kind"], json!("static_ids"));
    assert_eq!(majors["resolved_at_ms"], json!(NOW_MS as i64));
    let (_, perps) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups/perps/instruments",
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(perps["members"], json!([BTC, ETH, SOL]));
}

/// The DEMO app builds no CoinGecko or licensed source: the dynamic
/// presets answer 422 `MISSING_DATA`.
#[tokio::test]
async fn resolve_without_runtime_data_is_missing_data() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    for group_id in ["crypto-top-n", "sp500"] {
        let (status, body) = send(
            &base,
            Method::GET,
            &format!("/v1/instrument-groups/{group_id}/instruments"),
            Some("alpha"),
            None,
        )
        .await;
        assert_eq!(status, 422, "{group_id}: {body}");
        assert_eq!(body["code"], json!("MISSING_DATA"), "{group_id}");
    }
}

/// The `top_n` query parameter is bounded to 1 through 1000.
#[tokio::test]
async fn top_n_query_bounds() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    for query in ["top_n=0", "top_n=1001"] {
        let (status, body) = send(
            &base,
            Method::GET,
            &format!("/v1/instrument-groups/crypto-majors/instruments?{query}"),
            Some("alpha"),
            None,
        )
        .await;
        assert_eq!(status, 422, "{query}: {body}");
        assert_eq!(body["code"], json!("VALIDATION_FAILED"), "{query}");
    }
}

/// An unknown id answers 404 with its name.
#[tokio::test]
async fn unknown_group_is_not_found() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let (status, body) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups/no-such-group/instruments",
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        body["message"],
        json!("unknown instrument group no-such-group")
    );
}

/// A group is created, read, changed and deleted; a stale revision
/// answers 409 `CONFLICT`.
#[tokio::test]
async fn lifecycle_is_revision_safe() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let created = create(
        &base,
        "alpha",
        json!({"name": "  My group  ", "instrument_ids": [BTC]}),
    )
    .await;
    assert_eq!(created["name"], json!("My group"));
    assert_eq!(created["description"], json!(""));
    assert_eq!(created["revision"], json!(1));
    let group_id = created["group_id"].as_str().unwrap();
    assert!(group_id.starts_with("ug_"));
    assert_eq!(group_id.len(), 19);
    let (status, read) = send(
        &base,
        Method::GET,
        &format!("/v1/instrument-groups/{group_id}"),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(read, created);
    let (status, body) = send(
        &base,
        Method::PUT,
        &format!("/v1/instrument-groups/{group_id}"),
        Some("alpha"),
        Some(json!({"name": "Renamed", "revision": 7})),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        body["message"],
        json!(format!(
            "instrument group {group_id} is at revision 1, not 7"
        ))
    );
    let (_, renamed) = send(
        &base,
        Method::PUT,
        &format!("/v1/instrument-groups/{group_id}"),
        Some("alpha"),
        Some(json!({"name": "Renamed", "instrument_ids": [BTC, ETH], "revision": 1})),
    )
    .await;
    assert_eq!(renamed["revision"], json!(2));
    assert_eq!(renamed["instrument_ids"], json!([BTC, ETH]));
    let (status, _) = send(
        &base,
        Method::POST,
        "/v1/instrument-groups",
        Some("alpha"),
        Some(json!({"name": "L", "instrument_ids": [BTC], "x": 1})),
    )
    .await;
    assert_eq!(status, 422);
    let (status, _) = send(
        &base,
        Method::DELETE,
        &format!("/v1/instrument-groups/{group_id}"),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 204);
    let (status, body) = send(
        &base,
        Method::GET,
        &format!("/v1/instrument-groups/{group_id}"),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(
        body["message"],
        json!(format!("unknown instrument group {group_id}"))
    );
}

/// An explicit group and a preset mirror resolve on demand; an unknown
/// mirrored preset answers 404 at resolution.
#[tokio::test]
async fn user_group_resolves_through_the_api() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let explicit = create(
        &base,
        "alpha",
        json!({"name": "Explicit", "instrument_ids": [BTC, SOL]}),
    )
    .await;
    let (_, resolved) = send(
        &base,
        Method::GET,
        &format!(
            "/v1/instrument-groups/{}/instruments",
            explicit["group_id"].as_str().unwrap()
        ),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(resolved["members"], json!([BTC, SOL]));
    let mirror = create(
        &base,
        "alpha",
        json!({"name": "Mirror", "preset_id": "crypto-majors"}),
    )
    .await;
    let (_, mirrored) = send(
        &base,
        Method::GET,
        &format!(
            "/v1/instrument-groups/{}/instruments",
            mirror["group_id"].as_str().unwrap()
        ),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(mirrored["members"], json!(MAJORS));
    let odd = create(
        &base,
        "alpha",
        json!({"name": "Odd", "preset_id": "no-such-preset"}),
    )
    .await;
    let (status, body) = send(
        &base,
        Method::GET,
        &format!(
            "/v1/instrument-groups/{}/instruments",
            odd["group_id"].as_str().unwrap()
        ),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    assert_eq!(body["message"], json!("unknown preset no-such-preset"));
}

/// Another tenant neither lists nor reaches a group; no token is 401.
#[tokio::test]
async fn groups_belong_to_their_tenant_and_user() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let group_id = create(
        &base,
        "alpha",
        json!({"name": "Mine", "instrument_ids": [BTC]}),
    )
    .await["group_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let (_, other) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups",
        Some("beta"),
        None,
    )
    .await;
    assert_eq!(other["user_groups"], json!([]));
    for (method, body) in [
        (Method::GET, None),
        (Method::PUT, Some(json!({"name": "X"}))),
        (Method::DELETE, None),
    ] {
        let label = method.to_string();
        let (status, _) = send(
            &base,
            method,
            &format!("/v1/instrument-groups/{group_id}"),
            Some("beta"),
            body,
        )
        .await;
        assert_eq!(status, 404, "{label}");
    }
    let (status, _) = send(
        &base,
        Method::GET,
        &format!("/v1/instrument-groups/{group_id}/instruments"),
        Some("beta"),
        None,
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = send(&base, Method::GET, "/v1/instrument-groups", None, None).await;
    assert_eq!(status, 401);
}

/// The 51st group of one user is refused with 409.
#[tokio::test]
async fn each_user_keeps_at_most_fifty_groups() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    for index in 0..50 {
        create(
            &base,
            "alpha",
            json!({"name": format!("G{index}"), "instrument_ids": [BTC]}),
        )
        .await;
    }
    let (status, body) = send(
        &base,
        Method::POST,
        "/v1/instrument-groups",
        Some("alpha"),
        Some(json!({"name": "one more", "instrument_ids": [BTC]})),
    )
    .await;
    assert_eq!(status, 409);
    assert_eq!(
        body["message"],
        json!("a user keeps at most 50 instrument groups")
    );
    let (_, listed) = send(
        &base,
        Method::GET,
        "/v1/instrument-groups",
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(listed["user_groups"].as_array().unwrap().len(), 50);
}

/// Each broken rule answers 422 with its message.
#[tokio::test]
async fn refusals_name_the_broken_rule() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store).await;
    let cases = [
        (
            json!({"name": "   ", "instrument_ids": [BTC]}),
            "name must have 1 to 64 characters",
        ),
        (
            json!({"name": "x".repeat(65), "instrument_ids": [BTC]}),
            "name must have 1 to 64 characters",
        ),
        (
            json!({"name": "L", "description": "d".repeat(201), "instrument_ids": [BTC]}),
            "description must have at most 200 characters",
        ),
        (
            json!({"name": "L"}),
            "a group needs a preset_id or instrument_ids",
        ),
        (
            json!({"name": "L", "preset_id": "perps", "instrument_ids": [BTC]}),
            "a group takes a preset_id or instrument_ids, not both",
        ),
        (
            json!({"name": "L", "instrument_ids": ["BTCUSDT"]}),
            "instrument_ids[0] is not an instrument id such as binance:perp:BTCUSDT",
        ),
        (
            json!({"name": "L", "instrument_ids": [BTC, BTC]}),
            // The duplicate refusal names the repeated id (BTC itself).
            "mock:perp:BTCUSD is listed twice",
        ),
        (
            json!({"name": "L", "instrument_ids": (0..1001).map(|i| format!("binance:perp:C{i}USDT")).collect::<Vec<_>>()}),
            "a group holds at most 1000 instruments",
        ),
    ];
    for (body, message) in cases {
        let (status, refusal) = send(
            &base,
            Method::POST,
            "/v1/instrument-groups",
            Some("alpha"),
            Some(body),
        )
        .await;
        assert_eq!(status, 422, "{message}");
        assert_eq!(refusal["code"], json!("VALIDATION_FAILED"), "{message}");
        assert_eq!(refusal["message"], json!(message), "{message}");
    }
}

/// One app's groups are the next app's: rows live in the database.
#[tokio::test]
async fn user_groups_survive_a_service_restart() {
    let store = Arc::new(SqlStore::connect("sqlite://").await.unwrap());
    store.migrate().await.unwrap();
    let base = start(store.clone()).await;
    let created = create(
        &base,
        "alpha",
        json!({"name": "Durable", "instrument_ids": [BTC]}),
    )
    .await;
    // A second application over the same database sees the row.
    let base2 = start(store).await;
    let (_, listed) = send(
        &base2,
        Method::GET,
        "/v1/instrument-groups",
        Some("alpha"),
        None,
    )
    .await;
    let ids: Vec<&str> = listed["user_groups"]
        .as_array()
        .unwrap()
        .iter()
        .map(|group| group["group_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [created["group_id"].as_str().unwrap()]);
    assert_eq!(listed["user_groups"][0]["name"], json!("Durable"));
    let (_, read) = send(
        &base2,
        Method::GET,
        &format!(
            "/v1/instrument-groups/{}",
            created["group_id"].as_str().unwrap()
        ),
        Some("alpha"),
        None,
    )
    .await;
    assert_eq!(read, created);
}
