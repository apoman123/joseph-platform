# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""System test: the data-provenance guard of the BTC parity window.

The locked BTC parity test (``test_btc_ema_cross_tv_parity.py``)
compares the engine against a TradingView record over
``binance:spot:BTCUSDT`` 1h bars from 2026-06-01 to 2026-12-10. The
record means nothing while the platform candles of that window differ
from the ones it was cut from: the 2026-12 ETH/SOL divergence
diagnosis attributed a flipped reversal to K-lines that differed by at
least one tick at the signal bar, while the broker's reversal margin
check stayed TV-faithful and BTC-locked. This module fetches the very
same window through ``GET /v1/candles`` on the live engine and locks
the batch's provenance:

- complete: the window's 4608 hourly bars, first start and last end on
  the window edges;
- gap-free: the batch reports no missing-bar gaps and every
  consecutive pair of bars steps exactly one hour;
- unrevised: the contract's provenance fields carry no corrections —
  every bar ``revision`` 0 and ``is_final``, ``LIVE`` in its feed
  state, the batch ``RAW`` in price basis. The contract exposes no
  deeper revision history: ``revision`` is the venue's correction
  counter for the bar, so 0 everywhere is the strongest unrevised
  claim it makes.

The OHLC snapshot test locks the window's exact prices as one digest;
a later divergence is then attributed data-vs-logic in minutes.

Provenance procedure when re-recording a TV reference: fetch this
window through the same endpoint, run ``_ohlc_snapshot`` over the
batch, and commit the digest beside the new reference, replacing
``LOCKED_OHLC_SNAPSHOT``. When a parity divergence later appears,
recompute the digest of the window the record was cut from: unchanged
means the platform candles did not move and the divergence is
logic-side; changed means the K-lines moved — a revision, a re-poll or
a different venue path — and the data, not the broker, is the first
suspect. A changed ``feed_state`` or ``source`` likewise marks a
different data path and must be consciously re-locked.

