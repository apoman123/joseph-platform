# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Contract models for multi-instrument backtests.

The request and result models around the ``MultiBacktestService`` plus the
frozen pydantic contract of the ``backtest-multi`` aggregate bundle. The
bundle contract mirrors how ``joseph.scripts.analytics`` validates the
metrics bundle: every section the Rust crate emits is modelled, the
crate's ``null`` for undefined metrics is ``None``, and unknown keys are
refused (``extra="forbid"``).
"""

from __future__ import annotations

from typing import Annotated

import pydantic

from joseph.domain import timeframes
from joseph.scripts import models

_SECTION = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
"""Config of one aggregate-bundle section: no unknown keys, no NaN/inf."""


class MultiRunRequest(pydantic.BaseModel):
    """Requests one script over many instruments in one multi-run.

    The selection is the union of explicit ids, preset-group expansions
    and watchlist expansions, de-duplicated in that order; at least one
    source must be non-empty. Per-instrument runs reuse the single-run
    settings below unchanged.

    Attributes:
        script_id: Tenant slug, ``builtin:<id>`` or ``plugin:<entry>:<id>``.
        version: Pinned script version, or latest when omitted.
        tf: Chart timeframe of every instrument run.
        limit: Maximum closed bars per instrument run.
        from_ms: Optional inclusive UTC epoch millisecond window start.
        to_ms: Optional exclusive UTC epoch millisecond window end.
        inputs: JSON input values overriding the version's defaults.
        initial_equity: Positive initial simulated cash per instrument.
        commission_bps: Commission in basis points per simulated fill.
        slippage_bps: Adverse slippage in basis points per fill.
        strategy_properties: A strategy's ``strategy()`` properties to
            replace for every instrument run, as the Strategy Tester's
            Properties (``initial_capital``, ``commission_type``,
            ``commission_value``, ``slippage``, ``default_qty_type``,
            ``default_qty_value``, ``pyramiding``, ``currency``,
            ``margin_long``, ``margin_short``,
            ``process_orders_on_close``, ``use_bar_magnifier`` and the
            other ``strategy()`` arguments), over a Pine strategy's
            declaration or a Python strategy's ``PROPERTIES``; ignored
            for other scripts. The single-run ``ScriptRun`` field with
            the same JSON bounds; null keeps the script's values.
        instrument_ids: Explicitly selected instrument ids.
        group_ids: Preset group ids to expand through the resolver.
        group_top_n: Optional membership cap handed to every group
            resolver call (top-N style groups).
        watchlist_ids: Watchlist ids to expand through the resolver.
        account_currency: Currency code every equity curve is pooled in.
        rf: Annualised risk-free rate; zero disables the adjustment.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: models.ScriptRef
    version: Annotated[int, pydantic.Field(ge=1)] | None = None
    tf: timeframes.Timeframe = pydantic.Field(strict=False)
    limit: Annotated[int, pydantic.Field(ge=2, le=5000)] = 500
    from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    to_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    inputs: models.JsonInputs = pydantic.Field(default_factory=dict)
    initial_equity: Annotated[
        float, pydantic.Field(gt=0, le=1e12, allow_inf_nan=False)
    ] = 10000.0
    commission_bps: Annotated[
        float, pydantic.Field(ge=0, le=1000, allow_inf_nan=False)
    ] = 0.0
    slippage_bps: Annotated[
        float, pydantic.Field(ge=0, le=1000, allow_inf_nan=False)
    ] = 0.0
    strategy_properties: models.JsonInputs | None = models._sparse()
    instrument_ids: list[models.InstrumentIdStr] = pydantic.Field(
        default_factory=list
    )
    group_ids: list[str] = pydantic.Field(default_factory=list)
    group_top_n: Annotated[int, pydantic.Field(ge=1)] | None = None
    watchlist_ids: list[str] = pydantic.Field(default_factory=list)
    account_currency: Annotated[
        str, pydantic.Field(min_length=1, max_length=16)
    ] = "USD"
    rf: Annotated[float, pydantic.Field(allow_inf_nan=False)] = 0.0

    @pydantic.model_validator(mode="after")
    def _selection(self) -> MultiRunRequest:
        """Requires at least one selection source.

        Returns:
            The request.

        Raises:
            ValueError: If no instrument, group or watchlist was cited.
        """
        if not (self.instrument_ids or self.group_ids or self.watchlist_ids):
            raise ValueError(
                "a multi-run selects at least one instrument, group or "
                "watchlist"
            )
        return self


