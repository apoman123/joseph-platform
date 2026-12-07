-- SPDX-License-Identifier: MIT
-- Market database, version 1 (baseline): the schema the Python and Rust
-- Market services created before versioned migrations. Every statement is
-- guarded with IF NOT EXISTS, so a database without a version table is
-- adopted (stamped) rather than recreated. An applied migration never
-- changes; see docs/DATABASE_MIGRATIONS.md.

-- Python joseph.platform.db
CREATE TABLE IF NOT EXISTS inbox (
	consumer VARCHAR(100) NOT NULL,
	idempotency_key VARCHAR(200) NOT NULL,
	processed_at_ms BIGINT NOT NULL,
	PRIMARY KEY (consumer, idempotency_key)
);

CREATE TABLE IF NOT EXISTS outbox (
	seq INTEGER NOT NULL,
	event_id VARCHAR(64) NOT NULL,
	aggregate_id VARCHAR(200) NOT NULL,
	event_key VARCHAR(200) NOT NULL,
	event_type VARCHAR(100) NOT NULL,
	schema_version INTEGER NOT NULL,
	payload TEXT NOT NULL,
	ts_ms BIGINT NOT NULL,
	correlation_id VARCHAR(64),
	state VARCHAR(16) NOT NULL,
	attempts INTEGER NOT NULL,
	last_error VARCHAR(500),
	PRIMARY KEY (seq),
	CONSTRAINT uq_outbox_key UNIQUE (aggregate_id, event_key),
	UNIQUE (event_id)
);

-- Python joseph.mcp.auth
CREATE TABLE IF NOT EXISTS mcp_connections (
	connection_id VARCHAR(36) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	name VARCHAR(120) NOT NULL,
	scopes VARCHAR(64) NOT NULL,
	expires_at BIGINT NOT NULL,
	revoked BOOLEAN NOT NULL,
	PRIMARY KEY (connection_id)
);

CREATE TABLE IF NOT EXISTS mcp_resource_keys (
	name VARCHAR(64) NOT NULL,
	value TEXT NOT NULL,
	PRIMARY KEY (name)
);

-- Python joseph.scripts.repository
CREATE TABLE IF NOT EXISTS python_script_heads (
	tenant_id VARCHAR(128) NOT NULL,
	script_id VARCHAR(64) NOT NULL,
	version INTEGER NOT NULL,
	PRIMARY KEY (tenant_id, script_id)
);

CREATE TABLE IF NOT EXISTS python_script_versions (
	tenant_id VARCHAR(128) NOT NULL,
	script_id VARCHAR(64) NOT NULL,
	version INTEGER NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, script_id, version)
);

-- Python joseph.scripts.jobs
CREATE TABLE IF NOT EXISTS python_script_jobs (
	tenant_id VARCHAR(128) NOT NULL,
	job_id VARCHAR(64) NOT NULL,
	kind VARCHAR(16) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, job_id)
);

-- Python joseph.scripts.activations
CREATE TABLE IF NOT EXISTS strategy_activations (
	tenant_id VARCHAR(128) NOT NULL,
	activation_id VARCHAR(64) NOT NULL,
	state VARCHAR(16) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, activation_id)
);

-- Python joseph.market_data.adapters.bar_archive_sql
CREATE TABLE IF NOT EXISTS sparse_bar_coverage (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	from_ms BIGINT NOT NULL,
	to_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, provider, from_ms)
);

CREATE TABLE IF NOT EXISTS sparse_bars (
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
);

-- Python joseph.market_data.adapters.trade_archive_sql
CREATE TABLE IF NOT EXISTS trade_coverage (
	instrument_id VARCHAR(96) NOT NULL,
	from_ms BIGINT NOT NULL,
	to_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, from_ms)
);

CREATE TABLE IF NOT EXISTS trade_minutes (
	instrument_id VARCHAR(96) NOT NULL,
	start_ms BIGINT NOT NULL,
	base_volume VARCHAR(48) NOT NULL,
	taker_buy_base_volume VARCHAR(48),
	PRIMARY KEY (instrument_id, start_ms)
);

CREATE TABLE IF NOT EXISTS trade_seconds (
	instrument_id VARCHAR(96) NOT NULL,
	start_ms BIGINT NOT NULL,
	open VARCHAR(48) NOT NULL,
	high VARCHAR(48) NOT NULL,
	low VARCHAR(48) NOT NULL,
	close VARCHAR(48) NOT NULL,
	base_volume VARCHAR(48) NOT NULL,
	quote_turnover VARCHAR(48),
	taker_buy_base_volume VARCHAR(48),
	trade_count INTEGER,
	event_ts_ms BIGINT,
	source VARCHAR(64) NOT NULL,
	received_at_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, start_ms)
);

-- Python joseph.signals.adapters.sql
CREATE TABLE IF NOT EXISTS signals (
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
);

CREATE INDEX IF NOT EXISTS ix_signals_tenant_close ON signals (tenant_id, bar_close_ms);

-- Python joseph.alerts.adapters.sql
CREATE TABLE IF NOT EXISTS alert_outbox (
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
);

CREATE INDEX IF NOT EXISTS ix_alert_outbox_due ON alert_outbox (status, next_attempt_ms);

CREATE TABLE IF NOT EXISTS alert_subscriptions (
	subscription_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (subscription_id)
);

CREATE INDEX IF NOT EXISTS ix_alert_subscriptions_tenant_id ON alert_subscriptions (tenant_id);

-- Rust joseph-market-store: candle cache
CREATE TABLE IF NOT EXISTS candle_cache (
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
);

-- Speeds up pruning across every cached series.
CREATE INDEX IF NOT EXISTS ix_candle_cache_start ON candle_cache (start_ms);

-- Rust joseph-market-store: candle cache coverage
CREATE TABLE IF NOT EXISTS candle_cache_coverage (
	instrument_id VARCHAR(96) NOT NULL,
	provider VARCHAR(32) NOT NULL,
	timeframe VARCHAR(8) NOT NULL,
	price_adjustment VARCHAR(8) NOT NULL,
	basis_epoch_ms BIGINT NOT NULL,
	from_ms BIGINT NOT NULL,
	to_ms BIGINT NOT NULL,
	PRIMARY KEY (instrument_id, provider, timeframe, price_adjustment, basis_epoch_ms, from_ms)
);

-- Rust joseph-market-store: instrument catalog
CREATE TABLE IF NOT EXISTS instrument_catalog (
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
);

CREATE INDEX IF NOT EXISTS ix_instrument_catalog_venue ON instrument_catalog (venue, market_type);
