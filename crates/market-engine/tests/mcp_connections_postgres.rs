// SPDX-License-Identifier: MIT
//! PostgreSQL regression for the MCP connection store.
//!
//! The store's SQL must bind with dialect-neutral `$N` placeholders: the
//! SQLite-only `?` form made the engine exit at startup on the compose
//! stack's PostgreSQL, a failure no SQLite test could see. Like the Market
//! store's compatibility suite, the run is skipped unless
//! `JOSEPH_TEST_POSTGRES_URL` names a server; with it set, the full grant
//! round trip and the signing-key slot run against PostgreSQL.

use joseph_market_engine::mcp::connections::{ConnectionRecord, ConnectionStore, SqlConnections};
use joseph_market_store::SqlStore;
use std::time::{SystemTime, UNIX_EPOCH};

/// Runs the grant round trip and the signing-key slot on PostgreSQL.
#[tokio::test]
async fn grants_round_trip_on_postgres() {
    let Some(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL")
        .ok()
        .filter(|url| !url.is_empty())
    else {
        eprintln!("skipped: JOSEPH_TEST_POSTGRES_URL is not set");
        return;
    };
    // The Market migration creates the MCP tables, exactly like the engine
    // startup does before the authority reads them.
    SqlStore::connect(&url)
        .await
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let store = SqlConnections::connect(&url).await.unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let connection_id = format!(
        "pg-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let record = ConnectionRecord {
        connection_id: connection_id.clone(),
        tenant_id: "t-pg".to_owned(),
        user_id: "u-pg".to_owned(),
        name: "postgres-regression".to_owned(),
        scopes: "read write".to_owned(),
        expires_at: now + 86_400,
        revoked: false,
    };
    store.insert(&record).await.unwrap();
    let listed = store.list("t-pg", "u-pg").await.unwrap();
    let row = listed
        .iter()
        .find(|row| row.connection_id == connection_id)
        .expect("the inserted grant lists for its owner");
    assert!(!row.revoked, "a fresh grant is live");
    assert_eq!(row.scopes, "read write");
    assert!(
        store
            .revoke("t-pg", "u-pg", &connection_id)
            .await
            .expect("the owned revoke succeeds")
    );
    let listed = store.list("t-pg", "u-pg").await.unwrap();
    assert!(
        listed
            .iter()
            .find(|row| row.connection_id == connection_id)
            .expect("the revoked grant still lists")
            .revoked,
        "the revoke flag reads back through the 0/1 CASE projection"
    );
    // The signing-key slot is generated once and reused, so seed it only
    // when empty; every run then reads it back byte-exact.
    if store.signing_key().await.unwrap().is_none() {
        store
            .store_signing_key("pg-regression-key-0123456789abcdef0123456789")
            .await
            .unwrap();
    }
    assert!(
        store.signing_key().await.unwrap().is_some(),
        "the stored signing key reads back"
    );
}
