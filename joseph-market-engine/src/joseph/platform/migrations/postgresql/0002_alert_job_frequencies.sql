-- SPDX-License-Identifier: MIT
-- Alert jobs gain a condition type (script or price), a price condition, a
-- frequency, an expiry, a message, a state and their firing state
-- (docs/scripting/ALERTS.md). Jobs are stored as pydantic JSON whose exact text the
-- services compare when they update a job, so every stored alert job gets
-- the new fields with their defaults appended in the model's order: a
-- script alert that fires once per bar close, never expires and is active.
-- The version also stops a release without these fields from opening a
-- database whose jobs carry them.
UPDATE python_script_jobs SET body_json = substr(body_json, 1, length(body_json) - 1) || ',"condition":"script","price":null,"frequency":"once_per_bar_close","expires_ms":null,"message":"","state":"active","last_fired_ms":null,"fired_bar_ms":null}' WHERE kind = 'alert' AND substr(body_json, length(body_json), 1) = '}';
