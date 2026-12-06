# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The instrument registry lists only ids the contract accepts."""

from __future__ import annotations

import dataclasses
import logging

import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import instruments
from joseph.market_data.adapters import mock
from joseph.market_data.app import registry

_NOW = 1_795_278_000_000


class _ForeignNameVenue(mock.MockAdapter):
    """DEMO venue that also lists a symbol outside the contract alphabet."""

    async def list_instruments(self) -> list[instruments.Instrument]:
        """Lists the DEMO instruments plus one named in Chinese characters.

        Returns:
            The DEMO instruments followed by the invalid one.
        """
        rows = await super().list_instruments()
        first = rows[0]
        foreign = instruments.InstrumentId(
            instruments.Venue.MOCK, instruments.MarketType.PERP, "龙虾USDT"
        )
        bad = dataclasses.replace(
            first, key=dataclasses.replace(first.key, instrument_id=foreign)
        )
        return [*rows, bad]


def test_is_canonical_matches_contract_pattern() -> None:
    """Ids outside the contract alphabet are not canonical."""
    good = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
    bad = instruments.InstrumentId(
        instruments.Venue.BINANCE, instruments.MarketType.PERP, "龙虾USDT"
    )
    assert instruments.is_canonical(good)
    assert not instruments.is_canonical(bad)


async def test_registry_skips_and_logs_invalid_ids(
    caplog: pytest.LogCaptureFixture,
) -> None:
    """Invalid ids are left out of listings and searches and logged once.

    Args:
        caplog: Captures the registry's warnings.
    """
    venue = _ForeignNameVenue(clock_lib.ManualClock(_NOW))
    catalog = registry.InstrumentRegistry({venue.venue: venue})
    try:
        with caplog.at_level(logging.WARNING):
            rows = await catalog.all_instruments()
            again = await catalog.all_instruments(instruments.Venue.MOCK)
            found = await catalog.search("龙虾")
        assert rows
        assert all(instruments.is_canonical(r.instrument_id) for r in rows)
        assert len(again) == len(rows)
        assert found == []
        skipped = [r for r in caplog.records if "龙虾USDT" in r.getMessage()]
        assert len(skipped) == 1
    finally:
        await catalog.close()
        await venue.close()
