# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Catalog wrappers of the Rust built-in indicators.

``classes`` generates one ``joseph_script.Indicator`` subclass per Rust
built-in, with the OpenTern registry ID as its ``ID`` (catalog id
``builtin:<id>``), OpenTern's name, category and default inputs, plots,
levels and fills. Each wrapper declares the Rust spec's inputs, feeds bars
to a ``joseph_script.ta.Stream`` and publishes its plots, levels, fills and
drawings through the script context. The catalog loads them unless
``JOSEPH_SCRIPT_RUST_BUILTINS`` is off, when the ``rust`` extension is
installed (the default image ships it).

Four Python built-ins share an OpenTern ID (``sma``, ``ema``, ``rsi``,
``atr``) and two are superseded under another ID (``bollinger_bands`` by
``bb``, ``pivot_points`` by ``pivots_std``); ``aliases`` maps their ids and
inputs, and the ``builtin:rust-<id>`` ids of the earlier opt-in catalog,
onto the wrappers, so saved studies keep running.
"""

from __future__ import annotations

import json
import math
from collections.abc import Iterable
from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any
from typing import ClassVar

import joseph_script
from joseph_script import ta

if TYPE_CHECKING:
    from joseph.scripts import worker

RETIRED_PREFIX = "rust-"
"""Prefix of the retired opt-in ids, ``builtin:rust-<id>``."""

CATEGORIES = {
    "moving_average": "Moving averages",
    "bands": "Bands and channels",
    "trend": "Trend",
    "oscillator": "Oscillators",
    "volatility": "Volatility",
    "volume": "Volume",
}
"""Catalog section of each Rust category, as OpenTern's dialog names it."""

LEGACY: dict[str, dict[str, Any]] = {
    "sma": {
        "script_id": "sma",
        "colors": {"color": "MA"},
        "plots": {"SMA": "MA"},
    },
    "ema": {
        "script_id": "ema",
        "colors": {"color": "MA"},
        "plots": {"EMA": "MA"},
    },
    "rsi": {
        "script_id": "rsi",
        "colors": {"color": "RSI"},
        "levels": {
            "upper": "Upper Band",
            "middle": "Middle Band",
            "lower": "Lower Band",
        },
    },
    "atr": {"script_id": "atr", "colors": {"color": "ATR"}},
    "bollinger_bands": {
        "script_id": "bb",
        "colors": {
            "basis_color": "Basis",
            "upper_color": "Upper",
            "lower_color": "Lower",
        },
        "dropped": ["fill_color"],
    },
    "pivot_points": {
        "script_id": "pivots_std",
        "inputs": {
            "period": "tf",
            "pivots_back": "back",
            "show_labels": "labels",
        },
        "values": {
            "period": {
                "auto": "Auto",
                "1d": "Daily",
                "1w": "Weekly",
                "1M": "Monthly",
            }
        },
        "dropped": ["pivot_color", "resistance_color", "support_color"],
    },
}
"""Superseded Python built-ins by ID: the Rust ID they run and how their
inputs, style inputs and plot names map (``catalog.Alias`` fields)."""

PLOT_STYLES = {
    "line": "line",
    "step_line": "step",
    "histogram": "histogram",
    "columns": "columns",
    "circles": "circles",
    "area": "area",
    "shape": "circles",
}
"""Context plot style of each Rust plot style; backgrounds use bgcolor."""

DRAWING_LIMIT = 400
"""Most drawings published per run, below the context's visual limit."""


def split_color(color: str) -> tuple[str, float]:
    """Splits a ``#rrggbbaa`` color into its RGB part and opacity.

    Args:
        color: Hex color with or without alpha.

    Returns:
        ``#rrggbb`` and the alpha from zero through one.
    """
    if len(color) == 9:
        return color[:7], int(color[7:], 16) / 255
    return color, 1.0


def input_default(spec: Mapping[str, Any]) -> Any:
    """Converts an input's default to the form the settings form edits.

    Args:
        spec: Input dict of a Rust spec.

    Returns:
        The default; opaque colors as ``#rrggbb``.
    """
    default = spec["default"]
    if spec["kind"] == "color" and isinstance(default, str):
        rgb, opacity = split_color(default)
        return rgb if opacity == 1.0 else default
    return default


