# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Strict public contracts and source validation.

Strict public contracts and source validation for managed Python scripts.
"""

from __future__ import annotations

import ast
import json
import keyword
import re
import sys
from typing import Annotated
from typing import Literal
from typing import TypeAlias

import pydantic

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.scripts import alert_triggers

InstrumentIdStr: TypeAlias = Annotated[
    str,
    pydantic.Field(
        pattern=(
            r"^(bybit|okx|coinbase|kraken|deriv|binance|hyperliquid|lighter"
            r"|bitget|mexc|twse|tpex|nasdaq|nyse|cboe|treasury|mock)"
            r":(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}$"
        )
    ),
]
"""Canonical instrument id text, e.g. ``binance:perp:BTCUSDT``."""

ScriptKind: TypeAlias = Literal[
    "indicator", "strategy", "library", "filter", "alert"
]
"""Visual studies, simulations, reusable libraries, market filters or alerts."""

ScriptId: TypeAlias = Annotated[
    str, pydantic.Field(pattern=r"^[a-z][a-z0-9-]{0,62}$")
]
"""Stable tenant-local script slug, one to sixty-three characters."""

ScriptRef: TypeAlias = Annotated[
    str,
    pydantic.Field(
        pattern=(
            r"^(?:[a-z][a-z0-9-]{0,62}|builtin:[a-z][a-z0-9_-]{0,63}"
            r"|plugin:[a-z0-9_.-]{1,64}:[a-z][a-z0-9_-]{0,63})$"
        )
    ),
]
"""A tenant script slug, ``builtin:<id>`` or ``plugin:<entry>:<id>``."""


def _bounded_inputs(
    value: dict[str, pydantic.JsonValue],
) -> dict[str, pydantic.JsonValue]:
    """Rejects nonfinite, excessively nested or oversized JSON input objects.

    Args:
        value: Declared user input dictionary, including nested JSON values.

    Returns:
        The unchanged finite JSON object, at most sixty-four KiB when encoded.

    Raises:
        ValueError: If serialization fails or the encoded input exceeds its
            bound.
    """
    try:
        size = len(json.dumps(value, allow_nan=False).encode())
    except (ValueError, TypeError, RecursionError):
        raise ValueError("inputs require finite, bounded JSON values") from None
    if size > 65536:
        raise ValueError("inputs exceed sixty-four KiB")
    return value


JsonInputs: TypeAlias = Annotated[
    dict[str, pydantic.JsonValue], pydantic.AfterValidator(_bounded_inputs)
]
"""Finite JSON input object bounded to sixty-four KiB per run or declaration."""


class LibraryRef(pydantic.BaseModel):
    """Pins one reusable library to an immutable tenant-owned version.

    Attributes:
        script_id: Tenant-local library slug.
        version: Positive immutable version number; never resolves latest.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: ScriptId
    version: Annotated[int, pydantic.Field(ge=1)]


class SeriesRequest(pydantic.BaseModel):
    """Declares another symbol/resolution before isolated indicator execution.

    Attributes:
        instrument_id: Optional canonical symbol; defaults to the chart symbol.
        tf: Requested resolution, with confirmed-bar visibility enforced by
            host; "auto" picks the chart's lower timeframe for intrabars.
        limit: Maximum closed source bars, one through five hundred (five
            thousand for intrabars).
        intrabars: Lower-timeframe bars inside the newest chart bars.
        tf_input: Input whose value, unless "auto", replaces ``tf``.
        unless: Optional bar field; intrabars are fetched only for chart
            bars that lack it.
        unless_input: Boolean input that switches ``unless`` on.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    instrument_id: InstrumentIdStr | None = None
    tf: (
        Annotated[timeframes.Timeframe, pydantic.Field(strict=False)]
        | Literal["auto"]
    )
    limit: Annotated[int, pydantic.Field(ge=1, le=5000)] = 500
    intrabars: bool = False
    tf_input: Annotated[str, pydantic.Field(max_length=64)] = ""
    unless: Literal["", "quote_turnover", "trade_count", "taker_buy_volume"] = (
        ""
    )
    unless_input: Annotated[str, pydantic.Field(max_length=64)] = ""

    @pydantic.model_validator(mode="after")
    def _bounded(self) -> SeriesRequest:
        """Bounds ordinary requests to five hundred bars.

        Returns:
            The request.

        Raises:
            ValueError: If an ordinary request exceeds five hundred bars or
                a non-intrabar request uses "auto" or ``unless``.
        """
        if not self.intrabars and (
            self.limit > 500 or self.tf == "auto" or self.unless
        ):
            raise ValueError(
                "only intrabar requests may use auto, unless or more than "
                "five hundred bars"
            )
        return self


ModuleName: TypeAlias = Annotated[
    str,
    pydantic.Field(
        pattern=(
            r"^[A-Za-z_][A-Za-z0-9_]{0,63}(\.[A-Za-z_][A-Za-z0-9_]{0,63}){0,7}$"
        )
    ),
]
"""Dotted Python module name of a bundled helper module."""

ModuleSource: TypeAlias = Annotated[str, pydantic.Field(max_length=65536)]
"""Python source of one bundled module, at most sixty-four KiB."""

MODULE_LIMIT = 128
"""Most helper modules one script version may bundle."""

RESERVED_MODULES = frozenset({"joseph", "joseph_script", "libraries"})
"""Top-level names a bundled module may not take."""


class InputSpec(pydantic.BaseModel):
    """A declared input of a script class, as its settings dialog shows it.

    Attributes:
        default: JSON default value.
        title: Settings label; the input name when empty.
        minimum: Optional inclusive numeric lower bound.
        maximum: Optional inclusive numeric upper bound.
        options: Optional accepted values.
        step: Optional numeric step.
        group: Optional settings section.
        tooltip: Optional help text.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    default: pydantic.JsonValue
    title: Annotated[str, pydantic.Field(max_length=120)] = ""
    minimum: float | None = None
    maximum: float | None = None
    options: (
        Annotated[list[pydantic.JsonValue], pydantic.Field(max_length=200)]
        | None
    ) = None
    step: float | None = None
    group: Annotated[str, pydantic.Field(max_length=60)] = ""
    tooltip: Annotated[str, pydantic.Field(max_length=500)] = ""


