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
from typing import Any
from typing import Literal
from typing import TypeAlias

import pydantic

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import timeframes
from joseph.scripts import alert_triggers
from joseph.scripts import analytics as analytics_lib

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

ScriptLanguage: TypeAlias = Literal["python", "pine", "rust"]
"""The language of a tenant script version's source. Rust versions are
stored and listed — the Rust engine compiles and runs them — while this
service declines Rust source with an honest error."""

InputType: TypeAlias = Literal[
    "int",
    "float",
    "bool",
    "string",
    "color",
    "source",
    "symbol",
    "timeframe",
    "session",
    "time",
    "price",
    "text_area",
    "enum",
]
"""The control an input needs: one per Pine ``input.*`` function."""


def _is_none(value: object) -> bool:
    """Tells whether an optional field holds None, so it is left out.

    Args:
        value: Field value.

    Returns:
        True for None.
    """
    return value is None


def _is_python(value: object) -> bool:
    """Tells whether a language field holds the default, Python.

    Args:
        value: Field value.

    Returns:
        True for ``"python"``.
    """
    return value == "python"


def _sparse() -> Any:
    """Declares an optional field that is left out of output when None.

    Fields added after a model shipped use it, so results and stored
    versions that never set them serialize exactly as before.

    Returns:
        A field defaulting to None and excluded when None.
    """
    return pydantic.Field(default=None, exclude_if=_is_none)


def _absent() -> Any:
    """Declares an open-model field that is left out of output when unset.

    Unlike ``_sparse`` an explicit null stays, so loosely typed objects such
    as visual data keep exactly the keys their producer wrote.

    Returns:
        A field defaulting to pydantic's ``MISSING`` sentinel.
    """
    return pydantic.Field(default=pydantic.MISSING)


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
        type: The control the input needs (Pine's ``input.*`` functions
            and typed Python inputs; untyped Python inputs infer it from
            the default and leave it out).
        inline: Inputs sharing this id share a row.
        confirm: Whether the value is asked for when the study is added.
        display: Where the value shows next to the title (``status_line``,
            ``data_window``); left out for the default rule.
        active_rule: Whether an ``active=`` rule the server evaluates may
            disable the input.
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
    type: InputType | None = _sparse()
    inline: Annotated[str, pydantic.Field(max_length=60)] | None = _sparse()
    confirm: bool | None = _sparse()
    display: (
        Annotated[
            list[Literal["status_line", "data_window"]],
            pydantic.Field(max_length=2),
        ]
        | None
    ) = _sparse()
    active_rule: bool | None = _sparse()


class PineInterval(pydantic.BaseModel):
    """A Pine interval as a count of units.

    Attributes:
        count: Units per bar, at least one.
        unit: Second, Minute, Hour, Day, Week or Month.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    count: Annotated[int, pydantic.Field(ge=1)]
    unit: Literal["Second", "Minute", "Hour", "Day", "Week", "Month"]


class PineRequest(pydantic.BaseModel):
    """A series a Pine script reads through ``request.*``, and its source.

    Attributes:
        symbol: The symbol as the script wrote it.
        timeframe: The Pine interval.
        interval: The interval as Pine text (``60``, ``1D``).
        instrument_id: The Joseph instrument the symbol resolves to, or None.
        tf: Joseph's timeframe of the interval, or None when unsupported.
        loaded: In run results, whether the series was available.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    symbol: Annotated[str, pydantic.Field(max_length=200)]
    timeframe: PineInterval
    interval: Annotated[str, pydantic.Field(max_length=16)]
    instrument_id: str | None = None
    tf: str | None = None
    loaded: bool | None = _sparse()


class PineFinancialRequest(pydantic.BaseModel):
    """A ``request.financial`` series a script reads, and its source.

    Attributes:
        symbol: The symbol as the script wrote it.
        financial_id: The financial id, e.g. ``TOTAL_REVENUE``.
        period: The period: ``FY``, ``FQ`` or ``TTM``.
        instrument_id: The Joseph instrument the symbol resolves to,
            or None.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    symbol: Annotated[str, pydantic.Field(max_length=200)]
    financial_id: Annotated[str, pydantic.Field(max_length=100)]
    period: Literal["FY", "FQ", "TTM"]
    instrument_id: str | None = None


class PineAlertCondition(pydantic.BaseModel):
    """An ``alertcondition()`` a Pine script declares.

    Attributes:
        title: Its title, the name of the alert events it fires.
        message: Its message template, placeholders unrendered.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    title: str
    message: str


