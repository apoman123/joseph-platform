# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The multi-backtest API (``/v1/backtests/multi``) on the DEMO app.

The batch runs as a background job on the app's event loop; the tests
poll the run until it leaves pending or running. DEMO builds no
CoinGecko or licensed S&P 500 source, so a dynamic preset fails the job
with its error entry instead of the HTTP call.
"""

from __future__ import annotations

import time
from typing import Any

from fastapi import testclient

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_MISSING = "mock:perp:NOSUCHINSTRUMENT"
_SCRIPT = "builtin:ema-trend-long"
_SETTINGS = {"tf": "5m", "limit": 120}
"""The run settings over DEMO bars."""


def _auth(token: str) -> dict[str, str]:
    """Builds a bearer header.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


def _launch(
    client: testclient.TestClient, token: str, body: dict[str, Any]
) -> dict[str, Any]:
    """Launches a multi-run and checks the 202.

    Args:
        client: Test client.
        token: Bearer token.
        body: ``MultiRunRequest``.

    Returns:
        The ``MultiRunLaunch`` body.
    """
    response = client.post(
        "/v1/backtests/multi", json=body, headers=_auth(token)
    )
    assert response.status_code == 202, response.text
    launch: dict[str, Any] = response.json()
    assert launch["run_id"].startswith("mrun_")
    assert launch["status"] == "pending"
    return launch


def _wait(
    client: testclient.TestClient, token: str, run_id: str
) -> dict[str, Any]:
    """Polls a multi-run until it leaves pending or running.

    Args:
        client: Test client.
        token: Bearer token.
        run_id: Multi-run id.

    Returns:
        Final ``MultiRun`` body.
    """
    path = f"/v1/backtests/multi/{run_id}"
    run: dict[str, Any] = {}
    for _ in range(2000):
        response = client.get(path, headers=_auth(token))
        assert response.status_code == 200, response.text
        run = response.json()
        if run["status"] not in {"pending", "running"}:
            return run
        time.sleep(0.02)
    raise AssertionError(run)


def test_a_failing_instrument_stays_an_error_entry(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """One bad instrument yields a partial batch, never a 5xx."""
    token, _ = tokens
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "instrument_ids": [_BTC, _ETH, _MISSING],
        },
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "complete", run.get("error")
    outcomes = run["outcomes"]
    assert [item["instrument_id"] for item in outcomes] == [
        _BTC,
        _ETH,
        _MISSING,
    ]
    failed = outcomes[2]
    assert failed["result"] is None
    assert failed["error"]
    assert failed["run_id"] is None
    kept = [item for item in outcomes if item["result"] is not None]
    assert len(kept) == 2
    assert run["aggregate"] is not None
    assert run["resolution"]["selected"] == [_BTC, _ETH, _MISSING]
    for item in kept:
        assert item["run_id"]
        single = demo_client.get(
            f"/v1/backtests/{item['run_id']}", headers=_auth(token)
        )
        assert single.status_code == 200, single.text
        assert single.json()["instrument_id"] == item["instrument_id"]


def test_groups_and_watchlists_expand_the_selection(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """A user group and a watchlist resolve within the caller's tenant."""
    token, _ = tokens
    group = demo_client.post(
        "/v1/instrument-groups",
        json={"name": "Perp pair", "instrument_ids": [_BTC, _ETH]},
        headers=_auth(token),
    )
    assert group.status_code == 201, group.text
    group_id = group.json()["group_id"]
    watchlist = demo_client.post(
        "/v1/watchlists",
        json={
            "name": "Perps",
            "sections": [{"title": "", "instrument_ids": [_ETH]}],
        },
        headers=_auth(token),
    )
    assert watchlist.status_code == 201, watchlist.text
    watchlist_id = watchlist.json()["watchlist_id"]
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "group_ids": [group_id],
            "watchlist_ids": [watchlist_id],
        },
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "complete", run.get("error")
    resolution = run["resolution"]
    assert resolution["selected"] == [_BTC, _ETH]
    assert resolution["groups"][0]["group_id"] == group_id
    assert resolution["groups"][0]["instrument_ids"] == [_BTC, _ETH]
    assert isinstance(resolution["groups"][0]["resolved_at_ms"], int)
    assert resolution["watchlists"][0]["instrument_ids"] == [_ETH]
    assert isinstance(resolution["watchlists"][0]["resolved_at_ms"], int)


def test_a_dynamic_group_without_runtime_data_fails_the_job(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """DEMO has no market-cap source: the job fails, HTTP does not."""
    token, _ = tokens
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "group_ids": ["crypto-top-n"],
        },
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "failed"
    assert run["error"]


