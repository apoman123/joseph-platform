# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Records the Python Execution API's responses to the shared HTTP scenario.

``crates/execution-engine/tests/fixtures/api-scenario.json`` lists HTTP
requests; this script replays them against the Python service (the test
harness: in-memory SQLite, manual clock at 1795000000000, static market,
LIVE off) with deterministic ids (``id-000001``, ``id-000002``, ...) and a
fixed ``X-Trace-Id`` per step, and writes every status and response body to
``crates/execution-engine/tests/fixtures/api-goldens.json``. The Rust test
``tests/api_goldens.rs`` replays the same scenario against the Rust service
and compares.

Run it from the repository root::

    uv run --project joseph-execution-engine python \
        tools/execution_api_goldens.py \
        crates/execution-engine/tests/fixtures/api-scenario.json \
        crates/execution-engine/tests/fixtures/api-goldens.json
"""

from __future__ import annotations

import itertools
import json
import pathlib
import sys
from typing import Any
from unittest import mock

from fastapi import testclient
from joseph_execution import bootstrap
from joseph_execution.platform import clock as clock_lib
from joseph_execution.testing import harness


class SequentialIds:
    """Deterministic ids ``id-000001``, ``id-000002``, ... (as Rust)."""

    def __init__(self) -> None:
        """Initializes the counter."""
        self._next = itertools.count(1)

    def new_id(self) -> str:
        """Returns the next id.

        Returns:
            Id.
        """
        return f"id-{next(self._next):06d}"


def resolve(  # noqa: PLR0911 - one return per value kind
    value: Any, results: dict[str, Any], fixed: dict[str, Any]
) -> Any:
    """Resolves ``${step.path}`` references, ``$merge`` and fixed values.

    Args:
        value: Scenario value.
        results: Response bodies by step name.
        fixed: Values of ``$intent`` and ``$totp``.

    Returns:
        The concrete value.
    """
    if isinstance(value, dict):
        if set(value) == {"$merge"}:
            merged: dict[str, Any] = {}
            for part in value["$merge"]:
                merged.update(resolve(part, results, fixed))
            return merged
        return {k: resolve(v, results, fixed) for k, v in value.items()}
    if isinstance(value, list):
        return [resolve(v, results, fixed) for v in value]
    if isinstance(value, str):
        if value in fixed:
            return fixed[value]
        if (
            value.startswith("${")
            and value.endswith("}")
            and value.count("${") == 1
        ):
            return lookup(value[2:-1], results)
        out = value
        while "${" in out:
            start = out.index("${")
            end = out.index("}", start)
            out = (
                out[:start]
                + str(lookup(out[start + 2 : end], results))
                + out[end + 1 :]
            )
        return out
    return value


def lookup(path: str, results: dict[str, Any]) -> Any:
    """Returns the value at ``step.a.0.b`` in the recorded results.

    Args:
        path: Dotted path starting with a step name.
        results: Response bodies by step name.

    Returns:
        The value.
    """
    head, *rest = path.split(".")
    current = results[head]
    for part in rest:
        current = (
            current[int(part)] if isinstance(current, list) else current[part]
        )
    return current


def run(scenario: dict[str, Any]) -> list[dict[str, Any]]:
    """Replays the scenario against the Python service.

    Args:
        scenario: Parsed scenario file.

    Returns:
        One record per step: name, status and body.
    """
    with mock.patch.object(clock_lib, "Uuid7Generator", SequentialIds):
        h = harness.build()
    tokens = {"a": harness.TOKEN_A, "b": harness.TOKEN_B, "x": "not-a-token"}
    results: dict[str, Any] = {}
    records: list[dict[str, Any]] = []
    with testclient.TestClient(bootstrap.build_app(h.container)) as client:
        for index, step in enumerate(scenario["steps"]):
            h.clock.advance(int(step.get("advance_ms", 0)))
            fixed = {"$intent": harness.intent_body(), "$totp": h.totp()}
            headers = {"X-Trace-Id": f"golden-{index:03d}"}
            if step.get("token"):
                headers["Authorization"] = f"Bearer {tokens[step['token']]}"
            if step.get("service"):
                headers["X-Joseph-Service-Token"] = harness.SERVICE_TOKEN
            if step.get("key"):
                headers["Idempotency-Key"] = step["key"]
            path = resolve(step["path"], results, fixed)
            kwargs: dict[str, Any] = {"headers": headers}
            if "raw" in step:
                kwargs["content"] = step["raw"]
                headers["Content-Type"] = "application/json"
            elif "body" in step:
                kwargs["json"] = resolve(step["body"], results, fixed)
            response = client.request(step["method"], path, **kwargs)
            try:
                body: Any = response.json()
            except ValueError:
                body = response.text
            results[step["name"]] = body
            records.append(
                {
                    "name": step["name"],
                    "status": response.status_code,
                    "trace_id": response.headers.get("x-trace-id"),
                    "body": body,
                }
            )
    return records


def main(argv: list[str]) -> int:
    """Writes the goldens.

    Args:
        argv: ``SCENARIO OUT``.

    Returns:
        Process exit code.
    """
    if len(argv) != 2:
        print(__doc__)  # noqa: T201 - CLI script output
        return 2
    scenario = json.loads(pathlib.Path(argv[0]).read_text(encoding="utf-8"))
    records = run(scenario)
    pathlib.Path(argv[1]).write_text(
        json.dumps(
            {"steps": records}, indent=1, sort_keys=True, ensure_ascii=False
        )
        + "\n",
        encoding="utf-8",
    )
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