class PineDeclaration(pydantic.BaseModel):
    """What the compiler reads from a Pine script without running it.

    Attributes:
        kind: The declaration statement: indicator, strategy or library.
        version: The Pine language version (``//@version=``).
        title: The declaration's title.
        short_title: The declaration's short title.
        overlay: Whether it draws on the price chart.
        format: Value format: price, percent or volume.
        precision: Decimals, when declared.
        requests: The ``request.*`` series read with constant arguments.
        financial_requests: The ``request.financial`` series read with
            constant arguments.
        imports: Imported library paths (``publisher/name/version``).
        alertconditions: The declared ``alertcondition()`` calls.
        plots: Plot titles, in order.
        max_counts: Most labels, lines, boxes, tables, linefills and
            polylines kept.
        strategy: The ``strategy()`` arguments, for strategies.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    kind: Literal["indicator", "strategy", "library"]
    version: int
    title: str
    short_title: str
    overlay: bool
    format: Literal["price", "percent", "volume"]
    precision: int | None = _sparse()
    requests: list[PineRequest] = pydantic.Field(default_factory=list)
    financial_requests: list[PineFinancialRequest] = pydantic.Field(
        default_factory=list
    )
    imports: list[str] = pydantic.Field(default_factory=list)
    alertconditions: list[PineAlertCondition] = pydantic.Field(
        default_factory=list
    )
    plots: list[str] = pydantic.Field(default_factory=list)
    max_counts: dict[str, int] = pydantic.Field(default_factory=dict)
    strategy: dict[str, pydantic.JsonValue] | None = _sparse()


class ScriptInput(pydantic.BaseModel):
    """Creates an immutable script version with explicit type and dependencies.

    Attributes:
        script_id: Stable tenant-local slug; must match the path on updates.
        kind: One of the five script roles; immutable after creation.
        name: Display title, one to one hundred twenty characters.
        source: UTF-8 Python, Pine or Rust source, at most
            sixty-four KiB.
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
        strategy: A declared strategy's class properties (Python
            ``PROPERTIES`` keys), set by the server on save; None
            otherwise.
        language: ``python`` (the default, left out of output), ``pine``
            or ``rust``. A Pine script's name, overlay, inputs and
            defaults come from its declarations on every save; it has no
            requests, modules or periods, and its ``libraries`` pin
            import paths. A Rust script's name, overlay, inputs and
            defaults come from its module declaration on every save; it
            has no requests, modules, periods or libraries. The Rust
            engine compiles, validates and runs Rust source; this Python
            service refuses it.
        pine: What the compiler read from a Pine script, set by the server
            on save; None for Python.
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
    strategy: dict[str, pydantic.JsonValue] | None = _sparse()
    language: ScriptLanguage = pydantic.Field(
        default="python", exclude_if=_is_python
    )
    pine: PineDeclaration | None = _sparse()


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
        files: Selected ``.py`` files (scripts and the helper modules and
            packages they import) and ``.pine`` files (Pine scripts and
            libraries), at most five hundred.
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


