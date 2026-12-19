# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the multi-instrument backtest orchestration."""

from __future__ import annotations

import asyncio
import decimal
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Sequence
from typing import Any
from typing import Literal
from typing import TypeAlias

import pydantic
import pytest

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.scripts import models
from joseph.scripts import multi_backtest
from joseph.scripts import multi_models

PRINCIPAL = identity.Principal("tenant-a", "user-a")

HOUR_MS = 3_600_000
BASE_MS = 1_767_222_000_000
NOW_MS = 1_780_000_000_000

QUOTES = {
    "binance:spot:BTCUSDT": "USDT",
    "binance:perp:ETHUSDT": "USDT",
    "binance:spot:ETHUSDT": "USDT",
    "binance:spot:SOLUSDT": "USDT",
    "binance:perp:BTCUSDT": "USDT",
    "nasdaq:stock:AAPL": "USD",
}

_Executor: TypeAlias = Callable[
    [identity.Principal, str, models.ScriptRun],
    Awaitable[models.ScriptResult],
]


def _curve(levels: Sequence[float]) -> list[tuple[int, float]]:
    """Lays equity levels over hourly bars from the fixed base.

    Args:
        levels: One equity level per bar.

    Returns:
        The ``(time_ms, level)`` pairs.
    """
    return [
        (BASE_MS + index * HOUR_MS, level) for index, level in enumerate(levels)
    ]


def _trade(
    entry_ms: int,
    exit_ms: int | None = None,
    direction: Literal["LONG", "SHORT"] = "LONG",
    pnl: float | None = None,
) -> models.StrategyTrade:
    """Builds one platform trade row.

    Args:
        entry_ms: Entry bar start.
        exit_ms: Exit bar start; None keeps the trade open.
        direction: Trade direction.
        pnl: Realized P&L; None while open.

    Returns:
        The trade record.
    """
    closed = exit_ms is not None
    return models.StrategyTrade(
        direction=direction,
        entry_time_ms=entry_ms,
        exit_time_ms=exit_ms,
        quantity=0.5,
        entry_price=100.0,
        exit_price=110.0 if closed else None,
        pnl=pnl,
        return_pct=(pnl / 50.0) if pnl is not None else None,
    )


def _row(
    entry_ms: int,
    open_: bool,
    profit: float,
    exit_id: str | None = None,
) -> dict[str, Any]:
    """Builds one Strategy Report trade row.

    Args:
        entry_ms: Entry bar start.
        open_: Whether the position is still open.
        profit: Realized (closed) or unrealised (open) profit.
        exit_id: The broker exit id, None for open rows.

    Returns:
        The report row.
    """
    return {
        "entry_time_ms": entry_ms,
        "exit_time_ms": None if open_ else entry_ms + HOUR_MS,
        "open": open_,
        "profit": profit,
        "exit_id": exit_id,
        "exit_signal": exit_id,
    }


def _report(rows: list[dict[str, Any]]) -> dict[str, Any]:
    """Wraps trade rows in a Strategy Report shell.

    Args:
        rows: The aligned trade rows.

    Returns:
        The report payload a strategy run carries.
    """
    return {"report": {"trades": rows}, "fills": [], "pending": []}


def _result(
    instrument_id: str,
    trades: Sequence[models.StrategyTrade] = (),
    curve: Sequence[tuple[int, float]] = (),
    strategy: dict[str, Any] | None = None,
) -> models.ScriptResult:
    """Builds a finished strategy run.

    Args:
        instrument_id: The instrument the run targeted.
        trades: The platform's trade list.
        curve: Equity ``(time_ms, level)`` pairs.
        strategy: The Strategy Report payload, when the run carries one.

    Returns:
        The validated finished result.
    """
    points = [
        models.PlotPoint(time_ms=time_ms, value=value)
        for time_ms, value in curve
    ]
    final = curve[-1][1] if curve else 10000.0
    return models.ScriptResult(
        script_id="demo-strategy",
        version=1,
        kind="strategy",
        source_hash="test",
        instrument_id=instrument_id,
        tf=timeframes.Timeframe.H1,
        bars_count=len(points),
        feed_state="DEMO",
        data_source="mock",
        complete=True,
        overlay=False,
        plots=[],
        fills=[],
        equity_curve=points,
        metrics={"initial_equity": 10000.0, "final_equity": final},
        trades=list(trades),
        strategy=strategy,
    )


