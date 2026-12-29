# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Pine scripts through the scripts API, scans and alert jobs.

Pine runs in process through the ``joseph_pine`` extension (the ``rust``
extra), so these tests need no Docker runtime; they skip without the
extension.
"""

from __future__ import annotations

import dataclasses
import time
from collections.abc import Callable
from collections.abc import Iterator
from typing import Any

import fastapi
import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.domain import identity
from joseph.platform import config
from joseph.scripts import jobs
from joseph.scripts import models
from joseph.scripts import pine

pytestmark = pytest.mark.skipif(
    not pine.available(), reason="needs the rust extra (joseph_pine)"
)

HEADERS = {"Authorization": "Bearer pine-a"}
"""Authenticated script author."""
OTHER = {"Authorization": "Bearer pine-b"}
"""Another tenant."""
PRINCIPAL = identity.Principal("tenant-a", "user-a")
"""The owner behind HEADERS."""
RUN = {"instrument_id": "mock:perp:BTCUSD", "tf": "5m", "limit": 120}
"""Run settings over DEMO bars."""

LIBRARY = """//@version=6
library("band_math")
export width(float upper, float lower) => upper - lower
"""
"""A tenant Pine library."""

BANDS = """//@version=6
indicator("Bands", overlay=true)
import me/band_math/1 as bm
length = input.int(20, "Length", minval=1, group="Main", tooltip="Bars")
color_up = input.color(color.green, "Up color")
side = input.string("both", "Side", options=["both", "upper", "lower"])
basis = ta.sma(close, length)
dev = 2 * ta.stdev(close, length)
up = plot(basis + dev, "Upper")
lo = plot(basis - dev, "Lower")
fill(up, lo, color=color.new(color.blue, 90))
plot(bm.width(basis + dev, basis - dev), "Width", display=display.data_window)
plot(request.security("mock:perp:ETHUSD", "15", close), "ETH 15m")
plotshape(ta.crossover(close, basis), "Cross", shape.circle, location.belowbar,
     color_up)
alertcondition(ta.cross(close, basis), "Basis cross", "{{ticker}} crossed")
if barstate.islast
    label.new(bar_index, high, "last")
    log.info("done")
