// SPDX-License-Identifier: MIT
//! Table definitions shared with the Python Market service, plus the tables
//! only the Rust service owns.
//!
//! The Python-owned statements reproduce what SQLAlchemy `create_all` emits
//! for SQLite and PostgreSQL apart from whitespace (both dialects print the
//! same DDL for these tables), so a database created by either service has
//! the same columns, keys and indexes. Each
//! statement is guarded with `IF NOT EXISTS`, like `create_all`'s existence
//! check, so migrating a database the other service created is a no-op.

/// `sparse_bars` from `joseph.market_data.adapters.bar_archive_sql`.
const SPARSE_BARS: &str = "CREATE TABLE IF NOT EXISTS sparse_bars (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	start_ms BIGINT NOT NULL,
	open VARCHAR(48) NOT NULL,
	high VARCHAR(48) NOT NULL,
	low VARCHAR(48) NOT NULL,
	close VARCHAR(48) NOT NULL,
	base_volume VARCHAR(48) NOT NULL,
	quote_turnover VARCHAR(48),
	taker_buy_base_volume VARCHAR(48),
	taker_buy_method VARCHAR(16),
	trade_count INTEGER,
	event_ts_ms BIGINT,
	source VARCHAR(64) NOT NULL,
	received_at_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, provider, start_ms)
)";

/// `sparse_bar_coverage` from `joseph.market_data.adapters.bar_archive_sql`.
const SPARSE_COVERAGE: &str = "CREATE TABLE IF NOT EXISTS sparse_bar_coverage (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	from_ms BIGINT NOT NULL,
	to_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, provider, from_ms)
)";

/// `alert_outbox` from `joseph.alerts.adapters.sql`.
const ALERT_OUTBOX: &str = "CREATE TABLE IF NOT EXISTS alert_outbox (
	delivery_id VARCHAR(64) NOT NULL,
	idempotency_key VARCHAR(512) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	channel VARCHAR(16) NOT NULL,
	target VARCHAR(512) NOT NULL,
	payload_json TEXT NOT NULL,
	status VARCHAR(16) NOT NULL,
	attempts INTEGER NOT NULL,
	next_attempt_ms BIGINT NOT NULL,
	last_error TEXT,
	created_at_ms BIGINT NOT NULL,
	delivered_at_ms BIGINT,
	PRIMARY KEY (delivery_id),
	UNIQUE (idempotency_key)
)";

/// Due-delivery index of `alert_outbox`.
const ALERT_OUTBOX_DUE: &str =
    "CREATE INDEX IF NOT EXISTS ix_alert_outbox_due ON alert_outbox (status, next_attempt_ms)";

/// `alert_subscriptions` from `joseph.alerts.adapters.sql`. The Rust service
/// only creates it, so the Python service finds the alerts schema complete.
const ALERT_SUBSCRIPTIONS: &str = "CREATE TABLE IF NOT EXISTS alert_subscriptions (
	subscription_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (subscription_id)
)";

/// Tenant index of `alert_subscriptions`.
const ALERT_SUBSCRIPTIONS_TENANT: &str = "CREATE INDEX IF NOT EXISTS ix_alert_subscriptions_tenant_id ON alert_subscriptions (tenant_id)";

/// `signals` from `joseph.signals.adapters.sql`.
const SIGNALS: &str = "CREATE TABLE IF NOT EXISTS signals (
	signal_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	dedupe_key VARCHAR(512) NOT NULL,
	strategy_id VARCHAR(64) NOT NULL,
	strategy_version_id VARCHAR(80) NOT NULL,
	instrument_id VARCHAR(96) NOT NULL,
	kind VARCHAR(32) NOT NULL,
	bar_close_ms BIGINT NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (signal_id),
	CONSTRAINT uq_signals_dedupe UNIQUE (tenant_id, dedupe_key)
)";

/// Tenant and close-time index of `signals`.
const SIGNALS_TENANT_CLOSE: &str =
    "CREATE INDEX IF NOT EXISTS ix_signals_tenant_close ON signals (tenant_id, bar_close_ms)";

/// `strategy_activations` from `joseph.scripts.activations`.
const STRATEGY_ACTIVATIONS: &str = "CREATE TABLE IF NOT EXISTS strategy_activations (
	tenant_id VARCHAR(128) NOT NULL,
	activation_id VARCHAR(64) NOT NULL,
	state VARCHAR(16) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, activation_id)
)";

/// `python_script_jobs` from `joseph.scripts.jobs`.
const PYTHON_SCRIPT_JOBS: &str = "CREATE TABLE IF NOT EXISTS python_script_jobs (
	tenant_id VARCHAR(128) NOT NULL,
	job_id VARCHAR(64) NOT NULL,
	kind VARCHAR(16) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, job_id)
)";