def _instrument(
    instrument_id: instruments.InstrumentId, quote: str
) -> instruments.Instrument:
    """Builds the registry entry a fake registry serves.

    Args:
        instrument_id: The parsed identifier.
        quote: The quote currency to serve.

    Returns:
        The instrument metadata.
    """
    if instrument_id.venue in instruments.EXCHANGE_VENUES:
        asset_class = instruments.AssetClass.EQUITY
    else:
        asset_class = instruments.AssetClass.CRYPTO
    return instruments.Instrument(
        key=instruments.InstrumentKey(
            instrument_id=instrument_id,
            canonical_base=instrument_id.venue_market_id[:3],
            quote=quote,
            settlement=quote,
        ),
        display_symbol=instrument_id.venue_market_id,
        tick_size=decimal.Decimal("0.01"),
        lot_size=decimal.Decimal("0.001"),
        min_qty=decimal.Decimal("0.001"),
        contract_multiplier=decimal.Decimal("1"),
        linear=True,
        status=instruments.InstrumentStatus.TRADING,
        asset_class=asset_class,
        source="mock",
        as_of_ms=NOW_MS,
    )


class _FakeRegistry:
    """Registry stub serving synthetic instruments."""

    def __init__(self, quotes: dict[str, str]) -> None:
        """Binds the quote-currency table.

        Args:
            quotes: Quote currency per canonical instrument id.
        """
        self._quotes = quotes

    async def get(
        self, instrument_id: instruments.InstrumentId
    ) -> instruments.Instrument:
        """Returns the synthetic registry entry.

        Args:
            instrument_id: The parsed identifier.

        Returns:
            The instrument metadata, quoted in ``USDT`` when unmapped.
        """
        quote = self._quotes.get(str(instrument_id), "USDT")
        return _instrument(instrument_id, quote)


class _FakeMarketData:
    """Market-data stub carrying the registry and a fixed clock.

    Attributes:
        registry: The registry stub.
    """

    def __init__(self, registry: _FakeRegistry) -> None:
        """Binds the registry.

        Args:
            registry: The registry stub.
        """
        self.registry = registry

    def now_ms(self) -> int:
        """Returns the fixed clock reading.

        Returns:
            The epoch milliseconds every expansion is stamped with.
        """
        return NOW_MS


class _FakeScripts:
    """Script-service stub running through an injected executor.

    Attributes:
        market_data: The market-data stub.
    """

    def __init__(
        self, market_data: _FakeMarketData, executor: _Executor
    ) -> None:
        """Binds the market data and the run executor.

        Args:
            market_data: The market-data stub.
            executor: The fake single-run executor.
        """
        self.market_data = market_data
        self._executor = executor

    async def run(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
    ) -> models.ScriptResult:
        """Runs through the injected executor.

        Args:
            principal: The owner.
            script_id: The script slug.
            request: The single-run request.

        Returns:
            The executor's result.
        """
        return await self._executor(principal, script_id, request)


class _FixedExecutor:
    """Executor returning one canned result per instrument."""

    def __init__(self, results: dict[str, models.ScriptResult]) -> None:
        """Binds the canned results.

        Args:
            results: Finished result per instrument id.
        """
        self._results = results

    async def __call__(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
    ) -> models.ScriptResult:
        """Returns the canned result.

        Args:
            principal: The owner (unused).
            script_id: The script slug (unused).
            request: The single-run request.

        Returns:
            The canned result for the request's instrument.
        """
        return self._results[request.instrument_id]


class _ConcurrencyProbe:
    """Executor counting overlapping instrument runs.

    Attributes:
        live: Runs in flight right now.
        peak: The most runs in flight at once.
    """

    def __init__(self) -> None:
        """Starts the counters at zero."""
        self.live = 0
        self.peak = 0

    async def __call__(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
    ) -> models.ScriptResult:
        """Runs one sleepy instrument run.

        Args:
            principal: The owner (unused).
            script_id: The script slug (unused).
            request: The single-run request.

        Returns:
            A finished result for the request's instrument.
        """
        self.live += 1
        self.peak = max(self.peak, self.live)
        await asyncio.sleep(0.001)
        self.live -= 1
        curve = _curve([10000.0 + index for index in range(6)])
        return _result(request.instrument_id, curve=curve)


