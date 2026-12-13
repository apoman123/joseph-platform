# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-indicator-inputs``.

Declares one input of every typed kind and the UI parameters (row,
confirmation, display surfaces and an ``active`` rule) with the same
defaults, so the language-matrix test can compare the Rust guest's reads
with the Python worker's and the Pine twin's declarations.
"""

import joseph_script

SOURCES = ("open", "high", "low", "close", "hl2", "hlc3", "ohlc4", "hlcc4")


class IndicatorInputs(joseph_script.Indicator):
    """Plots values derived from one input of every kind."""

    ID = "python_input_kinds"
    TITLE = "Inputs indicator (Python)"
    INPUTS = {
        "length": joseph_script.Input(
            20,
            kind="int",
            title="Length",
            minimum=1.0,
            maximum=500.0,
            step=1.0,
            group="Params",
            display=("status_line", "data_window"),
        ),
        "factor": joseph_script.Input(
            1.5,
            kind="float",
            title="Factor",
            step=0.5,
            inline="params",
            display=("status_line", "data_window"),
        ),
        "use_filter": joseph_script.Input(
            True,
            kind="bool",
            title="Use filter",
            confirm=True,
            inline="filters",
        ),
        "label": joseph_script.Input(
            "parity",
            kind="string",
            title="Label",
            group="Style",
            display=("status_line", "data_window"),
        ),
        "color": joseph_script.Input(
            "#F23645FF",
            kind="color",
            title="Color",
            group="Style",
            display=("status_line",),
        ),
        "source": joseph_script.Input(
            "close",
            kind="source",
            title="Source",
            options=SOURCES,
            display=("status_line", "data_window"),
        ),
        "symbol": joseph_script.Input(
            "BINANCE:BTCUSDT",
            kind="symbol",
            title="Symbol",
            display=("status_line", "data_window"),
        ),
        "resolution": joseph_script.Input(
            "60",
            kind="timeframe",
            title="Resolution",
            display=("status_line", "data_window"),
        ),
        "session": joseph_script.Input(
            "0930-1600",
            kind="session",
            title="Session",
            display=("status_line", "data_window"),
        ),
        "time": joseph_script.Input(
            1767225600000,
            kind="time",
            title="Time",
            display=("status_line", "data_window"),
        ),
        "price": joseph_script.Input(
            100.5,
            kind="price",
            title="Price",
            step=0.1,
            display=("status_line", "data_window"),
        ),
        "notes": joseph_script.Input(
            "hello",
            kind="text_area",
            title="Notes",
            display=("status_line", "data_window"),
        ),
        "mode": joseph_script.Input(
            "Fast",
            kind="enum",
            title="Mode",
            options=("Fast", "Slow"),
            display=("status_line", "data_window"),
        ),
        "active_length": joseph_script.Input(
            10,
            kind="int",
            title="Active length",
            step=1.0,
            display=("status_line", "data_window"),
            active=lambda values: values.get("use_filter", True),
        ),
    }

    def on_bar(self, ctx):
        """Plots one deterministic value per input family.

        Args:
            ctx: Script context.
        """
        close = float(ctx.bar["close"])
        ctx.plot("Sum", float(ctx.input("length")) + float(ctx.input("active_length")))
        ctx.plot("Scaled", close * float(ctx.input("factor")))
        ctx.plot("Filtered", 1.0 if ctx.input("use_filter") else 0.0)
        ctx.plot("LabelLen", float(len(str(ctx.input("label")))))
        ctx.plot("SourceIdx", float(SOURCES.index(str(ctx.input("source")))))
        ctx.plot("PairLen", float(len(str(ctx.input("symbol")))))
        ctx.plot("ResLen", float(len(str(ctx.input("resolution")))))
        ctx.plot("SessionLen", float(len(str(ctx.input("session")))))
        ctx.plot("MomentSec", float(ctx.input("time")) / 1000)
        ctx.plot("Price", float(ctx.input("price")))
        ctx.plot("NotesLen", float(len(str(ctx.input("notes")))))
        ctx.plot("Mode", 1.0 if str(ctx.input("mode")) == "Fast" else 0.0)