def declare_input(spec: Mapping[str, Any]) -> joseph_script.Input:
    """Declares one Rust input as a script input.

    Args:
        spec: Input dict of a Rust spec.

    Returns:
        The input with the same default, bounds, options and group.
    """
    options = spec.get("options")
    return joseph_script.Input(
        input_default(spec),
        title=str(spec["title"]),
        minimum=spec.get("min"),
        maximum=spec.get("max"),
        options=None if options is None else tuple(options),
        step=spec.get("step"),
        group=str(spec.get("group") or ""),
    )


def plot_names(spec: Mapping[str, Any]) -> dict[str, str]:
    """Names each plot by its title, made unique with its ID.

    Args:
        spec: Rust spec dict.

    Returns:
        Context series name by plot ID.
    """
    titles = [str(plot["title"]) for plot in spec["plots"]]
    names: dict[str, str] = {}
    for plot, title in zip(spec["plots"], titles, strict=True):
        name = title if titles.count(title) == 1 else f"{title} ({plot['id']})"
        names[str(plot["id"])] = name[:64]
    return names


def level_names(spec: Mapping[str, Any]) -> list[str]:
    """Names each level by its title, made unique with its index.

    Args:
        spec: Rust spec dict.

    Returns:
        Context level names in level order.
    """
    titles = [str(level["title"]) for level in spec["levels"]]
    return [
        title if titles.count(title) == 1 else f"{title} {index + 1}"
        for index, title in enumerate(titles)
    ]


def finite(*numbers: object) -> bool:
    """Tells whether every value is a finite number.

    Args:
        *numbers: Values from a drawing dict.

    Returns:
        True when none is None, NaN or infinite.
    """
    return all(
        isinstance(number, (int, float)) and math.isfinite(number)
        for number in numbers
    )


def extend_mode(drawing: Mapping[str, Any]) -> str:
    """Converts a line drawing's extension flags.

    Args:
        drawing: Line drawing dict.

    Returns:
        The context ``extend`` value: none, left, right or both.
    """
    left, right = bool(drawing["extend_left"]), bool(drawing["extend_right"])
    if left and right:
        return "both"
    if left or right:
        return "left" if left else "right"
    return "none"


def draw_profile(
    ctx: worker.Context, key: str, drawing: Mapping[str, Any]
) -> None:
    """Draws a volume profile as one box per price row.

    Row widths scale with total volume; the point of control is orange and
    value-area rows are darker than the rest.

    Args:
        ctx: Script context.
        key: Visual id prefix.
        drawing: Profile drawing dict.
    """
    rows = drawing["rows"]
    totals = [row["up_volume"] + row["down_volume"] for row in rows]
    peak = max(totals, default=0.0)
    if peak <= 0:
        return
    start, end = int(drawing["from_ms"]), int(drawing["to_ms"])
    low_area, high_area = drawing["value_area"]
    for index, (row, total) in enumerate(zip(rows, totals, strict=True)):
        if total <= 0 or not finite(row["low"], row["high"]):
            continue
        color = "#ff6d00" if index == drawing["poc"] else "#2962ff"
        inside = low_area <= index <= high_area
        ctx.box(
            start,
            start + int((end - start) * total / peak),
            float(row["low"]),
            float(row["high"]),
            id=f"{key}:{index}",
            color=color,
            opacity=0.35 if inside else 0.12,
        )


