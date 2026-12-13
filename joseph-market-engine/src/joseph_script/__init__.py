# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Public abstract interfaces.

Public abstract interfaces for the five kinds of Joseph scripts. Every
script, including the platform's built-in indicators, strategies, filters and
alerts and installed plugin packages, is one concrete subclass of exactly one
of ``Indicator``, ``Strategy``, ``Library``, ``Filter`` or ``Alert``.

Subclasses may declare presentation metadata and typed inputs as class
attributes; the host reads them without running ``on_bar``::

    class Average(Indicator):
        ID = "average"
        TITLE = "Average"
        INPUTS = {
            "length": Input(20, kind="int", title="Length", minimum=1),
            "resolution": Input("60", kind="timeframe", inline="params"),
        }

        def on_bar(self, ctx):
            ctx.plot("Average", ctx.sma(length=int(ctx.input("length"))))

Scripts of every role can call the Rust built-in indicators by ID through
``joseph_script.ta`` when the ``rust`` extra is installed.
"""

from __future__ import annotations

import abc
import dataclasses
from collections.abc import Callable
from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any
from typing import ClassVar

if TYPE_CHECKING:
    from joseph.scripts import worker


INPUT_KINDS: tuple[str, ...] = (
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
)
"""The typed input controls, one per Pine ``input.*`` function."""

DISPLAY_SURFACES: tuple[str, ...] = ("status_line", "data_window")
"""Settings-dialog surfaces where an input's value can show."""

# Default types each kind accepts; a boolean never passes as a number.
_KIND_DEFAULT_TYPES: dict[str, tuple[type, ...]] = {
    "bool": (bool,),
    "int": (int,),
    "float": (int, float),
    "price": (int, float),
    "time": (int, float),
    "string": (str,),
    "color": (str,),
    "source": (str,),
    "symbol": (str,),
    "timeframe": (str,),
    "session": (str,),
    "text_area": (str,),
    "enum": (str,),
}


@dataclasses.dataclass(frozen=True, slots=True)
class Input:
    """A declared, user-configurable script input.

    Attributes:
        default: JSON default value (number, string, boolean or list).
        title: Settings-dialog label; the input name when empty.
        minimum: Optional inclusive numeric lower bound.
        maximum: Optional inclusive numeric upper bound.
        options: Optional accepted values, shown as a choice list.
        step: Optional numeric spinner step.
        group: Optional settings-dialog section, such as "Style".
        tooltip: Optional help text shown next to the input.
        kind: Typed control, one of ``INPUT_KINDS`` (the Pine ``input.*``
            functions); the dialog infers it from ``default`` when empty.
        inline: Inputs sharing this id share a settings-dialog row.
        confirm: Whether the value is asked for when the study is added.
        display: Dialog surfaces where the value shows, from
            ``DISPLAY_SURFACES``; empty keeps the legacy rule.
        active: Optional Pine-style ``active=`` rule: a callable of the
            run's input values returning whether the input is active. The
            declaration records it as ``active_rule``, as Pine does, without
            evaluating it per run.
    """

    default: Any
    title: str = ""
    minimum: float | None = None
    maximum: float | None = None
    options: tuple[Any, ...] | None = None
    step: float | None = None
    group: str = ""
    tooltip: str = ""
    kind: str = ""
    inline: str = ""
    confirm: bool = False
    display: tuple[str, ...] = ()
    active: Callable[[Mapping[str, Any]], bool] | None = None

    def __post_init__(self) -> None:
        """Checks the declaration against the input contract.

        Raises:
            TypeError: If ``kind`` or a ``display`` surface is unknown,
                ``active`` is not callable, or ``default`` does not fit
                ``kind``.
        """
        if self.kind and self.kind not in INPUT_KINDS:
            raise TypeError(
                f"Input kind {self.kind!r} is not one of: "
                f"{', '.join(INPUT_KINDS)}"
            )
        unknown = [
            surface
            for surface in self.display
            if surface not in DISPLAY_SURFACES
        ]
        if unknown:
            raise TypeError(
                "Input display surfaces must come from: "
                f"{', '.join(DISPLAY_SURFACES)}"
            )
        if self.active is not None and not callable(self.active):
            raise TypeError("Input active must be a callable of input values")
        if self.kind:
            expected = _KIND_DEFAULT_TYPES[self.kind]
            if not isinstance(self.default, expected) or (
                self.kind != "bool" and isinstance(self.default, bool)
            ):
                names = " or ".join(name.__name__ for name in expected)
                raise TypeError(
                    f"Input kind {self.kind!r} needs a {names} default, "
                    f"got {type(self.default).__name__}"
                )

    def to_json(self) -> dict[str, Any]:
        """Describes the input as a JSON object for catalogs and dialogs.

        Returns:
            The declaration with ``options`` as a list and unset fields as
            None or empty strings, and ``type``, ``inline``, ``confirm``,
            ``display`` and ``active_rule`` only when set.
        """
        data: dict[str, Any] = {
            "default": self.default,
            "title": self.title,
            "minimum": self.minimum,
            "maximum": self.maximum,
            "options": None if self.options is None else list(self.options),
            "step": self.step,
            "group": self.group,
            "tooltip": self.tooltip,
        }
        if self.kind:
            data["type"] = self.kind
        if self.inline:
            data["inline"] = self.inline
        if self.confirm:
            data["confirm"] = True
        if self.display:
            data["display"] = list(self.display)
        if self.active is not None:
            data["active_rule"] = True
        return data


