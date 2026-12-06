# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Kraken order-book parsers, truncation, checksum and resync handling."""

from __future__ import annotations

from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import kraken
from joseph.market_data.domain import local_book


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Kraken fixtures, including a real capture."""
    for name, case in book_fixtures.cases("kraken"):
        book_fixtures.replay(
            name,
            case,
            kraken.Decoder(case["params"]["symbol"]),
            kraken.parse_snapshot,
            local_book.SequenceRule.UNSEQUENCED,
            kraken.LIVE_DEPTH,
        )


def test_maps_failures() -> None:
    """Maps unknown pairs, throttles and failed subscriptions."""
    with pytest.raises(errors.ValidationFailedError):
        kraken.parse_snapshot(200, '{"error":["EQuery:Unknown asset pair"]}', 0)
    with pytest.raises(errors.RateLimitedError):
        kraken.parse_snapshot(200, '{"error":["EAPI:Rate limit exceeded"]}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(
            500, '{"error":[],"result":{"X":{"asks":[],"bids":[]}}}', 0
        )
    decoder = kraken.Decoder("BTC/USD")
    with pytest.raises(errors.ValidationFailedError):
        decoder.frame(
            '{"error":"Currency pair not supported BTC/XYZ",'
            '"method":"subscribe","success":false}',
            0,
        )
    with pytest.raises(errors.VenueUnavailableError):
        decoder.frame(
            '{"error":"Internal","method":"subscribe","success":false}', 0
        )
    assert decoder.frame('{"channel":"heartbeat"}', 0) == []
    with pytest.raises(errors.ValidationFailedError):
        kraken.pair(instruments.InstrumentId.parse("kraken:perp:XBTUSD"))


def test_resolves_v2_symbols() -> None:
    """Resolves the v2 symbol of an alternate name from AssetPairs."""
    body = (
        '{"error":[],"result":{"XXBTZUSD":{"altname":"XBTUSD",'
        '"wsname":"XBT/USD"},"XETHZUSD":{"altname":"ETHUSD",'
        '"wsname":"ETH/USD"}}}'
    )
    assert kraken.parse_pair(200, body, "XBTUSD") == "BTC/USD"
    assert kraken.parse_pair(200, body, "ETHUSD") == "ETH/USD"
    with pytest.raises(errors.ValidationFailedError):
        kraken.parse_pair(200, body, "DOGEUSD")
