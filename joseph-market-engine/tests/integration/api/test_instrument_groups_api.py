# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The instrument-group API (``/v1/instrument-groups``) on the DEMO app.

DEMO builds no CoinGecko or licensed S&P 500 source, so the dynamic
presets answer ``MISSING_DATA`` there; the static and filter presets and
the user-group CRUD run against the mock venue and the real binding.
"""

from __future__ import annotations

import dataclasses
import pathlib
from typing import Any

import pytest
from fastapi import testclient

from joseph import bootstrap
from joseph.instrument_groups import models
from joseph.platform import config

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_SOL = "mock:perp:SOLUSD"
_MAJORS = [
    "binance:spot:BTCUSDT",
    "binance:spot:ETHUSDT",
    "binance:spot:SOLUSDT",
]
_PRESETS = (
    "crypto-majors",
    "crypto-top-n",
    "sp500",
    "us-equities",
    "tw-equities",
    "perps",
    "treasury-rates",
)


def _auth(token: str) -> dict[str, str]:
    """Builds a bearer header.

    Args:
        token: Bearer token.

    Returns:
        Request headers.
    """
    return {"Authorization": f"Bearer {token}"}


def _create(
    client: testclient.TestClient, token: str, body: dict[str, Any]
) -> dict[str, Any]:
    """Creates a user group and checks the 201.

    Args:
        client: Test client.
        token: Bearer token.
        body: ``UserGroupInput``.

    Returns:
        The created ``UserGroup``.
    """
    response = client.post(
        "/v1/instrument-groups", json=body, headers=_auth(token)
    )
    assert response.status_code == 201, response.text
    created: dict[str, Any] = response.json()
    return created


def test_catalogue_lists_the_presets_and_the_callers_groups(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Presets come from the crate; user groups start empty."""
    listed = demo_client.get(
        "/v1/instrument-groups", headers=_auth(tokens[0])
    ).json()
    assert [preset["group_id"] for preset in listed["presets"]] == list(
        _PRESETS
    )
    assert listed["user_groups"] == []
    assert isinstance(listed["as_of_ms"], int)