class ScriptInput(pydantic.BaseModel):
    """Creates an immutable script version with explicit type and dependencies.

    Attributes:
        script_id: Stable tenant-local slug; must match the path on updates.
        kind: One of the five script roles; immutable after creation.
        name: Display title, one to one hundred twenty characters.
        source: UTF-8 Python source, at most sixty-four KiB.
        overlay: Whether indicator/strategy plots share the main price pane.
        defaults: Default JSON input values overridden by an individual run.
        libraries: Python import aliases mapped to pinned library versions.
        expected_version: Optimistic lock for edits; required for a new version.
        requests: Up to four declared cross-symbol/timeframe source aliases.
        declared: Whether name, overlay, defaults, requests and the fields
            below come from the class declarations (``TITLE``, ``INPUTS``,
            ``REQUESTS``...); the engine reads them in the isolated runner
            on every save. Imported scripts are declared.
        module: Dotted module name of the source when it belongs to a
            package (relative imports resolve from it), otherwise None.
        modules: Helper modules the source imports, by dotted module name
            (a package by its own name); they load only inside the runner.
        inputs: Declared inputs in display order.
        short_title: Compact legend name.
        description: Catalog description.
        category: Catalog section.
        periods: Calendar periods read with ``ctx.period``.
        metrics: Market data a filter loads beyond the snapshot.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: ScriptId
    kind: ScriptKind
    name: Annotated[str, pydantic.Field(min_length=1, max_length=120)]
    source: Annotated[str, pydantic.Field(min_length=1, max_length=65536)]
    overlay: bool = True
    defaults: JsonInputs = pydantic.Field(default_factory=dict)
    libraries: dict[str, LibraryRef] = pydantic.Field(default_factory=dict)
    expected_version: Annotated[int, pydantic.Field(ge=1)] | None = None
    requests: dict[str, SeriesRequest] = pydantic.Field(
        default_factory=dict, max_length=4
    )
    declared: bool = False
    module: ModuleName | None = None
    modules: Annotated[
        dict[ModuleName, ModuleSource], pydantic.Field(max_length=MODULE_LIMIT)
    ] = pydantic.Field(default_factory=dict)
    inputs: Annotated[dict[str, InputSpec], pydantic.Field(max_length=200)] = (
        pydantic.Field(default_factory=dict)
    )
    short_title: Annotated[str, pydantic.Field(max_length=40)] = ""
    description: Annotated[str, pydantic.Field(max_length=500)] = ""
    category: Annotated[str, pydantic.Field(max_length=60)] = ""
    periods: Annotated[
        list[Literal["1d", "1w", "1M"]], pydantic.Field(max_length=3)
    ] = pydantic.Field(default_factory=list)
    metrics: Annotated[
        list[Literal["order_book", "open_interest", "funding"]],
        pydantic.Field(max_length=3),
    ] = pydantic.Field(default_factory=list)


class ImportFile(pydantic.BaseModel):
    """One selected file of a script import.

    Attributes:
        path: Path relative to the selected folder, such as
            ``src/pkg/indicator.py``; a file's own name when files are
            selected one by one.
        source: UTF-8 file text, at most sixty-four KiB.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    path: Annotated[str, pydantic.Field(min_length=1, max_length=512)]
    source: Annotated[str, pydantic.Field(max_length=65536)]


class ScriptImport(pydantic.BaseModel):
    """Imports the scripts among selected files as the caller's own.

    Attributes:
        files: Selected ``.py`` files: scripts and the helper modules and
            packages they import, at most five hundred.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    files: Annotated[
        list[ImportFile], pydantic.Field(min_length=1, max_length=500)
    ]


class ImportedScript(pydantic.BaseModel):
    """The outcome of one script file of an import.

    Attributes:
        path: The script file.
        kind: indicator, strategy, filter or alert.
        status: created (new script), updated (new version), unchanged
            (same as the latest version) or failed.
        script_id: Saved script id (the class ``ID`` with "-" for "_"), or
            None when it failed before one was known.
        name: Display title, or the class name.
        version: Latest version after the import, or None when it failed.
        modules: Number of helper modules bundled with it.
        error: Why it failed, otherwise None.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    path: str
    kind: ScriptKind
    status: Literal["created", "updated", "unchanged", "failed"]
    script_id: str | None = None
    name: str
    version: int | None = None
    modules: int = 0
    error: str | None = None