@dataclasses.dataclass(frozen=True, slots=True)
class Request:
    """A declared additional symbol or resolution read through ctx.request.

    Attributes:
        tf: Resolution such as "1d"; source bars become visible only after
            they have closed. With ``intrabars`` it may be "auto": the host
            picks the lower timeframe for the chart resolution (1s on
            seconds charts, 1m intraday, 5m on daily and 1h on weekly and
            monthly charts; none on 1s and 1m charts).
        instrument_id: Optional canonical symbol; the chart symbol when None.
        limit: Maximum closed source bars, one through five hundred (five
            thousand for intrabars).
        intrabars: Lower-timeframe bars inside the chart bars, read with
            ``ctx.intrabars``; the host fetches only the newest chart bars'
            intrabars that fit ``limit`` (from the run's ``window_from_ms``
            when given).
        tf_input: Optional input name whose value, unless "auto", replaces
            ``tf``.
        unless: Optional optional-bar field (such as "taker_buy_volume");
            intrabars are fetched only for chart bars that lack it.
        unless_input: Optional boolean input; ``unless`` applies only while
            it is true.
    """

    tf: str
    instrument_id: str | None = None
    limit: int = 500
    intrabars: bool = False
    tf_input: str = ""
    unless: str = ""
    unless_input: str = ""

    def to_json(self) -> dict[str, Any]:
        """Describes the request in the script-version JSON shape.

        Returns:
            Mapping with tf, instrument_id and limit, plus intrabars,
            tf_input, unless and unless_input when set.
        """
        data: dict[str, Any] = {
            "tf": self.tf,
            "instrument_id": self.instrument_id,
            "limit": self.limit,
        }
        if self.intrabars:
            data["intrabars"] = True
        if self.tf_input:
            data["tf_input"] = self.tf_input
        if self.unless:
            data["unless"] = self.unless
        if self.unless_input:
            data["unless_input"] = self.unless_input
        return data


class Script:
    """Optional declarations shared by every script role.

    Attributes:
        ID: Stable catalog slug for built-in and plugin scripts (lowercase
            letters, digits, "-" and "_"); tenant scripts use their saved id.
        TITLE: Display name; the class name when empty.
        SHORT_TITLE: Compact legend name; TITLE when empty.
        DESCRIPTION: One or two plain-text sentences for catalogs.
        OVERLAY: Whether plots share the price pane (True) or get their own.
        INPUTS: Declared inputs in display order, keyed by input name.
        REQUESTS: Additional series aliases read with ctx.request.
        CATEGORY: Optional catalog section such as "Trend" or "Volume".
        PERIODS: Calendar periods ("1d", "1w", "1M") whose bounds the host
            computes for every bar on the instrument's session calendar,
            read with ``ctx.period``.
        INCREMENTAL: Optional bool, default False. Indicators may opt into
            sandbox checkpoints when state lives in instance attributes or
            ctx.state, is pickle-compatible, and depends only on past bars.
            Module globals, randomness, wall time, total_bars and is_last
            must not affect historical outputs. Other roles always run fully.
    """

    ID: ClassVar[str] = ""
    TITLE: ClassVar[str] = ""
    SHORT_TITLE: ClassVar[str] = ""
    DESCRIPTION: ClassVar[str] = ""
    OVERLAY: ClassVar[bool] = True
    INPUTS: ClassVar[Mapping[str, Input]] = {}
    REQUESTS: ClassVar[Mapping[str, Request]] = {}
    CATEGORY: ClassVar[str] = ""
    PERIODS: ClassVar[tuple[str, ...]] = ()
    INCREMENTAL: ClassVar[bool] = False


