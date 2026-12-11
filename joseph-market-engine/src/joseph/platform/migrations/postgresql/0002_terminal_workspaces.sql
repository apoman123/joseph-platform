-- SPDX-License-Identifier: MIT
-- Market database, version 2: the Terminal's workspace set, one row per
-- user (tenant_id, user_id). The body is the set as JSON text, which the
-- Terminal migrates itself; revision counts the saves, starting at 1.

CREATE TABLE terminal_workspace_sets (
	tenant_id VARCHAR(128) NOT NULL,
	user_id VARCHAR(128) NOT NULL,
	revision BIGINT NOT NULL,
	body TEXT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	PRIMARY KEY (tenant_id, user_id)
);
