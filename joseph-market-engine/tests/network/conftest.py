# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared hooks for the live network tests.

Some venues refuse whole regions with HTTP 451 (Unavailable For Legal
Reasons); Binance does so for the hosted CI runners. Such a refusal says
where the test ran, not whether the adapter works, so it is reported as a
skip that names the venue's answer instead of as a failure.
"""

from __future__ import annotations

import re
from collections.abc import Generator

import httpx
import pytest

from joseph.market_data.adapters import http

_LEGAL_BLOCK = 451
_LEGAL_BLOCK_TEXT = re.compile(r"\b451\b")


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


@pytest.hookimpl(wrapper=True)
def pytest_runtest_makereport(
    item: pytest.Item, call: pytest.CallInfo[None]
) -> Generator[None, pytest.TestReport, pytest.TestReport]:
    """Reports an HTTP 451 refusal as a skip instead of a failure.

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
    if (
        report.failed
        and call.excinfo is not None
        and _refused_for_region(call.excinfo.value)
    ):
        report.outcome = "skipped"
        report.longrepr = (
            str(report.fspath),
            report.location[1] or 0,
            "Skipped: the venue refused this network region with HTTP 451",
        )
    return report
