-- SPDX-License-Identifier: MIT
-- Market database, version 7: history of persisted strategy backtests
-- (/v1/backtests, opt-in per run). One row keeps one run: the request
-- shape (script, version, language, instrument, timeframe, range), the
-- resolved settings and inputs, the Summary and the Strategy Report
-- snapshot, all as contract JSON. Rows are immutable; the list is read
-- newest first.
CREATE TABLE backtest_runs (
	tenant_id VARCHAR(128) NOT NULL,
	run_id VARCHAR(32) NOT NULL,
	script_id VARCHAR(128) NOT NULL,
	version INTEGER NOT NULL,
	language VARCHAR(16) NOT NULL,
	instrument_id VARCHAR(128) NOT NULL,
	timeframe VARCHAR(16) NOT NULL,
	from_ms BIGINT,
	to_ms BIGINT,
	settings_json TEXT NOT NULL,
	inputs_json TEXT NOT NULL,
	summary_json TEXT NOT NULL,
	report_json TEXT NOT NULL,
	created_at_ms BIGINT NOT NULL,
	PRIMARY KEY (tenant_id, run_id)
);