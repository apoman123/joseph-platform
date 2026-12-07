-- SPDX-License-Identifier: MIT
-- Execution database, version 1 (baseline): the schema the Python and Rust
-- Execution services created before versioned migrations. Every statement is
-- guarded with IF NOT EXISTS, so a database without a version table is
-- adopted (stamped) rather than recreated. An applied migration never
-- changes; see docs/DATABASE_MIGRATIONS.md.

-- Python joseph_execution.adapters.persistence.schema
CREATE TABLE IF NOT EXISTS account_live_arming (
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	granted_at_ms BIGINT NOT NULL,
	expires_at_ms BIGINT NOT NULL,
	granted_by VARCHAR(160) NOT NULL,
	acknowledgement TEXT NOT NULL,
	scope_hash VARCHAR(80) NOT NULL,
	revoked_at_ms BIGINT,
	revoked_by VARCHAR(160),
	PRIMARY KEY (tenant_id, account_id)
);

CREATE TABLE IF NOT EXISTS accounts (
	account_id VARCHAR(128) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	venue VARCHAR(32) NOT NULL,
	label TEXT NOT NULL,
	status VARCHAR(32) NOT NULL,
	modes TEXT NOT NULL,
	currency VARCHAR(16) NOT NULL,
	created_at_ms BIGINT NOT NULL,
	starting_equity TEXT,
	is_paper BOOLEAN NOT NULL,
	credential_id VARCHAR(128),
	withdrawal_disabled BOOLEAN NOT NULL,
	PRIMARY KEY (account_id)
);

CREATE INDEX IF NOT EXISTS ix_accounts_tenant_id ON accounts (tenant_id);

CREATE TABLE IF NOT EXISTS audit_events (
	seq SERIAL NOT NULL,
	event_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128),
	actor VARCHAR(160) NOT NULL,
	action VARCHAR(96) NOT NULL,
	entity_type VARCHAR(64) NOT NULL,
	entity_id VARCHAR(160) NOT NULL,
	trace_id VARCHAR(96) NOT NULL,
	ts_ms BIGINT NOT NULL,
	payload TEXT NOT NULL,
	prev_hash VARCHAR(64) NOT NULL,
	hash VARCHAR(64) NOT NULL,
	PRIMARY KEY (seq),
	UNIQUE (event_id)
);

CREATE INDEX IF NOT EXISTS ix_audit_events_tenant_id ON audit_events (tenant_id);

CREATE TABLE IF NOT EXISTS credentials (
	credential_id VARCHAR(128) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	envelope TEXT NOT NULL,
	created_at_ms BIGINT NOT NULL,
	PRIMARY KEY (credential_id)
);

CREATE INDEX IF NOT EXISTS ix_credentials_account_id ON credentials (account_id);

CREATE TABLE IF NOT EXISTS deployments (
	deployment_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	strategy_version_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	mode VARCHAR(16) NOT NULL,
	state VARCHAR(24) NOT NULL,
	limits TEXT NOT NULL,
	sizing TEXT NOT NULL,
	live_consent TEXT,
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	PRIMARY KEY (deployment_id)
);

CREATE INDEX IF NOT EXISTS ix_deployments_tenant_id ON deployments (tenant_id);

CREATE TABLE IF NOT EXISTS fills (
	fill_id VARCHAR(64) NOT NULL,
	order_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	instrument_id VARCHAR(96) NOT NULL,
	exchange_fill_id VARCHAR(128) NOT NULL,
	side VARCHAR(8) NOT NULL,
	price TEXT NOT NULL,
	quantity_base TEXT NOT NULL,
	fee TEXT NOT NULL,
	fee_asset VARCHAR(16) NOT NULL,
	liquidity VARCHAR(8) NOT NULL,
	ts_ms BIGINT NOT NULL,
	mode VARCHAR(16) NOT NULL,
	realized_pnl TEXT NOT NULL,
	PRIMARY KEY (fill_id),
	CONSTRAINT uq_fill_exchange_id UNIQUE (account_id, exchange_fill_id)
);

CREATE INDEX IF NOT EXISTS ix_fills_order_id ON fills (order_id);

CREATE INDEX IF NOT EXISTS ix_fills_tenant_id ON fills (tenant_id);

CREATE TABLE IF NOT EXISTS kill_switches (
	tenant_id VARCHAR(128) NOT NULL,
	scope VARCHAR(16) NOT NULL,
	target_key VARCHAR(160) NOT NULL,
	target_id VARCHAR(160),
	engaged BOOLEAN NOT NULL,
	cancel_open_orders BOOLEAN NOT NULL,
	flatten_positions BOOLEAN NOT NULL,
	reason TEXT NOT NULL,
	actor VARCHAR(160) NOT NULL,
	changed_at_ms BIGINT NOT NULL,
	PRIMARY KEY (tenant_id, scope, target_key)
);

CREATE TABLE IF NOT EXISTS order_intents (
	intent_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	idempotency_key VARCHAR(256) NOT NULL,
	client_order_id VARCHAR(64) NOT NULL,
	body_hash VARCHAR(64) NOT NULL,
	request TEXT NOT NULL,
	decision TEXT NOT NULL,
	signal_id VARCHAR(128),
	deployment_id VARCHAR(64),
	created_at_ms BIGINT NOT NULL,
	PRIMARY KEY (intent_id),
	CONSTRAINT uq_intent_tenant UNIQUE (tenant_id, intent_id),
	CONSTRAINT uq_intent_idempotency UNIQUE (tenant_id, idempotency_key)
);

