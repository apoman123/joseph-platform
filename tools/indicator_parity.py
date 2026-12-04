# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Generates TA-Lib reference fixtures for the built-in indicator parity test.

The script writes a deterministic OHLCV sample and the output of TA-Lib, an
independent C implementation, for every built-in whose definition TA-Lib
shares. ``crates/indicators/tests/parity.rs`` compares the Rust built-ins
against these files and documents every alignment and exclusion.

Run it from a throwaway virtual environment that has TA-Lib and NumPy::

    python3 -m venv /tmp/parity-venv
    /tmp/parity-venv/bin/pip install TA-Lib==0.8.3 numpy
    /tmp/parity-venv/bin/python tools/indicator_parity.py

Each reference column is named ``<built-in id>.<plot id>``; an empty cell is
a value TA-Lib leaves undefined during its warmup.
"""

from __future__ import annotations

import argparse
import csv
import math
import pathlib
import random
import sys
from typing import TypeAlias

import numpy as np
import numpy.typing as npt
import talib

FloatArray: TypeAlias = npt.NDArray[np.float64]
Columns: TypeAlias = dict[str, FloatArray]
Row: TypeAlias = tuple[int, float, float, float, float, float]

_ROOT = pathlib.Path(__file__).resolve().parents[1]
_DEFAULT_OUT = _ROOT / "crates" / "indicators" / "tests" / "fixtures" / "parity"
_SEED = 20261204
_BAR_COUNT = 1000
_START_MS = 1_704_067_200_000
_HOUR_MS = 3_600_000
_TIE = 1e-6
# The stubs declare MA_Type in a private module that __init__ re-exports.
_SMA = talib.MA_Type.SMA  # type: ignore[attr-defined]  # Re-exported name.


class Bars:
    """An OHLCV sample as parallel arrays.

    Attributes:
        time_ms: Bar start times in UTC epoch milliseconds.
        open: Opening prices.
        high: Highest prices.
        low: Lowest prices.
        close: Closing prices.
        volume: Traded volumes.
    """

    def __init__(self, rows: list[Row]) -> None:
        """Initializes the arrays from bar tuples.

        Args:
            rows: ``(time_ms, open, high, low, close, volume)`` per bar.
        """
        self.time_ms = [row[0] for row in rows]
        self.open = np.array([row[1] for row in rows], dtype=np.float64)
        self.high = np.array([row[2] for row in rows], dtype=np.float64)
        self.low = np.array([row[3] for row in rows], dtype=np.float64)
        self.close = np.array([row[4] for row in rows], dtype=np.float64)
        self.volume = np.array([row[5] for row in rows], dtype=np.float64)


def generate_bars(count: int, seed: int) -> list[Row]:
    """Returns a deterministic hourly OHLCV sample.

    Prices follow a random walk with a slow cycle and occasional volatility
    bursts, rounded to four decimals; volumes are whole numbers. Every bar
    has a nonzero range so no reference divides by zero, and no two
    consecutive typical prices tie.

    Args:
        count: Number of bars.
        seed: Seed of the pseudo-random generator.

    Returns:
        ``(time_ms, open, high, low, close, volume)`` per bar.
    """
    rng = random.Random(seed)  # noqa: S311 - fixture data, not secrets.
    rows: list[Row] = []
    close = 100.0
    typical = math.nan
    for index in range(count):
        open_ = close
        burst = 3.0 if rng.random() < 0.05 else 1.0
        drift = 0.15 * math.sin(index / 40.0)
        change = (drift + rng.gauss(0.0, 0.8) * burst) / 100.0
        close = round(max(1.0, open_ * (1.0 + change)), 4)
        high = round(max(open_, close) * (1.0 + rng.uniform(0.0005, 0.006)), 4)
        low = round(min(open_, close) * (1.0 - rng.uniform(0.0005, 0.006)), 4)
        # TA-Lib treats typical-price moves below about 1e-14 as flat while
        # the built-ins compare exactly, so equal decimal typical prices that
        # sum to slightly different floats would split the two. Nudge them.
        if abs((high + low + close) / 3.0 - typical) < _TIE:
            close = round(close + 0.0001, 4)
        typical = (high + low + close) / 3.0
        volume = float(rng.randint(1_000, 50_000) * burst)
        start_ms = _START_MS + index * _HOUR_MS
        rows.append((start_ms, open_, high, low, close, volume))
    return rows


def _averages(bars: Bars) -> Columns:
    """Returns the moving-average references.

    Args:
        bars: The sample to evaluate.
    """
    c = bars.close
    hull_raw = 2.0 * talib.WMA(c, 4) - talib.WMA(c, 9)
    return {
        "sma.ma": talib.SMA(c, 9),
        "ema.ma": talib.EMA(c, 9),
        "wma.ma": talib.WMA(c, 9),
        "dema.ma": talib.DEMA(c, 9),
        "tema.ma": talib.TEMA(c, 9),
        "kama.ma": talib.KAMA(c, 10),
        "lsma.ma": talib.LINEARREG(c, 25),
        "hma.ma": talib.WMA(hull_raw, 3),
    }


def _bands(bars: Bars) -> Columns:
    """Returns the band and channel references.

    Args:
        bars: The sample to evaluate.
    """
    h, low, c = bars.high, bars.low, bars.close
    upper, middle, lower = talib.BBANDS(c, 20, 2.0, 2.0, _SMA)
    keltner_basis = talib.EMA(c, 20)
    keltner_range = 2.0 * talib.ATR(h, low, c, 10)
    donchian_upper = talib.MAX(h, 20)
    donchian_lower = talib.MIN(low, 20)
    return {
        "bb.basis": middle,
        "bb.upper": upper,
        "bb.lower": lower,
        "bbpb.percent_b": (c - lower) / (upper - lower),
        "bbw.bandwidth": (upper - lower) / middle * 100.0,
        "kc.upper": keltner_basis + keltner_range,
        "kc.basis": keltner_basis,
        "kc.lower": keltner_basis - keltner_range,
        "dc.basis": (donchian_upper + donchian_lower) / 2.0,
        "dc.upper": donchian_upper,
        "dc.lower": donchian_lower,
    }


def _trend(bars: Bars) -> Columns:
    """Returns the trend references.

    Args:
        bars: The sample to evaluate.
    """
    h, low, c = bars.high, bars.low, bars.close
    aroon_down, aroon_up = talib.AROON(h, low, 14)
    triple = talib.EMA(talib.EMA(talib.EMA(np.log(c), 18), 18), 18)
    return {
        "adx.adx": talib.ADX(h, low, c, 14),
        "dmi.adx": talib.ADX(h, low, c, 14),
        "dmi.plus_di": talib.PLUS_DI(h, low, c, 14),
        "dmi.minus_di": talib.MINUS_DI(h, low, c, 14),
        "aroon.up": aroon_up,
        "aroon.down": aroon_down,
        "psar.sar": talib.SAR(h, low, 0.02, 0.2),
        "trix.trix": 10_000.0 * talib.MOM(triple, 1),
    }


def _oscillators(bars: Bars) -> Columns:
    """Returns the oscillator and volatility references.

    Args:
        bars: The sample to evaluate.
    """
    o, h, low, c = bars.open, bars.high, bars.low, bars.close
    rsi = talib.RSI(c, 14)
    macd, signal, histogram = talib.MACD(c, 12, 26, 9)
    slow_k, slow_d = talib.STOCH(h, low, c, 14, 1, _SMA, 3, _SMA)
    _, stoch_rsi_k = talib.STOCHRSI(c, 14, 14, 3, _SMA)
    median = talib.MEDPRICE(h, low)
    return {
        "atr.atr": talib.ATR(h, low, c, 14),
        "rsi.rsi": rsi,
        "rsi.rsi_ma": talib.SMA(rsi, 14),
        "macd.histogram": histogram,
        "macd.macd": macd,
        "macd.signal": signal,
        "stoch.k": slow_k,
        "stoch.d": slow_d,
        "stochrsi.k": stoch_rsi_k,
        "stochrsi.d": talib.SMA(stoch_rsi_k, 3),
        "cci.cci": talib.CCI(h, low, c, 20),
        "mom.mom": talib.MOM(c, 10),
        "roc.roc": talib.ROC(c, 9),
        "willr.willr": talib.WILLR(h, low, c, 14),
        "uo.uo": talib.ULTOSC(h, low, c, 7, 14, 28),
        "ppo.ppo": talib.PPO(c, 10, 21, _SMA),
        "stdev.stdev": talib.STDDEV(c, 20, 1.0),
        "bop.bop": talib.BOP(o, h, low, c),
        "ao.ao": talib.SMA(median, 5) - talib.SMA(median, 34),
    }


def _volume(bars: Bars) -> Columns:
    """Returns the volume references.

    Args:
        bars: The sample to evaluate.
    """
    h, low, c, v = bars.high, bars.low, bars.close, bars.volume
    return {
        "mfi.mf": talib.MFI(h, low, c, v, 14),
        # TA-Lib starts the running total at the first bar's volume; the
        # built-in starts it at zero, so the reference drops that constant.
        "obv.obv": talib.OBV(c, v) - v[0],
        "ad.ad": talib.AD(h, low, c, v),
        "chaikin_osc.osc": talib.ADOSC(h, low, c, v, 3, 10),
    }


def reference_columns(bars: Bars) -> Columns:
    """Returns the TA-Lib reference series keyed by ``<id>.<plot>``.

    Parameters match each built-in's defaults. Series TA-Lib has no single
    function for are composed from TA-Lib primitives, as the parity test's
    table documents.

    Args:
        bars: The sample to evaluate.

    Returns:
        One series per reference column, each as long as the sample.
    """
    columns: Columns = {}
    for group in (_averages, _bands, _trend, _oscillators, _volume):
        for name, series in group(bars).items():
            columns[name] = np.asarray(series, dtype=np.float64)
    return columns


def _format(value: float) -> str:
    """Returns ``value`` as the shortest exact decimal, or empty when NaN.

    Args:
        value: A reference value.
    """
    return "" if math.isnan(value) else repr(float(value))


def write_csv(
    path: pathlib.Path, header: list[str], rows: list[list[str]]
) -> None:
    """Writes ``header`` and ``rows`` to ``path`` with Unix line endings.

    Args:
        path: Destination file.
        header: Column names.
        rows: Cell text per row.
    """
    with path.open("w", newline="", encoding="utf-8") as handle:
        writer = csv.writer(handle, lineterminator="\n")
        writer.writerow(header)
        writer.writerows(rows)


def main() -> None:
    """Parses the command line and writes the bar and reference fixtures."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument(
        "--out",
        type=pathlib.Path,
        default=_DEFAULT_OUT,
        help="directory that receives bars.csv and reference.csv",
    )
    args = parser.parse_args()
    out: pathlib.Path = args.out
    out.mkdir(parents=True, exist_ok=True)
    rows = generate_bars(_BAR_COUNT, _SEED)
    write_csv(
        out / "bars.csv",
        ["time_ms", "open", "high", "low", "close", "volume"],
        [[str(row[0]), *(_format(cell) for cell in row[1:])] for row in rows],
    )
    columns = reference_columns(Bars(rows))
    names = list(columns)
    cells = [
        [_format(columns[name][index]) for name in names]
        for index in range(len(rows))
    ]
    write_csv(out / "reference.csv", names, cells)
    sys.stdout.write(
        f"wrote {len(rows)} bars and {len(names)} series to {out}\n"
    )


if __name__ == "__main__":
    main()
