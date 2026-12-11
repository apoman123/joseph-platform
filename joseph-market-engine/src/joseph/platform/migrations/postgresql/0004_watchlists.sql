-- SPDX-License-Identifier: MIT
-- Market database, version 4: named watchlists per tenant and user
-- (/v1/watchlists). body_json holds the contract Watchlist; revision grows
-- by one on every change and guards concurrent writers.
CREATE TABLE watchlists (
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	watchlist_id VARCHAR(32) NOT NULL,
	revision INTEGER NOT NULL,
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	body_json TEXT NOT NULL,
	PRIMARY KEY (tenant_id, user_id, watchlist_id)
);
