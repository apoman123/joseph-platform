# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The watchlist API (``/v1/watchlists``) on the DEMO app.

Runs on SQLite, and on PostgreSQL when ``JOSEPH_TEST_POSTGRES_URL`` is set
(the ``postgres_databases`` fixture moves the app's database there).
"""

from __future__ import annotations

from collections.abc import Callable
from typing import Any
from typing import TypeAlias

import pytest
from fastapi import testclient

from joseph.watchlists import models

Validate: TypeAlias = Callable[[str, str, object], None]

_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_SOL = "mock:perp:SOLUSD"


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
    """Creates a watchlist and checks the 201.

    Args:
        client: Test client.
        token: Bearer token.
        body: ``WatchlistInput``.

    Returns:
        The created ``Watchlist``.
    """
    response = client.post("/v1/watchlists", json=body, headers=_auth(token))
    assert response.status_code == 201, response.text
    created: dict[str, Any] = response.json()
    return created


def test_lifecycle_is_contract_valid(
    demo_client: testclient.TestClient,
    tokens: tuple[str, str],
    contract_validate: Validate,
) -> None:
    """A list is created, filled, sectioned, renamed, emptied and deleted."""
    token, _ = tokens
    created = _create(demo_client, token, {"name": "  Majors "})
    contract_validate("watchlist.schema.json", "Watchlist", created)
    assert created["name"] == "Majors"
    assert created["revision"] == 1
    assert created["sections"] == [
        {
            "section_id": "s1",
            "title": "",
            "collapsed": False,
            "instrument_ids": [],
        }
    ]
    wid = created["watchlist_id"]
    added = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": _BTC},
        headers=_auth(token),
    ).json()
    assert added["revision"] == 2
    again = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": _BTC},
        headers=_auth(token),
    ).json()
    assert again == added
    replaced = demo_client.put(
        f"/v1/watchlists/{wid}",
        json={
            "name": "Majors",
            "revision": 2,
            "sections": [
                {"instrument_ids": [_ETH]},
                {
                    "title": " Alts ",
                    "collapsed": True,
                    "instrument_ids": [_BTC],
                },
                {"section_id": "s1x", "title": "Later"},
            ],
        },
        headers=_auth(token),
    ).json()
    contract_validate("watchlist.schema.json", "Watchlist", replaced)
    assert [s["section_id"] for s in replaced["sections"]] == [
        "s1",
        "s2",
        "s1x",
    ]
    assert replaced["sections"][1]["title"] == "Alts"
    assert replaced["revision"] == 3
    into = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": _SOL, "section_id": "s2"},
        headers=_auth(token),
    ).json()
    assert into["sections"][1]["instrument_ids"] == [_BTC, _SOL]
    renamed = demo_client.put(
        f"/v1/watchlists/{wid}", json={"name": "Core"}, headers=_auth(token)
    ).json()
    assert renamed["name"] == "Core"
    assert renamed["sections"] == into["sections"]
    removed = demo_client.request(
        "DELETE",
        f"/v1/watchlists/{wid}/items",
        params={"instrument_id": _BTC},
        headers=_auth(token),
    ).json()
    assert removed["sections"][1]["instrument_ids"] == [_SOL]
    unchanged = demo_client.request(
        "DELETE",
        f"/v1/watchlists/{wid}/items",
        params={"instrument_id": _BTC},
        headers=_auth(token),
    ).json()
    assert unchanged["revision"] == removed["revision"]
    listed = demo_client.get("/v1/watchlists", headers=_auth(token)).json()
    contract_validate("watchlist.schema.json", "WatchlistList", listed)
    assert [w["watchlist_id"] for w in listed["watchlists"]] == [wid]
    assert (
        demo_client.delete(
            f"/v1/watchlists/{wid}", headers=_auth(token)
        ).status_code
        == 204
    )
    gone = demo_client.get(f"/v1/watchlists/{wid}", headers=_auth(token))
    assert gone.status_code == 404
    assert gone.json()["message"] == f"unknown watchlist {wid}"


def test_lists_belong_to_their_tenant_and_user(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Another tenant neither lists nor reaches a list; no token is 401."""
    first, second = tokens
    created = _create(demo_client, first, {"name": "Mine"})
    wid = created["watchlist_id"]
    other = demo_client.get("/v1/watchlists", headers=_auth(second)).json()
    assert other["watchlists"] == []
    for method, path in (
        ("GET", f"/v1/watchlists/{wid}"),
        ("DELETE", f"/v1/watchlists/{wid}"),
    ):
        response = demo_client.request(method, path, headers=_auth(second))
        assert response.status_code == 404
    assert demo_client.get("/v1/watchlists").status_code == 401


@pytest.mark.parametrize(
    ("body", "message"),
    [
        ({"name": "   "}, "name must have 1 to 64 characters"),
        ({"name": "x" * 65}, "name must have 1 to 64 characters"),
        ({"name": "L", "sections": []}, "a watchlist has 1 to 50 sections"),
        (
            {"name": "L", "sections": [{"title": f"t{i}"} for i in range(51)]},
            "a watchlist has 1 to 50 sections",
        ),
        (
            {"name": "L", "sections": [{"section_id": "bad id"}]},
            "sections[0].section_id must be 1 to 32 letters, digits, _ or -",
        ),
        (
            {
                "name": "L",
                "sections": [
                    {"section_id": "a"},
                    {"section_id": "a", "title": "B"},
                ],
            },
            "section id a is used twice",
        ),
        (
            {"name": "L", "sections": [{"title": "x" * 65}]},
            "sections[0].title must have at most 64 characters",
        ),
        (
            {"name": "L", "sections": [{}, {"title": "  "}]},
            "sections[1].title is empty; only the first section may be "
            "untitled",
        ),
        (
            {"name": "L", "sections": [{"instrument_ids": [_BTC, "BTCUSDT"]}]},
            "sections[0].instrument_ids[1] is not an instrument id such as "
            "binance:perp:BTCUSDT",
        ),
        (
            {
                "name": "L",
                "sections": [
                    {"instrument_ids": [_BTC]},
                    {"title": "Again", "instrument_ids": [_BTC]},
                ],
            },
            f"{_BTC} is listed twice",
        ),
        (
            {
                "name": "L",
                "sections": [
                    {
                        "instrument_ids": [
                            f"binance:perp:C{i}USDT" for i in range(1001)
                        ]
                    }
                ],
            },
            "a watchlist holds at most 1000 instruments",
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
        "/v1/watchlists", json=body, headers=_auth(tokens[0])
    )
    assert response.status_code == 422, response.text
    assert response.json()["code"] == "VALIDATION_FAILED"
    assert response.json()["message"] == message


def test_conflicts_and_unknown_sections(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """A stale revision is 409; an unknown section or list is 404."""
    token, _ = tokens
    wid = _create(demo_client, token, {"name": "L"})["watchlist_id"]
    stale = demo_client.put(
        f"/v1/watchlists/{wid}",
        json={"name": "L2", "revision": 7},
        headers=_auth(token),
    )
    assert stale.status_code == 409
    assert stale.json()["message"] == (
        f"watchlist {wid} is at revision 1, not 7"
    )
    section = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": _BTC, "section_id": "s9"},
        headers=_auth(token),
    )
    assert section.status_code == 404
    assert section.json()["message"] == f"watchlist {wid} has no section s9"
    malformed = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": "BTC"},
        headers=_auth(token),
    )
    assert malformed.status_code == 422
    assert malformed.json()["message"] == (
        "instrument_id is not an instrument id such as binance:perp:BTCUSDT"
    )
    unknown = demo_client.post(
        "/v1/watchlists/wl_0000000000000000/items",
        json={"instrument_id": _BTC},
        headers=_auth(token),
    )
    assert unknown.status_code == 404
    extra = demo_client.post(
        "/v1/watchlists", json={"name": "L", "x": 1}, headers=_auth(token)
    )
    assert extra.status_code == 422


def test_each_user_keeps_at_most_fifty_lists(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """The 51st list is refused with 409."""
    token, _ = tokens
    for index in range(models.MAX_WATCHLISTS):
        _create(demo_client, token, {"name": f"L{index}"})
    refused = demo_client.post(
        "/v1/watchlists", json={"name": "one more"}, headers=_auth(token)
    )
    assert refused.status_code == 409
    assert refused.json()["message"] == "a user keeps at most 50 watchlists"
    names = [
        w["name"]
        for w in demo_client.get("/v1/watchlists", headers=_auth(token)).json()[
            "watchlists"
        ]
    ]
    assert len(names) == models.MAX_WATCHLISTS


def test_full_list_refuses_another_item(
    demo_client: testclient.TestClient, tokens: tuple[str, str]
) -> None:
    """Adding to a list of 1000 instruments is refused."""
    token, _ = tokens
    full = [f"binance:perp:C{i}USDT" for i in range(models.MAX_INSTRUMENTS)]
    wid = _create(
        demo_client,
        token,
        {"name": "Full", "sections": [{"instrument_ids": full}]},
    )["watchlist_id"]
    response = demo_client.post(
        f"/v1/watchlists/{wid}/items",
        json={"instrument_id": _BTC},
        headers=_auth(token),
    )
    assert response.status_code == 422
    assert response.json()["message"] == (
        "a watchlist holds at most 1000 instruments"
    )
