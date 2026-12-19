-- SPDX-License-Identifier: MIT
-- Market database, version 9: user-defined instrument groups per tenant
-- and user (/v1/instrument-groups). body_json holds the contract
-- UserGroup; revision grows by one on every change and guards concurrent
-- writers.
CREATE TABLE user_instrument_groups (
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	group_id VARCHAR(32) NOT NULL,
	revision INTEGER NOT NULL,
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, user_id, group_id)
);
