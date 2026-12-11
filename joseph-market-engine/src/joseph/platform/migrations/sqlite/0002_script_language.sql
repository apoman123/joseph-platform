-- SPDX-License-Identifier: MIT
-- Records each script version's language (python or pine) next to its body.
-- Versions saved before Pine scripts existed are Python.
ALTER TABLE python_script_versions ADD COLUMN language VARCHAR(16) NOT NULL DEFAULT 'python';