class GroupExpansion(pydantic.BaseModel):
    """One preset group's resolved membership.

    Attributes:
        group_id: The group the resolver expanded.
        top_n: The membership cap the resolver was handed, or None.
        instrument_ids: Resolved member ids, resolver order.
        resolved_at_ms: When the expansion resolved, epoch milliseconds.
    """

    model_config = _SECTION
    group_id: str
    top_n: Annotated[int, pydantic.Field(ge=1)] | None = None
    instrument_ids: list[str]
    resolved_at_ms: Annotated[int, pydantic.Field(ge=0)]


class WatchlistExpansion(pydantic.BaseModel):
    """One watchlist's resolved membership.

    Attributes:
        watchlist_id: The list the resolver expanded.
        instrument_ids: Resolved member ids, list order.
        resolved_at_ms: When the expansion resolved, epoch milliseconds.
    """

    model_config = _SECTION
    watchlist_id: str
    instrument_ids: list[str]
    resolved_at_ms: Annotated[int, pydantic.Field(ge=0)]


class MultiResolution(pydantic.BaseModel):
    """How a multi-run's selection expanded into instruments.

    Attributes:
        instrument_ids: The explicit selection, as requested.
        groups: Preset-group expansions, in request order.
        watchlists: Watchlist expansions, in request order.
        selected: The final de-duplicated instrument list the runs used.
    """

    model_config = _SECTION
    instrument_ids: list[str]
    groups: list[GroupExpansion]
    watchlists: list[WatchlistExpansion]
    selected: list[str]


class MultiInstrumentOutcome(pydantic.BaseModel):
    """One instrument's slot in a multi-run: its result, or its failure.

    Attributes:
        instrument_id: The instrument the run targeted.
        result: Its Strategy Report contract; None when it failed.
        error: Why it failed; None when it succeeded.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    result: models.ScriptResult | None = None
    error: str | None = None


class MultiRunResult(pydantic.BaseModel):
    """The outcome of one multi-instrument backtest run.

    Attributes:
        script_id: The script every instrument ran.
        tf: The chart timeframe of the runs.
        from_ms: The requested window start, or None.
        to_ms: The requested window end, or None.
        account_currency: The currency equity was pooled in.
        periods_per_year: The annualisation convention the aggregate
            used; None when no instrument completed.
        resolution: How the selection expanded into instruments.
        outcomes: One entry per selected instrument, in run order; a
            failed instrument carries its ``error`` instead of a result.
        aggregate: The validated aggregate bundle; None when no
            instrument completed.
        warnings: Pooling and convention warnings raised for the run.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    script_id: str
    tf: str
    from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    to_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    account_currency: str
    periods_per_year: (
        Annotated[float, pydantic.Field(gt=0, allow_inf_nan=False)] | None
    ) = None
    resolution: MultiResolution
    outcomes: list[MultiInstrumentOutcome]
    aggregate: MultiBundle | None = None
    warnings: list[str] = pydantic.Field(default_factory=list)


class MultiMeta(pydantic.BaseModel):
    """The bundle's echoed run header.

    Attributes:
        script_id: The script every instrument ran.
        tf: The chart timeframe of the runs.
        from_ms: The aggregate window start, epoch milliseconds.
        to_ms: The aggregate window end, epoch milliseconds.
        account_currency: The currency equity was pooled in.
        periods_per_year: The annualisation convention in force.
        rf: The annualised risk-free rate supplied.
        instruments: Instruments the aggregate pooled.
    """

    model_config = _SECTION
    script_id: str
    tf: str
    from_ms: Annotated[int, pydantic.Field(ge=0)]
    to_ms: Annotated[int, pydantic.Field(ge=0)]
    account_currency: str
    periods_per_year: Annotated[
        float, pydantic.Field(gt=0, allow_inf_nan=False)
    ]
    rf: float
    instruments: Annotated[int, pydantic.Field(ge=0)]