/// `python_script_versions` from `joseph.scripts.repository`.
const PYTHON_SCRIPT_VERSIONS: &str = "CREATE TABLE IF NOT EXISTS python_script_versions (
	tenant_id VARCHAR(128) NOT NULL,
	script_id VARCHAR(64) NOT NULL,
	version INTEGER NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, script_id, version)
)";

/// `python_script_heads` from `joseph.scripts.repository`.
const PYTHON_SCRIPT_HEADS: &str = "CREATE TABLE IF NOT EXISTS python_script_heads (
	tenant_id VARCHAR(128) NOT NULL,
	script_id VARCHAR(64) NOT NULL,
	version INTEGER NOT NULL,
	PRIMARY KEY (tenant_id, script_id)
)";

/// Rust-owned candle cache. `basis_epoch_ms` is 0 for an unversioned basis.
/// Decimals are exact strings that keep the venue's scale.
const CANDLE_CACHE: &str = "CREATE TABLE IF NOT EXISTS candle_cache (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	timeframe VARCHAR(8) NOT NULL,
	price_adjustment VARCHAR(8) NOT NULL,
	basis_epoch_ms BIGINT NOT NULL,
	start_ms BIGINT NOT NULL,
	end_ms BIGINT NOT NULL,
	open VARCHAR(48) NOT NULL,
	high VARCHAR(48) NOT NULL,
	low VARCHAR(48) NOT NULL,
	close VARCHAR(48) NOT NULL,
	base_volume VARCHAR(48) NOT NULL,
	quote_turnover VARCHAR(48),
	trade_count BIGINT,
	taker_buy_base_volume VARCHAR(48),
	taker_buy_method VARCHAR(16),
	is_final BIGINT NOT NULL,
	revision BIGINT NOT NULL,
	source VARCHAR(64) NOT NULL,
	feed_state VARCHAR(16) NOT NULL,
	received_at_ms BIGINT NOT NULL,
	event_ts_ms BIGINT,
	PRIMARY KEY (instrument_id, provider, timeframe, price_adjustment, basis_epoch_ms, start_ms)
)";

/// Rust-owned coverage of the candle cache: spans whose closed bars were all
/// delivered and stored.
const CANDLE_CACHE_COVERAGE: &str = "CREATE TABLE IF NOT EXISTS candle_cache_coverage (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	timeframe VARCHAR(8) NOT NULL,
	price_adjustment VARCHAR(8) NOT NULL,
	basis_epoch_ms BIGINT NOT NULL,
	from_ms BIGINT NOT NULL,
	to_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, provider, timeframe, price_adjustment, basis_epoch_ms, from_ms)
)";

/// Rust-owned instrument catalog cache holding contract `Instrument` bodies.
const INSTRUMENT_CATALOG: &str = "CREATE TABLE IF NOT EXISTS instrument_catalog (
	instrument_id VARCHAR(96) NOT NULL,
	venue VARCHAR(16) NOT NULL,
	market_type VARCHAR(16) NOT NULL,
	canonical_base VARCHAR(64) NOT NULL,
	display_symbol VARCHAR(128) NOT NULL,
	name TEXT,
	local_name TEXT,
	status VARCHAR(16) NOT NULL,
	as_of_ms BIGINT NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (instrument_id)
)";

/// Venue lookup index of `instrument_catalog`.
const INSTRUMENT_CATALOG_VENUE: &str = "CREATE INDEX IF NOT EXISTS ix_instrument_catalog_venue ON instrument_catalog (venue, market_type)";

/// Every statement `SqlStore::migrate` runs, in dependency order.
pub(crate) const STATEMENTS: [&str; 17] = [
    SPARSE_BARS,
    SPARSE_COVERAGE,
    ALERT_OUTBOX,
    ALERT_OUTBOX_DUE,
    ALERT_SUBSCRIPTIONS,
    ALERT_SUBSCRIPTIONS_TENANT,
    SIGNALS,
    SIGNALS_TENANT_CLOSE,
    STRATEGY_ACTIVATIONS,
    PYTHON_SCRIPT_JOBS,
    PYTHON_SCRIPT_VERSIONS,
    PYTHON_SCRIPT_HEADS,
    CANDLE_CACHE,
    CANDLE_CACHE_COVERAGE,
    INSTRUMENT_CATALOG,
    INSTRUMENT_CATALOG_VENUE,
    // Speeds up pruning across every cached series.
    "CREATE INDEX IF NOT EXISTS ix_candle_cache_start ON candle_cache (start_ms)",
];