"""
"""A Pine indicator using a library, a request and several outputs."""

ALWAYS = """//@version=6
indicator("Always")
alertcondition(true, "Every bar", "bar closed")
plot(close)
"""
"""A Pine indicator whose alertcondition fires on every bar."""


def _pine(script_id: str, kind: str, source: str) -> dict[str, Any]:
    """Builds a Pine ``ScriptInput`` body.

    Args:
        script_id: Tenant slug.
        kind: Joseph role.
        source: Pine source.

    Returns:
        The request body.
    """
    return {
        "script_id": script_id,
        "kind": kind,
        "name": script_id,
        "source": source,
        "language": "pine",
    }


@pytest.fixture
def app() -> Iterator[
    tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock]
]:
    """Serves a DEMO engine with the Docker runtime disabled.

    Yields:
        Started client, container and controllable market clock.
    """
    now = clock.ManualClock(1_795_277_530_000)
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        script_runtime="disabled",
        dev_tokens=config.parse_dev_tokens(
            "pine-a:tenant-a:user-a,pine-b:tenant-b:user-b"
        ),
    )
    container = bootstrap.build_container(settings, clock=now)
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as connection:
        yield connection, container, now


def test_validate_returns_the_declaration_and_typed_inputs(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """Validation compiles Pine and reports the role, inputs and requests.

    Args:
        app: DEMO application.
        contract_validate: Shared schema assertion helper.
    """
    client, _, _ = app
    library = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("band-math", "library", LIBRARY),
    )
    assert library.status_code == 201, library.text
    response = client.post(
        "/v1/scripts/validate",
        headers=HEADERS,
        json=_pine("bands", "indicator", BANDS),
    )
    assert response.status_code == 200, response.text
    body = response.json()
    contract_validate("python-scripts.schema.json", "ScriptValidation", body)
    assert body["language"] == "pine"
    declaration = body["declaration"]
    assert declaration["kind"] == "indicator"
    assert declaration["imports"] == ["me/band_math/1"]
    assert declaration["requests"][0]["instrument_id"] == "mock:perp:ETHUSD"
    assert declaration["alertconditions"][0]["title"] == "Basis cross"
    inputs = body["inputs"]
    assert list(inputs) == ["length", "up_color", "side"]
    assert inputs["length"]["type"] == "int"
    assert inputs["length"]["minimum"] == 1
    assert inputs["length"]["group"] == "Main"
    assert inputs["up_color"]["type"] == "color"
    assert inputs["side"]["options"] == ["both", "upper", "lower"]


def test_compile_errors_carry_line_and_column(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """Syntax errors, role mismatches and Python-only fields are refused.

    Args:
        app: DEMO application.
        contract_validate: Shared schema assertion helper.
    """
    client, _, _ = app
    broken = _pine("x", "indicator", '//@version=6\nindicator("x")\nplot(+)\n')
    for path in ("/v1/scripts/validate", "/v1/scripts"):
        response = client.post(path, headers=HEADERS, json=broken)
        assert response.status_code == 422
        error = response.json()
        contract_validate("common.schema.json", "ErrorResponse", error)
        (diagnostic,) = error["diagnostics"]
        assert (diagnostic["line"], diagnostic["code"]) == (
            3,
            "PineCompileError",
        )
    wrong_role = _pine("x", "strategy", ALWAYS)
    response = client.post(
        "/v1/scripts/validate", headers=HEADERS, json=wrong_role
    )
    assert response.status_code == 422
    assert response.json()["diagnostics"][0]["line"] == 2
    python_fields = {**_pine("x", "indicator", ALWAYS), "periods": ["1d"]}
    response = client.post(
        "/v1/scripts/validate", headers=HEADERS, json=python_fields
    )
    assert response.status_code == 422


def test_saved_versions_take_their_settings_from_the_declaration(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """A saved Pine version stores its name, inputs and declaration.

    Args:
        app: DEMO application.
        contract_validate: Shared schema assertion helper.
    """
    client, container, _ = app
    client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("band-math", "library", LIBRARY),
    )
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("bands", "indicator", BANDS)
    )
    assert saved.status_code == 201, saved.text
    body = saved.json()
    contract_validate("python-scripts.schema.json", "ScriptVersion", body)
    assert (body["language"], body["name"], body["overlay"]) == (
        "pine",
        "Bands",
        True,
    )
    assert body["defaults"]["length"] == 20
    assert body["pine"]["version"] == 6
    with container.engine.connect() as connection:
        languages = connection.exec_driver_sql(
            "SELECT script_id, language FROM python_script_versions"
        ).all()
    assert sorted(languages) == [("band-math", "pine"), ("bands", "pine")]
    assert client.get("/v1/scripts/bands", headers=OTHER).status_code == 404


def test_saved_pine_scripts_list_with_their_language(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """The indicator library reads a saved Pine script as ``pine``.

    Args:
        app: DEMO application.
    """
    client, _, _ = app
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("always", "indicator", ALWAYS),
    )
    assert saved.status_code == 201, saved.text
    listing = client.get("/v1/scripts", headers=HEADERS).json()
    row = next(
        script
        for script in listing["scripts"]
        if script["script_id"] == "always"
    )
    assert row["language"] == "pine"


def test_runs_map_every_output_onto_the_result(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
    contract_validate: Callable[[str, str, object], None],
) -> None:
    """A run returns typed plots, styles, visuals, alerts and logs.

    Args:
        app: DEMO application.
        contract_validate: Shared schema assertion helper.
    """
    client, _, _ = app
    client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("band-math", "library", LIBRARY),
    )
    client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("bands", "indicator", BANDS)
    )
    response = client.post(
        "/v1/scripts/bands/run",
        headers=HEADERS,
        json={**RUN, "inputs": {"length": 10}},
    )
    assert response.status_code == 200, response.text
    result = response.json()
    contract_validate("python-scripts.schema.json", "ScriptResult", result)
    names = [plot["name"] for plot in result["plots"]]
    assert names[:4] == ["Upper", "Lower", "Width", "ETH 15m"]
    assert result["plot_styles"]["Width"]["display"] == "data_window"
    assert any(p["value"] is not None for p in result["plots"][3]["points"])
    kinds = {visual["kind"] for visual in result["visuals"]}
    assert {"fill", "label"} <= kinds
    assert result["pine"]["logs"][0]["message"] == "done"
    assert result["pine"]["requests"][0]["loaded"] is True
    for alert in result["alerts"]:
        assert alert["source"] == "alertcondition"
        assert alert["message"] == "BTCUSD crossed"
    failing = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine(
            "boom",
            "indicator",
            '//@version=6\nindicator("b")\nif bar_index == 3\n'
            '    runtime.error("no")\nplot(close)\n',
        ),
    )
    assert failing.status_code == 201
    stopped = client.post("/v1/scripts/boom/run", headers=HEADERS, json=RUN)
    assert stopped.status_code == 422
    assert stopped.json()["diagnostics"][0]["code"] == "PineRuntimeError"


def test_strategies_return_the_strategy_report(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """A Pine strategy's run carries the engine's Strategy Report.

    Args:
        app: DEMO application.
    """
    client, _, _ = app
    source = (
        '//@version=6\nstrategy("Cross")\nf = ta.ema(close, 5)\n'
        "s = ta.ema(close, 13)\nif ta.crossover(f, s)\n"
        '    strategy.entry("L", strategy.long)\nif ta.crossunder(f, s)\n'
        '    strategy.close("L")\nplot(f)\n'
    )
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("cross", "strategy", source)
    )
    assert saved.status_code == 201, saved.text
    result = client.post("/v1/scripts/cross/run", headers=HEADERS, json=RUN)
    assert result.status_code == 200, result.text
    body = result.json()
    assert "all" in body["pine"]["strategy"]["report"]
    assert body["metrics"]["initial_capital"] > 0
    assert len(body["equity_curve"]) == body["bars_count"]


def test_pine_filters_scan_and_pine_alerts_feed_alert_jobs(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """A Pine filter scans and a Pine alertcondition feeds an alert job.

    The filter scans the DEMO venue; the alert job records signals.

    Args:
        app: DEMO application.
    """
    client, _, now = app
    saved = client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("always-f", "filter", ALWAYS)
    )
    assert saved.status_code == 201, saved.text
    response = client.post(
        "/v1/scripts/always-f/scan",
        headers=HEADERS,
        json={
            "venue": "mock",
            "market_type": "perp",
            "max_symbols": 2,
            "history_bars": 50,
            "tf": "5m",
        },
    )
    assert response.status_code == 202, response.text
    path = f"/v1/script-scans/{response.json()['job_id']}"
    job = response.json()
    for _ in range(200):
        job = client.get(path, headers=HEADERS).json()
        if job["status"] not in {"pending", "running"}:
            break
        time.sleep(0.05)
    assert job["status"] == "complete", job
    assert len(job["matches"]) == 2, job
    alert = client.post(
        "/v1/scripts", headers=HEADERS, json=_pine("always-a", "alert", ALWAYS)
    )
    assert alert.status_code == 201, alert.text
    created = client.post(
        "/v1/script-alerts",
        headers=HEADERS,
        json={
            "script_id": "always-a",
            "version": 1,
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "enabled": True,
            "history_bars": 20,
        },
    )
    assert created.status_code == 201, created.text
    assert isinstance(client.app, fastapi.FastAPI)
    manager: jobs.ScriptJobs = client.app.state.script_jobs
    assert client.portal is not None
    job_id = created.json()["job_id"]
    client.portal.call(
        manager.evaluate_alert,
        PRINCIPAL,
        models.AlertJob.model_validate(created.json()),
    )
    now.advance(180_000)
    current = manager.get(PRINCIPAL, job_id, "alert")
    assert isinstance(current, models.AlertJob)
    client.portal.call(manager.evaluate_alert, PRINCIPAL, current)
    signals = client.get(
        "/v1/signals?kind=CUSTOM_ALERT", headers=HEADERS
    ).json()["signals"]
    assert signals, manager.get(PRINCIPAL, job_id, "alert")


ALTERNATING = """//@version=6
strategy("Alternating", initial_capital=1000)
if bar_index % 2 == 0
    strategy.entry("L", strategy.long, qty=1)