class MultiHeadline(pydantic.BaseModel):
    """The pooled cross-instrument headline.

    Attributes:
        instruments: Instruments in the run.
        net_pnl: Sum of every supplied trade P&L, account currency.
        trades: Total trades across all instruments.
        wins: Trades with positive P&L.
        losses: Trades with negative P&L.
        win_rate: Wins over trades; None without trades.
        profit_factor: Gross win over gross loss; None when undefined.
        avg_win: Mean winning-trade P&L.
        avg_loss: Mean losing-trade P&L.
        best_trade: Largest single-trade P&L.
        worst_trade: Smallest single-trade P&L.
        max_drawdown: Deepest pooled-equity drawdown, a fraction.
        sharpe: Annualised Sharpe ratio of the pooled returns.
        sortino: Annualised Sortino ratio of the pooled returns.
        volatility: Annualised volatility of the pooled returns.
        cagr: Pooled compound annual growth rate.
    """

    model_config = _SECTION
    instruments: Annotated[int, pydantic.Field(ge=0)]
    net_pnl: float | None = None
    trades: Annotated[int, pydantic.Field(ge=0)]
    wins: Annotated[int, pydantic.Field(ge=0)]
    losses: Annotated[int, pydantic.Field(ge=0)]
    win_rate: float | None = None
    profit_factor: float | None = None
    avg_win: float | None = None
    avg_loss: float | None = None
    best_trade: float | None = None
    worst_trade: float | None = None
    max_drawdown: float | None = None
    sharpe: float | None = None
    sortino: float | None = None
    volatility: float | None = None
    cagr: float | None = None


class MultiPerSymbolRow(pydantic.BaseModel):
    """One instrument's row of the per-symbol summary table.

    Attributes:
        instrument_id: The venue-qualified instrument id.
        venue: Venue name.
        asset_class: Asset class value.
        market_type: Market type value.
        net_pnl: Sum of the instrument's trade P&Ls.
        trades: Trades in the run.
        wins: Trades with positive P&L.
        losses: Trades with negative P&L.
        win_rate: Wins over trades; None without trades.
        profit_factor: Gross win over gross loss; None when undefined.
        avg_win: Mean winning-trade P&L.
        avg_loss: Mean losing-trade P&L.
        best_trade: Largest single-trade P&L.
        worst_trade: Smallest single-trade P&L.
        max_consecutive_wins: Longest winning streak.
        max_consecutive_losses: Longest losing streak.
        max_drawdown: Deepest own-equity drawdown, a fraction.
        sharpe: Annualised Sharpe ratio of the own returns.
        sortino: Annualised Sortino ratio of the own returns.
        volatility: Annualised volatility of the own returns.
        cagr: Own compound annual growth rate.
    """

    model_config = _SECTION
    instrument_id: str
    venue: str
    asset_class: str
    market_type: str
    net_pnl: float | None = None
    trades: Annotated[int, pydantic.Field(ge=0)]
    wins: Annotated[int, pydantic.Field(ge=0)]
    losses: Annotated[int, pydantic.Field(ge=0)]
    win_rate: float | None = None
    profit_factor: float | None = None
    avg_win: float | None = None
    avg_loss: float | None = None
    best_trade: float | None = None
    worst_trade: float | None = None
    max_consecutive_wins: Annotated[int, pydantic.Field(ge=0)]
    max_consecutive_losses: Annotated[int, pydantic.Field(ge=0)]
    max_drawdown: float | None = None
    sharpe: float | None = None
    sortino: float | None = None
    volatility: float | None = None
    cagr: float | None = None


class MultiRank(pydantic.BaseModel):
    """One leaderboard ranking of one instrument.

    Attributes:
        instrument_id: The instrument the rank refers to.
        value: The metric value that earned the rank.
    """

    model_config = _SECTION
    instrument_id: str
    value: float | None = None


class MultiLeaderboardEntry(pydantic.BaseModel):
    """Best and worst instrument for one leaderboard metric.

    Attributes:
        metric: Metric name, e.g. ``net_pnl``.
        best: Highest-valued instrument; None when every value is null.
        worst: Lowest-valued instrument; None when every value is null.
    """

    model_config = _SECTION
    metric: str
    best: MultiRank | None = None
    worst: MultiRank | None = None


class MultiCorrelation(pydantic.BaseModel):
    """Cross-instrument return correlation.

    Attributes:
        labels: Instrument ids, index i labelling row and column i.
        matrix: Symmetric Pearson matrix; null where undefined.
        average_pairwise: Mean of the unique off-diagonal entries.
        diversification_score: Bounded linear diversification heuristic.
    """

    model_config = _SECTION
    labels: list[str]
    matrix: list[list[float | None]]
    average_pairwise: float | None = None
    diversification_score: float | None = None


class MultiContributionSymbol(pydantic.BaseModel):
    """One symbol's P&L contribution.

    Attributes:
        instrument_id: The venue-qualified instrument id.
        asset_class: Asset class value.
        venue: Venue name.
        net_pnl: The symbol's summed trade P&L.
    """

    model_config = _SECTION
    instrument_id: str
    asset_class: str
    venue: str
    net_pnl: float | None = None


