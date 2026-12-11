-- SPDX-License-Identifier: MIT
-- Market database, version 6: saved screener setups per tenant and user
-- (/v1/screener-setups). body_json holds the contract ScreenerSetup;
-- revision grows by one on every change and guards concurrent writers.
CREATE TABLE screener_setups (
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	setup_id VARCHAR(32) NOT NULL,
	revision INTEGER NOT NULL,
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, user_id, setup_id)
);