def test_tenant_isolation_and_delete(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Runs belong to the launching tenant and delete with it."""
    token, other = tokens
    launch = _launch(
        demo_client,
        token,
        {"script_id": _SCRIPT, **_SETTINGS, "instrument_ids": [_BTC]},
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "complete", run.get("error")
    run_id = run["run_id"]
    assert (
        demo_client.get("/v1/backtests/multi", headers=_auth(other)).json()[
            "runs"
        ]
        == []
    )
    unreadable = demo_client.get(
        f"/v1/backtests/multi/{run_id}", headers=_auth(other)
    )
    assert unreadable.status_code == 404
    refused = demo_client.delete(
        f"/v1/backtests/multi/{run_id}", headers=_auth(other)
    )
    assert refused.status_code == 404
    gone = demo_client.delete(
        f"/v1/backtests/multi/{run_id}", headers=_auth(token)
    )
    assert gone.status_code == 204
    missing = demo_client.get(
        f"/v1/backtests/multi/{run_id}", headers=_auth(token)
    )
    assert missing.status_code == 404


def test_launch_needs_auth_a_selection_and_a_strategy(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The launch route refuses anonymous, empty and non-strategy bodies."""
    token, _ = tokens
    body = {"script_id": _SCRIPT, **_SETTINGS}
    anonymous = demo_client.post("/v1/backtests/multi", json=body)
    assert anonymous.status_code == 401
    empty = demo_client.post(
        "/v1/backtests/multi", json=body, headers=_auth(token)
    )
    assert empty.status_code == 422
    indicator = demo_client.post(
        "/v1/backtests/multi",
        json={**body, "script_id": "builtin:ema", "instrument_ids": [_BTC]},
        headers=_auth(token),
    )
    assert indicator.status_code == 422
    unknown = demo_client.post(
        "/v1/backtests/multi",
        json={
            **body,
            "script_id": "builtin:no-such-strategy",
            "instrument_ids": [_BTC],
        },
        headers=_auth(token),
    )
    assert unknown.status_code == 404


def test_the_list_counts_every_outcome(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """A finished multi-run lists with its selection and outcome counts."""
    token, _ = tokens
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "instrument_ids": [_BTC, _MISSING],
        },
    )
    run = _wait(demo_client, token, launch["run_id"])
    assert run["status"] == "complete", run.get("error")
    listed = demo_client.get(
        "/v1/backtests/multi", headers=_auth(token)
    ).json()["runs"]
    item = next(entry for entry in listed if entry["run_id"] == run["run_id"])
    assert item["status"] == "complete"
    assert item["instruments"] == 2
    assert item["completed"] == 1
    assert item["failed"] == 1
    assert item["script_id"] == _SCRIPT
    assert item["version"] == 0


def test_cancel_an_in_flight_run(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The cancel route answers the run; a finished batch stays finished."""
    token, _ = tokens
    launch = _launch(
        demo_client,
        token,
        {
            "script_id": _SCRIPT,
            **_SETTINGS,
            "instrument_ids": [_BTC, _ETH],
        },
    )
    cancelled = demo_client.post(
        f"/v1/backtests/multi/{launch['run_id']}/cancel",
        headers=_auth(token),
    )
    assert cancelled.status_code == 200, cancelled.text
    status = cancelled.json()["status"]
    # The batch either stopped mid-flight or had already finished; the
    # scan cancel test accepts the same race.
    assert status in {"cancelled", "complete"}, status
    final = _wait(demo_client, token, launch["run_id"])
    assert final["status"] == status
    # Cancelling the finished run answers it unchanged.
    again = demo_client.post(
        f"/v1/backtests/multi/{launch['run_id']}/cancel",
        headers=_auth(token),
    )
    assert again.status_code == 200, again.text
    assert again.json()["status"] == status
    listed = demo_client.get(
        "/v1/backtests/multi", headers=_auth(token)
    ).json()["runs"]
    row = next(entry for entry in listed if entry["run_id"] == launch["run_id"])
    assert row["status"] == status


def test_cancel_scopes_to_the_tenant(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Only the owner cancels; unknown ids and anonymous callers are refused."""
    token, other = tokens
    launch = _launch(
        demo_client,
        token,
        {"script_id": _SCRIPT, **_SETTINGS, "instrument_ids": [_BTC]},
    )
    path = f"/v1/backtests/multi/{launch['run_id']}/cancel"
    refused = demo_client.post(path, headers=_auth(other))
    assert refused.status_code == 404
    anonymous = demo_client.post(path)
    assert anonymous.status_code == 401
    unknown = demo_client.post(
        "/v1/backtests/multi/mrun_0000000000000000/cancel",
        headers=_auth(token),
    )
    assert unknown.status_code == 404