def draw(ctx: worker.Context, key: str, drawing: Mapping[str, Any]) -> None:
    """Publishes one Rust drawing through the context's visual API.

    Drawings with a missing coordinate are skipped.

    Args:
        ctx: Script context.
        key: Stable visual id.
        drawing: Drawing dict tagged by ``kind``.
    """
    kind = drawing["kind"]
    if kind == "line" and finite(drawing["from_price"], drawing["to_price"]):
        ctx.line(
            int(drawing["from_ms"]),
            float(drawing["from_price"]),
            int(drawing["to_ms"]),
            float(drawing["to_price"]),
            id=key,
            color=split_color(drawing["color"])[0],
            width=max(1, min(5, int(drawing["width"]))),
            style=str(drawing["style"]),
            extend=extend_mode(drawing),
        )
    elif kind == "label" and finite(drawing["price"]):
        side = int(drawing["side_y"])
        ctx.label(
            str(drawing["text"]),
            time_ms=int(drawing["time_ms"]),
            price=float(drawing["price"]),
            id=key,
            color=split_color(drawing["color"])[0],
            position={1: "above", -1: "below"}.get(side, "at"),
        )
    elif kind == "box" and finite(drawing["top"], drawing["bottom"]):
        rgb, opacity = split_color(drawing["color"])
        ctx.box(
            int(drawing["from_ms"]),
            int(drawing["to_ms"]),
            float(drawing["bottom"]),
            float(drawing["top"]),
            id=key,
            color=rgb,
            opacity=opacity,
        )
    elif kind == "fill" and finite(
        drawing["upper_from"],
        drawing["upper_to"],
        drawing["lower_from"],
        drawing["lower_to"],
    ):
        start, end = int(drawing["from_ms"]), int(drawing["to_ms"])
        ctx.visual(
            "polyline",
            id=key,
            points=[
                [start, float(drawing["upper_from"])],
                [end, float(drawing["upper_to"])],
                [end, float(drawing["lower_to"])],
                [start, float(drawing["lower_from"])],
            ],
            color=split_color(drawing["color"])[0],
            closed=True,
            fill=drawing["color"],
        )
    elif kind == "table":
        rows = [list(drawing["header"]), *drawing["rows"]]
        ctx.table(
            key,
            [
                row[: joseph_script.TABLE_MAX_COLUMNS]
                for row in rows[: joseph_script.TABLE_MAX_ROWS]
            ],
        )
    elif kind == "profile":
        draw_profile(ctx, key, drawing)


class RustIndicator(joseph_script.Indicator):
    """Base of the generated wrappers; runs one Rust built-in bar by bar.

    Attributes:
        SPEC_ID: Rust registry ID.
        SPEC: Rust spec dict of that built-in.
        BUILD_IDENTITY: Extension version and spec, which the catalog adds
            to the source hash so a new extension build is a new version.
        stream: The Rust stream, created on the first bar.
        offsets: Drawing shift of each plot under the run's inputs.
        names: Context series name of each plot.
    """

    SPEC_ID: ClassVar[str] = ""
    SPEC: ClassVar[Mapping[str, Any]] = {}
    BUILD_IDENTITY: ClassVar[str] = ""

    def __init__(self) -> None:
        """Starts without a stream."""
        self.stream: ta.Stream | None = None
        self.offsets: dict[str, int] = {}
        self.names = plot_names(self.SPEC)

    def start(self, ctx: worker.Context) -> ta.Stream:
        """Creates the stream from the run's inputs.

        Args:
            ctx: Script context.

        Returns:
            The new stream.
        """
        chosen = {
            str(item["id"]): ctx.input(str(item["id"]))
            for item in self.SPEC["inputs"]
        }
        params = {
            key: value for key, value in chosen.items() if value is not None
        }
        resolved = ta.validate(self.SPEC_ID, params)
        self.offsets = {
            key: max(-500, min(500, int(value)))
            for key, value in resolved["offsets"].items()
        }
        return ta.Stream(
            self.SPEC_ID,
            params,
            interval_ms=ta.timeframe_ms(ctx.timeframe),
        )

    def on_bar(self, ctx: worker.Context) -> None:
        """Feeds the bar to Rust and publishes its outputs.

        Args:
            ctx: Script context.
        """
        if self.stream is None:
            self.stream = self.start(ctx)
        step = self.stream.update(ctx.bar, confirmed=ctx.is_confirmed)
        for plot in self.SPEC["plots"]:
            plot_id = str(plot["id"])
            value = step.values.get(plot_id)
            color = step.colors.get(plot_id, str(plot["color"]))
            rgb, opacity = split_color(color)
            if plot["style"] == "background":
                if value is not None:
                    ctx.bgcolor(rgb, opacity=opacity)
                continue
            if value is not None and abs(value) > 1e15:
                value = None
            ctx.plot(
                self.names[plot_id],
                value,
                color=rgb if opacity == 1.0 else color,
                style=PLOT_STYLES.get(str(plot["style"]), "line"),
                width=max(1, min(5, int(plot["width"]))),
                offset=self.offsets.get(plot_id, 0),
                display="all" if plot["visible"] else "data_window",
            )
        if ctx.is_first:
            self.decorate(ctx)
        if ctx.is_last:
            drawings = self.stream.drawings()[:DRAWING_LIMIT]
            for index, drawing in enumerate(drawings):
                draw(ctx, f"rust:{index}", drawing)

    def decorate(self, ctx: worker.Context) -> None:
        """Publishes the spec's levels and fills once.

        Args:
            ctx: Script context.
        """
        levels = level_names(self.SPEC)
        for name, level in zip(levels, self.SPEC["levels"], strict=True):
            ctx.hline(
                name,
                float(level["value"]),
                color=split_color(level["color"])[0],
                style=str(level["style"]),
            )
        names = list(self.names.values())
        for fill in self.SPEC["fills"]:
            pool = names if fill["kind"] == "plots" else levels
            rgb, opacity = split_color(fill["color"])
            ctx.fill(
                pool[fill["upper"]],
                pool[fill["lower"]],
                color=rgb,
                opacity=opacity,
            )


