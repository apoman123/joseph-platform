# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-indicator-visuals``.

Draws one object of every visual category on the parity bars with fixed
anchors, so the language-matrix test can compare the Rust guest's records
with the Python worker's.
"""

import joseph_script

HOUR_MS = 3_600_000


class Visuals(joseph_script.Indicator):
    """Draws every visual category with deterministic ids and anchors."""

    ID = "python_visuals"
    TITLE = "Visuals (Python)"

    def on_bar(self, ctx):
        """Draws the fixed visual set of the current bar.

        Args:
            ctx: Script context.
        """
        bar = ctx.bar
        ctx.plot("Close", float(bar["close"]))
        # Persistent objects replace in place, so every bar redraws the set.
        ctx.hline("entry", 105.0, color="#8fa5b3", style="dashed")
        ctx.line(
            bar["time_ms"],
            float(bar["low"]),
            bar["end_ms"],
            float(bar["high"]),
            id="a",
        )
        ctx.line(
            bar["time_ms"],
            float(bar["open"]),
            bar["end_ms"],
            float(bar["close"]),
            id="b",
        )
        ctx.linefill("a", "b", color="#e44b4b", opacity=0.2)
        ctx.polyline(
            [
                [bar["time_ms"], float(bar["open"])],
                [bar["end_ms"], float(bar["close"])],
                [bar["end_ms"] + HOUR_MS, float(bar["high"])],
            ],
            id="trend",
            color="#ff9800",
        )
        ctx.box(
            bar["time_ms"],
            bar["end_ms"],
            float(bar["low"]),
            float(bar["high"]),
            id="zone",
            color="#5cb8e6",
            opacity=0.15,
            text="zone",
        )
        # The default id allocates from the number of objects so far.
        ctx.label("label", color="#e4edf1", position="at")
        ctx.table(
            "stats",
            [["parity", "visuals"], ["tf", "1h"]],
            position="top_right",
            color="#e4edf1",
            background="#122431",
        )
        ctx.fill("entry", "exit", color="#5cb8e6", opacity=0.15)
        # An object created and deleted again leaves no trace.
        ctx.hline("temp", 99.0, color="#8fa5b3")
        ctx.delete("temp")
        if not ctx.is_last:
            return
        # The per-bar objects only live on the final bar.
        ctx.bgcolor("#5cb8e6", opacity=0.15)
        ctx.barcolor("#ff9800")
        ctx.plotshape(
            "diamond",
            text="D",
            position="above",
            color="#e44b4b",
        )
        ctx.plotchar("*")
        ctx.plotarrow(1.0)
        ctx.plotarrow(-1.0)
        # A zero arrow draws nothing in both languages.
        ctx.plotarrow(0.0)
        ctx.plotcandle("custom", float(bar["open"]), float(bar["high"]), float(bar["low"]), float(bar["close"]))
        ctx.plotbar("bars", float(bar["open"]), float(bar["high"]), float(bar["low"]), float(bar["close"]))