class _StubGroups:
    """Group resolver stub recording its calls.

    Attributes:
        calls: The ``(group_id, top_n)`` pairs it was handed.
    """

    def __init__(self, members: dict[str, list[str]]) -> None:
        """Binds the canned membership.

        Args:
            members: Member ids per group id.
        """
        self._members = members
        self.calls: list[tuple[str, int | None]] = []

    async def __call__(self, group_id: str, top_n: int | None) -> Sequence[str]:
        """Records the call and returns the canned members.

        Args:
            group_id: The preset group to expand.
            top_n: Membership cap handed to the resolver.

        Returns:
            The canned member ids.
        """
        self.calls.append((group_id, top_n))
        return self._members.get(group_id, [])


class _StubWatchlists:
    """Watchlist resolver stub recording its calls.

    Attributes:
        calls: The watchlist ids it was handed.
    """

    def __init__(self, members: dict[str, list[str]]) -> None:
        """Binds the canned membership.

        Args:
            members: Member ids per watchlist id.
        """
        self._members = members
        self.calls: list[str] = []

    async def __call__(
        self, principal: identity.Principal, watchlist_id: str
    ) -> Sequence[str]:
        """Records the call and returns the canned members.

        Args:
            principal: The watchlist owner.
            watchlist_id: The watchlist to expand.

        Returns:
            The canned member ids.
        """
        self.calls.append(watchlist_id)
        return self._members.get(watchlist_id, [])


def _service(
    executor: _Executor,
    *,
    quotes: dict[str, str] | None = None,
    groups: multi_backtest.GroupResolver | None = None,
    watchlists: multi_backtest.WatchlistResolver | None = None,
    bundle: Callable[[str], str] | None = None,
    concurrency: int = 4,
) -> multi_backtest.MultiBacktestService:
    """Builds the service over the fake script stack.

    Args:
        executor: The fake run executor.
        quotes: Quote currency per instrument id.
        groups: The group resolver stub.
        watchlists: The watchlist resolver stub.
        bundle: An injected bundle binding.
        concurrency: The instrument-run bound.

    Returns:
        The wired service.
    """
    market_data = _FakeMarketData(_FakeRegistry(quotes or {}))
    scripts = _FakeScripts(market_data, executor)
    return multi_backtest.MultiBacktestService(
        scripts,  # type: ignore[arg-type]  # fake stands in for the service
        groups=groups,
        watchlists=watchlists,
        bundle=bundle,
        concurrency=concurrency,
    )


async def _ok_executor(
    principal: identity.Principal,
    script_id: str,
    request: models.ScriptRun,
) -> models.ScriptResult:
    """Returns a canned finished result.

    Args:
        principal: The owner (unused).
        script_id: The script slug (unused).
        request: The single-run request.

    Returns:
        A finished result with a curve for the request's instrument.
    """
    curve = _curve([10000.0 + index for index in range(6)])
    return _result(request.instrument_id, curve=curve)


async def _flaky_executor(
    principal: identity.Principal,
    script_id: str,
    request: models.ScriptRun,
) -> models.ScriptResult:
    """Fails the instrument the test names.

    Args:
        principal: The owner (unused).
        script_id: The script slug (unused).
        request: The single-run request.

    Returns:
        A finished result for every instrument but the failing one.

    Raises:
        errors.MissingDataError: For ``binance:perp:ETHUSDT``.
    """
    if request.instrument_id == "binance:perp:ETHUSDT":
        raise errors.MissingDataError("no closed candles")
    curve = _curve([10000.0 + index for index in range(6)])
    return _result(request.instrument_id, curve=curve)


def _reject(_raw: str) -> str:
    """Rejects every bundle request.

    Args:
        _raw: The binding's JSON payload (unused).

    Returns:
        The binding's error reply.
    """
    return '{"error": "instruments must not be empty"}'