class ScriptValidation(pydantic.BaseModel):
    """The outcome of validating a script without running it.

    Attributes:
        valid: Always true; an invalid script is an error response with
            diagnostics.
        kind: The script's role.
        executed: Always false: validation never runs user code.
        language: ``pine`` for a Pine script and ``rust`` for one the
            Rust engine validated; left out for Python.
        declaration: What the Pine compiler read: role, version, title,
            inputs, requests, imports and alert conditions; for a Rust
            script, its module manifest's declaration; left out for
            Python.
        inputs: A Pine or Rust script's typed inputs in declaration
            order, as the settings dialog renders them; left out for
            Python.
        diagnostics: A Pine script's compiler warnings with line and
            column; left out when there are none.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    valid: bool
    kind: ScriptKind
    executed: bool
    language: ScriptLanguage | None = _sparse()
    declaration: PineDeclaration | None = _sparse()
    inputs: dict[str, InputSpec] | None = _sparse()
    diagnostics: list[ScriptDiagnostic] | None = _sparse()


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
        initial_equity: Positive initial simulated cash in quote units; a
            Python strategy's ``initial_capital`` unless it is 10,000.
        commission_bps: Commission in basis points per simulated fill; a
            Python strategy's percent commission when above zero.
        slippage_bps: Adverse simulated slippage in basis points per fill;
            for a Python strategy, ticks at the first bar's open when
            above zero.
        strategy_properties: A strategy's ``strategy()`` properties to
            replace for this run, as the Strategy Tester's Properties
            (``initial_capital``, ``commission_type``, ``commission_value``,
            ``slippage``, ``default_qty_type``, ``default_qty_value``,
            ``pyramiding``, ``currency``, ``margin_long``, ``margin_short``,
            ``process_orders_on_close``, ``use_bar_magnifier`` and the
            other ``strategy()`` arguments), over a Pine strategy's
            declaration or a Python strategy's ``PROPERTIES``; ignored for
            other scripts.
        currency_rates: The account currency's rate feed — ``(time each
            takes effect, rate)`` pairs, the previous daily closes of the
            pair in units of the account currency per unit of the symbol's
            quote currency, as TradingView takes them. A strategy whose
            ``currency`` differs from the symbol's quote converts at it;
            such a run without a feed reaching the window is refused.
        benchmark_instrument: The benchmark symbol a strategy compares
            against; the service fetches its closes aligned with the run's
            bars, and the report computes the alpha, beta and information
            ratio. Strategies only.
        include_analytics: Attach the metrics contract bundle
            (``analytics``) to a strategy's result when a metrics provider
            is wired; strategies only. Off by default so the chart hot
            path stays lean.
        persist: Keep the run in the backtest history
            (``GET /v1/backtests``); strategies only, and the service
            must have a database configured.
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
    strategy_properties: JsonInputs | None = _sparse()
    currency_rates: (
        Annotated[
            list[
                tuple[
                    Annotated[int, pydantic.Field(ge=0)],
                    Annotated[float, pydantic.Field(gt=0, allow_inf_nan=False)],
                ]
            ],
            pydantic.Field(min_length=1),
        ]
        | None
    ) = None
    benchmark_instrument: InstrumentIdStr | None = None
    include_analytics: bool = False
    persist: bool = False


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
        hidden: True where the point's color is ``na`` (Pine): the value
            stays readable but is not drawn; left out otherwise.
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
    hidden: bool | None = _sparse()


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
        freq: A Pine ``alert()`` event's own frequency (``once_per_bar``,
            ``once_per_bar_close`` or ``all``); absent for other events
            and for Python, which follow the alert job's frequency.
        source: ``alert`` for a Pine ``alert()`` call, ``alertcondition``
            for a triggered ``alertcondition()``, ``order_fill`` for a
            strategy order fill; left out for Python.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    name: Annotated[str, pydantic.Field(min_length=1, max_length=64)]
    message: Annotated[str, pydantic.Field(min_length=1, max_length=500)]
    time_ms: int
    severity: Literal["INFO", "WARNING", "ENTRY", "CRITICAL"] = "INFO"
    freq: Literal["once_per_bar", "once_per_bar_close", "all"] | None = (
        _sparse()
    )
    source: Literal["alert", "alertcondition", "order_fill"] | None = _sparse()


Number: TypeAlias = int | float
"""A JSON number, kept as written (an integer stays an integer)."""


class TableCellData(pydantic.BaseModel):
    """One non-empty cell of a Pine table.

    Attributes:
        row: Row, from zero.
        column: Column, from zero.
        text: Cell text.
        width: Width in percent of the pane, zero for automatic.
        height: Height in percent of the pane, zero for automatic.
        text_color: Text color, or None.
        text_halign: left, center or right.
        text_valign: top, center or bottom.
        text_size: Pine size name or points.
        bgcolor: Background color, or None.
        tooltip: Hover text.
        text_font_family: default or monospace.
        text_formatting: none, bold, italic or both.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    row: int
    column: int
    text: str
    width: Number
    height: Number
    text_color: str | None
    text_halign: str
    text_valign: str
    text_size: str
    bgcolor: str | None
    tooltip: str
    text_font_family: str
    text_formatting: str


