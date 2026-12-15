# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Error branches of the Kraken depth parsers and decoder."""

from __future__ import annotations

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import kraken
from joseph.market_data.domain import local_book

GOOD_PAIR = instruments.InstrumentId.parse("kraken:spot:XBTUSD")
"""A canonical Kraken spot pair."""


def test_pair_accepts_only_kraken_spot_instruments() -> None:
    """Only Kraken spot pairs convert; foreign venues and perps refuse."""
    assert kraken.pair(GOOD_PAIR) == "XBTUSD"
    foreign = instruments.InstrumentId.parse("binance:spot:XBTUSD")
    perp = instruments.InstrumentId.parse("kraken:perp:XBTUSD")
    with pytest.raises(errors.ValidationFailedError):
        kraken.pair(foreign)
    with pytest.raises(errors.ValidationFailedError):
        kraken.pair(perp)


def test_failure_maps_message_kinds() -> None:
    """Error lists map to throttle, unknown-pair or unavailable errors."""
    assert isinstance(kraken.failure([7]), errors.VenueUnavailableError)
    assert isinstance(
        kraken.failure(["EAPI:Rate limit exceeded"]), errors.RateLimitedError
    )
    assert isinstance(
        kraken.failure(["EService:Throttled"]), errors.RateLimitedError
    )
    assert isinstance(
        kraken.failure(["EQuery:Unknown asset pair"]),
        errors.ValidationFailedError,
    )
    rejected = kraken.failure(["EGeneral:Temporary problem"])
    assert isinstance(rejected, errors.VenueUnavailableError)
    assert "rejected" in rejected.message


def test_v2_symbol_renames_known_bases_and_needs_a_slash() -> None:
    """WebSocket names rename known bases and refuse pairless names."""
    assert kraken.v2_symbol("XBT/USD") == "BTC/USD"
    assert kraken.v2_symbol("XDG/USDT") == "DOGE/USDT"
    assert kraken.v2_symbol("XBTUSD") is None


def test_unknown_pair_detection() -> None:
    """Subscription failures name unknown pairs case-insensitively."""
    assert kraken._unknown_pair("Currency pair not supported: X")
    assert kraken._unknown_pair("Unknown pair")
    assert not kraken._unknown_pair("EGeneral:Temporary problem")


def test_parse_pair_rejects_malformed_replies() -> None:
    """Malformed AssetPairs replies fail before the pair lookup."""
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_pair(200, '["not", "an", "object"]', "XBTUSD")
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_pair(
            200, '{"error":["EGeneral:Temp"], "result":{}}', "XBTUSD"
        )
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_pair(500, '{"error":[], "result":{}}', "XBTUSD")
    with pytest.raises(errors.ValidationFailedError):
        kraken.parse_pair(
            200,
            '{"error":[], "result":{"X":{"altname":"OTHER",'
            '"wsname":"XBT/USD"}}}',
            "XBTUSD",
        )


def test_parse_pair_reads_the_alternate_name() -> None:
    """A matching alternate name yields its v2 symbol."""
    body = (
        '{"error":[], "result":{"XBTUSD":{"altname":"XBTUSD",'
        '"wsname":"XBT/USD"}}}'
    )
    assert kraken.parse_pair(200, body, "XBTUSD") == "BTC/USD"


def test_parse_snapshot_rejects_malformed_books() -> None:
    """Depth replies fail on bad shapes, statuses and rows."""
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(200, '["not", "an", "object"]', 0)
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(200, '{"error":[], "result":[]}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(200, '{"error":[], "result":{"X":[]}}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(
            200, '{"error":[], "result":{"X":{"bids":{},"asks":[]}}}', 0
        )
    with pytest.raises(errors.VenueUnavailableError):
        kraken.parse_snapshot(
            200,
            '{"error":[], "result":{"X":{"bids":[["1","2",0.5]],"asks":[]}}}',
            0,
        )


def test_parse_snapshot_reads_venue_times() -> None:
    """A valid Depth reply marks the newest level as the venue time."""
    body = (
        '{"error":[], "result":{"X":{"bids":[["100.0","2.0",'
        '1700000000]],"asks":[]}}}'
    )
    snapshot = kraken.parse_snapshot(200, body, 5000)
    assert snapshot.venue_ts_ms == 1700000000 * 1000
    assert snapshot.received_at_ms == 5000
    assert len(snapshot.bids) == 1


def test_shape_checks_pushed_levels() -> None:
    """Pushed book levels must be lists of number pairs."""
    with pytest.raises(errors.VenueUnavailableError):
        kraken._shape("not a list")
    with pytest.raises(errors.VenueUnavailableError):
        kraken._shape([7])
    with pytest.raises(errors.VenueUnavailableError):
        kraken._shape([{"price": True, "qty": 1}])
    assert kraken._shape([{"price": 1, "qty": 2}]) == [(1, 2)]


def test_decoder_frame_maps_failures_and_status() -> None:
    """Failed subscriptions and malformed pushes raise bounded errors."""
    decoder = kraken.Decoder("BTC/USD")
    with pytest.raises(errors.ValidationFailedError):
        decoder.frame(
            '{"success": false, "error": "Currency pair not supported"}', 0
        )
    with pytest.raises(errors.VenueUnavailableError):
        decoder.frame('{"success": false, "error": "EGeneral:Temp"}', 0)
    with pytest.raises(errors.VenueUnavailableError):
        decoder.frame('{"channel": "book", "type": "snapshot"}', 0)
    assert decoder.frame('{"channel": "ticker", "data": []}', 0) == []
    assert decoder.frame("[1, 2, 3]", 0) == []


def test_decoder_book_checks_checksums_and_kinds() -> None:
    """Book entries validate their shape, checksum and kind."""
    decoder = kraken.Decoder("BTC/USD")
    with pytest.raises(errors.VenueUnavailableError):
        decoder._book(7, "snapshot", 0)
    with pytest.raises(errors.VenueUnavailableError):
        decoder._book(
            {"symbol": "BTC/USD", "checksum": "x", "bids": [], "asks": []},
            "snapshot",
            0,
        )
    with pytest.raises(errors.VenueUnavailableError):
        decoder._book(
            {"symbol": "BTC/USD", "checksum": 5, "bids": [], "asks": []},
            "mystery",
            0,
        )
    assert (
        decoder._book(
            {"symbol": "ETH/USD", "checksum": 5, "bids": [], "asks": []},
            "snapshot",
            0,
        )
        is None
    )
    snapshot = decoder._book(
        {
            "symbol": "BTC/USD",
            "checksum": 5,
            "bids": [{"price": 100, "qty": 2}],
            "asks": [],
        },
        "snapshot",
        5000,
    )
    assert isinstance(snapshot, local_book.BookSnapshot)
    delta = decoder._book(
        {
            "symbol": "BTC/USD",
            "checksum": 6,
            "bids": [],
            "asks": [{"price": 101, "qty": 1}],
        },
        "update",
        5000,
    )
    assert isinstance(delta, local_book.BookDelta)