@pytest.mark.asyncio
async def test_aggregate_reconciles_with_instrument_trades() -> None:
    """The headline sums the per-instrument trade P&L exactly."""
    btc_trades = [
        _trade(BASE_MS, exit_ms=BASE_MS + 2 * HOUR_MS, pnl=200.0),
        _trade(
            BASE_MS + HOUR_MS,
            exit_ms=BASE_MS + 3 * HOUR_MS,
            direction="SHORT",
            pnl=-50.0,
        ),
        _trade(BASE_MS + 4 * HOUR_MS, pnl=None),
    ]
    btc = _result(
        "binance:spot:BTCUSDT",
        trades=btc_trades,
        curve=_curve([10000.0 + index * 10 for index in range(6)]),
        strategy=_report(
            [
                _row(BASE_MS, open_=False, profit=200.0, exit_id="Short"),
                _row(
                    BASE_MS + HOUR_MS,
                    open_=False,
                    profit=-50.0,
                    exit_id="Margin call",
                ),
                _row(BASE_MS + 4 * HOUR_MS, open_=True, profit=30.0),
            ]
        ),
    )
    eth = _result(
        "binance:perp:ETHUSDT",
        trades=[_trade(BASE_MS, exit_ms=BASE_MS + HOUR_MS, pnl=100.0)],
        curve=_curve([10000.0 - index * 5 for index in range(6)]),
        strategy=_report(
            [_row(BASE_MS, open_=False, profit=100.0, exit_id=None)]
        ),
    )
    results = {
        "binance:spot:BTCUSDT": btc,
        "binance:perp:ETHUSDT": eth,
    }
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT", "binance:perp:ETHUSDT"],
        account_currency="USDT",
    )
    service = _service(_FixedExecutor(results), quotes=QUOTES)

    outcome = await service.run(PRINCIPAL, request)

    aggregate = outcome.aggregate
    assert aggregate is not None
    expected = 200.0 - 50.0 + 30.0 + 100.0
    assert aggregate.headline.net_pnl == pytest.approx(expected)
    assert aggregate.headline.trades == 4
    assert aggregate.headline.wins == 3
    assert aggregate.headline.losses == 1
    symbol_pnl = [
        row.net_pnl for row in aggregate.per_symbol if row.net_pnl is not None
    ]
    assert len(symbol_pnl) == 2
    assert sum(symbol_pnl) == pytest.approx(expected)
    tags = {stat.tag: stat for stat in aggregate.tags.by_exit_reason}
    assert tags["margin_call"].count == 1
    assert tags["margin_call"].total_pnl == pytest.approx(-50.0)
    assert tags["signal"].count == 2
    assert tags[""].count == 1
    assert len(aggregate.open_trades) == 1
    open_row = aggregate.open_trades[0]
    assert open_row.instrument_id == "binance:spot:BTCUSDT"
    assert open_row.direction == "long"
    assert open_row.pnl == pytest.approx(30.0)
    assert open_row.exit_reason == ""
    contributions = [
        row.net_pnl
        for row in aggregate.contributions.symbols
        if row.net_pnl is not None
    ]
    assert sum(contributions) == pytest.approx(expected)
    assert aggregate.meta.script_id == "demo-strategy"
    assert aggregate.meta.instruments == 2
    assert aggregate.meta.from_ms == BASE_MS
    assert aggregate.meta.to_ms == BASE_MS + 5 * HOUR_MS
    assert outcome.periods_per_year == pytest.approx(8760.0)
    assert outcome.warnings == []