class ScriptImportResult(pydantic.BaseModel):
    """What an import saved.

    Attributes:
        scripts: One outcome per script file, in path order.
        skipped: Files that could not be read, with the reason.
        files: Number of files received.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    scripts: list[ImportedScript]
    skipped: list[dict[str, str]] = pydantic.Field(default_factory=list)
    files: int


class ScriptVersion(ScriptInput):
    """A tenant-visible immutable, content-addressed script version.

    Attributes:
        version: Positive monotonically increasing version number.
        source_hash: SHA-256 of the source and dependency/input configuration.
        created_at_ms: Creation time in UTC epoch milliseconds.
    """

    version: int
    source_hash: str
    created_at_ms: int


class ScriptRun(pydantic.BaseModel):
    """Requests a reproducible run using closed, real backend candles.

    Attributes:
        version: Pinned script version, or latest when omitted.
        instrument_id: Canonical venue:market:symbol identifier.
        tf: Supported chart timeframe, one second through one calendar month.
        limit: Maximum closed bars, from two through five thousand.
        from_ms: Optional inclusive UTC epoch millisecond lower boundary.
        to_ms: Optional exclusive UTC epoch millisecond visibility boundary.
        window_from_ms: Optional start of the displayed window; intrabar
            requests then cover only chart bars from there on.
        include_open: Evaluate the provisional last bar for indicators only;
            alerts and simulated orders always require closed bars.
        inputs: JSON input values overriding the version's defaults.
        initial_equity: Positive initial simulated cash in quote units.
        commission_bps: Commission in basis points per simulated fill.
        slippage_bps: Adverse simulated slippage in basis points per fill.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    version: Annotated[int, pydantic.Field(ge=1)] | None = None
    instrument_id: InstrumentIdStr
    tf: timeframes.Timeframe = pydantic.Field(strict=False)
    limit: Annotated[int, pydantic.Field(ge=2, le=5000)] = 500
    from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    to_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    window_from_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    include_open: bool = False
    inputs: JsonInputs = pydantic.Field(default_factory=dict)
    initial_equity: Annotated[
        float, pydantic.Field(gt=0, le=1e12, allow_inf_nan=False)
    ] = 10000.0
    commission_bps: Annotated[
        float, pydantic.Field(ge=0, le=1000, allow_inf_nan=False)
    ] = 0.0
    slippage_bps: Annotated[
        float, pydantic.Field(ge=0, le=1000, allow_inf_nan=False)
    ] = 0.0


class ScriptBatchItem(pydantic.BaseModel):
    """One study of a batched run.

    Attributes:
        script_id: Tenant slug, ``builtin:<id>`` or ``plugin:<entry>:<id>``.
        version: Pinned tenant version, or latest when omitted.
        inputs: Input overrides of this study.
        base_etag: Etag of this study's result the client still holds; the
            entry may then carry a patch against it instead of the result.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: ScriptRef
    version: Annotated[int, pydantic.Field(ge=1)] | None = None
    inputs: JsonInputs = pydantic.Field(default_factory=dict)
    base_etag: (
        Annotated[str, pydantic.Field(pattern=r"^[0-9a-f]{32}$")] | None
    ) = None


class ScriptBatchRun(ScriptRun):
    """Runs several studies over one fetch of the same chart candles.

    The shared fields select the candles and simulation settings; top-level
    ``inputs`` are merged under each study's own.

    Attributes:
        runs: One through sixteen studies, run in order.
    """

    runs: Annotated[
        list[ScriptBatchItem], pydantic.Field(min_length=1, max_length=16)
    ]


class PlotPoint(pydantic.BaseModel):
    """One script-produced scalar at a closed bar.

    Attributes:
        time_ms: Bar start in UTC epoch milliseconds.
        value: Finite numeric output, or None during warm-up.
        color: Optional literal per-bar hex color for conditional plot coloring.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    time_ms: int
    value: float | None
    color: (
        Annotated[
            str,
            pydantic.Field(
                pattern=r"^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$"
            ),
        ]
        | None
    ) = None


class PlotSeries(pydantic.BaseModel):
    """Named output series displayed by the terminal.

    Attributes:
        name: Public series name, one to sixty-four characters.
        points: At most five thousand chronological closed-bar values.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    name: Annotated[str, pydantic.Field(min_length=1, max_length=64)]
    points: Annotated[list[PlotPoint], pydantic.Field(max_length=5000)]


class SimulatedFill(pydantic.BaseModel):
    """An isolated strategy simulation fill, never an executable broker order.

    Attributes:
        time_ms: Fill bar start in UTC epoch milliseconds.
        side: Buy or sell after converting the signed position target.
        quantity: Positive base-asset quantity filled.
        price: Fill price including adverse slippage, in quote/base units.
        fee: Nonnegative commission in quote units.
        effect: Entry, exit or reversal for unambiguous chart trade markers.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    time_ms: int
    side: Literal["buy", "sell"]
    quantity: Annotated[float, pydantic.Field(gt=0)]
    price: Annotated[float, pydantic.Field(gt=0)]
    fee: Annotated[float, pydantic.Field(ge=0)]
    effect: Literal["entry", "exit", "reversal"] = "entry"


class StrategyOrder(pydantic.BaseModel):
    """A strategy order queued on a closed bar and its simulated outcome.

    Attributes:
        time_ms: Start of the closed bar on which the order was queued.
        action: long or short entry target, or close.
        quantity: Target absolute base quantity; zero for close.
        reference: Close of the bar the order was queued on, the planned
            entry of live signals.
        stop: Protective stop declared with an entry, if any.
        target: Profit target declared with an entry, if any.
        comment: Plain-text reason given by the strategy.
        status: pending (no later bar yet), filled, rejected for
            insufficient simulated equity, or unchanged (the position
            already matched).
        fill_time_ms: Start of the bar whose open filled the order.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    time_ms: int
    action: Literal["long", "short", "close"]
    quantity: Annotated[float, pydantic.Field(ge=0)]
    reference: Annotated[float, pydantic.Field(gt=0)]
    stop: Annotated[float, pydantic.Field(gt=0)] | None = None
    target: Annotated[float, pydantic.Field(gt=0)] | None = None
    comment: Annotated[str, pydantic.Field(max_length=120)] = ""
    status: Literal["pending", "filled", "rejected", "unchanged"]
    fill_time_ms: int | None = None


class StrategyTrade(pydantic.BaseModel):
    """A simulated round trip reconstructed from verified fills.

    Attributes:
        direction: LONG or SHORT.
        entry_time_ms: Start of the bar of the opening fill.
        exit_time_ms: Start of the bar of the closing fill; None while open.
        quantity: Largest absolute base quantity held.
        entry_price: Quantity-weighted average opening price.
        exit_price: Quantity-weighted average closing price; None while open.
        fees: Commissions of every fill of the trade.
        pnl: Realized profit after fees; None while open.
        return_pct: pnl relative to the opening notional; None while open.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    direction: Literal["LONG", "SHORT"]
    entry_time_ms: int
    exit_time_ms: int | None = None
    quantity: Annotated[float, pydantic.Field(gt=0)]
    entry_price: Annotated[float, pydantic.Field(gt=0)]
    exit_price: Annotated[float, pydantic.Field(gt=0)] | None = None
    fees: Annotated[float, pydantic.Field(ge=0)] = 0.0
    pnl: float | None = None
    return_pct: float | None = None


