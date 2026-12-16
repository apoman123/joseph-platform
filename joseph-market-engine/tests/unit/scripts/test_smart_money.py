# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Smart-money composite: formulas, state machines and series reads.

The accumulation and distribution series and their expectations are ported
from the TradingMCP smart-money service tests; the exact published values
were additionally verified value-for-value against that reference service
on the same bars.
"""

from __future__ import annotations

from typing import Any
from typing import TypeAlias

import pytest

from joseph.scripts import worker
from joseph.scripts.builtin.indicators import smart_money

_ID = "binance:perp:BTCUSDT"

Row: TypeAlias = tuple[float, float, float, float, float]
FlowRow: TypeAlias = tuple[float, float, float, float]


def _bars(rows: list[Row]) -> list[dict[str, Any]]:
    """Builds closed bars from OHLCV rows.

    Args:
        rows: ``(open, high, low, close, volume)`` rows, oldest first.

    Returns:
        Bars in the host's script shape.
    """
    return [
        {
            "time_ms": index * 60_000,
            "end_ms": (index + 1) * 60_000,
            "is_final": True,
            "open": row[0],
            "high": row[1],
            "low": row[2],
            "close": row[3],
            "volume": row[4],
        }
        for index, row in enumerate(rows)
    ]


def _inputs(**overrides: Any) -> dict[str, Any]:
    """Builds the declared input defaults with overrides applied.

    Args:
        **overrides: Input values replacing their defaults.

    Returns:
        A complete inputs mapping.
    """
    values: dict[str, Any] = {}
    for name, spec in smart_money.SmartMoney.INPUTS.items():
        values[name] = spec.default
    values.update(overrides)
    return values


def _run(rows: list[Row], **overrides: Any) -> dict[str, Any]:
    """Runs the study over the rows.

    Args:
        rows: OHLCV rows, oldest first.
        **overrides: Input values replacing their defaults.

    Returns:
        The raw run result.
    """
    return worker.run_class(
        smart_money.SmartMoney,
        {
            "kind": "indicator",
            "bars": _bars(rows),
            "inputs": _inputs(**overrides),
            "instrument_id": _ID,
            "timeframe": "1m",
        },
    )


def _final(result: dict[str, Any], name: str) -> float | None:
    """Reads a plot's last published value.

    Args:
        result: Raw run result.
        name: Plot name.

    Returns:
        The last bar's value, None while warm or absent.
    """
    for plot in result["plots"]:
        if plot["name"] == name and plot["points"]:
            value = plot["points"][-1]["value"]
            return None if value is None else float(value)
    return None


def _table(result: dict[str, Any]) -> dict[str, str]:
    """Reads the study table's rows.

    Args:
        result: Raw run result.

    Returns:
        Row labels to values.
    """
    rows: dict[str, str] = {}
    for visual in result["visuals"]:
        if visual["kind"] == "table":
            for row in visual["data"]["rows"]:
                rows[str(row[0])] = str(row[1])
    return rows


def _accumulation(count: int = 120) -> list[Row]:
    """Builds a steady uptrend: closes near each bar's top on rising volume.

    Args:
        count: Number of bars.

    Returns:
        OHLCV rows ported from the TradingMCP test fixtures.
    """
    rows: list[Row] = []
    price = 100.0
    for index in range(count):
        open_price = price
        close = price * 1.01
        high = close * 1.002
        low = open_price * 0.995
        rows.append((open_price, high, low, close, 1_000.0 + index * 50.0))
        price = close
    return rows


def _distribution(count: int = 120) -> list[Row]:
    """Builds a steady downtrend: closes near each bar's low on rising volume.

    Args:
        count: Number of bars.

    Returns:
        OHLCV rows ported from the TradingMCP test fixtures.
    """
    rows: list[Row] = []
    price = 100.0
    for index in range(count):
        open_price = price
        close = price * 0.99
        low = close * 0.998
        high = open_price * 1.005
        rows.append((open_price, high, low, close, 1_000.0 + index * 50.0))
        price = close
    return rows


def test_mcdx_score_clamps_and_rounds() -> None:
    """The MCDX score clamps the scaled RSI excess onto 0..20."""
    assert smart_money.mcdx_score(None, 40.0) is None
    assert smart_money.mcdx_score(100.0, 40.0) == 20.0
    assert smart_money.mcdx_score(46.0, 40.0) == 9.0
    assert smart_money.mcdx_score(40.0, 40.0) == 0.0
    assert smart_money.mcdx_score(30.0, 40.0) == 0.0


def test_mcdx_signal_covers_every_branch() -> None:
    """The family signal follows the published TradingMCP branch order."""
    signal = smart_money.mcdx_signal
    assert signal(None, 5.0, 1.0) == "INSUFFICIENT_DATA"
    assert signal(12.0, 5.0, 1.0) == "BANKER_ACCUMULATING"
    assert signal(16.0, 16.0, 0.0) == "CROWDED"
    assert signal(1.0, 12.0, 0.0) == "RETAIL_ONLY"
    assert signal(5.0, 5.0, -4.0) == "BANKER_DISTRIBUTING"
    assert signal(5.0, 5.0, 0.0) == "NEUTRAL"


def test_oscillator_state_covers_every_branch() -> None:
    """The oscillator state gives the 20/80 crossings priority."""
    state = smart_money.oscillator_state
    assert state(None, None) == "INSUFFICIENT_DATA"
    assert state(25.0, 15.0) == "BANKER_ENTRY"
    assert state(70.0, 85.0) == "BANKER_EXIT"
    assert state(10.0, 12.0) == "OVERSOLD"
    assert state(90.0, 85.0) == "OVERHEATED"
    assert state(40.0, 30.0) == "ACCUMULATION"
    assert state(55.0, 50.0) == "TREND"
    assert state(30.0, 40.0) == "COOLING"


def test_composite_verdict_covers_every_band() -> None:
    """The verdict bands match the published thresholds."""
    verdict = smart_money.composite_verdict
    assert verdict(75.0) == "STRONG_ACCUMULATION"
    assert verdict(70.0) == "STRONG_ACCUMULATION"
    assert verdict(58.0) == "ACCUMULATION"
    assert verdict(50.0) == "NEUTRAL"
    assert verdict(42.0) == "DISTRIBUTION"
    assert verdict(30.0) == "STRONG_DISTRIBUTION"


def test_consensus_read_counts_the_family_votes() -> None:
    """The consensus needs two clean votes in one direction."""
    read = smart_money.consensus_read
    assert read("BANKER_ACCUMULATING", "TREND", "STRONG_ACCUMULATION") == (
        "SMART_MONEY_IN",
        3,
        0,
    )
    assert read("BANKER_DISTRIBUTING", "OVERHEATED", "STRONG_DISTRIBUTION") == (
        "SMART_MONEY_OUT",
        0,
        3,
    )
    assert read("BANKER_ACCUMULATING", "OVERHEATED", "NEUTRAL") == (
        "MIXED",
        1,
        1,
    )
    assert read("NEUTRAL", "COOLING", None) == ("NEUTRAL", 0, 0)


def test_rsi_seeds_with_the_simple_average() -> None:
    """The RSI horizon seeds with simple averages, then smooths Wilder-style."""
    horizon = smart_money.Rsi()
    assert horizon.add(10.0, 2) is None
    assert horizon.add(11.0, 2) is None
    # Changes +1 and -1: seed gain 0.5, loss 0.5 -> RSI 50.
    assert horizon.add(10.0, 2) == pytest.approx(50.0)
    # Change +1: gain 0.75, loss 0.25 -> RSI 75.
    assert horizon.add(11.0, 2) == pytest.approx(75.0)


def test_rsi_returns_one_hundred_without_losses() -> None:
    """A series with no down changes reads 100 once seeded."""
    horizon = smart_money.Rsi()
    horizon.add(10.0, 2)
    horizon.add(11.0, 2)
    assert horizon.add(12.0, 2) == pytest.approx(100.0)


def test_ema_smoother_seeds_with_the_simple_average() -> None:
    """The smoother publishes the simple average first, then EMA-smooths."""
    smoother = smart_money.EmaSmoother()
    assert smoother.add(1.0, 3) is None
    assert smoother.add(2.0, 3) is None
    assert smoother.add(3.0, 3) == pytest.approx(2.0)
    assert smoother.add(4.0, 3) == pytest.approx(3.0)


def test_flow_components_read_neutral_on_a_flat_window() -> None:
    """A window with no flow, direction or range reads the neutral guards."""
    flat: list[FlowRow] = [(11.0, 9.0, 10.0, 100.0)] * 20
    cmf, mfi, obv, up_down = smart_money.flow_components(flat, 20, 14)
    assert (cmf, mfi, obv, up_down) == pytest.approx((0.0, 50.0, 0.0, 0.5))


def test_warmup_publishes_nothing() -> None:
    """Every plot stays empty until its own window fills."""
    result = _run(_accumulation(12))
    for name in ("Composite", "Oscillator", "Banker", "Hot money", "Retail"):
        assert _final(result, name) is None
    reads = _table(result)
    assert reads["MCDX"] == "INSUFFICIENT_DATA"
    assert reads["Oscillator"] == "INSUFFICIENT_DATA"
    assert reads["Composite"] == "n/a"
    assert reads["Consensus"] == "NEUTRAL (0+ / 0-)"


def test_composite_gates_at_the_full_flow_window() -> None:
    """The composite publishes from the twentieth bar on."""
    assert _final(_run(_accumulation(19)), "Composite") is None
    published = _final(_run(_accumulation(20)), "Composite")
    assert published is not None


def test_accumulation_series_reads_strong_accumulation() -> None:
    """The ported TradingMCP expectation: a steady melt-up accumulates."""
    result = _run(_accumulation())
    composite = _final(result, "Composite")
    assert composite is not None and composite >= 70.0
    reads = _table(result)
    assert reads["Composite"] == "STRONG_ACCUMULATION"
    banker = _final(result, "Banker")
    assert banker is not None and banker > 10.0
    assert reads["MCDX"] in ("CROWDED", "BANKER_ACCUMULATING")
    oscillator = _final(result, "Oscillator")
    assert oscillator is not None and oscillator > 70.0
    assert reads["Oscillator"] in ("TREND", "OVERHEATED")


def test_distribution_series_reads_strong_distribution() -> None:
    """The ported TradingMCP expectation: a steady slide distributes."""
    result = _run(_distribution())
    composite = _final(result, "Composite")
    assert composite is not None and composite <= 30.0
    reads = _table(result)
    assert reads["Composite"] == "STRONG_DISTRIBUTION"
    banker = _final(result, "Banker")
    assert banker == 0.0
    oscillator = _final(result, "Oscillator")
    assert oscillator is not None and oscillator < 30.0
    assert reads["Oscillator"] in ("OVERSOLD", "COOLING")


def test_reference_values_match_the_tradingmcp_service() -> None:
    """The published values equal the reference service on the same bars."""
    up = _run(_accumulation())
    assert _final(up, "Banker") == 20.0
    assert _final(up, "Hot money") == 20.0
    assert _final(up, "Retail") == 20.0
    assert _table(up)["MCDX"] == "CROWDED"
    assert _final(up, "Oscillator") == pytest.approx(97.76)
    assert _table(up)["Oscillator"] == "OVERHEATED"
    assert _final(up, "Composite") == pytest.approx(96.5)
    assert _final(up, "CMF") == pytest.approx(0.7626, abs=1e-3)
    assert _final(up, "MFI") == pytest.approx(100.0, abs=1e-2)
    assert _final(up, "OBV trend") == pytest.approx(0.9537, abs=1e-3)
    assert _final(up, "Up/down") == pytest.approx(1.0, abs=1e-3)
    down = _run(_distribution())
    assert _final(down, "Banker") == 0.0
    assert _table(down)["MCDX"] == "NEUTRAL"
    assert _final(down, "Oscillator") == pytest.approx(1.6)
    assert _table(down)["Oscillator"] == "OVERSOLD"
    assert _final(down, "Composite") == pytest.approx(3.5)
    assert _final(down, "CMF") == pytest.approx(-0.7668, abs=1e-3)
    assert _final(down, "MFI") == pytest.approx(0.0, abs=1e-2)
    assert _final(down, "OBV trend") == pytest.approx(-0.9537, abs=1e-3)
    assert _final(down, "Up/down") == pytest.approx(0.0, abs=1e-3)


def test_declared_lengths_move_the_warmup() -> None:
    """Shorter declared lengths publish earlier than the defaults."""
    rows = _accumulation(30)
    assert _final(_run(rows), "Banker") is None
    early = _final(_run(rows, banker_length=5), "Banker")
    assert early is not None