@pytest.mark.asyncio
async def test_failing_instrument_yields_a_partial_result() -> None:
    """One failing instrument becomes an error entry, not an abort."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=[
            "binance:spot:BTCUSDT",
            "binance:perp:ETHUSDT",
            "binance:spot:SOLUSDT",
        ],
        account_currency="USDT",
    )
    service = _service(_flaky_executor, quotes=QUOTES)

    outcome = await service.run(PRINCIPAL, request)

    by_id = {entry.instrument_id: entry for entry in outcome.outcomes}
    assert len(outcome.outcomes) == 3
    failed = by_id["binance:perp:ETHUSDT"]
    assert failed.result is None
    assert failed.error is not None
    assert "no closed candles" in failed.error
    assert by_id["binance:spot:BTCUSDT"].result is not None
    assert outcome.aggregate is not None
    assert outcome.aggregate.headline.instruments == 2


@pytest.mark.asyncio
async def test_resolvers_expand_groups_and_watchlists() -> None:
    """Groups and watchlists expand through the injected resolvers."""
    groups = _StubGroups(
        {
            "crypto-majors": [
                "binance:perp:ETHUSDT",
                "binance:spot:BTCUSDT",
            ]
        }
    )
    watchlists = _StubWatchlists({"fx-majors": ["binance:spot:BTCUSDT"]})
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        group_ids=["crypto-majors"],
        group_top_n=3,
        watchlist_ids=["fx-majors"],
        account_currency="USDT",
    )
    service = _service(
        _ok_executor,
        quotes=QUOTES,
        groups=groups,
        watchlists=watchlists,
    )

    outcome = await service.run(PRINCIPAL, request)

    assert groups.calls == [("crypto-majors", 3)]
    assert watchlists.calls == ["fx-majors"]
    resolution = outcome.resolution
    assert resolution.selected == [
        "binance:spot:BTCUSDT",
        "binance:perp:ETHUSDT",
    ]
    assert resolution.groups[0].instrument_ids == [
        "binance:perp:ETHUSDT",
        "binance:spot:BTCUSDT",
    ]
    assert resolution.groups[0].resolved_at_ms == NOW_MS
    assert resolution.watchlists[0].watchlist_id == "fx-majors"
    assert len(outcome.outcomes) == 2


@pytest.mark.asyncio
async def test_concurrency_bound_is_respected() -> None:
    """At most the bound's instrument runs are in flight at once."""
    probe = _ConcurrencyProbe()
    ids = [
        "binance:spot:BTCUSDT",
        "binance:spot:ETHUSDT",
        "binance:spot:SOLUSDT",
        "binance:perp:BTCUSDT",
        "binance:perp:ETHUSDT",
    ]
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=ids,
        account_currency="USDT",
    )
    service = _service(probe, concurrency=2)

    outcome = await service.run(PRINCIPAL, request)

    assert probe.peak == 2
    assert len(outcome.outcomes) == 5
    assert all(entry.result is not None for entry in outcome.outcomes)


@pytest.mark.asyncio
async def test_currency_mismatch_and_mixed_calendars_warn() -> None:
    """Quote mismatches are pooled with warnings, calendars fall back."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT", "nasdaq:stock:AAPL"],
        account_currency="USD",
    )
    quotes = {"binance:spot:BTCUSDT": "USDT", "nasdaq:stock:AAPL": "USD"}
    service = _service(_ok_executor, quotes=quotes)

    outcome = await service.run(PRINCIPAL, request)

    assert len(outcome.warnings) == 2
    mismatch = outcome.warnings[0]
    assert "binance:spot:BTCUSDT" in mismatch
    assert "USDT" in mismatch
    assert "USD" in mismatch
    assert "calendars" in outcome.warnings[1]
    assert outcome.aggregate is not None
    assert outcome.aggregate.headline.instruments == 2


@pytest.mark.asyncio
async def test_trades_fall_back_without_a_report() -> None:
    """Without report rows every closed exit tags ``signal``."""
    trades = [
        _trade(BASE_MS, exit_ms=BASE_MS + HOUR_MS, pnl=120.0),
        _trade(BASE_MS + HOUR_MS, pnl=None),
    ]
    results = {
        "binance:spot:BTCUSDT": _result(
            "binance:spot:BTCUSDT",
            trades=trades,
            curve=_curve([10000.0 + index * 10 for index in range(6)]),
        )
    }
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    service = _service(_FixedExecutor(results))

    outcome = await service.run(PRINCIPAL, request)

    assert outcome.aggregate is not None
    tags = {stat.tag: stat for stat in outcome.aggregate.tags.by_exit_reason}
    assert set(tags) == {"", "signal"}
    assert tags["signal"].count == 1
    assert tags[""].count == 1
    assert len(outcome.aggregate.open_trades) == 1
    assert outcome.aggregate.open_trades[0].pnl == pytest.approx(0.0)


@pytest.mark.asyncio
async def test_bundle_rejection_fails_loudly() -> None:
    """A rejected bundle request surfaces as a ValueError."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    service = _service(_ok_executor, bundle=_reject)

    with pytest.raises(ValueError, match="multi bundle rejected"):
        await service.run(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_unwired_group_resolver_is_refused() -> None:
    """Citing groups without a resolver is an unsupported error."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        group_ids=["crypto-majors"],
        account_currency="USDT",
    )
    service = _service(_ok_executor)

    with pytest.raises(errors.UnsupportedError):
        await service.run(PRINCIPAL, request)


def test_selection_cannot_be_empty() -> None:
    """A request must cite at least one selection source."""
    with pytest.raises(pydantic.ValidationError):
        multi_models.MultiRunRequest(
            script_id="demo-strategy", tf=timeframes.Timeframe.H1
        )


class _RecordingExecutor:
    """Executor recording every single-run request it receives.

    Attributes:
        requests: The ``ScriptRun`` requests, in arrival order.
    """

    def __init__(self) -> None:
        """Starts with an empty record."""
        self.requests: list[models.ScriptRun] = []

    async def __call__(
        self,
        principal: identity.Principal,
        script_id: str,
        request: models.ScriptRun,
    ) -> models.ScriptResult:
        """Records the request and returns a finished result.

        Args:
            principal: The owner (unused).
            script_id: The script slug (unused).
            request: The single-run request.

        Returns:
            A finished result with a curve for the request's instrument.
        """
        self.requests.append(request)
        curve = _curve([10000.0 + index for index in range(6)])
        return _result(request.instrument_id, curve=curve)


@pytest.mark.asyncio
async def test_instrument_runs_carry_the_strategy_properties() -> None:
    """The request's properties reach every instrument run unchanged."""
    properties: dict[str, Any] = {
        "initial_capital": 25000.0,
        "default_qty_type": "fixed",
        "default_qty_value": 5,
        "pyramiding": 2,
        "commission_type": "cash_per_order",
        "commission_value": 2.0,
        "slippage": 1,
        "margin_long": 90.0,
        "margin_short": 90.0,
        "process_orders_on_close": True,
        "use_bar_magnifier": False,
        "calc_on_every_tick": False,
    }
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT", "binance:perp:ETHUSDT"],
        strategy_properties=properties,
    )
    executor = _RecordingExecutor()
    service = _service(executor, quotes=QUOTES)

    await service.run(PRINCIPAL, request)

    assert len(executor.requests) == 2
    for run in executor.requests:
        assert run.strategy_properties == properties


