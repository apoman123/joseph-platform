-- SPDX-License-Identifier: MIT
-- Market database, version 8: history of persisted multi-instrument
-- backtest runs (/v1/backtests/multi). One row keeps one multi-run: the
-- pinned script, window, settings, inputs and selection (explicit ids,
-- groups with their top-N cap, watchlists) as JSON, plus the status, the
-- resolution record, one outcome entry per instrument (its result or its
-- error, with the single-run id the completed run was kept under), the
-- aggregate report, the annualisation convention, the run's warnings and
-- the creation and last-update times.
CREATE TABLE backtest_multi_runs (
	tenant_id VARCHAR(128) NOT NULL,
	run_id VARCHAR(32) NOT NULL,
	script_id VARCHAR(128) NOT NULL,
	version INTEGER NOT NULL,
	language VARCHAR(16) NOT NULL,
	timeframe VARCHAR(16) NOT NULL,
	from_ms BIGINT,
	to_ms BIGINT,
	settings_json TEXT NOT NULL,
	inputs_json TEXT NOT NULL,
	selection_json TEXT NOT NULL,
	status VARCHAR(16) NOT NULL,
	resolution_json TEXT,
	outcomes_json TEXT,
	aggregate_json TEXT,
	periods_per_year DOUBLE PRECISION,
	warnings_json TEXT NOT NULL,
	error TEXT,
	created_at_ms BIGINT NOT NULL,
	updated_at_ms BIGINT NOT NULL,
	PRIMARY KEY (tenant_id, run_id)
);