CREATE TABLE IF NOT EXISTS orders (
	order_id VARCHAR(64) NOT NULL,
	intent_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	instrument_id VARCHAR(96) NOT NULL,
	client_order_id VARCHAR(64) NOT NULL,
	exchange_order_id VARCHAR(128),
	parent_order_id VARCHAR(64),
	mode VARCHAR(16) NOT NULL,
	role VARCHAR(16) NOT NULL,
	side VARCHAR(8) NOT NULL,
	order_type VARCHAR(16) NOT NULL,
	time_in_force VARCHAR(16) NOT NULL,
	quantity_base TEXT NOT NULL,
	filled_base TEXT NOT NULL,
	avg_fill_price TEXT,
	limit_price TEXT,
	trigger_price TEXT,
	trigger_basis VARCHAR(8),
	reduce_only BOOLEAN NOT NULL,
	state VARCHAR(32) NOT NULL,
	state_reason TEXT,
	strategy_version_id VARCHAR(128),
	signal_id VARCHAR(128),
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	version INTEGER NOT NULL,
	submit_attempts INTEGER NOT NULL,
	manual_intervention BOOLEAN NOT NULL,
	fill_ids TEXT NOT NULL,
	PRIMARY KEY (order_id),
	CONSTRAINT uq_order_client_id UNIQUE (account_id, client_order_id)
);

CREATE INDEX IF NOT EXISTS ix_orders_intent_id ON orders (intent_id);

CREATE INDEX IF NOT EXISTS ix_orders_parent_order_id ON orders (parent_order_id);

CREATE INDEX IF NOT EXISTS ix_orders_state ON orders (state);

CREATE INDEX IF NOT EXISTS ix_orders_tenant_id ON orders (tenant_id);

CREATE TABLE IF NOT EXISTS outbox (
	outbox_id SERIAL NOT NULL,
	aggregate_id VARCHAR(64) NOT NULL,
	event_key VARCHAR(64) NOT NULL,
	kind VARCHAR(16) NOT NULL,
	status VARCHAR(16) NOT NULL,
	attempts INTEGER NOT NULL,
	next_attempt_ms BIGINT NOT NULL,
	last_error TEXT,
	created_at_ms BIGINT NOT NULL,
	PRIMARY KEY (outbox_id),
	CONSTRAINT uq_outbox_key UNIQUE (aggregate_id, event_key)
);

CREATE INDEX IF NOT EXISTS ix_outbox_status ON outbox (status);

CREATE TABLE IF NOT EXISTS positions (
	position_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	instrument_id VARCHAR(96) NOT NULL,
	mode VARCHAR(16) NOT NULL,
	signed_qty TEXT NOT NULL,
	entry_price TEXT,
	realized_pnl TEXT NOT NULL,
	fees_paid TEXT NOT NULL,
	leverage TEXT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	unknown BOOLEAN NOT NULL,
	PRIMARY KEY (position_id),
	CONSTRAINT uq_position_scope UNIQUE (account_id, instrument_id, mode)
);

CREATE INDEX IF NOT EXISTS ix_positions_tenant_id ON positions (tenant_id);

CREATE TABLE IF NOT EXISTS reservations (
	reservation_id VARCHAR(64) NOT NULL,
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	intent_id VARCHAR(64) NOT NULL,
	order_id VARCHAR(64) NOT NULL,
	amount TEXT NOT NULL,
	mode VARCHAR(16) NOT NULL,
	status VARCHAR(16) NOT NULL,
	created_at_ms BIGINT NOT NULL,
	released_at_ms BIGINT,
	PRIMARY KEY (reservation_id),
	CONSTRAINT uq_reservation UNIQUE (intent_id, order_id)
);

CREATE INDEX IF NOT EXISTS ix_reservations_account_id ON reservations (account_id);

CREATE TABLE IF NOT EXISTS risk_limits (
	tenant_id VARCHAR(128) NOT NULL,
	account_id VARCHAR(128) NOT NULL,
	limits TEXT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	PRIMARY KEY (tenant_id, account_id)
);

CREATE TABLE IF NOT EXISTS simulator_orders (
	account_id VARCHAR(128) NOT NULL,
	client_order_id VARCHAR(64) NOT NULL,
	mode VARCHAR(16) NOT NULL,
	accepted_ms BIGINT NOT NULL,
	triggered BOOLEAN NOT NULL,
	PRIMARY KEY (account_id, client_order_id)
);

CREATE TABLE IF NOT EXISTS simulator_settlements (
	account_id VARCHAR(128) NOT NULL,
	exchange_fill_id VARCHAR(128) NOT NULL,
	mode VARCHAR(16) NOT NULL,
	amount TEXT NOT NULL,
	settles_at_ms BIGINT NOT NULL,
	PRIMARY KEY (account_id, exchange_fill_id)
);

-- The audit chain is append-only: any UPDATE, DELETE or TRUNCATE of the
-- audit table aborts.
CREATE OR REPLACE FUNCTION audit_append_only() RETURNS trigger
    LANGUAGE plpgsql AS $$ BEGIN
    RAISE EXCEPTION 'audit log is append-only'; END $$;

CREATE OR REPLACE TRIGGER audit_no_update BEFORE UPDATE ON
    audit_events FOR EACH ROW EXECUTE FUNCTION audit_append_only();

CREATE OR REPLACE TRIGGER audit_no_delete BEFORE DELETE ON
    audit_events FOR EACH ROW EXECUTE FUNCTION audit_append_only();

CREATE OR REPLACE TRIGGER audit_no_truncate BEFORE TRUNCATE ON
    audit_events FOR EACH STATEMENT EXECUTE FUNCTION audit_append_only();