@pytest.mark.asyncio
async def test_strategy_properties_default_stays_out_of_the_runs() -> None:
    """A request without properties keeps every run's null default."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
    )
    assert request.strategy_properties is None
    executor = _RecordingExecutor()
    service = _service(executor, quotes=QUOTES)

    await service.run(PRINCIPAL, request)

    assert executor.requests[0].strategy_properties is None


def test_strategy_properties_carry_the_single_run_bounds() -> None:
    """The passthrough refuses what the single-run JSON inputs refuse."""
    accepted = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        strategy_properties={"pyramiding": 2},
    )
    assert accepted.strategy_properties == {"pyramiding": 2}
    with pytest.raises(pydantic.ValidationError):
        multi_models.MultiRunRequest(
            script_id="demo-strategy",
            tf=timeframes.Timeframe.H1,
            instrument_ids=["binance:spot:BTCUSDT"],
            strategy_properties={"slippage": float("nan")},
        )
    with pytest.raises(pydantic.ValidationError):
        multi_models.MultiRunRequest(
            script_id="demo-strategy",
            tf=timeframes.Timeframe.H1,
            instrument_ids=["binance:spot:BTCUSDT"],
            strategy_properties={"note": "x" * 65_536},
        )


def _nonsense(_raw: str) -> str:
    """Answers every bundle request with a JSON list.

    Args:
        _raw: The binding's JSON payload (unused).

    Returns:
        The binding's non-object reply.
    """
    return "[1, 2]"


async def _boom_executor(
    principal: identity.Principal,
    script_id: str,
    request: models.ScriptRun,
) -> models.ScriptResult:
    """Fails the named instrument with a plain runtime error.

    Args:
        principal: The owner (unused).
        script_id: The script slug (unused).
        request: The single-run request.

    Returns:
        A finished result for every instrument but the failing one.

    Raises:
        RuntimeError: For ``binance:perp:ETHUSDT``.
    """
    if request.instrument_id == "binance:perp:ETHUSDT":
        raise RuntimeError("venue socket exploded " * 40)
    curve = _curve([10000.0 + index for index in range(6)])
    return _result(request.instrument_id, curve=curve)


def test_missing_bundle_wheel_is_refused(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Without the wheel and no injected binding, the service refuses."""
    monkeypatch.setattr(multi_backtest, "_MULTI_MODULE", "no_such_wheel")
    with pytest.raises(
        ImportError, match="joseph_backtest_multi_py wheel is not installed"
    ):
        _service(_ok_executor)


