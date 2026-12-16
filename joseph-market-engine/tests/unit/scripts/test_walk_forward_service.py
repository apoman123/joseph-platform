# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Walk-forward fold mechanics, robustness scoring and the service.

The fold split, the robustness score, the verdict bands and the per-trade
aggregation are ported from TradingMCP's ``walk_forward_backtest`` and its
regression tests -- in particular the both-negative branch, where losing
LESS out-of-sample must score higher, not lower. The service tests check
the SMA200 refusal and one end-to-end fold run through a fake run path.
"""

from __future__ import annotations

from typing import Any
from unittest import mock

import pytest

from joseph.domain import errors
from joseph.domain import identity
from joseph.scripts import walk_forward

PRINCIPAL = identity.Principal("tenant-a", "user-a")
"""The authenticated owner the service runs for."""

SPAN = 86_400_000
"""One day in milliseconds."""

START = 1_793_000_000_000
"""Arbitrary UTC start of the synthetic bars."""


def _bars(n: int) -> list[dict[str, Any]]:
    """Builds ``n`` synthetic daily bars.

    Args:
        n: Bar count.

    Returns:
        Bars with monotonic ``time_ms`` and a gently rising close.
    """
    return [
        {
            "time_ms": START + i * SPAN,
            "end_ms": START + (i + 1) * SPAN,
            "close": 100.0 + i * 0.1,
        }
        for i in range(n)
    ]


class _SourceBars:
    """A stand-in for the converted source bars.

    Attributes:
        bars: The bar dictionaries the service folds over.
    """

    def __init__(self, bars: list[dict[str, Any]]) -> None:
        """Stores the bars.

        Args:
            bars: The bar dictionaries.
        """
        self.bars = bars


class _FakeTrade:
    """A stand-in for one broker trade.

    Attributes:
        entry_time_ms: When the trade opened.
        return_pct: Its net return, percent; None while open.
        entry_price: Its opening price.
    """

    def __init__(
        self, entry_time_ms: int, return_pct: float | None, entry_price: float
    ) -> None:
        """Stores the trade fields.

        Args:
            entry_time_ms: When the trade opened.
            return_pct: Its net return, percent; None while open.
            entry_price: Its opening price.
        """
        self.entry_time_ms = entry_time_ms
        self.return_pct = return_pct
        self.entry_price = entry_price


class _FakeRunResult:
    """A stand-in for a strategy run result.

    Attributes:
        trades: The trades the run produced.
    """

    def __init__(self, trades: list[_FakeTrade]) -> None:
        """Stores the trades.

        Args:
            trades: The trades the run produced.
        """
        self.trades = trades


class _FakeScripts:
    """A fake script service for the walk-forward service.

    Attributes:
        run_calls: How many times ``run`` was called.
    """

    def __init__(self, bars: list[dict[str, Any]], trade: _FakeTrade) -> None:
        """Stores the bars and the trade every run reports.

        Args:
            bars: The bars ``fetch`` yields through ``source_bars``.
            trade: The trade every ``run`` result carries.
        """
        self._bars = bars
        self._trade = trade
        self.run_calls = 0

    async def fetch(self, base: Any) -> Any:
        """Returns a dummy batch the patched ``source_bars`` ignores.

        Args:
            base: The run request.

        Returns:
            None; the bars come from the patched conversion.
        """
        return None

    async def run(
        self, principal: identity.Principal, script_id: str, request: Any
    ) -> _FakeRunResult:
        """Returns a run result carrying the canned trade.

        Args:
            principal: The caller.
            script_id: The strategy that ran.
            request: The fold's run request.

        Returns:
            A result with the single canned trade.
        """
        self.run_calls += 1
        return _FakeRunResult([self._trade])


def test_split_folds_boundaries() -> None:
    """Two hundred bars in two folds split seventy thirty each."""
    folds = walk_forward.split_folds(200, 2, 0.7)
    assert len(folds) == 2
    assert folds[0]["start"] == 0 and folds[0]["end"] == 100
    assert folds[0]["split"] == 70 and folds[0]["test_start"] == 70
    assert folds[1]["start"] == 100 and folds[1]["end"] == 200


def test_split_folds_skips_tiny_windows() -> None:
    """A fold whose train or test window is too small is skipped."""
    # 40 bars, 2 splits -> fold 20, train 14 (< 20) -> skipped entirely.
    assert walk_forward.split_folds(40, 2, 0.7) == []


def test_losing_more_out_of_sample_is_not_robust() -> None:
    """Train -1% / test -2% scores 0.5, not the capped 2.0 of the old bug."""
    assert walk_forward.fold_robustness(-1.0, -2.0) == 0.5


def test_losing_less_out_of_sample_scores_high() -> None:
    """Train -2% / test -1% scores the capped 2.0: the test held up better."""
    assert walk_forward.fold_robustness(-2.0, -1.0) == 2.0


def test_test_return_half_of_train_scores_half() -> None:
    """A positive test at half the train return scores 0.5."""
    assert walk_forward.fold_robustness(2.0, 1.0) == 0.5


def test_zero_train_return_branches() -> None:
    """A flat train scores 1.0 when the test is flat, else 0.0."""
    assert walk_forward.fold_robustness(0.0, 0.0) == 1.0
    assert walk_forward.fold_robustness(0.0, 1.0) == 0.0


def test_losing_train_non_losing_test_scores_zero() -> None:
    """A losing train with a non-losing test scores zero."""
    assert walk_forward.fold_robustness(-1.0, 1.0) == 0.0


def test_verdict_bands() -> None:
    """The average score maps to the four verdict bands."""
    assert walk_forward.verdict(0.9).startswith("ROBUST")
    assert walk_forward.verdict(0.6).startswith("MODERATE")
    assert walk_forward.verdict(0.3).startswith("WEAK")
    assert walk_forward.verdict(0.1).startswith("OVERFITTED")


def test_aggregate_trades_compounds_and_counts() -> None:
    """Trade returns compound into the total and the win rate."""
    metrics = walk_forward.aggregate_trades([10.0, -5.0], 100.0, 252)
    assert metrics["total_trades"] == 2
    assert metrics["win_rate_pct"] == 50.0
    assert metrics["total_return_pct"] == pytest.approx(4.5)


def test_aggregate_trades_empty_is_flat() -> None:
    """No trades aggregate to a flat zero-return fold."""
    metrics = walk_forward.aggregate_trades([], 100.0, 252)
    assert metrics["total_return_pct"] == 0.0
    assert metrics["total_trades"] == 0


@pytest.mark.asyncio
async def test_request_rejects_sma200_strategy() -> None:
    """The SMA200 strategies are refused for walk-forward."""
    scripts = _FakeScripts(_bars(200), _FakeTrade(0, 1.0, 100.0))
    service = walk_forward.WalkForwardService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    request = _request("plugin:classic:classic_rsi_pullback")
    with pytest.raises(errors.ValidationFailedError, match="SMA200"):
        await service.walk_forward(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_request_rejects_bad_costs() -> None:
    """An out-of-range commission is refused before any run."""
    scripts = _FakeScripts(_bars(200), _FakeTrade(0, 1.0, 100.0))
    service = walk_forward.WalkForwardService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    request = _request(
        "plugin:classic:classic_rsi",
        settings={"commission_pct": 50.0},
    )
    with pytest.raises(errors.ValidationFailedError):
        await service.walk_forward(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_walk_forward_runs_folds_and_verdicts() -> None:
    """Two folds of a flat-trade strategy score robust and run four slices."""
    bars = _bars(200)
    trade = _FakeTrade(10**15, 5.0, 100.0)
    scripts = _FakeScripts(bars, trade)
    service = walk_forward.WalkForwardService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    source = _SourceBars(bars)
    with mock.patch(
        "joseph.scripts.script_bars.source_bars", return_value=source
    ):
        payload = await service.walk_forward(
            PRINCIPAL, _request("plugin:classic:classic_rsi", n_splits=2)
        )
    assert scripts.run_calls == 4
    assert payload["scored_folds"] == 2
    assert payload["robustness_score"] == pytest.approx(1.0)
    assert payload["verdict"].startswith("ROBUST")
    assert len(payload["folds"]) == 2


def _request(
    script_id: str, **overrides: Any
) -> walk_forward.WalkForwardRequest:
    """Builds a walk-forward request with test defaults.

    Args:
        script_id: The strategy to validate.
        **overrides: Fields to replace.

    Returns:
        The request.
    """
    base: dict[str, Any] = {
        "instrument_id": "binance:perp:BTCUSDT",
        "timeframe": "1d",
        "script_id": script_id,
    }
    return walk_forward.WalkForwardRequest.model_validate(base | overrides)