The engine must already listen on ``JOSEPH_ENGINE_URL`` (default
``http://127.0.0.1:8000``) and answer ``JOSEPH_ENGINE_TOKEN``
(default ``dev-engine-token``). Without a reachable engine the module
skips cleanly, so CI without one does not fail.
"""

from __future__ import annotations

import decimal
import hashlib
import itertools
import os
from collections.abc import Iterator
from typing import Any

import httpx
import pytest

INSTRUMENT_ID = "binance:spot:BTCUSDT"
"""The parity run's instrument — must match the parity test's window."""

TIMEFRAME = "1h"
"""The parity run's bar resolution — must match the parity test."""

WINDOW_FROM_MS = 1_780_272_000_000
"""The window's inclusive start, 2026-06-01T00:00Z — the parity run's."""

WINDOW_TO_MS = 1_796_860_800_000
"""The window's exclusive end, 2026-12-10T00:00Z — the parity run's."""

STEP_MS = 3_600_000
"""One hourly bar's width in milliseconds."""

EXPECTED_BARS = 4_608
"""The bars the window holds: (WINDOW_TO_MS - WINDOW_FROM_MS) / STEP_MS."""

QUERY_LIMIT = 5_000
"""The API's maximum bars, so the 4608-bar window is never truncated."""

LOCKED_OHLC_SNAPSHOT = (
    "f3a35e743634eeab32fe3d1dd114a96dabdce488ac716b7f2b127cc30c89a4f3"
)
"""The SHA-256 of the window's OHLC series, recorded with the parity run."""


@pytest.fixture(scope="module")
def engine() -> Iterator[httpx.Client]:
    """Yields an authenticated client for a reachable live engine.

    The module skips when nothing answers ``JOSEPH_ENGINE_URL``, so CI
    without a running engine does not fail — the same convention as the
    parity test it guards.

    Yields:
        A client preset with the engine base URL and bearer token.
    """
    url = os.environ.get("JOSEPH_ENGINE_URL", "http://127.0.0.1:8000")
    token = os.environ.get("JOSEPH_ENGINE_TOKEN", "dev-engine-token")
    try:
        probe = httpx.get(f"{url}/health", timeout=5.0)
    except httpx.HTTPError as error:
        pytest.skip(f"no engine at {url}: {error}")
    if probe.status_code != 200:
        pytest.skip(f"engine at {url} answered {probe.status_code}")
    headers = {"Authorization": f"Bearer {token}"}
    with httpx.Client(base_url=url, headers=headers, timeout=120.0) as client:
        yield client


@pytest.fixture(scope="module")
def batch(engine: httpx.Client) -> dict[str, Any]:
    """Fetches the parity window's candle batch once for the module.

    Args:
        engine: Client for the reachable live engine.

    Returns:
        The parsed ``CandleBatch`` contract of the run window.
    """
    response = engine.get(
        "/v1/candles",
        params={
            "instrument_id": INSTRUMENT_ID,
            "tf": TIMEFRAME,
            "from_ms": WINDOW_FROM_MS,
            "to_ms": WINDOW_TO_MS,
            "limit": QUERY_LIMIT,
        },
    )
    assert response.status_code == 200, response.text
    result: dict[str, Any] = response.json()
    return result


def _price(value: str) -> str:
    """Normalizes one contract price to plain decimal notation.

    Args:
        value: The contract's decimal string.

    Returns:
        The value with trailing zeros stripped, never in exponent form,
        so the digest tracks prices and not the formatter's padding.
    """
    return format(decimal.Decimal(value).normalize(), "f")


def _ohlc_snapshot(candles: list[dict[str, Any]]) -> str:
    """Hashes the window's OHLC series into one digest.

    Args:
        candles: The batch's candles, ascending.

    Returns:
        The SHA-256 hex digest of one ``start_ms:open:high:low:close``
        row per bar — the snapshot the provenance procedure records.
    """
    rows = [
        f"{candle['start_ms']}:{_price(candle['open'])}:"
        f"{_price(candle['high'])}:{_price(candle['low'])}:"
        f"{_price(candle['close'])}"
        for candle in candles
    ]
    return hashlib.sha256("\n".join(rows).encode("utf-8")).hexdigest()


def test_parity_window_candles_are_complete(batch: dict[str, Any]) -> None:
    """Locks the window's bar count and its exact edges."""
    candles: list[dict[str, Any]] = batch["candles"]
    assert len(candles) == EXPECTED_BARS
    assert candles[0]["start_ms"] == WINDOW_FROM_MS
    assert candles[-1]["end_ms"] == WINDOW_TO_MS


def test_parity_window_candles_are_gap_free(batch: dict[str, Any]) -> None:
    """Locks gap-free hourly continuity across the whole window."""
    assert batch["complete"] is True
    assert batch["gaps"] == []
    candles: list[dict[str, Any]] = batch["candles"]
    steps = {
        following["start_ms"] - current["start_ms"]
        for current, following in itertools.pairwise(candles)
    }
    assert steps == {STEP_MS}


def test_parity_window_candles_are_unrevised(batch: dict[str, Any]) -> None:
    """Locks that no bar was revised, replayed or left unconfirmed."""
    candles: list[dict[str, Any]] = batch["candles"]
    revised = [
        candle["start_ms"] for candle in candles if candle["revision"] != 0
    ]
    assert not revised, f"revised bars at {revised[:5]}"
    unconfirmed = [
        candle["start_ms"] for candle in candles if not candle["is_final"]
    ]
    assert not unconfirmed, f"unconfirmed bars at {unconfirmed[:5]}"
    states = {candle["feed_state"] for candle in candles}
    assert states == {"LIVE"}, f"non-live candles at {sorted(states)}"
    assert batch["feed_state"] == "LIVE"
    assert batch["price_adjustment"] == "RAW"


def test_parity_window_ohlc_snapshot_matches_the_locked_one(
    batch: dict[str, Any],
) -> None:
    """Locks the window's OHLC values against the recorded digest."""
    # A mismatch means the platform candles moved since the parity
    # record was cut: re-attribute data-vs-logic (module docstring)
    # before trusting either side, and re-lock via the procedure.
    candles: list[dict[str, Any]] = batch["candles"]
    snapshot = _ohlc_snapshot(candles)
    assert snapshot == LOCKED_OHLC_SNAPSHOT, (
        f"the parity window's OHLC moved: now {snapshot}, locked "
        f"{LOCKED_OHLC_SNAPSHOT}"
    )
