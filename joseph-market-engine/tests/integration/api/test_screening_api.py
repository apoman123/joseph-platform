# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The screener API (``/v1/screens``, ``/v1/screener...``) on the DEMO app.

Runs on SQLite, and on PostgreSQL when ``JOSEPH_TEST_POSTGRES_URL`` is set
(the ``postgres_databases`` fixture moves the app's database there). The
Pine cases need the ``rust`` extra (``joseph_pine``) and skip without it.
"""

from __future__ import annotations

import time
from collections.abc import Callable
from typing import Any
from typing import TypeAlias

import pytest
import sqlalchemy as sa
from fastapi import testclient

from joseph.domain import identity
from joseph.platform import db
from joseph.screening import models
from joseph.screening import service
from joseph.scripts import jobs
from joseph.scripts import pine

Validate: TypeAlias = Callable[[str, str, object], None]

_RSI_SCREEN = """//@version=6
indicator("RSI screen")
length = input.int(14, "Length", minval=1)
r = ta.rsi(close, length)
plot(r, "RSI")
plot(ta.sma(r, 5), "RSI MA",
     display = display.data_window + display.pine_screener)
plot(close, "Close", display = display.all - display.pine_screener)
alertcondition(ta.crossover(r, 50), "RSI up", "RSI crossed above 50")
"""


def _auth(token: str) -> dict[str, str]:
    """Builds a bearer header.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


def _finish(
    client: testclient.TestClient, token: str, job: dict[str, Any]
) -> dict[str, Any]:
    """Polls a screen until it ends.

    Args:
        client: Test client.
        token: Bearer token.
        job: The job as submitted.

    Returns:
        The finished job.
    """
    path = f"/v1/screens/{job['job_id']}"
    state = job
    for _ in range(1200):
        if state["status"] not in {"pending", "running"}:
            break
        time.sleep(0.05)
        state = client.get(path, headers=_auth(token)).json()
    return state


def _screen(
    client: testclient.TestClient, token: str, body: dict[str, Any]
) -> dict[str, Any]:
    """Runs a screen to its end.

    Args:
        client: Test client.
        token: Bearer token.
        body: ``ScreenInput``.

    Returns:
        The finished job.
    """
    response = client.post("/v1/screens", json=body, headers=_auth(token))
    assert response.status_code == 202, response.text
    return _finish(client, token, response.json())


def test_a_preset_screen_measures_and_filters(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    contract_validate: Validate,
) -> None:
    """Fixed and built-in columns are measured; a cross filter applies."""
    token, other = tokens
    presets = demo_client.get("/v1/screener/presets", headers=_auth(token))
    assert presets.status_code == 200
    contract_validate(
        "screener.schema.json", "ScreenPresetList", presets.json()
    )
    assert [row["preset_id"] for row in presets.json()["presets"]] == [
        "demo-perpetuals",
        "demo-all",
    ]
    body = {
        "universe": {"kind": "preset", "preset_id": "demo-all"},
        "columns": [
            {"column_id": "rsi", "script_id": "builtin:rsi", "tf": "1h"},
            {
                "column_id": "liquid",
                "script_id": "builtin:liquidity-qualification",
            },
        ],
        "filters": [{"column": "perf_1y", "op": "above", "value": -1000}],
    }
    job = _screen(demo_client, token, body)
    contract_validate("screener.schema.json", "ScreenJob", job)
    assert job["status"] == "complete", job
    assert job["total"] == job["scanned"] == 4
    assert len(job["rows"]) == 4
    assert set(job["rows"][0]["values"]) == {
        *models.FIXED_COLUMNS,
        "rsi",
        "liquid",
    }
    assert job["columns"][0]["plots"] == ["RSI", "RSI-based MA"]
    assert job["rows"][0]["values"]["liquid"] in {0.0, 1.0}
    crossed = _screen(
        demo_client,
        token,
        {
            **body,
            "filters": [
                {
                    "column": "rsi",
                    "op": "crossed_above",
                    "value": 101,
                    "within": 20,
                }
            ],
        },
    )
    assert crossed["rows"] == []
    assert crossed["excluded"] == 4
    hidden = demo_client.get(
        f"/v1/screens/{job['job_id']}", headers=_auth(other)
    )
    assert hidden.status_code == 404


def test_retry_and_cancel(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Unknown instruments are unavailable; retry evaluates them again."""
    token, _ = tokens
    listed = demo_client.post(
        "/v1/watchlists",
        json={
            "name": "Mixed",
            "sections": [
                {"instrument_ids": ["mock:perp:BTCUSD", "mock:perp:NOPEUSD"]}
            ],
        },
        headers=_auth(token),
    ).json()
    job = _screen(
        demo_client,
        token,
        {
            "universe": {
                "kind": "watchlist",
                "watchlist_id": listed["watchlist_id"],
            }
        },
    )
    assert job["unavailable"] == [
        {"instrument_id": "mock:perp:NOPEUSD", "error": "unknown instrument"}
    ]
    assert [row["instrument_id"] for row in job["rows"]] == ["mock:perp:BTCUSD"]
    retried = demo_client.post(
        f"/v1/screens/{job['job_id']}/retry", headers=_auth(token)
    )
    assert retried.status_code == 202
    assert retried.json()["status"] == "running"
    assert retried.json()["unavailable"] == []
    again = _finish(demo_client, token, retried.json())
    assert again["unavailable"] == job["unavailable"]
    assert again["scanned"] == 2
    cancelled = demo_client.post(
        f"/v1/screens/{job['job_id']}/cancel", headers=_auth(token)
    )
    assert cancelled.json()["status"] == "complete"


@pytest.mark.parametrize(
    ("body", "message"),
    [
        (
            {"universe": {"kind": "watchlist"}},
            "a watchlist universe needs watchlist_id",
        ),
        (
            {"universe": {"kind": "venue", "venue": "mock"}, "max_symbols": 0},
            "max_symbols must be between 1 and 10000",
        ),
        (
            {
                "universe": {"kind": "venue", "venue": "mock"},
                "filters": [{"column": "rsi", "op": "above", "value": 1}],
            },
            "filters[0] reads an unknown column rsi",
        ),
        (
            {
                "universe": {"kind": "venue", "venue": "mock"},
                "columns": [
                    {
                        "column_id": "a",
                        "script_id": "builtin:price",
                        "plot": "x",
                    }
                ],
            },
            "columns[0] reads a Filter script, whose value is its decision",
        ),
    ],
)
def test_refusals(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    body: dict[str, Any],
    message: str,
) -> None:
    """Broken screens answer 422 with the rule they break."""
    token, _ = tokens
    response = demo_client.post("/v1/screens", json=body, headers=_auth(token))
    assert response.status_code == 422
    assert response.json()["message"] == message


@pytest.mark.skipif(not pine.available(), reason="needs joseph_pine")
def test_pine_screener_columns(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    contract_validate: Validate,
) -> None:
    """A Pine study's screener plots and alert conditions become columns."""
    token, _ = tokens
    saved = demo_client.post(
        "/v1/scripts",
        json={
            "script_id": "rsi-screen",
            "kind": "indicator",
            "name": "RSI screen",
            "language": "pine",
            "source": _RSI_SCREEN,
        },
        headers=_auth(token),
    )
    assert saved.status_code == 201, saved.text
    outputs = demo_client.get(
        "/v1/screener/outputs",
        params={"script_id": "rsi-screen"},
        headers=_auth(token),
    ).json()
    contract_validate("screener.schema.json", "ScreenSourceOutputs", outputs)
    assert outputs["plots"] == ["RSI", "RSI MA", "Close"]
    assert outputs["screener_plots"] == ["RSI", "RSI MA"]
    assert outputs["alertconditions"] == ["RSI up"]
    job = _screen(
        demo_client,
        token,
        {
            "universe": {"kind": "preset", "preset_id": "demo-perpetuals"},
            "columns": [
                {
                    "column_id": "rsi_ma",
                    "script_id": "rsi-screen",
                    "plot": "RSI MA",
                    "tf": "1h",
                },
                {
                    "column_id": "up",
                    "script_id": "rsi-screen",
                    "alertcondition": "RSI up",
                    "tf": "1h",
                },
            ],
        },
    )
    assert job["status"] == "complete", job
    assert job["columns"][0]["language"] == "pine"
    for row in job["rows"]:
        assert 0 <= row["values"]["rsi_ma"] <= 100
        assert row["values"]["up"] in {0.0, 1.0}


def test_setups_lifecycle(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    contract_validate: Validate,
) -> None:
    """Setups are saved per user, replaced on their revision and deleted."""
    token, other = tokens
    screen = {"universe": {"kind": "preset", "preset_id": "demo-all"}}
    created = demo_client.post(
        "/v1/screener-setups",
        json={"name": " Daily ", "screen": screen},
        headers=_auth(token),
    )
    assert created.status_code == 201
    setup = created.json()
    contract_validate("screener.schema.json", "ScreenerSetup", setup)
    assert setup["name"] == "Daily"
    assert setup["setup_id"].startswith("ss_")
    path = f"/v1/screener-setups/{setup['setup_id']}"
    replaced = demo_client.put(
        path,
        json={
            "name": "Weekly",
            "screen": screen,
            "view": {"sort_column": "perf_1w", "hidden": ["volume"]},
            "revision": 1,
        },
        headers=_auth(token),
    )
    assert replaced.json()["revision"] == 2
    stale = demo_client.put(
        path,
        json={"name": "X", "screen": screen, "revision": 1},
        headers=_auth(token),
    )
    assert stale.status_code == 409
    listed = demo_client.get("/v1/screener-setups", headers=_auth(token))
    contract_validate(
        "screener.schema.json", "ScreenerSetupList", listed.json()
    )
    assert [row["name"] for row in listed.json()["setups"]] == ["Weekly"]
    assert demo_client.get(
        "/v1/screener-setups", headers=_auth(other)
    ).json() == {"setups": []}
    assert demo_client.delete(path, headers=_auth(token)).status_code == 204
    assert demo_client.get(path, headers=_auth(token)).status_code == 404


def test_a_restart_fails_unfinished_screens() -> None:
    """Screens a stopped process left running are failed on start."""
    engine = db.create_engine("sqlite://")
    db.migrate(engine)
    job = models.ScreenJob(
        job_id="j1",
        status="running",
        created_at_ms=1,
        request=models.ScreenInput(
            universe=models.ScreenUniverse(kind="preset", preset_id="x")
        ),
    )
    with engine.begin() as connection:
        connection.execute(
            jobs.JOBS.insert().values(
                tenant_id="t1",
                job_id="j1",
                kind=service.KIND,
                body_json=job.model_dump_json(),
            )
        )
    screens = service.Screens(
        None,  # type: ignore[arg-type]  # Restart handling reads only the table.
        None,  # type: ignore[arg-type]  # Restart handling reads only the table.
        None,  # type: ignore[arg-type]  # Restart handling reads only the table.
        engine,
    )
    stored = screens.get(identity.Principal("t1", "u1"), "j1")
    assert stored.status == "failed"
    assert stored.error == service.RESTARTED
    with engine.connect() as connection:
        assert (
            connection.execute(
                sa.select(sa.func.count()).select_from(jobs.JOBS)
            ).scalar_one()
            == 1
        )