class BarColor(pydantic.BaseModel):
    """A color on one bar (per-bar fill colors).

    Attributes:
        time_ms: Bar start.
        color: Color, or None where nothing is drawn.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    time_ms: int
    color: str | None


class FillGradient(pydantic.BaseModel):
    """The series of a gradient fill, whose point colors are its colors.

    Attributes:
        top: Series holding the top value and top color.
        bottom: Series holding the bottom value and bottom color.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    top: str
    bottom: str


class VisualData(pydantic.BaseModel):
    """Coordinates, text and presentation of one drawing.

    Every known key is typed; keys a kind does not use are absent, and a
    script's own extra keys are kept as written. Times are UTC epoch
    milliseconds and colors ``#rrggbb`` or ``#rrggbbaa``. The Python SDK
    writes the keys from ``from_ms`` through ``shape``; Pine scripts write
    those and the rest, named as in Pine.

    Attributes:
        from_ms: line/box start time.
        from_price: line start price.
        to_ms: line/box end time.
        to_price: line end price.
        color: Main color (line stroke, label and box background).
        width: Line width in pixels.
        style: line style (solid, dashed, dotted, arrow_left, arrow_right,
            arrow_both) or label style (label_down, circle, and so on).
        extend: none, left, right or both.
        points: polyline anchors as [time, price] pairs.
        closed: Whether a polyline closes.
        fill: Polyline fill color, or None.
        lower: Box bottom price.
        upper: Box top price.
        opacity: Fill opacity from 0 to 1.
        text: Label, box or shape text.
        time_ms: Anchor or bar time.
        price: Anchor price.
        position: Label or shape position (above, below, at, top, bottom)
            or table position (top_right and so on).
        rows: Table text, row by row.
        background: Table background color.
        name: hline title, or a candle series name.
        first: Fill or linefill first plot, hline or line id.
        second: Fill or linefill second plot, hline or line id.
        open: Candle or bar open.
        high: Candle or bar high, or the chart bar's high for a shape.
        low: Candle or bar low, or the chart bar's low for a shape.
        close: Candle or bar close.
        shape: Shape name (circle, square, diamond, cross, xcross,
            arrow_up, arrow_down, triangle_up, triangle_down, label_up,
            label_down, flag, character).
        textcolor: Label or shape text color.
        size: Label size name, or a shape's size in pixels.
        textalign: Label text alignment.
        tooltip: Hover text.
        text_font_family: default or monospace.
        text_formatting: none, bold, italic or both.
        yloc: price, abovebar or belowbar.
        xloc: bar_index or bar_time.
        bar_index: The bar index a drawing was placed at.
        force_overlay: Drawn on the price pane whatever the script's pane.
        border_color: Box border color.
        border_width: Box border width.
        border_style: Box border style.
        text_size: Box text size.
        text_color: Box text color.
        text_halign: Box text horizontal alignment.
        text_valign: Box text vertical alignment.
        text_wrap: Box text wrapping (auto or none).
        columns: Table columns.
        row_count: Table rows.
        cells: Table cells with their styling.
        merges: Merged table cells as [start column, start row, end column,
            end row].
        frame_color: Table frame color.
        frame_width: Table frame width.
        curved: Whether a polyline is curved.
        line_style: Polyline line style.
        line_width: Polyline line width.
        first_line: A linefill's first line, as line data.
        second_line: A linefill's second line, as line data.
        hidden: Hidden by default (hline, fill).
        editable: Changeable in the style settings.
        title: Title of a fill, bgcolor or barcolor.
        fill_gaps: Whether a fill bridges ``na`` values.
        show_last: Bars a fill shows, from the last.
        colors: A fill's color on each bar, when it changes.
        gradient: A gradient fill's top and bottom series.
        pine_shape: The Pine shape name.
        location: The Pine shape location.
        value: The shape series value on the bar.
        plot: The series a shape belongs to.
        offset: Bars the drawing is shifted by.
        char: A ``plotchar`` character.
        arrow_min_height: Smallest ``plotarrow`` arrow, in pixels.
        arrow_max_height: Largest ``plotarrow`` arrow, in pixels.
        wickcolor: Candle wick color.
        bordercolor: Candle border color.
    """

    model_config = pydantic.ConfigDict(extra="allow", allow_inf_nan=False)
    from_ms: int | None = _absent()
    from_price: Number | None = _absent()
    to_ms: int | None = _absent()
    to_price: Number | None = _absent()
    color: str | None = _absent()
    width: Number = _absent()
    style: str = _absent()
    extend: str = _absent()
    points: list[list[Number | None]] = _absent()
    closed: bool = _absent()
    fill: str | None = _absent()
    lower: Number | None = _absent()
    upper: Number | None = _absent()
    opacity: Number = _absent()
    text: str = _absent()
    time_ms: int | None = _absent()
    price: Number | None = _absent()
    position: str = _absent()
    rows: list[list[str]] = _absent()
    background: str | None = _absent()
    name: str = _absent()
    first: str = _absent()
    second: str = _absent()
    open: Number | None = _absent()
    high: Number | None = _absent()
    low: Number | None = _absent()
    close: Number | None = _absent()
    shape: str = _absent()
    textcolor: str | None = _absent()
    size: str | Number = _absent()
    textalign: str = _absent()
    tooltip: str = _absent()
    text_font_family: str = _absent()
    text_formatting: str = _absent()
    yloc: str = _absent()
    xloc: Literal["bar_index", "bar_time"] = _absent()
    bar_index: int = _absent()
    force_overlay: bool = _absent()
    border_color: str | None = _absent()
    border_width: Number = _absent()
    border_style: str = _absent()
    text_size: str = _absent()
    text_color: str | None = _absent()
    text_halign: str = _absent()
    text_valign: str = _absent()
    text_wrap: str = _absent()
    columns: int = _absent()
    row_count: int = _absent()
    cells: list[TableCellData] = _absent()
    merges: list[
        Annotated[list[int], pydantic.Field(min_length=4, max_length=4)]
    ] = _absent()
    frame_color: str | None = _absent()
    frame_width: Number = _absent()
    curved: bool = _absent()
    line_style: str = _absent()
    line_width: Number = _absent()
    first_line: dict[str, pydantic.JsonValue] = _absent()
    second_line: dict[str, pydantic.JsonValue] = _absent()
    hidden: bool = _absent()
    editable: bool = _absent()
    title: str = _absent()
    fill_gaps: bool = _absent()
    show_last: int = _absent()
    colors: list[BarColor] = _absent()
    gradient: FillGradient = _absent()
    pine_shape: str = _absent()
    location: str = _absent()
    value: Number | None = _absent()
    plot: str = _absent()
    offset: int = _absent()
    char: str = _absent()
    arrow_min_height: Number = _absent()
    arrow_max_height: Number = _absent()
    wickcolor: str | None = _absent()
    bordercolor: str | None = _absent()


