# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Screener request and response models and their rules.

Request models check only JSON types (and refuse unknown fields);
``check_screen`` and ``check_setup`` apply the limits with the messages the
Rust Market service repeats word for word (``crates/market-engine/src/
screening/models.rs``), so both services refuse the same input alike.
"""

from __future__ import annotations

import math
import re
from typing import Literal
from typing import TypeAlias

import pydantic

from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import timeframes

FIXED_COLUMNS = (
    "price",
    "change",
    "change_pct",
    "volume",
    "perf_1w",
    "perf_1m",
    "perf_3m",
    "perf_6m",
    "perf_ytd",
    "perf_1y",
)
"""Fixed metric column ids, measured from daily bars, in display order."""

MAX_COLUMNS = 15
"""Most indicator or script value columns of one screen."""

MAX_FILTERS = 20
"""Most filters of one screen."""

MAX_WITHIN = 20
"""Most bars a crossed filter looks back."""

MAX_SYMBOLS = 10_000
"""Most instruments one screen evaluates."""

MIN_HISTORY = 50
"""Fewest bars a value column reads."""

MAX_HISTORY = 1000
"""Most bars a value column reads."""

MAX_NAME = 64
"""Longest setup name, column title, plot or alertcondition name."""

MAX_SETUPS = 50
"""Most saved setups of one user."""

MAX_HIDDEN = 25
"""Most hidden columns a setup view lists."""

CROSSES = frozenset({"crossed_above", "crossed_below"})
"""Filter operators that look for a cross."""

RANGES = frozenset({"between", "outside"})
"""Filter operators that compare with ``value`` and ``value2``."""

_COLUMN_ID = re.compile(r"[a-z][a-z0-9_]{0,31}")
_SCRIPT_REF = re.compile(
    r"[a-z][a-z0-9-]{0,62}|builtin:[a-z][a-z0-9_-]{0,63}"
    r"|plugin:[a-z0-9_.-]{1,64}:[a-z][a-z0-9_-]{0,63}"
)

FilterOp: TypeAlias = Literal[
    "above",
    "below",
    "at_least",
    "at_most",
    "equal",
    "not_equal",
    "between",
    "outside",
    "crossed_above",
    "crossed_below",
]
"""How a filter compares its column."""

JobStatus: TypeAlias = Literal[
    "pending", "running", "complete", "failed", "cancelled"
]
"""State of a screen job."""


class _Strict(pydantic.BaseModel):
    """A request model that refuses unknown fields and non-finite numbers."""

    model_config = pydantic.ConfigDict(extra="forbid", allow_inf_nan=False)


class ScreenUniverse(_Strict):
    """The instruments a screen evaluates.

    Attributes:
        kind: ``watchlist`` (one of the caller's lists, in its order),
            ``preset`` (a venue's preset list) or ``venue`` (every
            instrument of a venue, optionally of one market type and
            matching a search).
        watchlist_id: The list of a watchlist universe.
        preset_id: The preset of a preset universe.
        venue: The venue of a venue universe.
        market_type: Optional market type of a venue universe.
        query: Optional symbol or name search of a venue universe.
    """

    kind: Literal["watchlist", "preset", "venue"]
    watchlist_id: str | None = None
    preset_id: str | None = None
    venue: instruments.Venue | None = None
    market_type: instruments.MarketType | None = None
    query: str = ""


class ScreenColumn(_Strict):
    """An indicator or script value column.

    Attributes:
        column_id: Id filters and sorting use: 1 to 32 lowercase letters,
            digits or ``_``, starting with a letter, not a fixed column id.
        script_id: Built-in (``builtin:<id>``), plugin or own script.
        version: Own script version, latest when None.
        inputs: Input overrides of this column.
        tf: Timeframe of the bars the script runs on.
        plot: The plot to read, by its result series name; the first plot
            when None and no alertcondition is named.
        alertcondition: An alert condition (Pine ``alertcondition()`` or
            an alert event name) to read as 1 on bars where it fired and
            0 elsewhere.
        title: Column title; the script's name when empty.
    """

    column_id: str
    script_id: str
    version: int | None = None
    inputs: dict[str, pydantic.JsonValue] = pydantic.Field(default_factory=dict)
    tf: timeframes.Timeframe = timeframes.Timeframe.D1
    plot: str | None = None
    alertcondition: str | None = None
    title: str = ""


class ScreenFilter(_Strict):
    """A condition on a column; a row must pass every filter.

    Attributes:
        column: A fixed column id or a value column's id.
        op: ``above``, ``below``, ``at_least``, ``at_most``, ``equal`` and
            ``not_equal`` compare the latest value; ``between`` and
            ``outside`` compare it with ``value`` and ``value2``;
            ``crossed_above`` and ``crossed_below`` look for a cross on one
            of the last ``within`` bars.
        value: The number to compare with.
        value2: The upper bound of ``between`` and ``outside``.
        against: Another column to compare with instead of ``value``; its
            values are aligned with this column's from the latest bar back.
        within: For a cross, the bars it may be found on (1 to 20).
        closed: Leaves out a column's bar that is still forming.
    """

    column: str
    op: FilterOp
    value: float | None = None
    value2: float | None = None
    against: str | None = None
    within: int = 1
    closed: bool = False


class ScreenInput(_Strict):
    """Body of ``POST /v1/screens``.

    Attributes:
        universe: The instruments to evaluate.
        columns: Up to 15 indicator or script value columns.
        filters: Up to 20 filters, combined with AND.
        max_symbols: Most instruments evaluated (1 to 10,000).
        order_by: For a venue universe, ``symbol`` evaluates by id and
            ``turnover`` the highest 24h turnover first.
        history_bars: Bars each value column's script reads (50 to 1000).
    """

    universe: ScreenUniverse
    columns: list[ScreenColumn] = pydantic.Field(default_factory=list)
    filters: list[ScreenFilter] = pydantic.Field(default_factory=list)
    max_symbols: int = 500
    order_by: Literal["symbol", "turnover"] = "symbol"
    history_bars: int = 300


class ScreenColumnPin(pydantic.BaseModel):
    """A value column resolved and pinned when its screen started.

    Attributes:
        column_id: Column id.
        script_id: Script id.
        version: Own script version, or 0 for a catalog script.
        source_hash: Exact source identity evaluated.
        title: Column title.
        kind: The script's role.
        language: ``python``, ``pine`` or ``rust``.
        tf: Timeframe of its bars.
        plot: The plot read, or None.
        alertcondition: The alert condition read, or None.
        inputs: Effective inputs (defaults plus overrides).
        plots: The plot names the script gave on its first successful
            evaluation; empty until then.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    column_id: str
    script_id: str
    version: int
    source_hash: str
    title: str
    kind: str
    language: Literal["python", "pine", "rust"]
    tf: str
    plot: str | None = None
    alertcondition: str | None = None
    inputs: dict[str, pydantic.JsonValue] = pydantic.Field(default_factory=dict)
    plots: list[str] = pydantic.Field(default_factory=list)


class ScreenRow(pydantic.BaseModel):
    """An instrument that passed every filter.

    Attributes:
        instrument_id: Instrument.
        values: The latest value of every fixed and value column by column
            id; None where it is missing (warm-up, short history).
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    values: dict[str, float | None]


class ScreenFailure(pydantic.BaseModel):
    """An instrument the screen could not evaluate, and why.

    Attributes:
        instrument_id: Instrument.
        error: Reason.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    instrument_id: str
    error: str


class ScreenJob(pydantic.BaseModel):
    """Progress and results of a screen.

    Attributes:
        job_id: Opaque tenant-owned id.
        status: pending, running, complete, failed or cancelled.
        created_at_ms: Submission time, UTC epoch milliseconds.
        request: The screen as submitted.
        columns: Every value column, pinned.
        total: Instruments selected (at most ``max_symbols``).
        scanned: Instruments evaluated so far.
        universe_count: Instruments of the universe before the bound.
        excluded: Evaluated instruments a filter left out.
        rows: Instruments that passed every filter, in evaluation order.
        unavailable: Instruments without the data the screen needs.
        errors: Instruments whose evaluation failed (a script error).
        error: Job-level error, otherwise None.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    job_id: str
    status: JobStatus
    created_at_ms: int
    request: ScreenInput
    columns: list[ScreenColumnPin] = pydantic.Field(default_factory=list)
    total: int = 0
    scanned: int = 0
    universe_count: int = 0
    excluded: int = 0
    rows: list[ScreenRow] = pydantic.Field(default_factory=list)
    unavailable: list[ScreenFailure] = pydantic.Field(default_factory=list)
    errors: list[ScreenFailure] = pydantic.Field(default_factory=list)
    error: str | None = None


class ScreenPreset(pydantic.BaseModel):
    """A venue's preset list of instruments.

    Attributes:
        preset_id: Preset id.
        venue: Venue of its instruments.
        title: Display name.
        instrument_ids: Instruments in order.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    preset_id: str
    venue: instruments.Venue
    title: str
    instrument_ids: list[str]


class ScreenPresetList(pydantic.BaseModel):
    """Answer of ``GET /v1/screener/presets``.

    Attributes:
        presets: Presets of the enabled venues.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    presets: list[ScreenPreset]


class ScreenSourceOutputs(pydantic.BaseModel):
    """What a script offers a value column (``GET /v1/screener/outputs``).

    Attributes:
        script_id: Script id.
        version: Own script version, or 0 for a catalog script.
        title: Script name.
        kind: The script's role.
        language: ``python``, ``pine`` or ``rust``.
        inputs: Declared inputs (``InputSpec`` objects) by id.
        defaults: Default input values by id.
        plots: Plot series names, known before a run for Pine scripts;
            empty for Python scripts, whose plots a first screen reports.
        screener_plots: The Pine plots shown in the Pine Screener
            (``display.pine_screener``).
        alertconditions: Pine ``alertcondition()`` titles.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    script_id: str
    version: int
    title: str
    kind: str
    language: Literal["python", "pine", "rust"]
    inputs: dict[str, dict[str, pydantic.JsonValue]]
    defaults: dict[str, pydantic.JsonValue]
    plots: list[str]
    screener_plots: list[str]
    alertconditions: list[str]


class ScreenView(_Strict):
    """How the Terminal shows a saved screen.

    Attributes:
        sort_column: Column the rows sort by, or None for evaluation order.
        sort_descending: Whether the sort is descending.
        hidden: Column ids not shown.
        mode: ``standard`` or ``pine`` (the Pine Screener).
    """

    sort_column: str | None = None
    sort_descending: bool = True
    hidden: list[str] = pydantic.Field(default_factory=list)
    mode: Literal["standard", "pine"] = "standard"


class ScreenerSetupInput(_Strict):
    """Body of ``POST /v1/screener-setups`` and ``PUT .../{setup_id}``.

    Attributes:
        name: Setup name, 1 to 64 characters.
        screen: The screen.
        view: Sorting, hidden columns and mode.
        revision: On ``PUT``, the revision the change was made from; a
            newer stored revision answers 409.
    """

    name: str
    screen: ScreenInput
    view: ScreenView = pydantic.Field(default_factory=ScreenView)
    revision: int | None = None


class ScreenerSetup(pydantic.BaseModel):
    """A saved screen of a user.

    Attributes:
        setup_id: ``ss_`` and 16 hexadecimal digits.
        name: Setup name.
        screen: The screen.
        view: Sorting, hidden columns and mode.
        revision: Grows by one on every change.
        created_at_ms: Creation time.
        updated_at_ms: Time of the last change.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    setup_id: str
    name: str
    screen: ScreenInput
    view: ScreenView
    revision: int
    created_at_ms: int
    updated_at_ms: int


class ScreenerSetupList(pydantic.BaseModel):
    """Answer of ``GET /v1/screener-setups``.

    Attributes:
        setups: The caller's setups, oldest first.
    """

    model_config = pydantic.ConfigDict(extra="forbid")
    setups: list[ScreenerSetup]


def _refuse(message: str) -> errors.ValidationFailedError:
    """Builds a refusal.

    Args:
        message: Why.

    Returns:
        A 422 ``VALIDATION_FAILED`` error.
    """
    return errors.ValidationFailedError(message)


def _check_universe(universe: ScreenUniverse) -> None:
    """Checks that a universe names what its kind needs.

    Args:
        universe: Universe.

    Raises:
        errors.ValidationFailedError: When a field is missing or belongs to
            another kind, or the query is too long.
    """
    if universe.kind == "watchlist":
        if universe.watchlist_id is None:
            raise _refuse("a watchlist universe needs watchlist_id")
        if (
            universe.preset_id is not None
            or universe.venue is not None
            or universe.market_type is not None
            or universe.query
        ):
            raise _refuse("a watchlist universe takes only watchlist_id")
    elif universe.kind == "preset":
        if universe.preset_id is None:
            raise _refuse("a preset universe needs preset_id")
        if (
            universe.watchlist_id is not None
            or universe.venue is not None
            or universe.market_type is not None
            or universe.query
        ):
            raise _refuse("a preset universe takes only preset_id")
    else:
        if universe.venue is None:
            raise _refuse("a venue universe needs venue")
        if universe.watchlist_id is not None or universe.preset_id is not None:
            raise _refuse("a venue universe takes venue, market_type and query")
        if len(universe.query) > 120:
            raise _refuse("query must have at most 120 characters")


def _check_name(value: str | None, field: str) -> None:
    """Checks a plot or alertcondition name.

    Args:
        value: Name, or None.
        field: Field path for the message.

    Raises:
        errors.ValidationFailedError: When it is empty or too long.
    """
    if value is not None and not 1 <= len(value) <= MAX_NAME:
        raise _refuse(f"{field} must have 1 to {MAX_NAME} characters")


def _check_columns(columns: list[ScreenColumn]) -> None:
    """Checks the value columns.

    Args:
        columns: Columns in order.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    if len(columns) > MAX_COLUMNS:
        raise _refuse(f"a screen has at most {MAX_COLUMNS} value columns")
    seen: set[str] = set()
    for index, column in enumerate(columns):
        where = f"columns[{index}]"
        if not _COLUMN_ID.fullmatch(column.column_id):
            raise _refuse(
                f"{where}.column_id must be 1 to 32 lowercase letters, "
                "digits or _, starting with a letter"
            )
        if column.column_id in FIXED_COLUMNS:
            raise _refuse(
                f"{where}.column_id {column.column_id} is a fixed column"
            )
        if column.column_id in seen:
            raise _refuse(f"column id {column.column_id} is used twice")
        seen.add(column.column_id)
        if not _SCRIPT_REF.fullmatch(column.script_id):
            raise _refuse(f"{where}.script_id is not a script id")
        if column.version is not None and column.version < 1:
            raise _refuse(f"{where}.version must be at least 1")
        if column.plot is not None and column.alertcondition is not None:
            raise _refuse(
                f"{where} reads a plot or an alertcondition, not both"
            )
        _check_name(column.plot, f"{where}.plot")
        _check_name(column.alertcondition, f"{where}.alertcondition")
        if len(column.title) > MAX_NAME:
            raise _refuse(
                f"{where}.title must have at most {MAX_NAME} characters"
            )


def _check_filters(  # noqa: PLR0912 - One rule per branch, in the order both services check them.
    filters: list[ScreenFilter], known: set[str]
) -> None:
    """Checks the filters against the known column ids.

    Args:
        filters: Filters in order.
        known: Fixed and value column ids.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    if len(filters) > MAX_FILTERS:
        raise _refuse(f"a screen has at most {MAX_FILTERS} filters")
    for index, rule in enumerate(filters):
        where = f"filters[{index}]"
        if rule.column not in known:
            raise _refuse(f"{where} reads an unknown column {rule.column}")
        if rule.op in RANGES:
            if rule.against is not None:
                raise _refuse(
                    f"{where} {rule.op} compares with values, not a column"
                )
            if rule.value is None or rule.value2 is None:
                raise _refuse(f"{where} {rule.op} needs value and value2")
            if rule.value > rule.value2:
                raise _refuse(f"{where} value must not exceed value2")
        else:
            if rule.value2 is not None:
                raise _refuse(f"{where} value2 belongs to between and outside")
            if rule.value is None and rule.against is None:
                raise _refuse(f"{where} needs a value or another column")
            if rule.value is not None and rule.against is not None:
                raise _refuse(
                    f"{where} compares with a value or a column, not both"
                )
            if rule.against is not None and rule.against not in known:
                raise _refuse(
                    f"{where} compares with an unknown column {rule.against}"
                )
        if not 1 <= rule.within <= MAX_WITHIN:
            raise _refuse(f"{where}.within must be between 1 and {MAX_WITHIN}")
        if rule.within > 1 and rule.op not in CROSSES:
            raise _refuse(f"{where}.within applies to crossed filters only")


def check_screen(request: ScreenInput) -> None:
    """Applies a screen's limits, in the order both services check them.

    Args:
        request: Screen.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    _check_universe(request.universe)
    if not 1 <= request.max_symbols <= MAX_SYMBOLS:
        raise _refuse(f"max_symbols must be between 1 and {MAX_SYMBOLS}")
    if not MIN_HISTORY <= request.history_bars <= MAX_HISTORY:
        raise _refuse(
            f"history_bars must be between {MIN_HISTORY} and {MAX_HISTORY}"
        )
    _check_columns(request.columns)
    known = set(FIXED_COLUMNS) | {
        column.column_id for column in request.columns
    }
    _check_filters(request.filters, known)


def normalize_name(name: str) -> str:
    """Strips a setup name and checks its length.

    Args:
        name: Name as sent.

    Returns:
        The stripped name.

    Raises:
        errors.ValidationFailedError: When it has not 1 to 64 characters.
    """
    stripped = name.strip()
    if not 1 <= len(stripped) <= MAX_NAME:
        raise _refuse(f"name must have 1 to {MAX_NAME} characters")
    return stripped


def check_setup(request: ScreenerSetupInput) -> str:
    """Applies a setup's limits: its name, its screen, then its view.

    Args:
        request: Setup.

    Returns:
        The stripped name.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    name = normalize_name(request.name)
    check_screen(request.screen)
    view = request.view
    if len(view.hidden) > MAX_HIDDEN:
        raise _refuse(f"view.hidden lists at most {MAX_HIDDEN} columns")
    known = set(FIXED_COLUMNS) | {
        column.column_id for column in request.screen.columns
    }
    for column in [*view.hidden, view.sort_column]:
        if column is not None and column not in known:
            raise _refuse(f"view names an unknown column {column}")
    return name


def finite(value: float | None) -> float | None:
    """Keeps a finite number.

    Args:
        value: Number or None.

    Returns:
        The number, or None when it is missing or not finite.
    """
    if value is None or not math.isfinite(value):
        return None
    return value
