# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The strategy race: TradingMCP's ranking rule and the batched run path.

The ranking logic is ported from TradingMCP's ``compare_strategies`` and
its regression tests: a strategy that never traded reports 0%, which would
outrank a trading loss in a falling market, so traded strategies rank
first by return and the rest go last. The service test drives
``CompareService`` with a fake batched run path and checks the request it
builds and the leaderboard it returns.
"""

from __future__ import annotations

from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import identity
from joseph.scripts import classic
from joseph.scripts import compare

PRINCIPAL = identity.Principal("tenant-a", "user-a")
"""The authenticated owner the service runs for."""


def _row(sid: str, trades: int, ret: float) -> dict[str, Any]:
    """Builds one leaderboard row.

    Args:
        sid: The strategy id.
        trades: Its trade count.
        ret: Its total return, percent.

    Returns:
        The row dict ``rank_results`` sorts.
    """
    return {
        "strategy": sid,
        "strategy_label": sid,
        "total_return_pct": ret,
        "win_rate_pct": 0.0,
        "total_trades": trades,
    }


def test_traded_strategies_rank_by_return() -> None:
    """Traded strategies sort by return, highest first."""
    rows = [
        _row("rsi", 1, -5.0),
        _row("bollinger", 1, -3.0),
        _row("macd", 1, -10.0),
        _row("keltner", 1, -11.0),
    ]
    compare.rank_results(rows)
    assert [r["strategy"] for r in rows] == [
        "bollinger",
        "rsi",
        "macd",
        "keltner",
    ]
    assert [r["rank"] for r in rows] == [1, 2, 3, 4]


def test_no_trade_strategies_rank_last_and_never_win() -> None:
    """A 0% no-trade strategy cannot outrank a trading loss."""
    rows = [
        _row("loser", 1, -3.0),
        _row("idle", 0, 0.0),
    ]
    compare.rank_results(rows)
    assert rows[0]["strategy"] == "loser"
    assert rows[-1]["strategy"] == "idle"
    assert compare.pick_winner(rows) == "loser"


def test_winner_is_none_when_nothing_traded() -> None:
    """With no trades at all there is no winner."""
    rows = [_row("a", 0, 0.0), _row("b", 0, 0.0)]
    compare.rank_results(rows)
    assert compare.pick_winner(rows) is None


def test_profitable_strategy_wins() -> None:
    """A strategy in profit outranks the losers."""
    rows = [_row("loss", 1, -3.0), _row("win", 1, 10.0)]
    compare.rank_results(rows)
    assert compare.pick_winner(rows) == "win"


def test_warning_names_no_trade_strategies() -> None:
    """The warning lists the strategies that did not trade."""
    rows = [_row("a", 1, 1.0), _row("b", 0, 0.0)]
    warnings = compare.build_warnings(rows, 300, ["a", "b"])
    assert warnings is not None
    assert "No trades in this period: b." in warnings


def test_sma200_warning_on_short_history() -> None:
    """Fewer than 220 bars warns that the SMA200 strategies cannot trade."""
    rows = [_row("plugin:classic:classic_rsi_pullback", 0, 0.0)]
    warnings = compare.build_warnings(
        rows, 100, ["plugin:classic:classic_rsi_pullback"]
    )
    assert warnings is not None
    assert "220" in warnings


def test_no_warning_when_everything_traded_on_long_history() -> None:
    """A long history where every strategy traded warns about nothing."""
    rows = [_row("a", 2, 1.0), _row("b", 1, 0.5)]
    assert compare.build_warnings(rows, 300, ["a", "b"]) is None


class _FakeResult:
    """A stand-in for a strategy run's result.

    Attributes:
        metrics: The run's headline metrics.
        bars_count: Bars the run analysed.
        analytics: The metrics contract bundle; None by default.
    """

    def __init__(
        self,
        metrics: dict[str, float],
        bars_count: int = 300,
        analytics: Any = None,
    ) -> None:
        """Stores the metrics, bar count and analytics bundle.

        Args:
            metrics: The run's headline metrics.
            bars_count: Bars the run analysed.
            analytics: The metrics contract bundle, or None.
        """
        self.metrics = metrics
        self.bars_count = bars_count
        self.analytics = analytics


class _FakeEntry:
    """A stand-in for one batch entry.

    Attributes:
        script_id: The strategy that ran.
        result: Its result, None when it failed.
        error: Why it failed, else None.
    """

    def __init__(
        self,
        script_id: str,
        result: _FakeResult | None = None,
        error: str | None = None,
    ) -> None:
        """Stores the entry outcome.

        Args:
            script_id: The strategy that ran.
            result: Its result, None when it failed.
            error: Why it failed, else None.
        """
        self.script_id = script_id
        self.result = result
        self.error = error


class _FakeOutcome:
    """A stand-in for the batch result.

    Attributes:
        results: One entry per requested study.
    """

    def __init__(self, results: list[_FakeEntry]) -> None:
        """Stores the entries.

        Args:
            results: One entry per requested study.
        """
        self.results = results


class _FakeScripts:
    """A fake script service that captures the batch it is given.

    Attributes:
        captured: The batches ``run_batch`` received.
    """

    def __init__(self, outcome: _FakeOutcome) -> None:
        """Starts with an outcome and no captured batches.

        Args:
            outcome: What ``run_batch`` returns.
        """
        self._outcome = outcome
        self.captured: list[Any] = []

    async def run_batch(self, principal: identity.Principal, batch: Any) -> Any:
        """Captures the batch and returns the canned outcome.

        Args:
            principal: The caller.
            batch: The batched run request.

        Returns:
            The canned outcome.
        """
        self.captured.append(batch)
        return self._outcome


def _request(**overrides: Any) -> compare.CompareRequest:
    """Builds a compare request with test defaults.

    Args:
        **overrides: Fields to replace.

    Returns:
        The request.
    """
    base: dict[str, Any] = {
        "instrument_id": "binance:perp:BTCUSDT",
        "timeframe": "1d",
    }
    return compare.CompareRequest.model_validate(base | overrides)


@pytest.mark.asyncio
async def test_compare_maps_costs_and_races_default_nine() -> None:
    """The default race maps TradingMCP costs and runs the nine classics."""
    outcome = _FakeOutcome(
        [
            _FakeEntry(
                sid,
                _FakeResult({"return_pct": float(i), "trade_count": 1}),
            )
            for i, sid in enumerate(classic.DEFAULT_COMPARE_IDS)
        ]
    )
    scripts = _FakeScripts(outcome)
    service = compare.CompareService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    payload = await service.compare(PRINCIPAL, _request())
    batch = scripts.captured[0]
    assert batch.commission_bps == pytest.approx(10.0)
    assert batch.slippage_bps == pytest.approx(5.0)
    assert batch.initial_equity == pytest.approx(10000.0)
    assert len(batch.runs) == 9
    assert len(payload["ranking"]) == 9
    assert payload["winner"] is not None


@pytest.mark.asyncio
async def test_compare_reports_failed_strategies() -> None:
    """A strategy whose run fails is reported under ``failed``, not ranked."""
    good = _FakeEntry(
        "plugin:classic:classic_rsi",
        _FakeResult({"return_pct": 5.0, "trade_count": 2}),
    )
    bad = _FakeEntry("plugin:classic:classic_macd", None, "boom")
    scripts = _FakeScripts(_FakeOutcome([good, bad]))
    service = compare.CompareService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    payload = await service.compare(
        PRINCIPAL,
        _request(
            script_ids=[
                "plugin:classic:classic_rsi",
                "plugin:classic:classic_macd",
            ]
        ),
    )
    assert [r["strategy"] for r in payload["ranking"]] == [
        "plugin:classic:classic_rsi"
    ]
    assert payload["failed"] == [
        {"script_id": "plugin:classic:classic_macd", "error": "boom"}
    ]


@pytest.mark.asyncio
async def test_compare_rejects_bad_costs() -> None:
    """An out-of-range commission is refused before any run."""
    scripts = _FakeScripts(_FakeOutcome([]))
    service = compare.CompareService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    with pytest.raises(errors.ValidationFailedError):
        await service.compare(
            PRINCIPAL,
            _request(settings={"commission_pct": 50.0}),
        )


@pytest.mark.asyncio
async def test_compare_rejects_too_many_strategies() -> None:
    """More than the batch ceiling is refused."""
    scripts = _FakeScripts(_FakeOutcome([]))
    service = compare.CompareService(scripts)  # type: ignore[arg-type]  # the fake stands in for the script service
    many = [f"plugin:classic:classic_rsi{i}" for i in range(17)]
    with pytest.raises(errors.ValidationFailedError):
        await service.compare(PRINCIPAL, _request(script_ids=many))