class ScriptAlertEvent(pydantic.BaseModel):
    """One user-authored alert condition matched on a source bar.

    Attributes:
        name: Stable condition name used for per-bar delivery deduplication.
        message: Plain-text message, at most five hundred characters.
        time_ms: Source bar start, UTC epoch milliseconds.
        severity: Notification priority used by delivery filters and quiet
            hours.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    name: Annotated[str, pydantic.Field(min_length=1, max_length=64)]
    message: Annotated[str, pydantic.Field(min_length=1, max_length=500)]
    time_ms: int
    severity: Literal["INFO", "WARNING", "ENTRY", "CRITICAL"] = "INFO"


class ScriptVisual(pydantic.BaseModel):
    """A bounded declarative drawing; never executable browser code.

    Attributes:
        id: Stable visual id unique within this script instance.
        kind: Plot/drawing category interpreted by the chart renderer.
        data: JSON coordinates, text and presentation; renderers read only
            documented fields and never inject HTML, CSS URLs or JavaScript.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    id: Annotated[str, pydantic.Field(min_length=1, max_length=100)]
    kind: Literal[
        "line",
        "polyline",
        "box",
        "label",
        "table",
        "fill",
        "hline",
        "linefill",
        "barcolor",
        "bgcolor",
        "shape",
        "candle",
        "bar",
    ]
    data: dict[str, pydantic.JsonValue]


MAX_DIAGNOSTICS = 20
"""Most diagnostics one script error carries."""


class ScriptDiagnostic(pydantic.BaseModel):
    """One problem at a 1-based line and column of a user script.

    Attributes:
        severity: ``error``, ``warning`` or ``info``.
        message: Plain-language explanation, at most 1000 characters.
        line: 1-based line of the script source.
        column: 1-based column, in characters, on ``line``.
        end_line: Last line of the marked range, or None for a point.
        end_column: Column just past the marked range, or None.
        code: Short kind such as ``SyntaxError`` or ``ValueError``, or None.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    severity: Literal["error", "warning", "info"]
    message: Annotated[str, pydantic.Field(max_length=1000)]
    line: Annotated[int, pydantic.Field(ge=1)]
    column: Annotated[int, pydantic.Field(ge=1)]
    end_line: Annotated[int, pydantic.Field(ge=1)] | None = None
    end_column: Annotated[int, pydantic.Field(ge=1)] | None = None
    code: Annotated[str, pydantic.Field(max_length=64)] | None = None


class ScriptConsole(pydantic.BaseModel):
    """Bounded output a script printed during one run.

    Attributes:
        lines: Printed lines without line breaks, at most two hundred of at
            most two thousand characters each.
        truncated: Whether later output was dropped at a limit.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    lines: Annotated[
        list[Annotated[str, pydantic.Field(max_length=2000)]],
        pydantic.Field(max_length=200),
    ]
    truncated: bool


def diagnostics_of(raw: object) -> list[dict[str, object]]:
    """Keeps the valid diagnostics of an untrusted runner reply.

    Args:
        raw: The reply's ``diagnostics`` value.

    Returns:
        The first twenty entries that are valid ``ScriptDiagnostic``
        objects, in order, with every field present; an empty list when
        ``raw`` is not a list.
    """
    if not isinstance(raw, list):
        return []
    kept: list[dict[str, object]] = []
    for item in raw:
        if len(kept) == MAX_DIAGNOSTICS:
            break
        try:
            kept.append(ScriptDiagnostic.model_validate(item).model_dump())
        except pydantic.ValidationError:
            continue
    return kept


def console_of(raw: object) -> dict[str, object] | None:
    """Reads the console of an untrusted runner reply.

    Args:
        raw: The reply's ``console`` value.

    Returns:
        The ``ScriptConsole`` object, or None when ``raw`` is not a valid
        one.
    """
    try:
        return ScriptConsole.model_validate(raw).model_dump()
    except pydantic.ValidationError:
        return None


