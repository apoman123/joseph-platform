# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Malformed venue replies become ``VENUE_UNAVAILABLE``, not HTTP 500."""

from __future__ import annotations

import decimal

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters import base
from joseph.market_data.adapters import kraken


@pytest.mark.parametrize(
    "failure",
    [
        KeyError("nextFundingTime"),
        ValueError("could not convert string"),
        decimal.InvalidOperation(),
        IndexError("list index out of range"),
        TypeError("'NoneType' object is not subscriptable"),
    ],
    ids=lambda failure: type(failure).__name__,
)
async def test_maps_malformed_replies(failure: Exception) -> None:
    """Reports a missing field or bad number as the venue's fault.

    Args:
        failure: Error the adapter raised while reading the reply.
    """

    async def call() -> None:
        """Fails like an adapter reading a malformed reply.

        Raises:
            Exception: ``failure``.
        """
        raise failure

    with pytest.raises(errors.VenueUnavailableError, match="malformed"):
        await base.guard_payload(instruments.Venue.BYBIT, call())


async def _missing() -> None:
    """Fails with a domain error.

    Raises:
        errors.NotFoundError: Always.
    """
    raise errors.NotFoundError("unlisted")


async def _value() -> int:
    """Returns a value.

    Returns:
        One.
    """
    return 1


async def test_passes_domain_errors_and_values() -> None:
    """Leaves domain errors and results unchanged."""
    with pytest.raises(errors.NotFoundError):
        await base.guard_payload(instruments.Venue.BYBIT, _missing())
    assert await base.guard_payload(instruments.Venue.BYBIT, _value()) == 1


def test_reads_short_kraken_lists() -> None:
    """Returns ``None`` for a ticker list shorter than the index."""
    row = {"v": ["123.4"], "c": ["45990.1", "0.1"]}
    assert kraken._item(row, "v", 1) is None
    assert kraken._item(row, "c", 0) == "45990.1"
    assert kraken._item(row, "b", 0) is None
