# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Records the Python seconds-bar builder's output for the Rust port.

Runs ``joseph.market_data.domain.trade_bars`` (the builder that folds
public trades into seconds bars) over deterministic, seeded trade
sequences and writes every step's emitted bars to
``crates/market-core/fixtures/trade-bars.json``. The Rust builder in
``joseph-market-core`` replays the same steps and must emit the same bars:
flat fills between trades, partial first buckets, late revisions,
duplicates, retention, finality and the XNYS session rules.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/trade_bar_vectors.py
    uv run --project joseph-market-engine \
        python tools/trade_bar_vectors.py --check
"""

from __future__ import annotations

import argparse
import decimal
import json
import pathlib
import random
import sys
from typing import Any

from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.domain import timeframes
from joseph.market_data.domain import trade_bars
from joseph.market_data.domain import trades as trades_lib

ROOT = pathlib.Path(__file__).resolve().parents[1]
OUT = ROOT / "crates" / "market-core" / "fixtures" / "trade-bars.json"
BASE_MS = 1_795_277_520_000
"""An aligned minute start (2026-11-21 UTC) for the crypto cases."""
XNYS_OPEN_MS = 1_795_098_600_000
"""09:30 New York on Thursday 2026-11-19, an XNYS session open."""
XNYS_CLOSE_MS = 1_795_122_000_000
"""16:00 New York close of that session."""


def _trade(
    instrument: instruments.InstrumentId,
    trade_id: str,
    ts_ms: int,
    price: str,
    quantity: str,
    *,
    side: market.AggressorSide = market.AggressorSide.BUY,
    aggregated: bool = False,
    quote: str | None = None,
) -> market.Trade:
    """Builds one trade received at its venue time.

    Args:
        instrument: Instrument of the trade.
        trade_id: Venue trade id.
        ts_ms: Venue time, epoch milliseconds.
        price: Price as a decimal string.
        quantity: Base quantity as a decimal string.
        side: Aggressor side.
        aggregated: Whether the record aggregates fills.
        quote: Optional published quote quantity.

    Returns:
        Trade.
    """
    return market.Trade(
        instrument_id=instrument,
        trade_id=trade_id,
        venue_event_ts_ms=ts_ms,
        received_at_ms=ts_ms,
        price=decimal.Decimal(price),
        base_quantity=decimal.Decimal(quantity),
        aggressor_side=side,
        is_aggregated=aggregated,
        quote_quantity=None if quote is None else decimal.Decimal(quote),
    )


def _random_trades(
    instrument: instruments.InstrumentId,
    rng: random.Random,
    start_ms: int,
    span_ms: int,
    count: int,
    *,
    unknown_every: int = 0,
) -> list[market.Trade]:
    """Builds ascending trades with random times, prices and sides.

    Args:
        instrument: Instrument of the trades.
        rng: Seeded generator.
        start_ms: First possible venue time, epoch milliseconds.
        span_ms: Length of the interval the trades fall in.
        count: Number of trades.
        unknown_every: Every n-th trade has an unknown aggressor (0: none).

    Returns:
        Trades ascending by venue time.
    """
    times = sorted(start_ms + rng.randrange(span_ms) for _ in range(count))
    out = []
    price = 50_000
    for index, ts in enumerate(times):
        price += rng.randrange(-30, 31)
        side = (
            market.AggressorSide.UNKNOWN
            if unknown_every and index % unknown_every == unknown_every - 1
            else rng.choice(
                (market.AggressorSide.BUY, market.AggressorSide.SELL)
            )
        )
        out.append(
            _trade(
                instrument,
                f"t{index}",
                ts,
                f"{price}.{rng.randrange(10)}",
                f"0.{rng.randrange(1, 999):03d}",
                side=side,
            )
        )
    return out


class _Recorder:
    """Runs one builder and records every step with its output.

    Attributes:
        builder: The Python builder under test.
        steps: Recorded steps.
    """

    def __init__(
        self, builder: trade_bars.TradeBarBuilder, retention: int = 300
    ) -> None:
        """Initializes the recorder.

        Args:
            builder: Builder to drive.
            retention: Retention the builder was created with.
        """
        self.builder = builder
        self.retention = retention
        self.steps: list[dict[str, Any]] = []

    def start(self, complete_from_ms: int | None) -> None:
        """Starts a coverage segment.

        Args:
            complete_from_ms: Start of complete delivery, if known.
        """
        discarded = self.builder.start_segment(complete_from_ms)
        self.steps.append(
            {
                "op": "start_segment",
                "complete_from_ms": complete_from_ms,
                "discarded": discarded,
            }
        )

    def add(self, trades: list[market.Trade], now_ms: int) -> None:
        """Folds trades.

        Args:
            trades: Trades in arrival order.
            now_ms: Receipt time.
        """
        emitted = self.builder.add(trades, now_ms)
        self.steps.append(
            {
                "op": "add",
                "now_ms": now_ms,
                "trades": [trades_lib.to_contract(t) for t in trades],
                "emitted": [c.to_contract() for c in emitted],
            }
        )

    def finalize(self, proven_ms: int, now_ms: int) -> None:
        """Finalizes bars through a proven time.

        Args:
            proven_ms: Proven delivery time.
            now_ms: Receipt time.
        """
        emitted = self.builder.finalize_through(proven_ms, now_ms)
        self.steps.append(
            {
                "op": "finalize_through",
                "proven_ms": proven_ms,
                "now_ms": now_ms,
                "emitted": [c.to_contract() for c in emitted],
            }
        )

    def document(self, name: str) -> dict[str, Any]:
        """Returns the recorded case.

        Args:
            name: Case name.

        Returns:
            JSON-compatible case.
        """
        builder = self.builder
        return {
            "name": name,
            "instrument_id": str(builder.instrument_id),
            "timeframe": builder.timeframe.value,
            "source": builder.source,
            "feed_state": builder.feed_state.value,
            "buy_volume_method": (
                None
                if builder.buy_volume_method is None
                else builder.buy_volume_method.value
            ),
            "retention_bars": self.retention,
            "steps": self.steps,
            "late_dropped": builder.late_dropped,
            "duplicates": builder.duplicates,
            "out_of_session": builder.out_of_session,
        }


def _stream_cases() -> list[dict[str, Any]]:
    """Builds the incremental builder cases.

    Returns:
        Recorded cases.
    """
    btc = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
    cases = []
    rng = random.Random(7)  # noqa: S311 - reproducible test data.

    # A stream without backfill: the first bucket is partial, quiet seconds
    # between trades become flat bars, a frame finalizes the newest bar.
    rec = _Recorder(
        trade_bars.TradeBarBuilder(
            btc, timeframes.Timeframe.S1, source="binance.trades"
        )
    )
    rec.start(None)
    trades = _random_trades(btc, rng, BASE_MS + 400, 9_000, 30)
    rec.add(trades[:10], BASE_MS + 3_100)
    rec.finalize(BASE_MS + 3_000, BASE_MS + 4_500)
    rec.add(trades[10:], BASE_MS + 9_600)
    rec.finalize(BASE_MS + 10_200, BASE_MS + 11_700)
    cases.append(rec.document("stream_without_backfill_1s"))

    # A primed stream at 5s: aggregated records (no trade count), unknown
    # aggressors, published quote amounts, duplicates and a late trade that
    # revises a final bar and its flat successors.
    rec = _Recorder(
        trade_bars.TradeBarBuilder(
            btc, timeframes.Timeframe.S5, source="binance.trades"
        )
    )
    rec.start(BASE_MS)
    first = [
        _trade(btc, "a1", BASE_MS + 100, "100.5", "2", aggregated=True),
        _trade(
            btc,
            "a2",
            BASE_MS + 900,
            "101",
            "1.5",
            side=market.AggressorSide.SELL,
            aggregated=True,
        ),
        _trade(btc, "a3", BASE_MS + 4_999, "99.25", "0.25", quote="24.8"),
        _trade(btc, "a4", BASE_MS + 21_000, "102", "3"),
    ]
    rec.add(first, BASE_MS + 21_050)
    rec.add([first[1], first[3]], BASE_MS + 21_100)
    rec.add(
        [
            _trade(
                btc,
                "a5",
                BASE_MS + 7_000,
                "98",
                "1",
                side=market.AggressorSide.UNKNOWN,
            )
        ],
        BASE_MS + 21_200,
    )
    rec.finalize(BASE_MS + 26_000, BASE_MS + 27_500)
    rec.add(
        [_trade(btc, "a6", BASE_MS - 10, "97", "1")],
        BASE_MS + 27_600,
    )
    cases.append(rec.document("primed_5s_revisions_and_duplicates"))

    # A short retention window: old trades are dropped and counted, flat
    # runs stay inside the window, a new segment discards open bars.
    rec = _Recorder(
        trade_bars.TradeBarBuilder(
            btc,
            timeframes.Timeframe.S1,
            source="binance.trades",
            retention_bars=5,
        ),
        retention=5,
    )
    rec.start(BASE_MS + 1_500)
    rec.add(
        [
            _trade(btc, "r1", BASE_MS + 1_600, "10", "1"),
            _trade(btc, "r2", BASE_MS + 2_100, "11", "1"),
            _trade(btc, "r3", BASE_MS + 30_000, "12", "1"),
            _trade(btc, "r4", BASE_MS + 30_500, "13", "1"),
        ],
        BASE_MS + 30_600,
    )
    rec.add(
        [
            _trade(btc, "r5", BASE_MS + 3_000, "9", "1"),
            _trade(btc, "r6", BASE_MS + 27_000, "14", "1"),
        ],
        BASE_MS + 30_700,
    )
    rec.start(None)
    rec.add(
        [
            _trade(btc, "r7", BASE_MS + 40_200, "15", "1"),
            _trade(btc, "r8", BASE_MS + 41_200, "16", "2"),
            _trade(btc, "r9", BASE_MS + 43_900, "15.5", "1"),
        ],
        BASE_MS + 44_000,
    )
    rec.finalize(BASE_MS + 45_000, BASE_MS + 46_500)
    cases.append(rec.document("retention_and_segments"))

    # The DEMO stock on XNYS at 15s: trades outside a session are dropped,
    # a print in the closing grace belongs to the last bar, and classified
    # buy volume is stamped on every bar.
    acme = instruments.InstrumentId.parse("mock:stock:ACME")
    rec = _Recorder(
        trade_bars.TradeBarBuilder(
            acme,
            timeframes.Timeframe.S15,
            source="mock.trades",
            feed_state=quality.FeedState.DEMO,
            buy_volume_method=market.BuyVolumeMethod.CLASSIFIED,
        )
    )
    rec.start(XNYS_CLOSE_MS - 60_000)
    rec.add(
        [
            _trade(acme, "s0", XNYS_OPEN_MS - 5_000, "50", "1"),
            _trade(acme, "s1", XNYS_CLOSE_MS - 59_000, "50.5", "3"),
            _trade(acme, "s2", XNYS_CLOSE_MS - 20_000, "50.25", "1"),
            _trade(
                acme,
                "s3",
                XNYS_CLOSE_MS - 1_000,
                "50.75",
                "2",
                side=market.AggressorSide.SELL,
            ),
            _trade(acme, "s4", XNYS_CLOSE_MS + 500, "50.8", "4"),
            _trade(acme, "s5", XNYS_CLOSE_MS + 3_600_000, "51", "1"),
        ],
        XNYS_CLOSE_MS + 600,
    )
    rec.finalize(XNYS_CLOSE_MS, XNYS_CLOSE_MS + 700)
    rec.finalize(XNYS_CLOSE_MS + 3_600_000, XNYS_CLOSE_MS + 3_600_100)
    cases.append(rec.document("xnys_sessions_15s"))
    return cases


def _coverage_cases() -> list[dict[str, Any]]:
    """Builds ``bars_from_coverage`` cases.

    Returns:
        Recorded cases.
    """
    btc = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
    rng = random.Random(11)  # noqa: S311 - reproducible test data.
    out = []
    for name, timeframe, from_ms, to_ms, count, unknown in (
        (
            "aligned_1s",
            timeframes.Timeframe.S1,
            BASE_MS,
            BASE_MS + 20_000,
            40,
            0,
        ),
        (
            "unaligned_5s_open_edge",
            timeframes.Timeframe.S5,
            BASE_MS + 2_300,
            BASE_MS + 47_600,
            60,
            7,
        ),
        (
            "sparse_30s",
            timeframes.Timeframe.S30,
            BASE_MS,
            BASE_MS + 300_000,
            6,
            0,
        ),
        (
            "empty_15s",
            timeframes.Timeframe.S15,
            BASE_MS,
            BASE_MS + 60_000,
            0,
            0,
        ),
    ):
        trades = _random_trades(
            btc, rng, from_ms, to_ms - from_ms, count, unknown_every=unknown
        )
        coverage = trades_lib.TradeCoverage(tuple(trades), from_ms, to_ms)
        now = to_ms + 1_000
        bars = trade_bars.bars_from_coverage(
            coverage, btc, timeframe, source="binance.trades.rest", now_ms=now
        )
        out.append(
            {
                "name": name,
                "instrument_id": str(btc),
                "timeframe": timeframe.value,
                "source": "binance.trades.rest",
                "now_ms": now,
                "from_ms": from_ms,
                "to_ms": to_ms,
                "trades": [trades_lib.to_contract(t) for t in trades],
                "bars": [c.to_contract() for c in bars],
            }
        )
    return out


def _prefix_suffix_cases() -> list[dict[str, Any]]:
    """Builds trade-coverage paging cases.

    Returns:
        Recorded cases of ``coverage_from_prefix`` and
        ``coverage_from_suffix``.
    """
    btc = instruments.InstrumentId.parse("binance:perp:BTCUSDT")
    trades = [
        _trade(btc, "p1", 1_000, "1", "1"),
        _trade(btc, "p2", 1_500, "1", "1"),
        _trade(btc, "p3", 1_500, "1", "1"),
        _trade(btc, "p4", 2_000, "1", "1"),
        _trade(btc, "p5", 2_000, "1", "1"),
    ]
    out = []
    for kind, function in (
        ("prefix", trades_lib.coverage_from_prefix),
        ("suffix", trades_lib.coverage_from_suffix),
    ):
        for complete in (True, False):
            for subset in (trades, trades[:1], []):
                coverage = function(subset, 900, 3_000, complete)
                out.append(
                    {
                        "kind": kind,
                        "complete": complete,
                        "start_ms": 900,
                        "end_ms": 3_000,
                        "trade_ids": [t.trade_id for t in subset],
                        "covered_ids": [t.trade_id for t in coverage.trades],
                        "from_ms": coverage.from_ms,
                        "to_ms": coverage.to_ms,
                    }
                )
    return out


def build() -> dict[str, Any]:
    """Builds the fixture document.

    Returns:
        JSON-compatible document.
    """
    return {
        "generator": "tools/trade_bar_vectors.py",
        "stream_cases": _stream_cases(),
        "coverage_cases": _coverage_cases(),
        "paging_cases": _prefix_suffix_cases(),
    }


def main() -> int:
    """Writes or checks the fixture.

    Returns:
        Process exit code (1 when ``--check`` finds a difference).
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    text = json.dumps(build(), indent=1, sort_keys=True) + "\n"
    if args.check:
        current = OUT.read_text(encoding="utf-8") if OUT.exists() else ""
        if current != text:
            sys.stderr.write(f"{OUT} is out of date\n")
            return 1
        return 0
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text(text, encoding="utf-8")
    return 0


if __name__ == "__main__":
    sys.exit(main())
