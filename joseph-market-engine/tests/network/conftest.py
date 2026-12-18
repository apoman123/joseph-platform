# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared hooks for the live network tests.

Some venues refuse whole regions: Binance answers the hosted CI runners
with HTTP 451 (Unavailable For Legal Reasons), and the TWSE and TPEx
endpoints plus the Nasdaq screener API refuse cloud egress at the
connection level. Such a refusal says where the test ran, not whether
the adapter works, so it is reported as a skip that names the refusal
instead of as a failure.
"""

from __future__ import annotations

import re
from collections.abc import Generator

import httpx
import pytest

from joseph.domain import errors
from joseph.market_data.adapters import http

_LEGAL_BLOCK = 451
_LEGAL_BLOCK_TEXT = re.compile(r"\b451\b")
_CI_REFUSED_SOURCES = re.compile(r"\b(twse|tpex|nasdaq)\b", re.IGNORECASE)
_NETWORK_REFUSAL = re.compile(r"unreachable:|timed out on")


def _refused_for_region(error: BaseException | None) -> bool:
    """Returns whether an error chain is a venue's HTTP 451 refusal.

    Args:
        error: The raised error.

    Returns:
        True when the error or one of its causes is an HTTP 451 answer.
    """
    seen: set[int] = set()
    while error is not None and id(error) not in seen:
        seen.add(id(error))
        if isinstance(error, http.HttpStatusError):
            if error.status_code == _LEGAL_BLOCK:
                return True
        elif isinstance(error, httpx.HTTPStatusError):
            if error.response.status_code == _LEGAL_BLOCK:
                return True
        elif _LEGAL_BLOCK_TEXT.search(str(error)) and "GET http" in str(error):
            # CCXT reports the status inside its message:
            # "binanceusdm GET https://... 451 {...}".
            return True
        error = error.__cause__ or error.__context__
    return False


def _refused_by_ci_network(error: BaseException | None) -> bool:
    """Returns whether an error chain is a connection-level cloud refusal.

    The hosted-CI runners egress from cloud ranges that the TWSE and TPEx
    endpoints and the Nasdaq screener API refuse or drop, while the crypto
    venues answer them. Such a refusal says where the test ran, not
    whether the adapter works.

    Args:
        error: The raised error.

    Returns:
        True when a VenueUnavailableError names one of those sources and
        carries a connection-level failure signature.
    """
    seen: set[int] = set()
    while error is not None and id(error) not in seen:
        seen.add(id(error))
        if isinstance(error, errors.VenueUnavailableError):
            message = str(error)
            if _CI_REFUSED_SOURCES.search(message) and _NETWORK_REFUSAL.search(
                message
            ):
                return True
        error = error.__cause__ or error.__context__
    return False


def _regional_skip_reason(error: BaseException | None) -> str | None:
    """Returns the skip reason when a source refused this network.

    Args:
        error: The raised error.

    Returns:
        The reason naming the refusal — an HTTP 451 regional answer or a
        connection-level refusal from a known source — or ``None`` when
        the failure is a genuine one.
    """
    if _refused_for_region(error):
        return "the venue refused this network region with HTTP 451"
    if _refused_by_ci_network(error):
        return (
            "this source refuses the test network at the connection level; "
            "the venue-probe artifact records runner reachability"
        )
    return None


@pytest.hookimpl(wrapper=True)
def pytest_runtest_makereport(
    item: pytest.Item, call: pytest.CallInfo[None]
) -> Generator[None, pytest.TestReport, pytest.TestReport]:
    """Reports a regional network refusal as a skip instead of a failure.

    A new-style hook wrapper: the bare ``yield`` hands control to the
    default report hook and receives its report.

    Args:
        item: The test item.
        call: The finished test phase.

    Returns:
        The report, marked skipped when the venue refused the region.
    """
    del item  # Unused; part of the hook signature.
    report = yield
    if report.failed and call.excinfo is not None:
        reason = _regional_skip_reason(call.excinfo.value)
        if reason is not None:
            report.outcome = "skipped"
            report.longrepr = (
                str(report.fspath),
                report.location[1] or 0,
                f"Skipped: {reason}",
            )
    return report