else
    strategy.close("L")
plot(close)
"""
"""A Pine strategy that queues a market order on every bar."""


def test_pine_strategies_feed_activations_and_take_properties(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """Pine strategies take run properties and feed activations.

    An activation turns the orders a Pine strategy queues on new closed
    bars into signals.

    Args:
        app: DEMO application with a controllable clock.
    """
    client, _, now = app
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("alternating", "strategy", ALTERNATING),
    )
    assert saved.status_code == 201, saved.text
    run = client.post(
        "/v1/scripts/alternating/run",
        headers=HEADERS,
        json={**RUN, "strategy_properties": {"initial_capital": 2500}},
    )
    assert run.status_code == 200, run.text
    body = run.json()
    assert body["metrics"]["initial_capital"] == 2500
    (order,) = body["orders"]
    assert order["status"] == "pending"
    created = client.post(
        "/v1/strategy-activations",
        headers=HEADERS,
        json={
            "script_id": "alternating",
            "instrument_ids": ["mock:perp:BTCUSD"],
            "tf": "1m",
            "mode": "PAPER",
            "history_bars": 100,
        },
    )
    assert created.status_code == 201, created.text
    assert isinstance(client.app, fastapi.FastAPI)
    service = client.app.state.strategy_activations
    assert client.portal is not None
    client.portal.call(service.run_once)
    now.advance(180_000)
    client.portal.call(service.run_once)
    signals = client.get("/v1/signals", headers=HEADERS).json()["signals"]
    kinds = {
        signal["kind"]
        for signal in signals
        if signal["strategy_id"] == "alternating"
    }
    assert kinds & {"ENTRY_CONFIRMED", "POSITION_EXITED"}, signals


def test_pine_files_import(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """Pine files import as Pine scripts, libraries first, without Docker.

    Args:
        app: DEMO application.
    """
    client, _, _ = app
    files = {
        "files": [
            {"path": "lib/Band_Math.pine", "source": LIBRARY},
            {"path": "bands.pine", "source": BANDS},
            {"path": "broken.pine", "source": "plot(close)\n"},
        ]
    }
    response = client.post("/v1/scripts/import", headers=HEADERS, json=files)
    assert response.status_code == 200, response.text
    outcomes = {row["path"]: row for row in response.json()["scripts"]}
    assert outcomes["lib/Band_Math.pine"]["script_id"] == "band-math"
    assert outcomes["lib/Band_Math.pine"]["kind"] == "library"
    assert outcomes["bands.pine"]["status"] == "created", outcomes
    assert outcomes["broken.pine"]["status"] == "failed"
    again = client.post("/v1/scripts/import", headers=HEADERS, json=files)
    statuses = {row["path"]: row["status"] for row in again.json()["scripts"]}
    assert statuses["bands.pine"] == "unchanged"


FINANCIAL = """//@version=6
indicator("Financial")
plot(request.financial(syminfo.tickerid, "TOTAL_REVENUE", "FQ"), "Revenue")
"""


def test_request_financial_declaration_and_na_without_provider(
    app: tuple[testclient.TestClient, bootstrap.Container, clock.ManualClock],
) -> None:
    """``request.financial`` declares a fetch and degrades to na.

    Args:
        app: DEMO application without the Yahoo switch.
    """
    client, _, _ = app
    response = client.post(
        "/v1/scripts/validate",
        headers=HEADERS,
        json=_pine("fin", "indicator", FINANCIAL),
    )
    assert response.status_code == 200, response.text
    fetches = response.json()["declaration"]["financial_requests"]
    assert fetches[0]["financial_id"] == "TOTAL_REVENUE"
    assert fetches[0]["period"] == "FQ"
    bad = client.post(
        "/v1/scripts/validate",
        headers=HEADERS,
        json=_pine(
            "fin-bad",
            "indicator",
            FINANCIAL.replace("TOTAL_REVENUE", "NO_SUCH_ID"),
        ),
    )
    assert bad.status_code == 422, bad.text
    assert "no financial id" in bad.json()["diagnostics"][0]["message"]
    saved = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine("fin", "indicator", FINANCIAL),
    )
    assert saved.status_code == 201, saved.text
    run = client.post("/v1/scripts/fin/run", headers=HEADERS, json=RUN)
    assert run.status_code == 200, run.text
    points = run.json()["plots"][0]["points"]
    assert points and all(point["value"] is None for point in points)
    # The screener path: a filter on EPS TTM scans to no matches, not
    # to an error, when the provider is unconfigured.
    saved_filter = client.post(
        "/v1/scripts",
        headers=HEADERS,
        json=_pine(
            "fin-filter",
            "filter",
            '//@version=6\nindicator("EPS Filter")\n'
            "alertcondition(request.financial(syminfo.tickerid, "
            '"EARNINGS_PER_SHARE_DILUTED", "TTM") > 0, "EPS positive")\n'
            "plot(close)\n",
        ),
    )
    assert saved_filter.status_code == 201, saved_filter.text
    scan = client.post(
        "/v1/scripts/fin-filter/scan",
        headers=HEADERS,
        json={
            "venue": "mock",
            "market_type": "perp",
            "max_symbols": 2,
            "history_bars": 50,
            "tf": "5m",
        },
    )
    assert scan.status_code == 202, scan.text
    path = f"/v1/script-scans/{scan.json()['job_id']}"
    job = scan.json()
    for _ in range(200):
        job = client.get(path, headers=HEADERS).json()
        if job["status"] not in {"pending", "running"}:
            break
        time.sleep(0.05)
    assert job["status"] == "complete", job
    assert job["matches"] == [], job
