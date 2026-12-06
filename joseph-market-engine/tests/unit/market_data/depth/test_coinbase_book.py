# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Coinbase order-book parsers and connection sequence handling."""

from __future__ import annotations

from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import coinbase
from joseph.market_data.domain import local_book


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the Coinbase fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("coinbase"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        book_fixtures.replay(
            name,
            case,
            coinbase.Decoder(coinbase.product(instrument)),
            coinbase.parse_snapshot,
            local_book.SequenceRule.UNSEQUENCED,
            coinbase.LIVE_DEPTH,
        )


def _heartbeat(number: int) -> str:
    """Returns a heartbeat message numbered ``number``.

    Args:
        number: Connection sequence number.

    Returns:
        Message text.
    """
    return (
        '{"channel":"heartbeats","timestamp":"2026-12-06T14:59:27Z",'
        f'"sequence_num":{number},"events":[]}}'
    )


def test_maps_failures_and_checks_numbering() -> None:
    """Maps unknown products and ends the connection on a skipped number."""
    with pytest.raises(errors.ValidationFailedError):
        coinbase.parse_snapshot(404, '{"message":"NotFound"}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        coinbase.parse_snapshot(400, '{"message":"bad"}', 0)
    decoder = coinbase.Decoder("BTC-USD")
    with pytest.raises(errors.ValidationFailedError):
        decoder.frame('{"type":"error","message":"product not found"}', 0)
    assert decoder.frame(_heartbeat(5), 0) == []
    assert decoder.frame(_heartbeat(6), 0) == []
    with pytest.raises(errors.VenueUnavailableError):
        decoder.frame(_heartbeat(8), 0)
    with pytest.raises(errors.VenueUnavailableError):
        decoder.frame('{"channel":"heartbeats"}', 0)
    with pytest.raises(errors.ValidationFailedError):
        coinbase.product(
            instruments.InstrumentId.parse("coinbase:perp:BTC-USD")
        )


def test_keeps_the_rest_sequence() -> None:
    """Keeps the Exchange sequence in one-shot REST views."""
    snapshot = coinbase.parse_snapshot(
        200,
        '{"bids":[["1.0","1",1]],"asks":[["2","1",1]],"sequence":7,'
        '"time":"2023-11-14T22:13:20Z"}',
        5,
    )
    book = local_book.rest_book(
        instruments.InstrumentId.parse("coinbase:spot:BTC-USD"),
        coinbase.REST_SOURCE,
        snapshot,
        5,
    )
    assert book.venue_sequence == 7
    assert book.snapshot_ts_ms == 1_700_000_000_000
    assert book.to_contract()["bids"] == [["1", "1"]]
