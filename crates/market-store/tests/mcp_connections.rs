// SPDX-License-Identifier: MIT
//! Store-level vectors of the MCP connection grants: the Python
//! `joseph/mcp/auth.py` issuance, listing, revocation and signing-key
//! semantics, against a migrated SQLite file database, the in-memory
//! mirror and — with `JOSEPH_TEST_POSTGRES_URL` — PostgreSQL, where the
//! dialect-neutral `$N` placeholders must bind exactly as on SQLite.

use joseph_market_store::{
    ConnectionRecord, ConnectionStore, MemoryConnections, SqlConnections, SqlStore,
};
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

/// Counter that keeps the SQLite file names of parallel tests unique.
static FILES: AtomicU64 = AtomicU64::new(0);

/// Returns the current UTC epoch seconds, the Python expiry base.
fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// Returns a grant row of `tenant_id`/`user_id` with the Python
/// space-separated scope text and the default one-day lifetime.
fn record(connection_id: &str, tenant_id: &str, user_id: &str, scopes: &str) -> ConnectionRecord {
    ConnectionRecord {
        connection_id: connection_id.to_owned(),
        tenant_id: tenant_id.to_owned(),
        user_id: user_id.to_owned(),
        name: "Test agent".to_owned(),
        scopes: scopes.to_owned(),
        expires_at: now_secs() + 86_400,
        revoked: false,
    }
}

/// Returns a migrated SQLite file database and its temporary path, in the
/// three-slash SQLAlchemy form that keeps the absolute temp path absolute
/// on every platform.
async fn migrated_sqlite() -> (SqlConnections, PathBuf) {
    let path = std::env::temp_dir().join(format!(
        "joseph-mcp-store-{}-{}.db",
        std::process::id(),
        FILES.fetch_add(1, Ordering::SeqCst)
    ));
    let url = format!(
        "sqlite:///{}",
        path.display().to_string().replace('\\', "/")
    );
    // The Market migration creates the MCP tables, exactly like the engine
    // startup does before the authority reads them.
    SqlStore::connect(&url)
        .await
        .unwrap()
        .migrate()
        .await
        .unwrap();
    (SqlConnections::connect(&url).await.unwrap(), path)
}

/// Removes the temporary database and its sidecar files.
fn cleanup(path: PathBuf) {
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_file(format!("{}-wal", path.display()));
    let _ = std::fs::remove_file(format!("{}-shm", path.display()));
}

/// Checks the owned listing, the tenant-private visibility, the ownership
/// filter of the revocation and the signing-key slot on SQLite, the Python
/// `Authority` semantics row by row.
#[tokio::test]
async fn grants_round_trip_on_sqlite() {
    let (store, path) = migrated_sqlite().await;
    let row = record("conn-1", "t1", "u1", "read write trade");
    store.insert(&row).await.unwrap();
    // The Python `list` returns every owned row with the stored scope
    // text; a fresh grant is live.
    let listed = store.list("t1", "u1").await.unwrap();
    assert_eq!(listed, vec![row.clone()]);
    // Another tenant or user never sees the grant, as the Python
    // `select` filters by both identifiers.
    assert!(store.list("t2", "u1").await.unwrap().is_empty());
    assert!(store.list("t1", "u2").await.unwrap().is_empty());
    // A foreign revoke changes nothing: the Python UPDATE's ownership
    // filter leaves the row untouched.
    assert!(
        !store
            .revoke("t2", "u1", "conn-1")
            .await
            .expect("the foreign revoke executes")
    );
    assert!(!store.list("t1", "u1").await.unwrap()[0].revoked);
    // The owner revokes; the flag reads back through the 0/1 CASE
    // projection, the revoked row still lists, and revoking twice still
    // matches the owned row like the Python `rowcount`.
    assert!(store.revoke("t1", "u1", "conn-1").await.unwrap());
    assert!(store.list("t1", "u1").await.unwrap()[0].revoked);
    assert!(store.revoke("t1", "u1", "conn-1").await.unwrap());
    // An absent connection never revokes.
    assert!(!store.revoke("t1", "u1", "absent").await.unwrap());
    // The signing key is generated once and reused byte-exact.
    assert!(store.signing_key().await.unwrap().is_none());
    store
        .store_signing_key("sqlite-key-0123456789abcdef0123456789")
        .await
        .unwrap();
    assert_eq!(
        store.signing_key().await.unwrap().as_deref(),
        Some("sqlite-key-0123456789abcdef0123456789")
    );
    cleanup(path);
}

/// Checks the in-memory mirror of the same semantics for engines without
/// a database.
#[tokio::test]
async fn memory_store_mirrors_python_semantics() {
    let store = MemoryConnections::default();
    store
        .insert(&record("conn-1", "t1", "u1", "read"))
        .await
        .unwrap();
    store
        .insert(&record("conn-2", "t2", "u1", "read write"))
        .await
        .unwrap();
    let listed = store.list("t1", "u1").await.unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].connection_id, "conn-1");
    assert!(
        !store.revoke("t2", "u2", "conn-1").await.unwrap(),
        "a foreign owner never revokes"
    );
    assert!(store.revoke("t1", "u1", "conn-1").await.unwrap());
    assert!(store.list("t1", "u1").await.unwrap()[0].revoked);
    // The signing-key slot holds one value for the whole database.
    assert!(store.signing_key().await.unwrap().is_none());
    store
        .store_signing_key("memory-key-0123456789abcdef0123456789")
        .await
        .unwrap();
    assert_eq!(
        store.signing_key().await.unwrap().as_deref(),
        Some("memory-key-0123456789abcdef0123456789")
    );
}

/// Runs the grant round trip on PostgreSQL, where the `$N` placeholders
/// must bind exactly as on SQLite; skipped without a server URL, like the
/// engine's compatibility suite.
#[tokio::test]
async fn grants_round_trip_on_postgres() {
    let Some(url) = std::env::var("JOSEPH_TEST_POSTGRES_URL")
        .ok()
        .filter(|url| !url.is_empty())
    else {
        eprintln!("skipped: JOSEPH_TEST_POSTGRES_URL is not set");
        return;
    };
    SqlStore::connect(&url)
        .await
        .unwrap()
        .migrate()
        .await
        .unwrap();
    let store = SqlConnections::connect(&url).await.unwrap();
    let connection_id = format!(
        "store-pg-{}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let row = record(&connection_id, "t-pg", "u-pg", "read write");
    store.insert(&row).await.unwrap();
    let listed = store.list("t-pg", "u-pg").await.unwrap();
    assert!(
        listed
            .iter()
            .any(|listed| listed.connection_id == connection_id && !listed.revoked),
        "the inserted grant lists live for its owner"
    );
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
            .find(|listed| listed.connection_id == connection_id)
            .expect("the revoked grant still lists")
            .revoked,
        "the revoke flag reads back through the 0/1 CASE projection"
    );
    // The signing-key slot is generated once and reused, so seed it only
    // when empty; every run then reads it back byte-exact.
    if store.signing_key().await.unwrap().is_none() {
        store
            .store_signing_key("store-pg-key-0123456789abcdef0123456789")
            .await
            .unwrap();
    }
    assert!(
        store.signing_key().await.unwrap().is_some(),
        "the stored signing key reads back"
    );
}