class Indicator(Script, abc.ABC):
    """Base class for closed-bar visual calculations without trading authority.

    Subclasses implement on_bar and publish plots/drawings through the context.
    Instances are fresh per full run. INCREMENTAL indicators may resume a
    sandbox checkpoint of instance attributes and ctx.state before the last bar.
    """

    @abc.abstractmethod
    def on_bar(self, ctx: worker.Context) -> None:
        """Calculates indicator outputs when another source bar has closed.

        Args:
            ctx: Current closed-bar history, declared inputs and visual API.

        Returns:
            None; outputs are published through context visual methods.
        """
        ...


class Strategy(Script, abc.ABC):
    """Base class for visual studies.

    Base class for visual studies with an isolated simulated trading account.

    Orders fill on the platform's TradingView-style broker emulator, the one
    Pine strategies use; these scripts cannot place broker orders. Existing
    account/deployment/consent gates remain authoritative.

    Attributes:
        PROPERTIES: The strategy's properties by Pine ``strategy()``
            argument name (``initial_capital``, ``default_qty_type``,
            ``default_qty_value``, ``pyramiding``, ``commission_type``,
            ``commission_value``, ``slippage``, ``margin_long`` and the
            others in ``STRATEGY_PROPERTIES``); a run's
            ``strategy_properties`` replace them.
        ALERT_MESSAGE: The alert-message template the strategy's order
            fills raise, with the ``{{strategy.*}}`` placeholders
            (``{{strategy.order.alert_message}}``,
            ``{{strategy.order.action}}``, ``{{ticker}}`` and the others);
            TradingView's default when None.
    """

    PROPERTIES: ClassVar[Mapping[str, Any]] = {}
    ALERT_MESSAGE: ClassVar[str | None] = None

    @abc.abstractmethod
    def on_bar(self, ctx: worker.Context) -> None:
        """Calculates plots and queues simulated entry or exit orders.

        Args:
            ctx: Closed-bar data, inputs, visual API and simulated account.

        Returns:
            None; plots and simulated order intents are recorded by the context.
        """
        ...


class Library(Script, abc.ABC):
    """Base class exporting reusable code without a standalone chart instance.

    Consumers import an alias pinned to an immutable, tenant-owned version.
    """

    @abc.abstractmethod
    def exports(self) -> Mapping[str, Any]:
        """Provides the public functions, classes and constants of this library.

        Returns:
            Nonempty mapping from public Python identifiers to reusable objects.
            Private implementation helpers stay outside the exported namespace.
        """
        ...


TABLE_MAX_ROWS = 20
"""Most rows of a ``ctx.table``, header included."""

TABLE_MAX_COLUMNS = 16
"""Most cells per ``ctx.table`` row; a year of months plus a label and a
total fits."""


FILTER_METRICS: tuple[str, ...] = ("order_book", "open_interest", "funding")
"""Market data a filter may declare in ``Filter.METRICS``.

* ``order_book``: ``ctx.snapshot["order_book"]``, a contract ``OrderBook``
  of up to one hundred levels per side, or None when unavailable;
* ``open_interest`` and ``funding``: fetched for derivatives when the bulk
  snapshot lacks them; they stay None when the venue has none.
"""


class Unavailable(Exception):  # noqa: N818 - Public SDK name reads as a scan outcome, not a failure.
    """Missing or stale data that keeps a filter from deciding.

    ``Filter.matches`` raises it instead of guessing; the scanner reports
    the instrument as unavailable with the message, never as a match.
    """


class Filter(Script, abc.ABC):
    """Base class for Python market-universe filtering.

    Attributes:
        METRICS: Data beyond the snapshot that the scanner loads before
            ``matches`` (names from ``FILTER_METRICS``).
    """

    METRICS: ClassVar[tuple[str, ...]] = ()

    @abc.abstractmethod
    def matches(self, ctx: worker.Context) -> bool:
        """Tests one instrument after its selected source history is available.

        Args:
            ctx: Instrument identity, closed bars, inputs and available metrics.

        Returns:
            True to include the instrument, False to exclude it. Missing data
            is reported separately by the scanner and never inferred as a
            match: raise ``Unavailable`` when required data is missing.
        """
        ...


class Alert(Script, abc.ABC):
    """Base class for Python alert conditions evaluated on closed market bars.

    Subclasses publish messages through ctx.alert; the host routes accepted
    events through the existing durable notification outbox, never to trading.
    """

    @abc.abstractmethod
    def on_bar(self, ctx: worker.Context) -> None:
        """Evaluates custom conditions and publishes matching alert messages.

        Args:
            ctx: Closed-bar history, inputs and the alert event publication API.

        Returns:
            None; matching events are recorded with bar-time idempotency keys.
        """
        ...