class PlotShape(pydantic.BaseModel):
    """The marker of a ``plotshape``, ``plotchar`` or ``plotarrow`` series.

    Attributes:
        shape: Shape name as in ``VisualData.shape``.
        pine_shape: The Pine shape name.
        location: abovebar, belowbar, top, bottom or absolute.
        text: Text drawn with the shape.
        size: Size in pixels.
        char: The ``plotchar`` character, or an empty string.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    shape: str
    pine_shape: str
    location: str
    text: str
    size: Number
    char: str


class PlotArrow(pydantic.BaseModel):
    """The arrows of a ``plotarrow`` series.

    Attributes:
        min_height: Smallest arrow in pixels.
        max_height: Largest arrow in pixels.
        direction: up or down.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    min_height: Number
    max_height: Number
    direction: Literal["up", "down"]


class PlotStyleSpec(pydantic.BaseModel):
    """How one plot series is drawn and where its values show.

    The Python SDK writes ``color``, ``style``, ``width``, ``offset`` and
    ``display``; Pine scripts write those and the rest. Keys a series does
    not use are absent.

    Attributes:
        color: Main hex color.
        style: line, step, area, histogram, columns, circles or crosses.
        width: Line width in pixels.
        offset: Bars the series is shifted by.
        display: ``data_window`` when the series is listed but not drawn.
        hidden: True when it is neither drawn nor listed.
        line_style: dashed or dotted.
        title: The Pine title, before names were made unique.
        pine_style: The exact Pine style (line, linebr, stepline,
            stepline_diamond, steplinebr, histogram, columns, area, areabr,
            circles, cross, shape, candle, bar, hidden).
        display_flags: Where values show: pane, status_line, data_window,
            price_scale (the status line and Data Window read the series'
            values on the hovered bar).
        palette: The colors a script picks from.
        editable: Changeable in the style settings.
        format: price, percent or volume.
        precision: Decimals.
        trackprice: Draw a line at the last value.
        histbase: Base of histograms and columns.
        join: Join circles and crosses.
        show_last: Bars shown, from the last.
        force_overlay: Drawn on the price pane whatever the script's pane.
        shape: The marker of a shape series.
        arrow: The arrows of a plotarrow series.
        role: open, high, low or close of a candle or bar series.
        series_of: The candle or bar series a part belongs to.
    """

    model_config = pydantic.ConfigDict(extra="allow", allow_inf_nan=False)
    color: str | None = _absent()
    style: str = _absent()
    width: Number = _absent()
    offset: int = _absent()
    display: str = _absent()
    hidden: bool = _absent()
    line_style: str = _absent()
    title: str = _absent()
    pine_style: str = _absent()
    display_flags: list[
        Literal["pane", "status_line", "data_window", "price_scale"]
    ] = _absent()
    palette: list[str | None] = _absent()
    editable: bool = _absent()
    format: Literal["price", "percent", "volume"] = _absent()
    precision: int = _absent()
    trackprice: bool = _absent()
    histbase: Number | None = _absent()
    join: bool = _absent()
    show_last: int = _absent()
    force_overlay: bool = _absent()
    shape: PlotShape = _absent()
    arrow: PlotArrow = _absent()
    role: str = _absent()
    series_of: str = _absent()


