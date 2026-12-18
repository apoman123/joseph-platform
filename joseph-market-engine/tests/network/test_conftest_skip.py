# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the network conftest's regional-refusal skip logic.

These exercise the pure decision helpers and the report hook directly with
synthetic errors — no network access — so they run in the ordinary suite
without the JOSEPH_NETWORK_TESTS gate.
"""

from __future__ import annotations

import importlib.util
import pathlib
import types

import httpx
import pytest

from joseph.domain import errors

_CONFTEST_PATH = pathlib.Path(__file__).parent / "conftest.py"


def _load_conftest() -> types.ModuleType:
    """Loads tests/network/conftest.py as a standalone module.

    Returns:
        The conftest module object.
    """
    spec = importlib.util.spec_from_file_location(
        "network_test_conftest", _CONFTEST_PATH
    )
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


conftest = _load_conftest()


def _http_status_error(status: int) -> httpx.HTTPStatusError:
    """Builds an httpx status error for the given code.

    Args:
        status: The HTTP status code.

    Returns:
        A constructed HTTPStatusError.
    """
    request = httpx.Request("GET", f"https://venue.example/{status}")
    response = httpx.Response(status, request=request)
    return httpx.HTTPStatusError("refused", request=request, response=response)


def _failed_report() -> types.SimpleNamespace:
    """Builds a minimal failed-test report stand-in.

    Returns:
        The report namespace the hook rewrites.
    """
    return types.SimpleNamespace(
        failed=True,
        fspath="tests/network/test_x.py",
        location=(None, 7, "test_x"),
        outcome="failed",
        longrepr=None,
    )


def _call_with(value: BaseException) -> types.SimpleNamespace:
    """Builds a minimal finished-phase stand-in carrying one exception.

    Args:
        value: The exception the phase raised.

    Returns:
        The call namespace the hook reads.
    """
    return types.SimpleNamespace(excinfo=types.SimpleNamespace(value=value))


def _run_hook(call: types.SimpleNamespace) -> types.SimpleNamespace:
    """Drives the report hook with a synthetic failing report.

    Args:
        call: The finished-phase stand-in.

    Returns:
        The report the hook produced.
    """
    generator = conftest.pytest_runtest_makereport(
        types.SimpleNamespace(), call
    )
    next(generator)
    report = _failed_report()
    with pytest.raises(StopIteration) as stopped:
        generator.send(report)
    result = stopped.value.value
    assert isinstance(result, types.SimpleNamespace)
    return result


def test_allowlist_sources_with_network_signature_skip() -> None:
    """TWSE, TPEx and Nasdaq connection refusals become skips."""
    messages = (
        "twse MIS unreachable: ConnectError",
        "tpex unreachable: ConnectError",
        "tpex timed out on /v1/tpex_mainboard_quotes",
        "nasdaq.com timed out on /api/screener/stocks",
    )
    for message in messages:
        reason = conftest._regional_skip_reason(
            errors.VenueUnavailableError(message)
        )
        assert reason is not None, message
        assert "connection level" in reason


def test_crypto_refusals_stay_strict() -> None:
    """The same signature from a crypto venue is still a failure."""
    for message in (
        "binance unreachable: ConnectError",
        "bitget archive unreachable: ConnectTimeout",
        "hyperliquid timed out on /v1/candles",
    ):
        assert (
            conftest._regional_skip_reason(
                errors.VenueUnavailableError(message)
            )
            is None
        ), message


def test_data_level_errors_from_allowlist_sources_stay_strict() -> None:
    """A non-network message from a listed source is still a failure."""
    reason = conftest._regional_skip_reason(
        errors.VenueUnavailableError("twse returned a non-object")
    )
    assert reason is None


def test_none_is_safe() -> None:
    """The helpers tolerate a missing error."""
    assert conftest._regional_skip_reason(None) is None
    assert not conftest._refused_by_ci_network(None)
    assert not conftest._refused_for_region(None)


def test_451_refusal_in_the_cause_chain_skips() -> None:
    """The pre-existing HTTP 451 behaviour is preserved through causes."""
    inner = errors.VenueUnavailableError("wrapped refusal")
    inner.__cause__ = _http_status_error(451)
    reason = conftest._regional_skip_reason(inner)
    assert reason == "the venue refused this network region with HTTP 451"


def test_ccxt_451_text_refusal_is_recognized() -> None:
    """CCXT reports a regional refusal inside its message text."""
    error = RuntimeError(
        "binanceusdm GET https://api.binance.com/fapi/v1/fundingInfo 451 {}"
    )
    assert conftest._refused_for_region(error)


def test_hook_rewrites_a_matching_failure_to_a_skip() -> None:
    """The report hook marks a matching failure skipped with the reason."""
    report = _run_hook(
        _call_with(
            errors.VenueUnavailableError("tpex unreachable: ConnectError")
        )
    )
    assert report.outcome == "skipped"
    assert "connection level" in report.longrepr[2]


def test_hook_preserves_the_451_skip_reason() -> None:
    """The report hook keeps the pre-existing 451 wording."""
    inner = errors.VenueUnavailableError("wrapped refusal")
    inner.__cause__ = _http_status_error(451)
    report = _run_hook(_call_with(inner))
    assert report.outcome == "skipped"
    assert "451" in report.longrepr[2]


def test_hook_leaves_unmatched_failures_alone() -> None:
    """The report hook passes genuine failures through untouched."""
    report = _run_hook(
        _call_with(
            errors.VenueUnavailableError("binance unreachable: ConnectError")
        )
    )
    assert report.outcome == "failed"