@pytest.mark.asyncio
async def test_empty_group_expansion_is_refused() -> None:
    """A group that resolves to nobody fails the run."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        group_ids=["empty-group"],
        account_currency="USDT",
    )
    service = _service(_ok_executor, groups=_StubGroups({}))

    with pytest.raises(
        errors.ValidationFailedError, match="resolved to no instruments"
    ):
        await service.run(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_unwired_watchlist_resolver_is_refused() -> None:
    """Citing watchlists without a resolver is an unsupported error."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        watchlist_ids=["fx-majors"],
        account_currency="USDT",
    )
    service = _service(_ok_executor)

    with pytest.raises(errors.UnsupportedError):
        await service.run(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_non_object_bundle_reply_fails_loudly() -> None:
    """A bundle reply that is not an object surfaces as a ValueError."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    service = _service(_ok_executor, bundle=_nonsense)

    with pytest.raises(ValueError, match="unexpected JSON"):
        await service.run(PRINCIPAL, request)


@pytest.mark.asyncio
async def test_plain_instrument_failure_is_type_qualified() -> None:
    """A non-Joseph failure is recorded as type-qualified text."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT", "binance:perp:ETHUSDT"],
        account_currency="USDT",
    )
    service = _service(_boom_executor, quotes=QUOTES)

    outcome = await service.run(PRINCIPAL, request)

    by_id = {entry.instrument_id: entry for entry in outcome.outcomes}
    failed = by_id["binance:perp:ETHUSDT"]
    assert failed.error is not None
    assert failed.error.startswith("RuntimeError:")
    assert len(failed.error) == 500
    assert by_id["binance:spot:BTCUSDT"].result is not None


def test_currency_warnings_skip_metadataless_slots() -> None:
    """A slot without metadata contributes no currency warning."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USD",
    )
    bare = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:spot:BTCUSDT",
            result=_result(
                "binance:spot:BTCUSDT", curve=_curve([10000.0, 10010.0])
            ),
        ),
        meta=None,
    )
    quoted = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:perp:ETHUSDT",
            result=_result(
                "binance:perp:ETHUSDT", curve=_curve([10000.0, 10020.0])
            ),
        ),
        meta=multi_backtest.InstrumentMeta(
            venue="binance",
            asset_class="CRYPTO",
            market_type="perp",
            quote="USDT",
        ),
    )

    warnings = multi_backtest._currency_warnings(request, [bare, quoted])

    assert len(warnings) == 1
    assert "binance:perp:ETHUSDT" in warnings[0]
    assert "USDT" in warnings[0]


@pytest.mark.asyncio
async def test_window_ignores_curveless_completions() -> None:
    """The window anchors on the curves that do exist."""
    results = {
        "binance:spot:BTCUSDT": _result(
            "binance:spot:BTCUSDT",
            curve=_curve([10000.0 + index * 10 for index in range(6)]),
        ),
        "binance:perp:ETHUSDT": _result("binance:perp:ETHUSDT"),
    }
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT", "binance:perp:ETHUSDT"],
        account_currency="USDT",
    )
    service = _service(_FixedExecutor(results), quotes=QUOTES)

    outcome = await service.run(PRINCIPAL, request)

    assert outcome.aggregate is not None
    assert outcome.aggregate.meta.from_ms == BASE_MS
    assert outcome.aggregate.meta.to_ms == BASE_MS + 5 * HOUR_MS
    assert outcome.aggregate.meta.instruments == 2


@pytest.mark.asyncio
async def test_curveless_batch_cannot_anchor_the_window() -> None:
    """Completed runs without curves cannot anchor the window."""
    results = {"binance:spot:BTCUSDT": _result("binance:spot:BTCUSDT")}
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    service = _service(_FixedExecutor(results), quotes=QUOTES)

    with pytest.raises(
        errors.ValidationFailedError, match="carry no equity curve"
    ):
        await service.run(PRINCIPAL, request)


def test_periods_skip_resultless_slots() -> None:
    """The annualisation loop skips slots whose run failed."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    failed = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:perp:ETHUSDT", error="no closed candles"
        ),
        meta=None,
    )
    done = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:spot:BTCUSDT",
            result=_result(
                "binance:spot:BTCUSDT",
                curve=_curve([10000.0 + index for index in range(6)]),
            ),
        ),
        meta=multi_backtest.InstrumentMeta(
            venue="binance",
            asset_class="CRYPTO",
            market_type="spot",
            quote="USDT",
        ),
    )

    periods, warning = multi_backtest._periods_per_year(
        request, [failed, done], BASE_MS + 5 * HOUR_MS
    )

    assert periods == pytest.approx(8760.0)
    assert warning is None