class PineLog(pydantic.BaseModel):
    """One ``log.*`` entry of a Pine run.

    Attributes:
        time_ms: Bar start.
        bar_index: Bar index.
        level: info, warning, error or note.
        line: Source line of the call.
        message: The message.
        provisional: Whether it was logged on the forming bar.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    time_ms: int
    bar_index: int
    level: Literal["info", "warning", "error", "note"]
    line: int
    message: Annotated[str, pydantic.Field(max_length=2000)]
    provisional: bool


class PineResult(pydantic.BaseModel):
    """What a Pine run produces besides the shared result fields.

    Attributes:
        version: Pine language version.
        format: Study value format: price, percent or volume.
        precision: Study decimals, when declared.
        alertconditions: The declared ``alertcondition()`` calls, which
            alert jobs and screeners select by title.
        logs: ``log.*`` entries, oldest first.
        requests: The series read with constant arguments and whether
            each was available.
        notes: Outputs left out at a result limit.
        strategy: The strategy report of a Pine strategy, when the engine
            produces one.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    version: int
    format: Literal["price", "percent", "volume"]
    precision: int | None = _sparse()
    alertconditions: list[PineAlertCondition] = pydantic.Field(
        default_factory=list
    )
    logs: Annotated[list[PineLog], pydantic.Field(max_length=5000)] = (
        pydantic.Field(default_factory=list)
    )
    requests: list[PineRequest] = pydantic.Field(default_factory=list)
    notes: list[str] = pydantic.Field(default_factory=list)
    strategy: dict[str, pydantic.JsonValue] | None = _sparse()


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
    data: VisualData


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
        fills: The broker emulator's fills, as the host replayed them;
            empty for other roles.
        orders: Market orders still waiting after the last closed bar,
            which strategy activations turn into signals; empty for other
            roles.
        trades: Closed trades, then open ones, from the host's replay.
        position_size: Signed simulated position after the last bar.
        equity_curve: Equity at each bar's close; empty for indicators.
        metrics: Finite headline numbers of the Strategy Report (its top
            level and All tab by field name) plus ``initial_equity``,
            ``final_equity``, ``return_pct``, ``fill_count``, ``fees``,
            ``trade_count``, ``win_rate_pct`` and ``unfilled_intents``.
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
        pine: Pine-only output (logs, declared alert conditions, requests,
            the strategy report); left out for Python scripts.
        strategy: The Strategy Report contract of a strategy run
            (``report`` with every tab, ``fills`` and ``pending`` orders),
            for Pine, Python and Rust strategies alike; left out for other
            roles.
        analytics: The metrics contract bundle when the request asked
            for one (``include_analytics``) and a metrics provider is
            wired; left out otherwise.
        run_id: The id the run was kept under in the backtest history
            (``GET /v1/backtests``); left out unless the run asked to
            persist.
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
    plot_styles: dict[str, PlotStyleSpec] = pydantic.Field(default_factory=dict)
    bar_closes: dict[str, int] = pydantic.Field(default_factory=dict)
    bar_visuals: Annotated[
        list[ScriptVisual], pydantic.Field(max_length=16000)
    ] = pydantic.Field(default_factory=list)
    console: ScriptConsole | None = None
    pine: PineResult | None = _sparse()
    strategy: dict[str, pydantic.JsonValue] | None = _sparse()
    analytics: analytics_lib.MetricsBundle | None = _sparse()
    run_id: str | None = _sparse()


