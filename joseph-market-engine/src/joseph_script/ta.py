# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Rust built-in indicators callable from Python scripts by ID.

Indicator, Alert, Strategy and Filter scripts call the same Rust code the
platform charts with (the ``joseph_indicators`` extension, installed with
the market engine's ``rust`` extra)::

    from joseph_script import ta

    class RsiAlert(joseph_script.Alert):
        def on_bar(self, ctx):
            rsi = ta.step(ctx, "rsi", length=14).values["rsi"]
            if rsi is not None and rsi > 70:
                ctx.alert("RSI above 70")

``ids()``, ``spec()`` and ``validate()`` describe the built-ins; ``run()``
evaluates a whole series at once; ``Stream`` evaluates bar by bar and keeps
provisional (still-forming) bars out of its closed state. Missing values are
None. Calls raise ``RustUnavailableError`` when the extension is absent,
including in the isolated tenant runner, which does not ship it yet.
"""

from __future__ import annotations

import dataclasses
import importlib
import importlib.resources
import math
import pathlib
import re
import zoneinfo
from collections.abc import Iterable
from collections.abc import Mapping
from typing import Any
from typing import Protocol
from typing import cast

MODULE = "joseph_indicators"
"""Import name of the Rust extension module."""

STATE_KEY = "joseph_script.ta"
"""Key of ``ctx.state`` under which ``step`` keeps its streams."""

_UTC_NAMES = frozenset({"", "UTC", "Etc/UTC", "Z", "utc"})
_ZONE_NAME = re.compile(r"^[A-Za-z][A-Za-z0-9_+-]*(?:/[A-Za-z0-9_+-]+){0,2}$")
_TIMEFRAME = re.compile(r"^(\d{1,4})([smhdw])$")
_UNIT_MS = {
    "s": 1_000,
    "m": 60_000,
    "h": 3_600_000,
    "d": 86_400_000,
    "w": 604_800_000,
}


class RustUnavailableError(ImportError):
    """Missing ``joseph_indicators`` extension of the Rust built-ins."""


class _NativeCheckpoint(Protocol):
    """Saved state of a native stream."""


class _NativeStream(Protocol):
    """Bar-by-bar state of one built-in in the extension."""

    def update(self, bar: object) -> dict[str, Any]:
        """Consumes the next bar.

        Args:
            bar: Mapping or tuple bar.

        Returns:
            The step dict with ``NaN`` for missing values.
        """
        ...

    def checkpoint(self) -> _NativeCheckpoint:
        """Copies the current state.

        Returns:
            The independent copy.
        """
        ...

    def restore(self, checkpoint: _NativeCheckpoint) -> None:
        """Replaces the current state with a copy of the checkpoint.

        Args:
            checkpoint: State to copy.
        """
        ...

    def drawings(self) -> list[dict[str, Any]]:
        """Lists the objects to draw after the latest update.

        Returns:
            Drawing dicts tagged by ``kind``.
        """
        ...


class _Native(Protocol):
    """Functions of the ``joseph_indicators`` extension used here."""

    __version__: str

    def ids(self) -> list[str]:
        """Lists every built-in ID.

        Returns:
            IDs sorted by display name.
        """
        ...

    def spec(self, indicator_id: str) -> dict[str, Any]:
        """Describes one built-in.

        Args:
            indicator_id: Registry ID.

        Returns:
            The spec dict.
        """
        ...

    def specs(self) -> list[dict[str, Any]]:
        """Describes every built-in.

        Returns:
            Spec dicts sorted by display name.
        """
        ...

    def validate(
        self, indicator_id: str, params: Mapping[str, object] | None = None
    ) -> dict[str, Any]:
        """Validates inputs.

        Args:
            indicator_id: Registry ID.
            params: Input overrides.

        Returns:
            Resolved ``params`` and ``offsets``.
        """
        ...

    def run_batch(
        self,
        indicator_id: str,
        bars: object,
        params: Mapping[str, object] | None = None,
        *,
        interval_ms: int = 0,
        time_zone: str = "UTC",
        tzif: bytes | None = None,
    ) -> dict[str, Any]:
        """Evaluates a whole series.

        Args:
            indicator_id: Registry ID.
            bars: Rows or columns of bars.
            params: Input overrides.
            interval_ms: Nominal bar width.
            time_zone: Time zone name.
            tzif: TZif data of an IANA zone.

        Returns:
            Plots, color overrides and drawings.
        """
        ...

    def Stream(  # noqa: N802 - Mirrors the extension's class name.
        self,
        indicator_id: str,
        params: Mapping[str, object] | None = None,
        *,
        interval_ms: int = 0,
        time_zone: str = "UTC",
        tzif: bytes | None = None,
    ) -> _NativeStream:
        """Starts a stream.

        Args:
            indicator_id: Registry ID.
            params: Input overrides.
            interval_ms: Nominal bar width.
            time_zone: Time zone name.
            tzif: TZif data of an IANA zone.

        Returns:
            The native stream.
        """
        ...


class _BarContext(Protocol):
    """The parts of a script context that ``step`` reads."""

    @property
    def bar(self) -> dict[str, Any]:
        """Current bar."""
        ...

    @property
    def bar_index(self) -> int:
        """Zero-based index of the current bar."""
        ...

    @property
    def is_confirmed(self) -> bool:
        """Whether the current bar is closed."""
        ...

    @property
    def state(self) -> dict[str, Any]:
        """Script state kept across bars."""
        ...

    @property
    def timeframe(self) -> str:
        """Source resolution such as ``1h``."""
        ...


def native() -> _Native:
    """Imports the Rust extension module.

    Returns:
        The ``joseph_indicators`` module.

    Raises:
        RustUnavailableError: If it is not installed.
    """
    try:
        module = importlib.import_module(MODULE)
    except ImportError as exc:
        raise RustUnavailableError(
            "the Rust built-in indicators are not installed; install the "
            "market engine with its `rust` extra (uv sync --extra rust)"
        ) from exc
    return cast("_Native", module)


def available() -> bool:
    """Tells whether the Rust extension can be imported.

    Returns:
        True when ``joseph_indicators`` is installed.
    """
    try:
        native()
    except RustUnavailableError:
        return False
    return True


def version() -> str:
    """Returns the installed extension's version."""
    return native().__version__


def ids() -> list[str]:
    """Lists every Rust built-in ID.

    Returns:
        IDs sorted by display name, such as ``ema`` and ``bb``.
    """
    return native().ids()


def spec(indicator_id: str) -> dict[str, Any]:
    """Describes one Rust built-in.

    Args:
        indicator_id: Registry ID such as ``rsi``.

    Returns:
        ``id``, ``name``, ``short_name``, ``category``, ``placement``,
        ``format``, ``precision`` and lists of ``inputs``, ``plots``,
        ``levels`` and ``fills`` as plain dicts; colors are ``#rrggbbaa``.
    """
    return native().spec(indicator_id)


def specs() -> list[dict[str, Any]]:
    """Describes every Rust built-in.

    Returns:
        Spec dicts (see ``spec``) sorted by display name.
    """
    return native().specs()


def validate(
    indicator_id: str, params: Mapping[str, object] | None = None
) -> dict[str, Any]:
    """Validates inputs against a built-in's spec.

    Args:
        indicator_id: Registry ID.
        params: Input overrides by input ID; omitted inputs keep defaults.

    Returns:
        ``{"params": {...}, "offsets": {...}}``: every resolved input value
        and every plot's drawing shift in bars.

    Raises:
        ValueError: ``joseph_indicators.IndicatorError`` subclasses for an
            unknown ID or input, or a value of the wrong type or range.
    """
    return native().validate(indicator_id, params)


def timeframe_ms(timeframe: str) -> int:
    """Converts a resolution to its nominal bar width.

    Args:
        timeframe: Resolution such as ``1m``, ``4h`` or ``1d``.

    Returns:
        Milliseconds per bar, or zero for calendar months and unknown
        resolutions, which the built-ins treat as irregular.
    """
    match = _TIMEFRAME.fullmatch(timeframe)
    if match is None:
        return 0
    return int(match.group(1)) * _UNIT_MS[match.group(2)]


def _tzif(name: str) -> bytes | None:
    """Reads the TZif data of an IANA zone.

    Args:
        name: Zone name such as ``America/New_York``.

    Returns:
        The data from the system database or the ``tzdata`` package, or
        None when neither has the zone.
    """
    if not _ZONE_NAME.fullmatch(name):
        return None
    for root in zoneinfo.TZPATH:
        path = pathlib.Path(root, name)
        if path.is_file():
            return path.read_bytes()
    try:
        resource = importlib.resources.files("tzdata").joinpath(
            "zoneinfo", *name.split("/")
        )
        return resource.read_bytes()
    except (ImportError, OSError):
        return None


def _zone(time_zone: str) -> dict[str, Any]:
    """Builds the time zone arguments of the extension.

    Args:
        time_zone: UTC, a fixed offset such as ``+05:30``, an IANA name or
            a POSIX TZ string.

    Returns:
        ``time_zone`` plus ``tzif`` data for IANA names.
    """
    if time_zone in _UTC_NAMES or time_zone[:1] in {"+", "-"}:
        return {"time_zone": time_zone}
    return {"time_zone": time_zone, "tzif": _tzif(time_zone)}


def _value(number: object) -> float | None:
    """Converts an extension number to a script value.

    Args:
        number: Float from the extension, possibly ``NaN``.

    Returns:
        The float, or None when missing or not finite.
    """
    if not isinstance(number, (int, float)) or not math.isfinite(number):
        return None
    return float(number)


@dataclasses.dataclass(frozen=True, slots=True)
class Batch:
    """Output of a built-in over a whole series.

    Attributes:
        plots: Values per plot ID, one per bar; None where missing.
        colors: Per-bar color overrides by plot ID, only for plots that
            change color; None keeps the plot's default.
        fill_colors: Per-bar color overrides by fill index, likewise.
        drawings: Objects drawn after the last bar, as dicts tagged by
            ``kind`` (line, label, box, profile, table, fill).
    """

    plots: dict[str, list[float | None]]
    colors: dict[str, list[str | None]]
    fill_colors: dict[int, list[str | None]]
    drawings: list[dict[str, Any]]


@dataclasses.dataclass(frozen=True, slots=True)
class Step:
    """Output of a built-in on one bar.

    Attributes:
        values: Value per plot ID; None where missing.
        colors: Color overrides by plot ID for this bar.
        fill_colors: Color overrides by fill index for this bar.
    """

    values: dict[str, float | None]
    colors: dict[str, str]
    fill_colors: dict[int, str]


def _step(raw: Mapping[str, Any]) -> Step:
    """Converts an extension step dict.

    Args:
        raw: ``values``, ``colors`` and ``fill_colors`` from the extension.

    Returns:
        The step with missing values as None.
    """
    return Step(
        values={key: _value(value) for key, value in raw["values"].items()},
        colors=dict(raw["colors"]),
        fill_colors=dict(raw["fill_colors"]),
    )


def run(
    indicator_id: str,
    bars: Iterable[object] | Mapping[str, Iterable[object]],
    params: Mapping[str, object] | None = None,
    *,
    interval_ms: int = 0,
    time_zone: str = "UTC",
) -> Batch:
    """Evaluates a built-in over a whole series.

    Args:
        indicator_id: Registry ID.
        bars: Mappings with ``time_ms``, ``open``, ``high``, ``low``,
            ``close`` and optional ``volume`` (such as ``ctx.history``),
            ``(time_ms, open, high, low, close[, volume])`` tuples, or a
            mapping of equal-length columns.
        params: Input overrides by input ID.
        interval_ms: Nominal bar width, zero when irregular.
        time_zone: UTC, a fixed offset, an IANA name or a POSIX TZ string;
            sessions and calendar studies use it.

    Returns:
        The full series of every plot.

    Raises:
        ValueError: ``joseph_indicators.IndicatorError`` subclasses for an
            unknown ID or input, an invalid value, a malformed bar or an
            unknown time zone.
    """
    raw = native().run_batch(
        indicator_id,
        bars,
        params,
        interval_ms=interval_ms,
        **_zone(time_zone),
    )
    return Batch(
        plots={
            key: [_value(value) for value in series]
            for key, series in raw["plots"].items()
        },
        colors={key: list(series) for key, series in raw["colors"].items()},
        fill_colors={
            int(key): list(series) for key, series in raw["fill_colors"].items()
        },
        drawings=list(raw["drawings"]),
    )


class Stream:
    """Bar-by-bar evaluation of one built-in.

    Feed bars in time order. A bar passed with ``confirmed=False`` is
    evaluated from a checkpoint and then rolled back, so repeated updates of
    a still-forming bar never leak into the closed state.

    Attributes:
        indicator_id: Registry ID of the built-in.
    """

    def __init__(
        self,
        indicator_id: str,
        params: Mapping[str, object] | None = None,
        *,
        interval_ms: int = 0,
        time_zone: str = "UTC",
    ) -> None:
        """Starts a fresh stream.

        Args:
            indicator_id: Registry ID.
            params: Input overrides by input ID.
            interval_ms: Nominal bar width, zero when irregular.
            time_zone: UTC, a fixed offset, an IANA name or a POSIX TZ
                string.

        Raises:
            ValueError: ``joseph_indicators.IndicatorError`` subclasses for
                an unknown ID or input or an invalid value.
        """
        self.indicator_id = indicator_id
        self._stream = native().Stream(
            indicator_id,
            params,
            interval_ms=interval_ms,
            **_zone(time_zone),
        )

    def update(self, bar: object, *, confirmed: bool = True) -> Step:
        """Evaluates the next bar.

        Args:
            bar: Mapping or ``(time_ms, open, high, low, close[, volume])``
                tuple.
            confirmed: False for a still-forming bar, which is evaluated
                and then rolled back.

        Returns:
            The bar's values.

        Raises:
            ValueError: ``joseph_indicators.InvalidBarError`` for a
                malformed bar.
        """
        if confirmed:
            return _step(self._stream.update(bar))
        saved = self._stream.checkpoint()
        try:
            return _step(self._stream.update(bar))
        finally:
            self._stream.restore(saved)

    def checkpoint(self) -> object:
        """Copies the current state for a later ``restore``.

        Returns:
            An opaque checkpoint, restorable any number of times.
        """
        return self._stream.checkpoint()

    def restore(self, checkpoint: object) -> None:
        """Replaces the current state with a copy of a checkpoint.

        Args:
            checkpoint: Value returned by ``checkpoint`` of this stream.
        """
        self._stream.restore(checkpoint)

    def drawings(self) -> list[dict[str, Any]]:
        """Lists the objects to draw after the latest update.

        Returns:
            Drawing dicts tagged by ``kind``.
        """
        return self._stream.drawings()


@dataclasses.dataclass(slots=True)
class _Feed:
    """A stream that ``step`` keeps in ``ctx.state``.

    Attributes:
        stream: The stream.
        bar_index: Index of the last bar fed, minus one before any.
        last: Step of that bar.
    """

    stream: Stream
    bar_index: int = -1
    last: Step | None = None


def step(
    ctx: _BarContext,
    indicator_id: str,
    /,
    *,
    time_zone: str = "UTC",
    **params: object,
) -> Step:
    """Evaluates a built-in on the context's current bar.

    The stream for each distinct ID and inputs lives in ``ctx.state``, so
    call this once per bar with the same arguments; repeated calls on the
    same bar return the same step. Unconfirmed bars are rolled back.

    Args:
        ctx: Script context.
        indicator_id: Registry ID.
        time_zone: UTC, a fixed offset, an IANA name or a POSIX TZ string.
        **params: Input overrides by input ID.

    Returns:
        The current bar's values.
    """
    feeds: dict[str, _Feed] = ctx.state.setdefault(STATE_KEY, {})
    key = repr((indicator_id, time_zone, sorted(params.items())))
    feed = feeds.get(key)
    if feed is None:
        feed = _Feed(
            Stream(
                indicator_id,
                params,
                interval_ms=timeframe_ms(ctx.timeframe),
                time_zone=time_zone,
            )
        )
        feeds[key] = feed
    if feed.last is None or feed.bar_index != ctx.bar_index:
        feed.last = feed.stream.update(ctx.bar, confirmed=ctx.is_confirmed)
        feed.bar_index = ctx.bar_index
    return feed.last
