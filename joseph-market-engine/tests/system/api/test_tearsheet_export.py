# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""System test: the tearsheet export flow over real TCP.

Rehearses the Q6 smoke: a real Pine backtest runs through the REST
surface of a real uvicorn process, the contract bundle exports to a
tearsheet document, and the saved file parses offline with no external
references and its chart data embedded. The production app wires no
metrics provider by default, so the bundle comes from the committed
fixtures — the same ones the fixture provider serves until Q6.
"""

from __future__ import annotations

import html.parser
import json
import os
import pathlib
import socket
import subprocess
import sys
import time
from collections.abc import Iterator
from typing import Any
from typing import TypeAlias

import httpx
import pytest

from joseph.scripts import pine

pytestmark = pytest.mark.skipif(
    not pine.available(), reason="needs the rust extra (joseph_pine)"
)

_PROJECT = pathlib.Path(__file__).resolve().parents[3]
FIXTURE_DIR = _PROJECT / "tests" / "fixtures" / "analytics"

HEADERS = {"Authorization": "Bearer sys-token"}

CROSS = (
    '//@version=6\nstrategy("Cross")\nf = ta.ema(close, 5)\n'
    "s = ta.ema(close, 13)\nif ta.crossover(f, s)\n"
    '    strategy.entry("L", strategy.long)\nif ta.crossunder(f, s)\n'
    '    strategy.close("L")\nplot(f)\n'
)

Client: TypeAlias = httpx.Client


def _free_port() -> int:
    """Finds a free TCP port on the loopback interface.

    Returns:
        A port that was free when checked; another process may take it.
    """
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return int(sock.getsockname()[1])


@pytest.fixture(scope="module")
def server(
    tmp_path_factory: pytest.TempPathFactory,
) -> Iterator[str]:
    """Runs the engine in a subprocess, as the terminal would.

    Args:
        tmp_path_factory: Temporary directory factory.

    Yields:
        Base URL of the healthy server, which is stopped afterwards.

    Raises:
        RuntimeError: If the server does not become healthy.
    """
    port = _free_port()
    workdir = tmp_path_factory.mktemp("tearsheet-system")
    db_path = workdir / "market.db"
    log_path = workdir / "server.log"
    env = {
        **os.environ,
        "JOSEPH_DEMO_ONLY": "true",
        "JOSEPH_DEV_TOKENS": "sys-token:tenant-01:user-01",
        "JOSEPH_DATABASE_URL": f"sqlite:///{db_path}",
    }
    process = subprocess.Popen(
        [
            sys.executable,
            "-m",
            "uvicorn",
            "joseph.bootstrap:create_application",
            "--factory",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--log-level",
            "warning",
        ],
        cwd=_PROJECT,
        env=env,
        stdout=log_path.open("wb"),
        stderr=subprocess.STDOUT,
    )
    base = f"http://127.0.0.1:{port}"
    try:
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            if process.poll() is not None:
                break
            try:
                if httpx.get(f"{base}/health", timeout=1).status_code == 200:
                    break
            except httpx.HTTPError:
                time.sleep(0.2)
        else:
            raise RuntimeError(
                "market engine did not start:\n" + log_path.read_text()
            )
        if process.poll() is not None:
            raise RuntimeError(
                "market engine exited early:\n" + log_path.read_text()
            )
        yield base
    finally:
        process.terminate()
        try:
            process.wait(timeout=10)
        except subprocess.TimeoutExpired:
            process.kill()


class _Scanner(html.parser.HTMLParser):
    """Counts SVGs and flags any external reference in a document.

    Attributes:
        svgs: The SVG elements counted so far.
        external: The external ``src``/``href`` references found.
    """

    def __init__(self) -> None:
        """Starts with empty findings."""
        super().__init__()
        self.svgs = 0
        self.external: list[tuple[str, str, str]] = []

    def handle_starttag(self, tag: str, attrs: Any) -> None:
        """Records SVG elements and external src/href attributes.

        Args:
            tag: The element's tag name.
            attrs: The element's attributes.
        """
        if tag == "svg":
            self.svgs += 1
        for name, value in attrs:
            if (
                name in {"src", "href"}
                and value
                and (value.startswith("http") or value.startswith("//"))
            ):
                self.external.append((tag, name, value))


def _bundle(name: str) -> dict[str, Any]:
    """Loads one committed contract fixture.

    Args:
        name: The fixture's stem.

    Returns:
        The fixture bundle as a JSON-compatible dict.
    """
    loaded: dict[str, Any] = json.loads(
        (FIXTURE_DIR / f"{name}.json").read_text()
    )
    return loaded


def test_run_and_export_over_tcp(server: str, tmp_path: pathlib.Path) -> None:
    """A real run works and the fixture bundle exports to a file.

    Args:
        server: Base URL of the running engine.
        tmp_path: Per-test temporary directory for the saved file.
    """
    client = Client(base_url=server, timeout=30, headers=HEADERS)
    saved = client.post(
        "/v1/scripts",
        json={
            "script_id": "cross",
            "kind": "strategy",
            "name": "cross",
            "source": CROSS,
            "language": "pine",
        },
    )
    assert saved.status_code == 201, saved.text
    run = client.post(
        "/v1/scripts/cross/run",
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "5m",
            "limit": 120,
        },
    )
    assert run.status_code == 200, run.text
    result: dict[str, Any] = run.json()
    assert result["kind"] == "strategy"
    # The production app wires no provider by default: no analytics key.
    assert "analytics" not in result

    bundle = _bundle("daily_2y")
    export = client.post(
        "/v1/backtests/tearsheet",
        params={"mode": "html"},
        json=bundle,
    )
    assert export.status_code == 200, export.text
    assert export.headers["content-type"].startswith("text/html")
    assert export.headers["content-disposition"].startswith("attachment;")
    document = export.text
    out_path = tmp_path / "tearsheet.html"
    out_path.write_text(document, encoding="utf-8")

    # The saved file parses offline: no external references, charts in.
    reloaded = out_path.read_text(encoding="utf-8")
    assert reloaded == document
    assert "http://" not in reloaded and "https://" not in reloaded
    scanner = _Scanner()
    scanner.feed(reloaded)
    scanner.close()
    assert scanner.svgs >= 4, scanner.svgs
    assert scanner.external == []
    assert reloaded.startswith("<!doctype html>")
    assert "SYNTH:DEMO" in reloaded
    points = reloaded.split('points="', 1)[1].split('"', 1)[0]
    assert len(points.split()) >= 400

    envelope = client.post("/v1/backtests/tearsheet", json=bundle)
    assert envelope.status_code == 200, envelope.text
    body = envelope.json()
    assert body["content_type"] == "text/html"
    assert body["size_bytes"] == len(body["html"].encode())


def test_persisted_run_regression(server: str) -> None:
    """A persisted run still round-trips through the history routes.

    Args:
        server: Base URL of the running engine.
    """
    client = Client(base_url=server, timeout=30, headers=HEADERS)
    run = client.post(
        "/v1/scripts/cross/run",
        json={
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "5m",
            "limit": 120,
            "persist": True,
        },
    )
    assert run.status_code == 200, run.text
    run_id = run.json()["run_id"]
    assert run_id
    kept = client.get(f"/v1/backtests/{run_id}")
    assert kept.status_code == 200, kept.text
    assert kept.json()["script_id"] == "cross"


def test_tearsheet_requires_auth_over_tcp(server: str) -> None:
    """The export route rejects anonymous callers.

    Args:
        server: Base URL of the running engine.
    """
    client = Client(base_url=server, timeout=30)
    response = client.post("/v1/backtests/tearsheet", json=_bundle("daily_2y"))
    assert response.status_code == 401