def test_payload_drops_incomplete_slots() -> None:
    """Slots missing a result or metadata never reach the bundle."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        account_currency="USDT",
    )
    meta = multi_backtest.InstrumentMeta(
        venue="binance",
        asset_class="CRYPTO",
        market_type="spot",
        quote="USDT",
    )
    resultless = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:perp:ETHUSDT", error="no closed candles"
        ),
        meta=meta,
    )
    metaless = multi_backtest._InstrumentRun(
        outcome=multi_models.MultiInstrumentOutcome(
            instrument_id="binance:spot:BTCUSDT",
            result=_result(
                "binance:spot:BTCUSDT", curve=_curve([10000.0, 10010.0])
            ),
        ),
        meta=None,
    )

    payload = multi_backtest._bundle_payload(
        request, [resultless, metaless], BASE_MS, BASE_MS + HOUR_MS, 8760.0
    )

    assert payload["instruments"] == []
    assert payload["meta"]["instruments"] == 0


def test_starting_equity_falls_back_to_the_request() -> None:
    """Without the metric, the row starts from the request's equity."""
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=["binance:spot:BTCUSDT"],
        initial_equity=20000.0,
        account_currency="USDT",
    )
    bare = _result(
        "binance:spot:BTCUSDT",
        curve=_curve([20000.0 + index * 10 for index in range(6)]),
    ).model_copy(update={"metrics": {"final_equity": 20005.0}})
    meta = multi_backtest.InstrumentMeta(
        venue="binance",
        asset_class="CRYPTO",
        market_type="spot",
        quote="USDT",
    )

    row = multi_backtest._instrument_payload(request, bare, meta)

    assert row["initial_equity"] == 20000.0


@pytest.mark.asyncio
async def test_malformed_reports_fall_back_to_plain_trades() -> None:
    """Report shapes the parser rejects leave trades on fallbacks."""
    trades = [
        _trade(BASE_MS, exit_ms=BASE_MS + HOUR_MS, pnl=120.0),
        _trade(BASE_MS + HOUR_MS, pnl=None),
    ]
    curve = _curve([10000.0 + index * 10 for index in range(6)])
    results = {
        "binance:spot:BTCUSDT": _result(
            "binance:spot:BTCUSDT",
            trades=trades,
            curve=curve,
            strategy={"report": "not-a-dict"},
        ),
        "binance:perp:ETHUSDT": _result(
            "binance:perp:ETHUSDT",
            trades=trades,
            curve=curve,
            strategy={"report": {"trades": "not-a-list"}},
        ),
        "binance:spot:SOLUSDT": _result(
            "binance:spot:SOLUSDT",
            trades=trades,
            curve=curve,
            strategy={"report": {"trades": ["not-a-dict"]}},
        ),
    }
    request = multi_models.MultiRunRequest(
        script_id="demo-strategy",
        tf=timeframes.Timeframe.H1,
        instrument_ids=[
            "binance:spot:BTCUSDT",
            "binance:perp:ETHUSDT",
            "binance:spot:SOLUSDT",
        ],
        account_currency="USDT",
    )
    service = _service(_FixedExecutor(results), quotes=QUOTES)

    outcome = await service.run(PRINCIPAL, request)

    assert outcome.aggregate is not None
    tags = {stat.tag: stat for stat in outcome.aggregate.tags.by_exit_reason}
    assert tags["signal"].count == 3
    assert tags[""].count == 3
    assert len(outcome.aggregate.open_trades) == 3
    assert all(
        row.pnl == pytest.approx(0.0) for row in outcome.aggregate.open_trades
    )


def test_profit_guard_rejects_unusable_values() -> None:
    """Only finite numeric profits reach the crate."""
    trade = _trade(BASE_MS, pnl=None)
    guard = multi_backtest._trade_pnl

    assert guard(trade, {"profit": True}, True) == 0.0
    assert guard(trade, {"profit": "lots"}, True) == 0.0
    assert guard(trade, {"profit": float("inf")}, True) == 0.0
    assert guard(trade, {"profit": float("nan")}, True) == 0.0
    assert guard(trade, {"profit": 12.5}, True) == 12.5