class MultiGroupContribution(pydantic.BaseModel):
    """One sector or venue's P&L contribution.

    Attributes:
        key: The group key, e.g. an asset class or venue name.
        instruments: Instruments in the group.
        net_pnl: The group's summed trade P&L.
    """

    model_config = _SECTION
    key: str
    instruments: Annotated[int, pydantic.Field(ge=0)]
    net_pnl: float | None = None


class MultiContributions(pydantic.BaseModel):
    """P&L attribution per symbol, sector and venue.

    Attributes:
        symbols: One row per instrument.
        sectors: One row per asset class.
        venues: One row per venue.
    """

    model_config = _SECTION
    symbols: list[MultiContributionSymbol]
    sectors: list[MultiGroupContribution]
    venues: list[MultiGroupContribution]


class MultiGroupRow(pydantic.BaseModel):
    """One group's breakdown row.

    Attributes:
        key: The group key, the dimension value.
        instruments: Instruments in the group.
        net_pnl: The group's summed trade P&L.
        trades: Total trade count across the group.
        wins: Winning trades across the group.
        losses: Losing trades across the group.
    """

    model_config = _SECTION
    key: str
    instruments: Annotated[int, pydantic.Field(ge=0)]
    net_pnl: float | None = None
    trades: Annotated[int, pydantic.Field(ge=0)]
    wins: Annotated[int, pydantic.Field(ge=0)]
    losses: Annotated[int, pydantic.Field(ge=0)]


class MultiTimeRow(pydantic.BaseModel):
    """One calendar bucket of pooled realised P&L.

    Attributes:
        key: The bucket key (``YYYY-MM-DD``, ``YYYY-MM`` or ``YYYY``).
        pnl: P&L realised inside the bucket.
    """

    model_config = _SECTION
    key: str
    pnl: float | None = None


class MultiBreakdown(pydantic.BaseModel):
    """Sector and time breakdowns of the run.

    Attributes:
        by_asset_class: Group rows per asset class.
        by_venue: Group rows per venue.
        by_market_type: Group rows per market type.
        daily_pnl: Pooled P&L per calendar day.
        weekly_pnl: Pooled P&L per calendar week.
        monthly_pnl: Pooled P&L per calendar month.
        yearly_pnl: Pooled P&L per calendar year.
    """

    model_config = _SECTION
    by_asset_class: list[MultiGroupRow]
    by_venue: list[MultiGroupRow]
    by_market_type: list[MultiGroupRow]
    daily_pnl: list[MultiTimeRow]
    weekly_pnl: list[MultiTimeRow]
    monthly_pnl: list[MultiTimeRow]
    yearly_pnl: list[MultiTimeRow]


class MultiTagStat(pydantic.BaseModel):
    """Trade statistics for one tag.

    Attributes:
        tag: The tag: an exit reason, or ``long``/``short``.
        count: Trades carrying the tag.
        wins: Trades with strictly positive P&L.
        losses: Trades with strictly negative P&L.
        total_pnl: Sum of the tagged trades' P&L.
        avg_pnl: Mean of the tagged trades' P&L.
        win_rate: Wins over count.
    """

    model_config = _SECTION
    tag: str
    count: Annotated[int, pydantic.Field(ge=0)]
    wins: Annotated[int, pydantic.Field(ge=0)]
    losses: Annotated[int, pydantic.Field(ge=0)]
    total_pnl: float | None = None
    avg_pnl: float | None = None
    win_rate: float | None = None


class MultiTags(pydantic.BaseModel):
    """Entry/exit tag statistics over every trade.

    Attributes:
        by_exit_reason: Statistics per exit-reason tag, sorted by tag.
        by_direction: Statistics per direction, sorted by tag.
    """

    model_config = _SECTION
    by_exit_reason: list[MultiTagStat]
    by_direction: list[MultiTagStat]


class MultiInstrumentExposure(pydantic.BaseModel):
    """One instrument's time-in-market exposure.

    Attributes:
        instrument_id: The venue-qualified instrument id.
        time_in_market_ms: Milliseconds holding at least one position.
        time_in_market_frac: Exposure fraction of the window.
    """

    model_config = _SECTION
    instrument_id: str
    time_in_market_ms: Annotated[int, pydantic.Field(ge=0)]
    time_in_market_frac: float | None = None