class BacktestRun(pydantic.BaseModel):
    """One persisted strategy backtest run (``GET /v1/backtests/{run_id}``).

    Attributes:
        run_id: Id the run was kept under.
        script_id: Id of the script that was run.
        version: Script version, 0 for catalog scripts.
        language: Language the script ran in (``python``, ``pine`` or
            ``rust``).
        instrument_id: Id of the instrument the run used.
        timeframe: Timeframe of the run's candles.
        from_ms: First candle of the range in UTC epoch milliseconds, or
            None when unbounded.
        to_ms: Last candle of the range in UTC epoch milliseconds, or
            None when unbounded.
        created_at_ms: Creation time in UTC epoch milliseconds.
        settings: Resolved run settings (``limit``, ``initial_equity``,
            ``commission_bps``, ``slippage_bps`` and, when set,
            ``strategy_properties``).
        inputs: Resolved script inputs.
        summary: The run's Summary — the report's headline numbers.
        report: The Strategy Report snapshot of the run.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    run_id: str
    script_id: str
    version: int
    language: str
    instrument_id: str
    timeframe: str
    from_ms: int | None = None
    to_ms: int | None = None
    created_at_ms: int
    settings: dict[str, pydantic.JsonValue]
    inputs: dict[str, pydantic.JsonValue]
    summary: dict[str, float]
    report: dict[str, pydantic.JsonValue]


class BacktestRunItem(pydantic.BaseModel):
    """One row of the backtest history list.

    Attributes:
        run_id: Id the run was kept under.
        script_id: Id of the script that was run.
        version: Script version, 0 for catalog scripts.
        language: Language the script ran in.
        instrument_id: Id of the instrument the run used.
        timeframe: Timeframe of the run's candles.
        from_ms: First candle of the range in UTC epoch milliseconds, or
            None when unbounded.
        to_ms: Last candle of the range in UTC epoch milliseconds, or
            None when unbounded.
        created_at_ms: Creation time in UTC epoch milliseconds.
        summary: The run's Summary — the report's headline numbers.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    run_id: str
    script_id: str
    version: int
    language: str
    instrument_id: str
    timeframe: str
    from_ms: int | None = None
    to_ms: int | None = None
    created_at_ms: int
    summary: dict[str, float]


class BacktestRunList(pydantic.BaseModel):
    """Answer of ``GET /v1/backtests``.

    Attributes:
        runs: The tenant's persisted runs, newest first.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    runs: list[BacktestRunItem]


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


StudyConditionKind: TypeAlias = Literal["plot", "alertcondition", "alert"]
"""Which outputs of a script alert's study fire it."""

