# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""System tests for ``request.financial`` on the demo feed.

The system-test engines run without the Yahoo switch, so a financial
indicator saves, validates and runs end to end and reads ``na`` for
every bar (no prefetched period history) instead of failing; a bad
financial id is a compile diagnostic. Live AAPL values are covered by
the opt-in ``make test-network`` smoke, never here.
"""

from __future__ import annotations

import httpx

INDICATOR = """//@version=6
indicator("Financial Demo")
plot(request.financial(syminfo.tickerid, "TOTAL_REVENUE", "FQ"), "Revenue")
"""

FILTER = """//@version=6
indicator("Financial Filter")
eps = request.financial(syminfo.tickerid, "EARNINGS_PER_SHARE_DILUTED", "TTM")
alertcondition(eps > 0, "EPS positive")
plot(close)
"""


def _pine(script_id: str, kind: str, source: str) -> dict[str, object]:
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


def test_request_financial_indicator_runs_na_without_yahoo(
    market: httpx.Client,
) -> None:
    """A financial indicator validates, saves and runs as na.

    Args:
        market: Market engine client.
    """
    validated = market.post(
        "/v1/scripts/validate",
        json=_pine("fin-demo", "indicator", INDICATOR),
    )
    assert validated.status_code == 200, validated.text
    fetches = validated.json()["declaration"]["financial_requests"]
    assert fetches[0]["financial_id"] == "TOTAL_REVENUE"
    assert fetches[0]["period"] == "FQ"
    saved = market.post(
        "/v1/scripts", json=_pine("fin-demo", "indicator", INDICATOR)
    )
    assert saved.status_code == 201, saved.text
    run = market.post(
        "/v1/scripts/fin-demo/run",
        json={"instrument_id": "mock:perp:BTCUSD", "tf": "5m", "limit": 20},
    )
    assert run.status_code == 200, run.text
    points = run.json()["plots"][0]["points"]
    assert points and all(point["value"] is None for point in points)


def test_request_financial_filter_saves_and_bad_id_is_diagnostic(
    market: httpx.Client,
) -> None:
    """A financial filter saves; an unknown id is a compile error.

    Args:
        market: Market engine client.
    """
    saved = market.post(
        "/v1/scripts", json=_pine("fin-filter", "filter", FILTER)
    )
    assert saved.status_code == 201, saved.text
    bad = market.post(
        "/v1/scripts/validate",
        json=_pine(
            "fin-bad",
            "indicator",
            INDICATOR.replace("TOTAL_REVENUE", "NO_SUCH_ID"),
        ),
    )
    assert bad.status_code == 422, bad.text
    assert "no financial id" in bad.json()["diagnostics"][0]["message"]