class ScriptResult(pydantic.BaseModel):
    """Reproducible plots and optional simulated strategy performance.

    Attributes:
        script_id: Tenant-owned script slug.
        version: Immutable script version evaluated.
        kind: Indicator, strategy, filter or alert; libraries are import-only.
        source_hash: Content hash including default inputs and dependency pins.
        instrument_id: Canonical source instrument identifier.
        tf: Source bar resolution.
        bars_count: Number of source bars evaluated, including provisional bars
            only when explicitly requested for an indicator.
        feed_state: Source provenance; DEMO data remains explicitly marked.
        data_source: Upstream provider provenance label.
        complete: Whether the requested history has no closed-bar gaps.
        overlay: Whether plots share the main price pane.
        plots: At most sixty-four scalar output series.
        fills: Simulated next-bar-open fills; empty for indicators.
        orders: Queued strategy orders and their simulated outcomes; empty
            for other roles.
        trades: Round trips reconstructed by the host from verified fills.
        position_size: Signed simulated position after the last bar.
        equity_curve: Marked simulated quote equity; empty for indicators.
        metrics: Finite numeric simulation statistics, including fees and
            unfilled final-bar intents; no performance is fabricated.
        matched: Boolean decision for a filter, otherwise None.
        alerts: Previewed alert events; delivery requires an enabled alert job.
        visuals: Bounded declarative drawings, fills, coloring and tables.
        bar_closes: Confirmed source bar starts mapped to actual evaluated
            closes;
            alert checkpoints never consult a later, different market window.
        plot_styles: Per-series input/style settings used by the renderer.
        bar_visuals: Per-bar colors, symbols and custom OHLC series, separately
            bounded from persistent drawing objects.
        console: What a tenant script printed while this run evaluated its
            bars, bounded by the runner; None for catalog scripts.
    """

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)
    script_id: str
    version: int
    kind: Literal["indicator", "strategy", "filter", "alert"]
    source_hash: str
    instrument_id: str
    tf: str
    bars_count: int
    feed_state: str
    data_source: str
    complete: bool
    overlay: bool
    plots: Annotated[list[PlotSeries], pydantic.Field(max_length=64)]
    fills: Annotated[list[SimulatedFill], pydantic.Field(max_length=4000)]
    orders: Annotated[list[StrategyOrder], pydantic.Field(max_length=4000)] = (
        pydantic.Field(default_factory=list)
    )
    trades: Annotated[list[StrategyTrade], pydantic.Field(max_length=4000)] = (
        pydantic.Field(default_factory=list)
    )
    position_size: float = 0.0
    equity_curve: Annotated[list[PlotPoint], pydantic.Field(max_length=5000)]
    metrics: dict[str, Annotated[float, pydantic.Field(allow_inf_nan=False)]]
    matched: bool | None = None
    alerts: Annotated[
        list[ScriptAlertEvent], pydantic.Field(max_length=2000)
    ] = pydantic.Field(default_factory=list)
    visuals: Annotated[list[ScriptVisual], pydantic.Field(max_length=500)] = (
        pydantic.Field(default_factory=list)
    )
    plot_styles: dict[str, dict[str, pydantic.JsonValue]] = pydantic.Field(
        default_factory=dict
    )
    bar_closes: dict[str, int] = pydantic.Field(default_factory=dict)
    bar_visuals: Annotated[
        list[ScriptVisual], pydantic.Field(max_length=16000)
    ] = pydantic.Field(default_factory=list)
    console: ScriptConsole | None = None


FilterMetric: TypeAlias = Literal["order_book", "open_interest", "funding"]
"""Market data a scan loads beyond the snapshot (``ctx.snapshot`` keys)."""


class ScanCondition(pydantic.BaseModel):
    """One filter of a composed scan; an instrument must match every one.

    Attributes:
        script_id: Owned Filter slug, ``builtin:<id>`` or a plugin id.
        version: Tenant version, latest when omitted; catalog scripts pin
            their installed source hash instead.
        inputs: JSON values overriding the filter's defaults.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: ScriptRef
    version: Annotated[int, pydantic.Field(ge=1)] | None = None
    inputs: JsonInputs = pydantic.Field(default_factory=dict)


class ScanConditionPin(pydantic.BaseModel):
    """A scan condition resolved and pinned at submission.

    Attributes:
        script_id: Filter identifier.
        version: Tenant version, or 0 for a catalog script.
        source_hash: Exact source identity evaluated.
        title: Display name of the filter.
        inputs: Effective inputs (defaults plus overrides).
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    script_id: str
    version: int
    source_hash: str
    title: str
    inputs: dict[str, pydantic.JsonValue] = pydantic.Field(default_factory=dict)