def needs_second_symbol(spec: Mapping[str, Any]) -> bool:
    """Returns whether a built-in reads an aligned second symbol.

    Script contexts carry one symbol, so these built-ins are callable through
    `joseph_script.ta` with explicit bars but get no catalog wrapper.

    Args:
        spec: Built-in description from `joseph_script.ta.specs()`.

    Returns:
        True when one of the built-in's inputs is a second symbol.
    """
    return any(item["kind"] == "symbol" for item in spec["inputs"])


def class_name(indicator_id: str) -> str:
    """Builds a wrapper class name from a registry ID.

    Args:
        indicator_id: Registry ID such as ``ema_cross``.

    Returns:
        A CapWords name such as ``RustEmaCross``.
    """
    words = indicator_id.replace("-", "_").split("_")
    return f"Rust{''.join(word[:1].upper() + word[1:] for word in words)}"


def wrapper(spec: Mapping[str, Any], identity: str) -> type[RustIndicator]:
    """Generates the wrapper class of one Rust built-in.

    Args:
        spec: Rust spec dict.
        identity: Extension version, added to the build identity.

    Returns:
        A concrete ``joseph_script.Indicator`` subclass.
    """
    indicator_id = str(spec["id"])
    name = class_name(indicator_id)
    namespace: dict[str, Any] = {
        "__module__": __name__,
        "__qualname__": name,
        "__doc__": f"Runs the Rust built-in ``{indicator_id}``.",
        "ID": indicator_id,
        "TITLE": str(spec["name"]),
        "SHORT_TITLE": str(spec["short_name"]),
        "DESCRIPTION": (
            f"{spec['name']}, computed by the Rust built-in `{indicator_id}`."
        ),
        "CATEGORY": CATEGORIES.get(str(spec["category"]), ""),
        "OVERLAY": spec["placement"] == "overlay",
        "INPUTS": {
            str(item["id"]): declare_input(item) for item in spec["inputs"]
        },
        "SPEC_ID": indicator_id,
        "SPEC": spec,
        "BUILD_IDENTITY": (
            f"joseph_indicators {identity} {json.dumps(spec, sort_keys=True)}"
        ),
    }
    return type(name, (RustIndicator,), namespace)


def classes() -> list[type]:
    """Generates the wrapper of every Rust built-in.

    Returns:
        Wrapper classes sorted by display name.

    Raises:
        joseph_script.ta.RustUnavailableError: If the extension is not
            installed.
    """
    identity = ta.version()
    return [
        wrapper(spec, identity)
        for spec in ta.specs()
        if not needs_second_symbol(spec)
    ]


def aliases(ids: Iterable[str]) -> dict[str, dict[str, Any]]:
    """Lists the retired IDs that resolve to the generated wrappers.

    Args:
        ids: IDs of the wrappers that loaded.

    Returns:
        Retired ID to its ``catalog.Alias`` fields: ``rust-<id>`` for every
        wrapper, and each superseded Python built-in whose target loaded.
    """
    loaded = set(ids)
    retired: dict[str, dict[str, Any]] = {
        f"{RETIRED_PREFIX}{indicator_id}": {"script_id": indicator_id}
        for indicator_id in sorted(loaded)
    }
    retired.update(
        (legacy_id, alias)
        for legacy_id, alias in LEGACY.items()
        if alias["script_id"] in loaded
    )
    return retired