AlertTone: TypeAlias = Literal[
    "chime", "marimba", "harp", "ping", "beep", "alarm"
]
"""Alert sounds the Terminal plays."""

PlotName: TypeAlias = Annotated[
    str, pydantic.Field(min_length=1, max_length=64)
]
"""A plot (``PlotSeries.name``) or alert condition name."""


class StudyCondition(pydantic.BaseModel):
    """Selects the outputs of a script alert's study that fire it.

    Attributes:
        kind: plot (a plot compared with a value or another plot),
            alertcondition (one alert condition by its title) or alert
            (any ``alert()`` call).
        plot: The plot watched, for plot conditions.
        operator: crossing, crossing_up, crossing_down, greater_than or
            less_than, for plot conditions.
        value: The level a plot is compared with, a decimal string.
        other_plot: The plot a plot is compared with instead of a value.
        name: The alert condition's title, for alertcondition conditions.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    kind: StudyConditionKind
    plot: PlotName | None = _sparse()
    operator: alert_triggers.PriceOperator | None = _sparse()
    value: DecimalText | None = _sparse()
    other_plot: PlotName | None = _sparse()
    name: PlotName | None = _sparse()


class AlertSound(pydantic.BaseModel):
    """The Terminal's sound for one alert; the server only stores it.

    Attributes:
        tone: The tone, or None for the Terminal's default tone.
        repeat: Plays, 0 meaning until the user stops it, or None for the
            Terminal's default.
    """

    model_config = pydantic.ConfigDict(extra="forbid", strict=True)
    tone: AlertTone | None = _sparse()
    repeat: Annotated[int, pydantic.Field(ge=0, le=100)] | None = _sparse()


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
        study: Which outputs of a script alert's study fire it (a plot
            condition, one alert condition or any ``alert()`` call); None
            fires on every alert event of the script.
        sound: The Terminal's tone and repeat for this alert; stored only.
    """

    condition: AlertConditionType = "script"
    price: PriceCondition | None = None
    frequency: alert_triggers.Frequency = "once_per_bar_close"
    expires_ms: Annotated[int, pydantic.Field(ge=0)] | None = None
    message: Annotated[str, pydantic.Field(max_length=1000)] = ""
    study: StudyCondition | None = _sparse()
    sound: AlertSound | None = _sparse()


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
        study: The study condition, as in ``AlertJobInput``; left out when
            None, so jobs saved without it keep their stored JSON.
        sound: The Terminal's sound, as in ``AlertJobInput``; left out when
            None.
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
    study: StudyCondition | None = _sparse()
    sound: AlertSound | None = _sparse()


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


def validate_pine_structure(script: ScriptInput) -> None:
    """Checks the fields a Pine version may not use.

    The Pine compiler checks the source itself (``joseph.scripts.pine``).

    Args:
        script: A Pine version.

    Raises:
        errors.ValidationFailedError: If it bundles Python modules, declares
            Python requests or periods, or pins libraries under keys that
            are not import paths.
    """
    if script.modules or script.module is not None:
        raise errors.ValidationFailedError(
            "Pine scripts cannot bundle Python modules"
        )
    if script.requests or script.periods:
        raise errors.ValidationFailedError(
            "Pine scripts read other series with request.security; "
            "remove requests and periods"
        )
    for key in script.libraries:
        parts = key.split("/")
        if len(parts) != 3 or not all(parts) or not parts[2].isdigit():
            raise errors.ValidationFailedError(
                "Pine library pins are keyed by import path "
                f"(publisher/name/version), not {key!r}"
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
        errors.ValidationFailedError: For Rust source (the Rust engine
            validates it), invalid dependency aliases or helper modules.
    """
    if len(script.source.encode()) > 65536 or len(script.libraries) > 16:
        raise _script_error(
            "script source or dependency limit exceeded", "ScriptLimit"
        )
    if script.language == "rust":
        raise errors.ValidationFailedError(
            "Rust script source is compiled and executed by the Rust "
            "engine; this service cannot validate it. Connect the Rust "
            "market engine, or submit Python or Pine source."
        )
    if script.language == "pine":
        validate_pine_structure(script)
        return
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