def test_resolve_runs_the_real_binding_over_the_mock_venue(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """A static preset and the perp filter resolve through Rust."""
    majors = demo_client.get(
        "/v1/instrument-groups/crypto-majors/instruments",
        headers=_auth(tokens[0]),
    ).json()
    assert majors["group_id"] == "crypto-majors"
    assert majors["members"] == _MAJORS
    assert majors["rule"]["kind"] == "static_ids"
    assert isinstance(majors["resolved_at_ms"], int)
    perps = demo_client.get(
        "/v1/instrument-groups/perps/instruments", headers=_auth(tokens[0])
    ).json()
    assert perps["members"] == [_BTC, _ETH, _SOL]


@pytest.mark.parametrize("group_id", ["crypto-top-n", "sp500"])
def test_resolve_without_runtime_data_is_missing_data(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    group_id: str,
) -> None:
    """DEMO builds no CoinGecko or licensed source: 422 MISSING_DATA."""
    response = demo_client.get(
        f"/v1/instrument-groups/{group_id}/instruments",
        headers=_auth(tokens[0]),
    )
    assert response.status_code == 422, response.text
    assert response.json()["code"] == "MISSING_DATA"


@pytest.mark.parametrize("query", ["top_n=0", "top_n=1001"])
def test_top_n_query_bounds(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    query: str,
) -> None:
    """The query parameter is bounded to 1 through 1000."""
    response = demo_client.get(
        f"/v1/instrument-groups/crypto-majors/instruments?{query}",
        headers=_auth(tokens[0]),
    )
    assert response.status_code == 422
    assert response.json()["code"] == "VALIDATION_FAILED"


def test_unknown_group_is_not_found(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """An unknown id answers 404 with its name."""
    response = demo_client.get(
        "/v1/instrument-groups/no-such-group/instruments",
        headers=_auth(tokens[0]),
    )
    assert response.status_code == 404
    assert (
        response.json()["message"] == "unknown instrument group no-such-group"
    )


def test_lifecycle_is_revision_safe(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """A group is created, read, changed and deleted.

    A stale revision answers 409 ``CONFLICT``.
    """
    token, _ = tokens
    created = _create(
        demo_client,
        token,
        {"name": "  My group  ", "instrument_ids": [_BTC]},
    )
    assert created["name"] == "My group"
    assert created["description"] == ""
    assert created["revision"] == 1
    assert created["group_id"].startswith("ug_")
    assert len(created["group_id"]) == 19
    group_id = created["group_id"]
    read = demo_client.get(
        f"/v1/instrument-groups/{group_id}", headers=_auth(token)
    ).json()
    assert read == created
    stale = demo_client.put(
        f"/v1/instrument-groups/{group_id}",
        json={"name": "Renamed", "revision": 7},
        headers=_auth(token),
    )
    assert stale.status_code == 409
    assert stale.json()["message"] == (
        f"instrument group {group_id} is at revision 1, not 7"
    )
    renamed = demo_client.put(
        f"/v1/instrument-groups/{group_id}",
        json={
            "name": "Renamed",
            "instrument_ids": [_BTC, _ETH],
            "revision": 1,
        },
        headers=_auth(token),
    ).json()
    assert renamed["revision"] == 2
    assert renamed["instrument_ids"] == [_BTC, _ETH]
    extra = demo_client.post(
        "/v1/instrument-groups",
        json={"name": "L", "instrument_ids": [_BTC], "x": 1},
        headers=_auth(token),
    )
    assert extra.status_code == 422
    assert (
        demo_client.delete(
            f"/v1/instrument-groups/{group_id}", headers=_auth(token)
        ).status_code
        == 204
    )
    gone = demo_client.get(
        f"/v1/instrument-groups/{group_id}", headers=_auth(token)
    )
    assert gone.status_code == 404
    assert gone.json()["message"] == f"unknown instrument group {group_id}"


def test_user_group_resolves_through_the_api(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """An explicit group and a preset mirror resolve on demand."""
    token, _ = tokens
    explicit = _create(
        demo_client,
        token,
        {"name": "Explicit", "instrument_ids": [_BTC, _SOL]},
    )
    resolved = demo_client.get(
        f"/v1/instrument-groups/{explicit['group_id']}/instruments",
        headers=_auth(token),
    ).json()
    assert resolved["members"] == [_BTC, _SOL]
    mirror = _create(
        demo_client, token, {"name": "Mirror", "preset_id": "crypto-majors"}
    )
    mirrored = demo_client.get(
        f"/v1/instrument-groups/{mirror['group_id']}/instruments",
        headers=_auth(token),
    ).json()
    assert mirrored["members"] == _MAJORS
    odd = _create(
        demo_client, token, {"name": "Odd", "preset_id": "no-such-preset"}
    )
    unknown_mirror = demo_client.get(
        f"/v1/instrument-groups/{odd['group_id']}/instruments",
        headers=_auth(token),
    )
    assert unknown_mirror.status_code == 404
    assert unknown_mirror.json()["message"] == "unknown preset no-such-preset"


def test_groups_belong_to_their_tenant_and_user(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Another tenant neither lists nor reaches a group; no token is 401."""
    first, second = tokens
    group_id = _create(
        demo_client, first, {"name": "Mine", "instrument_ids": [_BTC]}
    )["group_id"]
    other = demo_client.get(
        "/v1/instrument-groups", headers=_auth(second)
    ).json()
    assert other["user_groups"] == []
    for method, path, body in (
        ("GET", f"/v1/instrument-groups/{group_id}", None),
        ("PUT", f"/v1/instrument-groups/{group_id}", {"name": "X"}),
        ("DELETE", f"/v1/instrument-groups/{group_id}", None),
    ):
        response = demo_client.request(
            method, path, json=body, headers=_auth(second)
        )
        assert response.status_code == 404, (method, path)
    resolved = demo_client.get(
        f"/v1/instrument-groups/{group_id}/instruments",
        headers=_auth(second),
    )
    assert resolved.status_code == 404
    assert demo_client.get("/v1/instrument-groups").status_code == 401


def test_each_user_keeps_at_most_fifty_groups(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The 51st group is refused with 409."""
    token, _ = tokens
    for index in range(models.MAX_USER_GROUPS):
        _create(
            demo_client,
            token,
            {"name": f"G{index}", "instrument_ids": [_BTC]},
        )
    refused = demo_client.post(
        "/v1/instrument-groups",
        json={"name": "one more", "instrument_ids": [_BTC]},
        headers=_auth(token),
    )
    assert refused.status_code == 409
    assert refused.json()["message"] == (
        "a user keeps at most 50 instrument groups"
    )
    listed = demo_client.get(
        "/v1/instrument-groups", headers=_auth(token)
    ).json()
    assert len(listed["user_groups"]) == models.MAX_USER_GROUPS


@pytest.mark.parametrize(
    ("body", "message"),
    [
        (
            {"name": "   ", "instrument_ids": [_BTC]},
            "name must have 1 to 64 characters",
        ),
        (
            {"name": "x" * 65, "instrument_ids": [_BTC]},
            "name must have 1 to 64 characters",
        ),
        (
            {
                "name": "L",
                "description": "d" * 201,
                "instrument_ids": [_BTC],
            },
            "description must have at most 200 characters",
        ),
        (
            {"name": "L"},
            "a group needs a preset_id or instrument_ids",
        ),
        (
            {"name": "L", "preset_id": "perps", "instrument_ids": [_BTC]},
            "a group takes a preset_id or instrument_ids, not both",
        ),
        (
            {"name": "L", "instrument_ids": ["BTCUSDT"]},
            "instrument_ids[0] is not an instrument id such as "
            "binance:perp:BTCUSDT",
        ),
        (
            {"name": "L", "instrument_ids": [_BTC, _BTC]},
            f"{_BTC} is listed twice",
        ),
        (
            {
                "name": "L",
                "instrument_ids": [
                    f"binance:perp:C{i}USDT" for i in range(1001)
                ],
            },
            "a group holds at most 1000 instruments",
        ),
    ],
)
def test_refusals_name_the_broken_rule(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    body: dict[str, Any],
    message: str,
) -> None:
    """Each rule answers 422 with its message."""
    response = demo_client.post(
        "/v1/instrument-groups", json=body, headers=_auth(tokens[0])
    )
    assert response.status_code == 422, response.text
    assert response.json()["code"] == "VALIDATION_FAILED"
    assert response.json()["message"] == message


def test_user_groups_survive_a_service_restart(
    tokens: tuple[str, str], tmp_path: pathlib.Path
) -> None:
    """One app's groups are the next app's: rows live in the database."""
    token, _ = tokens
    url = f"sqlite:///{tmp_path / 'market.db'}"
    settings = dataclasses.replace(
        config.Settings(),
        dev_tokens=config.parse_dev_tokens(f"{token}:tenant-01:user-01"),
        database_url=url,
        demo_only=True,
    )
    first = bootstrap.create_application(bootstrap.build_container(settings))
    with testclient.TestClient(first) as client:
        created = _create(
            client,
            token,
            {"name": "Durable", "instrument_ids": [_BTC]},
        )
    second = bootstrap.create_application(bootstrap.build_container(settings))
    with testclient.TestClient(second) as client:
        listed = client.get(
            "/v1/instrument-groups", headers=_auth(token)
        ).json()
        assert [group["group_id"] for group in listed["user_groups"]] == [
            created["group_id"]
        ]
        assert listed["user_groups"][0]["name"] == "Durable"
        read = client.get(
            f"/v1/instrument-groups/{created['group_id']}",
            headers=_auth(token),
        ).json()
        assert read == created