class ScanInput(pydantic.BaseModel):
    """Selects a real market universe for an isolated Python filter job.

    Attributes:
        version: Optional immutable filter version; defaults to the latest.
        venue: Exchange/market venue to scan, or all enabled venues.
        market_type: Optional instrument market category, such as stock or perp.
        query: Optional symbol/name search within that market.
        max_symbols: Explicit maximum instruments, one through ten thousand.
        history_bars: Closed bars per instrument; zero uses snapshots only.
        tf: Resolution used when historical bars are requested.
        inputs: JSON values overriding the pinned filter's defaults.
        conditions: Further filters an instrument must also match (AND);
            the only filters of a scan submitted without a path script.
        metrics: Data to load beyond the snapshot; catalog filters add the
            metrics they declare.
        order_by: "symbol" scans instruments by id; "turnover" loads every
            quote first and scans the highest 24h turnover first, so
            max_symbols keeps the most active instruments.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    version: Annotated[int, pydantic.Field(ge=1)] | None = None
    venue: Annotated[instruments.Venue, pydantic.Field(strict=False)] | None = (
        None
    )
    market_type: (
        Annotated[instruments.MarketType, pydantic.Field(strict=False)] | None
    ) = None
    query: Annotated[str, pydantic.Field(max_length=120)] = ""
    max_symbols: Annotated[int, pydantic.Field(ge=1, le=10000)] = 100
    history_bars: Annotated[int, pydantic.Field(ge=0, le=500)] = 0
    tf: timeframes.Timeframe = pydantic.Field(
        default=timeframes.Timeframe.D1, strict=False
    )
    inputs: JsonInputs = pydantic.Field(default_factory=dict)
    conditions: Annotated[
        list[ScanCondition], pydantic.Field(max_length=10)
    ] = pydantic.Field(default_factory=list)
    metrics: Annotated[list[FilterMetric], pydantic.Field(max_length=3)] = (
        pydantic.Field(default_factory=list)
    )
    order_by: Literal["symbol", "turnover"] = "symbol"


class ScanJob(pydantic.BaseModel):
    """Progress and reproducible results for an asynchronous market scan.

    Attributes:
        job_id: Opaque tenant-owned scan identifier.
        script_id: Filter script slug.
        version: Immutable filter version pinned at submission.
        status: Pending, running, complete, failed or cancelled job state.
        created_at_ms: Submission time, UTC epoch milliseconds.
        total: Number of eligible instruments selected by the explicit scan
            bound.
        scanned: Instruments evaluated or reported unavailable so far.
        matches: Matching instrument records with real source snapshots.
        errors: Per-instrument filter failures (script errors).
        error: Job-level error, otherwise None.
        source_hash: Immutable source/dependency configuration hash.
        universe_count: Total eligible market instruments before max_symbols.
        conditions: Every pinned filter, in evaluation order; the first is
            also described by script_id, version and source_hash.
        unavailable: Instruments without the data a filter needs (missing
            quote, history or metric), with the reason; never matches.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    job_id: str
    script_id: str
    version: int
    status: Literal["pending", "running", "complete", "failed", "cancelled"]
    created_at_ms: int
    total: int = 0
    scanned: int = 0
    matches: list[dict[str, pydantic.JsonValue]] = pydantic.Field(
        default_factory=list
    )
    errors: list[dict[str, str]] = pydantic.Field(default_factory=list)
    error: str | None = None
    source_hash: str
    universe_count: int = 0
    conditions: list[ScanConditionPin] = pydantic.Field(default_factory=list)
    unavailable: list[dict[str, str]] = pydantic.Field(default_factory=list)


DecimalText: TypeAlias = Annotated[
    str,
    pydantic.Field(pattern=r"^-?(0|[1-9][0-9]*)(\.[0-9]+)?$", max_length=64),
]
"""Exact decimal number as a string (contract ``DecimalString``)."""

AlertConditionType: TypeAlias = Literal["script", "price"]
"""What an alert job evaluates: a script's alert events or a price level."""

AlertState: TypeAlias = Literal["active", "triggered", "expired"]
"""Lifecycle of an alert job; pausing is ``enabled`` false."""


class PriceCondition(pydantic.BaseModel):
    """A quick price alert: a bar source compared with a fixed value.

    Attributes:
        operator: crossing, crossing_up, crossing_down, greater_than or
            less_than. A crossing needs the source to come from the other
            side of the value.
        value: The level, a decimal string.
        source: Bar value watched: close (the last price), open, high,
            low, hl2, hlc3 or ohlc4.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    operator: alert_triggers.PriceOperator
    value: DecimalText
    source: alert_triggers.PriceSource = "close"


class _AlertJobBase(pydantic.BaseModel):
    """Alert job fields of the first release, in their stored order.

    Attributes:
        script_id: Owned alert, indicator or strategy script publishing
            conditions; required for script alerts, absent for price
            alerts.
        version: Positive immutable tenant version, pinned rather than
            following edits; 0 for a built-in or plugin script, whose
            installed source hash is pinned instead, and for price alerts.
        instrument_id: Canonical instrument whose bars are evaluated.
        tf: Source resolution, one second through one calendar month.
        inputs: JSON values overriding the pinned version's defaults.
        subscription_ids: Explicit owned notification destinations; UI is
            implicit.
        enabled: Whether evaluation and external notification routing are
            active.
        history_bars: Context depth, two through two thousand closed bars.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    script_id: ScriptRef | None = None
    version: Annotated[int, pydantic.Field(ge=0)] = 0
    instrument_id: InstrumentIdStr
    tf: timeframes.Timeframe = pydantic.Field(strict=False)
    inputs: JsonInputs = pydantic.Field(default_factory=dict)
    subscription_ids: Annotated[list[str], pydantic.Field(max_length=50)] = (
        pydantic.Field(default_factory=list)
    )
    enabled: bool = False
    history_bars: Annotated[int, pydantic.Field(ge=2, le=2000)] = 500


class AlertJobInput(_AlertJobBase):
    """Explicitly enables a script or price condition on one instrument.

    Fields added after the first release have defaults, so older clients
    keep working: their jobs are script alerts that fire once per bar
    close, never expire and use the script's message.

    Attributes:
        condition: script (the script's alert events) or price (a quick
            price alert described by ``price``).
        price: The price condition; required for price alerts, absent for
            script alerts.
        frequency: only_once, once_per_bar, once_per_bar_close (closed
            bars, the default) or every_time (at most once a second). Only
            once, once per bar and every time evaluate live prices.
        expires_ms: When the job stops and becomes Expired, UTC epoch
            milliseconds; None never expires.
        message: Notification text with ``{{ticker}}``, ``{{exchange}}``,
            ``{{interval}}``, ``{{open}}``, ``{{high}}``, ``{{low}}``,
            ``{{close}}``, ``{{volume}}``, ``{{time}}`` and ``{{timenow}}``
            placeholders; empty uses the script's message or the price
            condition's summary. Its first line titles the alert.
    """

    condition: AlertConditionType = "script"
    price: PriceCondition | None = None
    frequency: alert_triggers.Frequency = "once_per_bar_close"
    expires_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    message: Annotated[str, pydantic.Field(max_length=1000)] = ""