class MultiConcurrent(pydantic.BaseModel):
    """Concurrency of open positions across every instrument.

    Attributes:
        max_concurrent: Peak simultaneously open positions.
        avg_concurrent: Time-weighted average of that count.
        time_with_any_position_ms: Milliseconds with any position open.
    """

    model_config = _SECTION
    max_concurrent: Annotated[int, pydantic.Field(ge=0)]
    avg_concurrent: float | None = None
    time_with_any_position_ms: Annotated[int, pydantic.Field(ge=0)]


class MultiExposure(pydantic.BaseModel):
    """Exposure and concurrent-position analysis.

    Attributes:
        per_instrument: One exposure row per instrument.
        concurrent: Cross-instrument concurrency statistics.
    """

    model_config = _SECTION
    per_instrument: list[MultiInstrumentExposure]
    concurrent: MultiConcurrent


class MultiOpenTrade(pydantic.BaseModel):
    """One position still open at the window end.

    Attributes:
        instrument_id: The venue-qualified instrument id.
        direction: ``long`` or ``short``.
        entry_time_ms: Bar start of the entry, epoch milliseconds.
        entry_price: Entry price, quote-currency units.
        quantity: Positive base-asset quantity.
        pnl: Current or unrealised P&L as supplied.
        exit_reason: Exit-reason tag carried by the trade record.
    """

    model_config = _SECTION
    instrument_id: str
    direction: str
    entry_time_ms: int
    entry_price: float | None = None
    quantity: float | None = None
    pnl: float | None = None
    exit_reason: str


class MultiDrawdownEpisode(pydantic.BaseModel):
    """One pooled drawdown episode.

    Attributes:
        start: First bar of the episode (``YYYY-MM-DD``).
        valley: Bar of the deepest decline (``YYYY-MM-DD``).
        end: Last bar of the episode (``YYYY-MM-DD``).
        days: Duration in calendar days.
        max_drawdown: Deepest decline in the episode, in percent.
        max_drawdown_99: Deepest decline excluding the extreme 1 percent.
    """

    model_config = _SECTION
    start: str
    valley: str
    end: str
    days: float | None = None
    max_drawdown: float | None = None
    max_drawdown_99: float | None = None


class MultiInstrumentDrawdown(pydantic.BaseModel):
    """One instrument's own deepest drawdown.

    Attributes:
        instrument_id: The venue-qualified instrument id.
        max_drawdown: Deepest point-to-trough decline, a fraction.
    """

    model_config = _SECTION
    instrument_id: str
    max_drawdown: float | None = None


class MultiDrawdown(pydantic.BaseModel):
    """Pooled and per-instrument drawdown analysis.

    Attributes:
        pooled_max_drawdown: Deepest pooled-equity drawdown, a fraction.
        pooled_episodes: Per-episode details of the pooled drawdown.
        per_instrument_max_drawdown: One row per instrument.
    """

    model_config = _SECTION
    pooled_max_drawdown: float | None = None
    pooled_episodes: list[MultiDrawdownEpisode]
    per_instrument_max_drawdown: list[MultiInstrumentDrawdown]


class MultiPooledEquity(pydantic.BaseModel):
    """The pooled equity curve.

    Attributes:
        points: [time_ms, equity] pairs over the union timeline, oldest
            first; equity is null where the pooled value is not finite.
        truncated: Whether the curve was stride-sampled to the bundle cap.
    """

    model_config = _SECTION
    points: list[tuple[int, float | None]]
    truncated: bool


class MultiBundle(pydantic.BaseModel):
    """One multi-run's aggregate report bundle (the frozen JSON contract).

    Attributes:
        meta: The echoed run header.
        headline: The pooled cross-instrument headline.
        pooled_equity: The pooled equity curve behind the headline.
        per_symbol: The per-symbol summary table, request order.
        leaderboard: Best/worst instrument per leaderboard metric.
        correlation: Cross-instrument return correlation.
        contributions: P&L attribution per symbol, sector and venue.
        breakdown: Sector and time breakdowns.
        tags: Entry/exit tag statistics.
        exposure: Exposure and concurrent-position analysis.
        open_trades: Positions still open at the window end.
        drawdown: Pooled and per-instrument drawdown analysis.
    """

    model_config = _SECTION
    meta: MultiMeta
    headline: MultiHeadline
    pooled_equity: MultiPooledEquity
    per_symbol: list[MultiPerSymbolRow]
    leaderboard: list[MultiLeaderboardEntry]
    correlation: MultiCorrelation
    contributions: MultiContributions
    breakdown: MultiBreakdown
    tags: MultiTags
    exposure: MultiExposure
    open_trades: list[MultiOpenTrade]
    drawdown: MultiDrawdown
