# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Importing script files with helper packages through the scripts API.

The runner here is the real worker module in a child Python process,
encoded and chunked as the Docker runner does; the Docker-only isolation is
covered by ``test_isolation``.
"""

from __future__ import annotations

import asyncio
import base64
import dataclasses
import gzip
import json
import os
import pathlib
import subprocess
import sys
from collections.abc import Iterator
from collections.abc import Mapping
from typing import Any

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import timeframes
from joseph.platform import config
from joseph.scripts import models
from joseph.scripts import worker

HEADERS = {"Authorization": "Bearer import-a"}
"""Authenticated author."""

HELPER_INIT = "from helpers import palette\nVERSION = 1\n"
"""A package ``__init__`` importing its submodule."""

HELPER_PALETTE = (
    "from __future__ import annotations\n"
    "import dataclasses\n"
    "@dataclasses.dataclass(frozen=True)\n"
    "class Style:\n"
    "    color: str\n"
    "COLORS = ('teal', 'orange')\n"
    "def doubled(value: float) -> float:\n"
    "    return 2 * value\n"
)
"""A helper module with a dataclass and constants."""

INDICATOR = (
    "from __future__ import annotations\n"
    "from typing import TYPE_CHECKING\n"
    "import joseph_script\n"
    "from helpers import palette\n"
    "from .shared import LENGTH\n"
    "if TYPE_CHECKING:\n"
    "    from joseph.scripts import worker\n"
    "class Doubled(joseph_script.Indicator):\n"
    "    ID = 'doubled_close'\n"
    "    TITLE = 'Doubled close'\n"
    "    SHORT_TITLE = 'Dbl'\n"
    "    CATEGORY = 'Trend'\n"
    "    OVERLAY = False\n"
    "    PERIODS = ('1d',)\n"
    "    INPUTS = {\n"
    "        'length': joseph_script.Input(LENGTH, title='Length',"
    " minimum=1),\n"
    "        'color': joseph_script.Input('teal', options=palette.COLORS),\n"
    "    }\n"
    "    def on_bar(self, ctx):\n"
    "        ctx.plot('Doubled', palette.doubled(ctx.bar['close']))\n"
)
"""An indicator using a helper package and a relative import."""

FILTER = (
    "import joseph_script\n"
    "class Liquid(joseph_script.Filter):\n"
    "    ID = 'liquid'\n"
    "    METRICS = ('open_interest',)\n"
    "    def matches(self, ctx):\n"
    "        return True\n"
)
"""A filter declaring a metric."""


class SubprocessRunner:
    """Runs bundles in the real worker, in a child Python process.

    Attributes:
        enabled: Always True.
        calls: Number of runs.
    """

    def __init__(self) -> None:
        """Starts enabled."""
        self.enabled = True
        self.calls = 0

    def _execute(self, bundle: Mapping[str, Any]) -> dict[str, Any]:
        """Runs one bundle.

        Args:
            bundle: Runner input.

        Returns:
            Worker result.

        Raises:
            errors.ValidationFailedError: When the worker reports an error.
        """
        encoded = base64.b64encode(
            gzip.compress(json.dumps(dict(bundle)).encode())
        ).decode()
        chunks = [
            encoded[index : index + 16000]
            for index in range(0, len(encoded), 16000)
        ]
        env = {
            **os.environ,
            "JOSEPH_SCRIPT_INPUT_COUNT": str(len(chunks)),
            **{
                f"JOSEPH_SCRIPT_INPUT_{index}": value
                for index, value in enumerate(chunks)
            },
        }
        done = subprocess.run(
            [sys.executable, "-I", str(pathlib.Path(worker.__file__))],
            env=env,
            capture_output=True,
            check=False,
            timeout=60,
        )
        reply = json.loads(done.stdout)
        if not reply.get("ok"):
            raise errors.ValidationFailedError(str(reply.get("error")))
        result: dict[str, Any] = reply["result"]
        return result

    async def run(self, bundle: Mapping[str, Any]) -> dict[str, Any]:
        """Runs a bundle off the event loop.

        Args:
            bundle: Runner input.

        Returns:
            Worker result.
        """
        self.calls += 1
        return await asyncio.to_thread(self._execute, bundle)


@pytest.fixture
def served() -> Iterator[tuple[testclient.TestClient, SubprocessRunner]]:
    """Serves the scripts API with the subprocess runner.

    Yields:
        Client and runner.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("import-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    app = bootstrap.create_application(container)
    runner = SubprocessRunner()
    app.state.python_scripts.runner = runner
    with testclient.TestClient(app) as client:
        yield client, runner


def _files(indicator: str = INDICATOR) -> list[dict[str, str]]:
    """Builds a selected folder: a package, scripts and noise.

    Args:
        indicator: Indicator source.

    Returns:
        Import files.
    """
    return [
        {"path": "repo/src/helpers/__init__.py", "source": HELPER_INIT},
        {"path": "repo/src/helpers/palette.py", "source": HELPER_PALETTE},
        {"path": "repo/plugin/studies/__init__.py", "source": ""},
        {"path": "repo/plugin/studies/shared.py", "source": "LENGTH = 7\n"},
        {"path": "repo/plugin/studies/doubled.py", "source": indicator},
        {"path": "repo/plugin/liquid.py", "source": FILTER},
        {"path": "repo/plugin/broken.py", "source": "import numpy\n" + FILTER},
    ]


def test_import_creates_declared_scripts_with_helpers(
    served: tuple[testclient.TestClient, SubprocessRunner],
) -> None:
    """Scripts take their settings from the class and bundle their helpers.

    Args:
        served: Client and runner.
    """
    client, runner = served
    reply = client.post(
        "/v1/scripts/import", headers=HEADERS, json={"files": _files()}
    )
    assert reply.status_code == 200, reply.text
    body = reply.json()
    outcomes = {item["path"]: item for item in body["scripts"]}
    assert body["files"] == 7
    assert runner.calls == 1
    doubled = outcomes["repo/plugin/studies/doubled.py"]
    assert doubled["status"] == "created", doubled
    assert (doubled["script_id"], doubled["version"], doubled["modules"]) == (
        "doubled-close",
        1,
        4,
    )
    assert outcomes["repo/plugin/liquid.py"]["status"] == "created"
    broken = outcomes["repo/plugin/broken.py"]
    assert broken["status"] == "failed"
    assert broken["error"].startswith("imports numpy")
    saved = client.get("/v1/scripts/doubled-close", headers=HEADERS).json()
    assert saved["declared"] is True
    assert saved["module"] == "studies.doubled"
    assert sorted(saved["modules"]) == [
        "helpers",
        "helpers.palette",
        "studies",
        "studies.shared",
    ]
    assert (saved["name"], saved["short_title"], saved["category"]) == (
        "Doubled close",
        "Dbl",
        "Trend",
    )
    assert saved["overlay"] is False
    assert saved["defaults"] == {"length": 7, "color": "teal"}
    assert saved["inputs"]["color"]["options"] == ["teal", "orange"]
    assert saved["inputs"]["length"]["minimum"] == 1
    assert saved["periods"] == ["1d"]
    liquid = client.get("/v1/scripts/liquid", headers=HEADERS).json()
    assert liquid["metrics"] == ["open_interest"]


def test_reimport_versions_only_changed_scripts(
    served: tuple[testclient.TestClient, SubprocessRunner],
) -> None:
    """Importing again keeps unchanged scripts and versions changed ones.

    Args:
        served: Client and runner.
    """
    client, _ = served
    client.post("/v1/scripts/import", headers=HEADERS, json={"files": _files()})
    again = client.post(
        "/v1/scripts/import",
        headers=HEADERS,
        json={"files": _files(INDICATOR.replace("Doubled close", "Twice"))},
    ).json()
    outcomes = {item["path"]: item for item in again["scripts"]}
    assert outcomes["repo/plugin/liquid.py"]["status"] == "unchanged"
    changed = outcomes["repo/plugin/studies/doubled.py"]
    assert (changed["status"], changed["version"], changed["name"]) == (
        "updated",
        2,
        "Twice",
    )


def test_saving_a_declared_script_rereads_its_class(
    served: tuple[testclient.TestClient, SubprocessRunner],
) -> None:
    """An edited declared script takes its new INPUTS on save.

    Args:
        served: Client and runner.
    """
    client, _ = served
    client.post("/v1/scripts/import", headers=HEADERS, json={"files": _files()})
    current = client.get("/v1/scripts/doubled-close", headers=HEADERS).json()
    edited = {
        key: value
        for key, value in current.items()
        if key not in {"version", "source_hash", "created_at_ms"}
    }
    edited["source"] = current["source"].replace(
        "'length': joseph_script.Input(LENGTH",
        "'length': joseph_script.Input(9",
    )
    edited["defaults"] = {"stale": True}
    saved = client.post(
        "/v1/scripts/doubled-close/versions",
        headers=HEADERS,
        json={**edited, "expected_version": 1},
    )
    assert saved.status_code == 201, saved.text
    assert saved.json()["defaults"] == {"length": 9, "color": "teal"}


def test_imported_indicator_runs_with_its_helpers(
    served: tuple[testclient.TestClient, SubprocessRunner],
) -> None:
    """The bundled helper modules load when the script runs.

    Args:
        served: Client and runner.
    """
    client, _ = served
    client.post("/v1/scripts/import", headers=HEADERS, json={"files": _files()})
    result = client.post(
        "/v1/scripts/doubled-close/run",
        headers=HEADERS,
        json={"instrument_id": "mock:perp:BTCUSD", "tf": "1h", "limit": 50},
    )
    assert result.status_code == 200, result.text
    (plot,) = result.json()["plots"]
    assert plot["name"] == "Doubled"
    assert len(plot["points"]) >= 40


def test_import_needs_the_runtime() -> None:
    """Without the isolated runtime nothing is imported."""
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens("import-a:tenant-a:user-a"),
    )
    container = bootstrap.build_container(
        settings, clock=clock.ManualClock(1_795_277_530_000)
    )
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        reply = client.post(
            "/v1/scripts/import", headers=HEADERS, json={"files": _files()}
        )
        assert reply.json()["code"] == "UNSUPPORTED", reply.text
        assert (
            client.get("/v1/scripts", headers=HEADERS).json()["scripts"] == []
        )


