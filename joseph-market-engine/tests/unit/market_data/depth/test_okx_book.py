# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""OKX order-book parsers, resync and checksum handling."""

from __future__ import annotations

from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import okx
from joseph.market_data.domain import local_book


def test_replays_shared_fixtures(book_fixtures: Any) -> None:
    """Replays the OKX fixtures that the Rust suite replays too."""
    for name, case in book_fixtures.cases("okx"):
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        book_fixtures.replay(
            name,
            case,
            okx.Decoder(okx.inst_id(instrument)),
            okx.parse_snapshot,
            local_book.SequenceRule.LINKED,
            okx.LIVE_DEPTH,
        )


def test_maps_failures() -> None:
    """Maps unknown instruments, throttles and error events."""
    with pytest.raises(errors.ValidationFailedError):
        okx.parse_snapshot(200, '{"code":"51001","msg":"x","data":[]}', 0)
    with pytest.raises(errors.RateLimitedError):
        okx.parse_snapshot(429, '{"code":"50011","msg":"x","data":[]}', 0)
    decoder = okx.Decoder("BTC-USDT")
    with pytest.raises(errors.ValidationFailedError):
        decoder.frame('{"event":"error","code":"60018","msg":"x"}', 0)
    assert decoder.frame("pong", 0) == []


@pytest.mark.parametrize(
    "text",
    ["okx:spot:BTC-USDT-SWAP", "okx:perp:BTC-USDT", "okx:spot:btc-usdt"],
)
def test_rejects_malformed_ids(text: str) -> None:
    """Rejects IDs that are not ``BASE-QUOTE`` or ``BASE-USDT-SWAP``.

    Args:
        text: Instrument ID.
    """
    with pytest.raises(errors.ValidationFailedError):
        okx.inst_id(instruments.InstrumentId.parse(text))