class AlertJob(_AlertJobBase):
    """Persistent alert evaluation state and visible diagnostics.

    The fields after ``title`` were added after the first release; they
    come last so a stored job of the first release gains them by appending
    (migration 0002) and stays exactly this model's JSON.

    Attributes:
        job_id: Opaque tenant-owned alert identifier.
        created_at_ms: Creation time in UTC epoch milliseconds.
        last_processed_ms: Latest successfully evaluated bar close of a
            bar-close job; the save time (when the job was armed) of a live
            job.
        last_error: Visible missing-data, provider or user-code failure, if any.
        last_checked_ms: Last evaluation attempt in UTC epoch milliseconds.
        emitted: Number of times the job fired (signals recorded).
        source_hash: Source identity pinned at save; a catalog script whose
            installed source changed is not evaluated until saved again.
            Price alerts hash their condition.
        title: Display name of the condition script, or the price
            condition's summary, at save.
        condition: script or price, as in ``AlertJobInput``.
        price: The price condition of a price alert.
        frequency: How often the job fires, as in ``AlertJobInput``.
        expires_ms: Expiry, UTC epoch milliseconds, or None.
        message: Notification template, as in ``AlertJobInput``.
        state: active, triggered (an only-once job that fired) or expired.
            Saving the job makes it active again.
        last_fired_ms: When the job last fired, UTC epoch milliseconds.
        fired_bar_ms: Start of the bar of the last fire, so a once-per-bar
            job fires once per bar across restarts.
    """

    job_id: str
    created_at_ms: int
    last_processed_ms: int
    last_error: str | None = None
    last_checked_ms: int | None = None
    emitted: int = 0
    source_hash: str | None = None
    title: str = ""
    condition: AlertConditionType = "script"
    price: PriceCondition | None = None
    frequency: alert_triggers.Frequency = "once_per_bar_close"
    expires_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    message: Annotated[str, pydantic.Field(max_length=1000)] = ""
    state: AlertState = "active"
    last_fired_ms: int | None = None
    fired_bar_ms: int | None = None


def _base_name(base: ast.expr) -> str:
    """Reads a class base name without executing a Python expression.

    Args:
        base: Parsed base expression from an untrusted source declaration.

    Returns:
        Identifier or attribute name, otherwise an empty string.
    """
    if isinstance(base, ast.Name):
        return base.id
    if isinstance(base, ast.Attribute):
        return base.attr
    return ""


def _source_lines(source: str) -> list[str]:
    """Splits source into lines the way the Python parser numbers them.

    Args:
        source: Python source text.

    Returns:
        Lines without their line breaks; line N is item N - 1.
    """
    return re.split("\r\n|\r|\n", source)


def _character_column(lines: list[str], line: int, offset: int) -> int:
    """Converts a 0-based UTF-8 byte offset to a 1-based character column.

    Args:
        lines: Source lines from ``_source_lines``.
        line: 1-based line of the offset.
        offset: 0-based byte offset on that line, as ``ast`` reports it.

    Returns:
        1-based column in characters; ``offset + 1`` for a line outside the
        source.
    """
    if not 1 <= line <= len(lines):
        return max(offset, 0) + 1
    prefix = lines[line - 1].encode()[: max(offset, 0)]
    return len(prefix.decode(errors="ignore")) + 1


def _script_error(
    message: str,
    code: str,
    *,
    line: int = 1,
    column: int = 1,
    end_line: int | None = None,
    end_column: int | None = None,
) -> errors.ScriptError:
    """Builds a source error carrying one error diagnostic.

    Args:
        message: Message of the error and its diagnostic.
        code: Diagnostic code, such as ``SyntaxError``.
        line: 1-based line of the problem.
        column: 1-based character column on ``line``.
        end_line: Last line of the marked range, or None for a point.
        end_column: Column just past the marked range, or None.

    Returns:
        The error to raise.
    """
    diagnostic = ScriptDiagnostic(
        severity="error",
        message=message[:1000],
        line=line,
        column=column,
        end_line=end_line,
        end_column=end_column,
        code=code[:64],
    )
    return errors.ScriptError(
        diagnostic.message, diagnostics=[diagnostic.model_dump()]
    )


def _statement_error(
    message: str, node: ast.stmt, lines: list[str]
) -> errors.ScriptError:
    """Builds a structure error marking a statement's first line.

    Args:
        message: Message of the error.
        node: Class or function statement at fault.
        lines: Source lines from ``_source_lines``.

    Returns:
        The error, marking the statement from its start to its line's end.
    """
    column = _character_column(lines, node.lineno, node.col_offset)
    text = lines[node.lineno - 1] if node.lineno <= len(lines) else ""
    return _script_error(
        message,
        "ScriptStructure",
        line=node.lineno,
        column=column,
        end_line=node.lineno,
        end_column=max(column, len(text.rstrip()) + 1),
    )


def _syntax_error(exc: SyntaxError) -> errors.ScriptError:
    """Builds the error of source that does not parse.

    Args:
        exc: The parser's error.

    Returns:
        An error marking the parser's position; its message names the line
        and the parser's reason.
    """
    line = exc.lineno if exc.lineno and exc.lineno > 0 else 1
    column = exc.offset if exc.offset and exc.offset > 0 else 1
    end_line = exc.end_lineno if (exc.end_lineno or 0) >= line else None
    end_column = exc.end_offset if (exc.end_offset or 0) > 0 else None
    if end_line is None or end_column is None:
        end_line = end_column = None
    return _script_error(
        f"invalid Python source at line {line}: {exc.msg}",
        type(exc).__name__,
        line=line,
        column=column,
        end_line=end_line,
        end_column=end_column,
    )