STRATEGY_PROPERTIES: tuple[str, ...] = (
    "initial_capital",
    "default_qty_type",
    "default_qty_value",
    "pyramiding",
    "commission_type",
    "commission_value",
    "slippage",
    "process_orders_on_close",
    "margin_long",
    "margin_short",
    "close_entries_rule",
    "backtest_fill_limits_assumption",
    "risk_free_rate",
    "pine_version",
    "calc_on_order_fills",
    "calc_on_every_tick",
    "use_bar_magnifier",
    "currency",
)
"""Property names a ``Strategy.PROPERTIES`` may hold (Pine ``strategy()``
arguments). All are accepted for SDK runs; ``calc_on_order_fills`` already
takes effect, while ``use_bar_magnifier``, ``calc_on_every_tick`` and
``currency`` wait on the host's intrabar feed and currency rates."""


ROLES: tuple[type[Script], ...] = (Indicator, Strategy, Library, Filter, Alert)
"""The five abstract script roles, in catalog order."""


def role_of(cls: type) -> str | None:
    """Names the single script role a class implements.

    Args:
        cls: Any class.

    Returns:
        "indicator", "strategy", "library", "filter" or "alert" when the class
        inherits exactly one role base, otherwise None.
    """
    found = [
        base.__name__.lower()
        for base in ROLES
        if isinstance(cls, type) and issubclass(cls, base)
    ]
    return found[0] if len(found) == 1 else None


def declarations(cls: type) -> dict[str, Any]:
    """Reads a script class's declarations as JSON, without running it.

    The host validates the result (``joseph.scripts.catalog``); the same
    reader runs inside the isolated runner for imported tenant scripts.

    Args:
        cls: Script class.

    Returns:
        ``id``, ``title``, ``short_title``, ``description``, ``category``,
        ``overlay``, ``inputs`` and ``requests`` (JSON objects by name),
        ``periods`` and ``metrics`` (lists), and ``strategy`` (the
        strategy's ``PROPERTIES``) when a strategy declares any.

    Raises:
        TypeError: If INPUTS or REQUESTS hold keys that are not strings or
            values that are not ``Input`` / ``Request``, a sequence
            declaration is not a list or tuple of strings, or PROPERTIES
            is not a mapping of strings to JSON scalars.
    """
    qualname = getattr(cls, "__qualname__", repr(cls))
    inputs: dict[str, Any] = {}
    for name, spec in dict(getattr(cls, "INPUTS", {}) or {}).items():
        if not isinstance(name, str) or not isinstance(spec, Input):
            raise TypeError(
                f"{qualname}.INPUTS needs string keys and Input values"
            )
        inputs[name] = spec.to_json()
    requests: dict[str, Any] = {}
    for alias, spec in dict(getattr(cls, "REQUESTS", {}) or {}).items():
        if not isinstance(alias, str) or not isinstance(spec, Request):
            raise TypeError(
                f"{qualname}.REQUESTS needs string keys and Request values"
            )
        requests[alias] = spec.to_json()
    sequences: dict[str, list[str]] = {}
    for attribute in ("PERIODS", "METRICS"):
        value = getattr(cls, attribute, ()) or ()
        if not isinstance(value, (list, tuple)) or not all(
            isinstance(item, str) for item in value
        ):
            raise TypeError(f"{qualname}.{attribute} must be strings")
        sequences[attribute.lower()] = list(value)
    properties = getattr(cls, "PROPERTIES", {}) or {}
    if not isinstance(properties, Mapping) or not all(
        isinstance(name, str)
        and (value is None or isinstance(value, (bool, int, float, str)))
        for name, value in properties.items()
    ):
        raise TypeError(
            f"{qualname}.PROPERTIES needs string keys and JSON scalar values"
        )
    extra: dict[str, Any] = {}
    if properties:
        extra["strategy"] = dict(properties)
    return {
        "id": str(getattr(cls, "ID", "") or ""),
        "title": str(getattr(cls, "TITLE", "") or ""),
        "short_title": str(getattr(cls, "SHORT_TITLE", "") or ""),
        "description": str(getattr(cls, "DESCRIPTION", "") or ""),
        "category": str(getattr(cls, "CATEGORY", "") or ""),
        "overlay": bool(getattr(cls, "OVERLAY", True)),
        "inputs": inputs,
        "requests": requests,
        **sequences,
        **extra,
    }
