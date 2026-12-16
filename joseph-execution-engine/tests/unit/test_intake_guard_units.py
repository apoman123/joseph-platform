# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the signal-intake guard branches the suite leaves open."""

from __future__ import annotations

import decimal
from typing import cast

import pytest

from joseph_execution.domain import deployments
from joseph_execution.domain import enums
from joseph_execution.domain import market
from joseph_execution.testing import harness

_Decimal = decimal.Decimal
_TENANT_A = harness.TENANT_A


def _body(h: harness.Harness, **overrides: object) -> dict[str, object]:
    """Builds a contract entry signal for tenant A.

    Args:
        h: Harness whose clock dates the bar close.
        **overrides: Signal fields that replace the defaults.

    Returns:
        A LONG entry signal at 95000 with stop 94000 and target 97000.
    """
    body: dict[str, object] = {
        "signal_id": "sig-1",
        "tenant_id": "tenant-a",
        "strategy_version_id": "ema-trend-long:v3",
        "instrument_id": harness.BTC,
        "direction": "LONG",
        "kind": "ENTRY_CONFIRMED",
        "mode": "PAPER",
        "bar_close_ms": h.clock.now_ms() - 1_000,
        "entry_price": "95000",
        "stop_price": "94000",
        "target_price": "97000",
    }
    body.update(overrides)
    return body


def _deploy(
    h: harness.Harness,
    account_id: str = harness.PAPER_A,
    mode: enums.DeploymentMode = enums.DeploymentMode.PAPER,
    sizing: deployments.SizingModel | None = None,
) -> deployments.Deployment:
    """Deploys the test strategy on a tenant A account.

    Args:
        h: Harness.
        account_id: Account the deployment runs on.
        mode: Deployment mode.
        sizing: Sizing model; defaults to risking 0.5% of equity.

    Returns:
        The created deployment.
    """
    return h.container.services.deployments.create(
        _TENANT_A,
        "ema-trend-long:v3",
        account_id,
        mode,
        deployments.DeploymentLimits(
            _Decimal(50000), 3, _Decimal(1000), (harness.BTC,), _Decimal(5)
        ),
        sizing or deployments.SizingModel("RISK_PCT", risk_pct=_Decimal("0.5")),
    )


def _error_code(result: dict[str, object]) -> str:
    """Extracts the error code of the first result row.

    Args:
        result: Intake response body.

    Returns:
        The ``code`` of the first row's ``error`` object.
    """
    rows = cast(list[dict[str, object]], result["results"])
    error = cast(dict[str, object], rows[0]["error"])
    return str(error["code"])


async def _quote_none(instrument_id: str) -> market.MarketQuote | None:
    """Reports no quote.

    Args:
        instrument_id: Instrument (ignored).

    Returns:
        Always ``None``.
    """
    return None


async def test_unknown_instrument_is_rejected() -> None:
    """A signal without instrument metadata is rejected per deployment."""
    h = harness.build()
    _deploy(h)
    result = await h.container.services.intake.ingest(
        _body(h, instrument_id="mock:perp:NOPE", signal_id="u1")
    )
    assert _error_code(result) == "MARKET_STALE"


async def test_missing_entry_reference_is_rejected(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Without entry price or quote the signal cannot be sized."""
    h = harness.build()
    _deploy(h)
    monkeypatch.setattr(h.market, "quote", _quote_none)
    result = await h.container.services.intake.ingest(
        _body(h, entry_price=None, signal_id="n1")
    )
    assert _error_code(result) == "MARKET_STALE"


async def test_risk_pct_without_stop_is_rejected() -> None:
    """RISK_PCT sizing needs a stop price to risk against."""
    h = harness.build()
    _deploy(h)
    result = await h.container.services.intake.ingest(
        _body(h, stop_price=None, signal_id="s1")
    )
    assert _error_code(result) == "VALIDATION_FAILED"


async def test_size_below_minimum_is_rejected() -> None:
    """A quantity below the instrument minimum is refused."""
    h = harness.build()
    _deploy(
        h,
        sizing=deployments.SizingModel("RISK_PCT", risk_pct=_Decimal("0.0001")),
    )
    result = await h.container.services.intake.ingest(_body(h, signal_id="m1"))
    assert _error_code(result) == "VALIDATION_FAILED"


async def test_unknown_equity_cannot_size() -> None:
    """An AUTO_LIVE deployment on an equity-less account cannot size."""
    h = harness.build()
    services = h.container.services
    summary = await services.accounts.connect_start(
        _TENANT_A,
        "binance",
        "Main",
        {"api_key": "key-1", "api_secret": "secret-1"},
        True,
    )
    account_id = str(summary["account_id"])
    _deploy(
        h,
        account_id=account_id,
        mode=enums.DeploymentMode.AUTO_LIVE,
    )
    result = await services.intake.ingest(
        _body(h, mode="AUTO_LIVE", signal_id="e1")
    )
    assert _error_code(result) == "VALIDATION_FAILED"
