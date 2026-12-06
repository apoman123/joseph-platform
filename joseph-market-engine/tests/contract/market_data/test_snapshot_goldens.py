# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Keeps the venue snapshot goldens equal to the Python adapters' output.

The Rust ticker adapters replay the same cases
(``fixtures/snapshots/{venue}/*.json``) and must produce their
``expected`` JSON, so a Python change that alters a snapshot must
regenerate them with ``tools/market_snapshot_goldens.py``.
"""

from __future__ import annotations

import importlib.util
import pathlib
import types

import pytest

_ROOT = pathlib.Path(__file__).resolve().parents[4]
_CASES = sorted(
    (_ROOT / "joseph-market-engine" / "fixtures" / "snapshots").glob("*/*.json")
)


def _tool() -> types.ModuleType:
    """Loads ``tools/market_snapshot_goldens.py``.

    Returns:
        The tool module.
    """
    path = _ROOT / "tools" / "market_snapshot_goldens.py"
    spec = importlib.util.spec_from_file_location("snapshot_goldens", path)
    assert spec is not None
    assert spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_every_venue_has_cases() -> None:
    """Covers every crypto venue the Rust ticker adapters serve."""
    venues = {path.parent.name for path in _CASES}
    assert venues == {
        "binance",
        "bitget",
        "bybit",
        "coinbase",
        "deriv",
        "hyperliquid",
        "kraken",
        "lighter",
        "mexc",
        "okx",
    }


@pytest.mark.parametrize("path", _CASES, ids=lambda path: path.stem)
def test_golden_matches_python(path: pathlib.Path) -> None:
    """Regenerates one case's golden and compares it with the file.

    Args:
        path: Case file.
    """
    assert _tool().build(path) == path.read_text(encoding="utf-8")