def test_stream_returns_indexed_results_and_independent_errors(
    served: tuple[testclient.TestClient, SubprocessRunner],
) -> None:
    """NDJSON keeps indices while fast errors precede worker output."""
    client, _ = served
    imported = client.post(
        "/v1/scripts/import", headers=HEADERS, json={"files": _files()}
    )
    assert imported.status_code == 200, imported.text
    response = client.post(
        "/v1/scripts/run-batch/stream",
        headers=HEADERS,
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "limit": 10,
            "runs": [{"script_id": "doubled-close"}, {"script_id": "missing"}],
        },
    )
    assert response.status_code == 200, response.text
    assert response.headers["content-type"].startswith("application/x-ndjson")
    assert response.headers["cache-control"] == "no-store"
    frames = [json.loads(line) for line in response.text.splitlines()]
    assert frames[0]["index"] == 1
    by_index = {frame["index"]: frame["entry"] for frame in frames}
    assert by_index[0]["result"]["bars_count"] > 0
    assert by_index[1]["error"]
    assert (
        client.post("/v1/scripts/run-batch/stream", json={}).status_code == 401
    )


@pytest.mark.asyncio
async def test_batch_entries_yield_fast_results_before_slow_studies(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Fast study results stream before a blocked sibling completes."""
    settings = dataclasses.replace(
        config.Settings(), demo_only=True, database_url="sqlite://"
    )
    container = bootstrap.build_container(settings)
    app = bootstrap.create_application(container)
    service = app.state.python_scripts
    release = asyncio.Event()
    request = models.ScriptBatchRun(
        instrument_id="mock:perp:BTCUSD",
        tf=timeframes.Timeframe.M1,
        runs=[
            models.ScriptBatchItem(script_id="slow"),
            models.ScriptBatchItem(script_id="fast"),
        ],
    )
    principal = identity.Principal("tenant-a", "user-a", frozenset())

    async def entry(
        caller: identity.Principal,
        body: models.ScriptBatchRun,
        index: int,
        source: Any,
    ) -> tuple[int, models.ScriptBatchEntry]:
        """Blocks only the first requested study.

        Args:
            caller: Unused authenticated caller.
            body: Unused batch request.
            index: Original request index.
            source: Unused prefetched candle fixture.

        Returns:
            Original index and a deterministic fixture error entry.
        """
        del caller, body, source
        if index == 0:
            await release.wait()
        return index, models.ScriptBatchEntry(
            script_id="slow" if index == 0 else "fast", error="fixture"
        )

    fake_source = object()

    async def fetch(body: models.ScriptBatchRun) -> Any:
        """Returns a sentinel candle batch for the scheduling test.

        Args:
            body: Unused chart request.

        Returns:
            Non-null sentinel passed unchanged to the entry callback.
        """
        del body
        return fake_source

    monkeypatch.setattr(service, "_batch_entry", entry)
    monkeypatch.setattr(service, "fetch", fetch)
    try:
        stream = service.batch_entries(principal, request)
        index, _ = await asyncio.wait_for(anext(stream), timeout=1)
        assert index == 1
        release.set()
        index, _ = await asyncio.wait_for(anext(stream), timeout=1)
        assert index == 0
        await stream.aclose()
        result = await service.run_batch(principal, request)
        assert [row.script_id for row in result.results] == ["slow", "fast"]
    finally:
        await container.aclose()