def validate_source(script: ScriptInput) -> None:
    """Checks script declarations and exports without executing user code.

    Source errors carry a diagnostic at the line of the script they
    concern; errors of aliases and helper modules carry none.

    Args:
        script: Strict script input with Python source and library aliases.

    Returns:
        None after checking the declaration, entry point and size bounds.

    Raises:
        errors.ScriptError: For a source over its size limits, malformed
            Python, an inconsistent kind or a missing entry point.
        errors.ValidationFailedError: For invalid dependency aliases or
            helper modules.
    """
    if len(script.source.encode()) > 65536 or len(script.libraries) > 16:
        raise _script_error(
            "script source or dependency limit exceeded", "ScriptLimit"
        )
    try:
        tree = ast.parse(script.source, filename=f"{script.script_id}.py")
    except SyntaxError as exc:
        raise _syntax_error(exc) from None
    except (ValueError, RecursionError) as exc:
        raise _script_error(
            "invalid Python source at line 1", type(exc).__name__
        ) from None
    if sum(1 for _ in ast.walk(tree)) > 10000:
        raise _script_error("script is too complex", "ScriptLimit")
    lines = _source_lines(script.source)
    bases = {"Indicator", "Strategy", "Library", "Filter", "Alert"}
    classes = [
        node
        for node in tree.body
        if isinstance(node, ast.ClassDef)
        and any(_base_name(base) in bases for base in node.bases)
    ]
    expected = script.kind.title()
    if len(classes) != 1:
        message = (
            "declare exactly one class inheriting the selected "
            "script abstract base"
        )
        if not classes:
            raise _script_error(message, "ScriptStructure")
        raise _statement_error(message, classes[1], lines)
    selected = classes[0]
    names = {
        base.id if isinstance(base, ast.Name) else base.attr
        for base in selected.bases
        if isinstance(base, (ast.Name, ast.Attribute))
    }
    if expected not in names or len(names & bases) != 1:
        raise _statement_error(
            f"{script.kind} scripts must inherit {expected} exclusively",
            selected,
            lines,
        )
    method = {"library": "exports", "filter": "matches"}.get(
        script.kind, "on_bar"
    )
    implementations = [
        node
        for node in selected.body
        if isinstance(node, ast.FunctionDef) and node.name == method
    ]
    count = 1 if script.kind == "library" else 2
    if len(implementations) != 1 or len(implementations[0].args.args) != count:
        raise _statement_error(
            f"implement {method} with the required self/context arguments",
            implementations[-1] if implementations else selected,
            lines,
        )
    for alias in (*script.libraries, *script.requests):
        if (
            len(alias) > 64
            or not alias.isidentifier()
            or alias.startswith("_")
            or keyword.iskeyword(alias)
        ):
            raise errors.ValidationFailedError(
                "source aliases must be public Python identifiers of at "
                "most 64 characters"
            )
    _validate_modules(script)


def _validate_modules(script: ScriptInput) -> None:
    """Checks bundled helper modules without executing them.

    Args:
        script: Script with its helper modules.

    Returns:
        None when every module name is free and every module parses.

    Raises:
        errors.ValidationFailedError: For a reserved or standard-library
            module name, a keyword segment, malformed Python or a bundle
            above one MB.
    """
    names = list(script.modules) + ([script.module] if script.module else [])
    for name in names:
        parts = name.split(".")
        if any(keyword.iskeyword(part) for part in parts) or (
            parts[0] in RESERVED_MODULES or parts[0] in sys.stdlib_module_names
        ):
            raise errors.ValidationFailedError(
                f"module name {name} is reserved by Python or the platform"
            )
    if sum(len(text.encode()) for text in script.modules.values()) > 1_000_000:
        raise errors.ValidationFailedError(
            "bundled modules exceed one MB in total"
        )
    for name, text in script.modules.items():
        try:
            ast.parse(text, filename=f"{name}.py")
        except (SyntaxError, ValueError, RecursionError) as exc:
            line = getattr(exc, "lineno", None)
            raise errors.ValidationFailedError(
                f"invalid Python in module {name} at line {line or 1}"
            ) from None


class ScriptBatchEntry(pydantic.BaseModel):
    """The outcome of one study of a batched run.

    Attributes:
        script_id: Requested script id.
        result: Validated result, or None when the study failed or the
            entry carries a patch.
        error: Why the study failed, otherwise None.
        diagnostics: Where in the script it failed, for a tenant script's
            validation or run error; otherwise None.
        etag: Content tag of the study's result; None on failure.
        patch: Structural patch turning the result named by the request's
            base_etag into this result, sent instead of ``result``; an
            empty object means unchanged. Nodes are ``{"$v": value}``,
            ``{"$o": {key: node}, "$d": [key]}`` or
            ``{"$l": length, "$p": {"index": node}}``.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    script_id: str
    result: ScriptResult | None = None
    error: str | None = None
    diagnostics: (
        Annotated[
            list[ScriptDiagnostic], pydantic.Field(max_length=MAX_DIAGNOSTICS)
        ]
        | None
    ) = None
    etag: str | None = None
    patch: dict[str, pydantic.JsonValue] | None = None


class ScriptBatchFrame(pydantic.BaseModel):
    """One completed study in the NDJSON batch stream.

    Attributes:
        index: Original request position, integer from zero through fifteen.
        entry: Independent result or error for that position. Each index is
            emitted once, in completion order rather than request order.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    index: Annotated[int, pydantic.Field(ge=0, le=15)]
    entry: ScriptBatchEntry


class ScriptBatchResult(pydantic.BaseModel):
    """Per-study outcomes of a batched run, in request order.

    Attributes:
        results: One entry per requested study.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    results: list[ScriptBatchEntry]
