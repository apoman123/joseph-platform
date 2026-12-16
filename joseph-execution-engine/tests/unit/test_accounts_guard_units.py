# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the account-service guard branches the suite leaves open."""

from __future__ import annotations

import pytest

from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.testing import harness

_TENANT_A = harness.TENANT_A


async def _health_down() -> enums.HealthState:
    """Reports the venue as down.

    Returns:
        Never; the call always raises.

    Raises:
        errors.ExecutionError: Always.
    """
    raise errors.ExecutionError("VENUE_UNAVAILABLE", "down")


async def test_health_failure_maps_to_unavailable(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failing health query reports the account UNAVAILABLE."""
    h = harness.build()
    monkeypatch.setattr(h.container.paper, "health", _health_down)
    summary = await h.container.services.accounts.summary(
        _TENANT_A, harness.PAPER_A
    )
    assert summary["health"] == enums.HealthState.UNAVAILABLE.value


async def test_connect_start_rejects_unsupported_venue() -> None:
    """A venue outside the supported list is VALIDATION_FAILED."""
    h = harness.build()
    with pytest.raises(errors.ExecutionError) as caught:
        await h.container.services.accounts.connect_start(
            _TENANT_A, "NOPE", "x", {"api_key": "k"}, True
        )
    assert caught.value.code == "VALIDATION_FAILED"


async def test_connect_start_requires_credentials() -> None:
    """A connection without credentials is VALIDATION_FAILED."""
    h = harness.build()
    with pytest.raises(errors.ExecutionError) as caught:
        await h.container.services.accounts.connect_start(
            _TENANT_A, "binance", "x", {}, True
        )
    assert caught.value.code == "VALIDATION_FAILED"


async def test_revoke_paper_account_conflicts() -> None:
    """Paper accounts cannot be revoked: CONFLICT."""
    h = harness.build()
    with pytest.raises(errors.ExecutionError) as caught:
        await h.container.services.accounts.revoke(_TENANT_A, harness.PAPER_A)
    assert caught.value.code == "CONFLICT"
