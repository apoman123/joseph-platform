# SPDX-License-Identifier: AGPL-3.0-only

"""Python twin of the Rust guest ``guest-indicator-ema``.

Implements the EMA of ``joseph-indicators`` (seeded with the simple average
of the first ``length`` values, then ``alpha = 2 / (length + 1)``), so the
language-matrix test can compare it with the Rust guest.
"""

import joseph_script

SOURCES = ("open", "high", "low", "close", "hl2", "hlc3", "ohlc4", "hlcc4")


def source_value(bar, source):
    """Reads one price source from a bar.

    Args:
        bar: Bar mapping with open/high/low/close.
        source: One of SOURCES.

    Returns:
        The source price.
    """
    high = float(bar["high"])
    low = float(bar["low"])
    close = float(bar["close"])
    if source == "hl2":
        return (high + low) / 2
    if source == "hlc3":
        return (high + low + close) / 3
    if source == "ohlc4":
        return (float(bar["open"]) + high + low + close) / 4
    if source == "hlcc4":
        return (high + low + 2 * close) / 4
    return float(bar[source])


class Ema(joseph_script.Indicator):
    """Plots an EMA seeded with a simple average."""

    ID = "python_ema"
    TITLE = "EMA (Python)"
    INPUTS = {
        "length": joseph_script.Input(9, title="Length", minimum=1, maximum=5000),
        "source": joseph_script.Input("close", title="Source", options=SOURCES),
        "color": joseph_script.Input("#2962ff", title="Color", group="Style"),
    }

    def __init__(self):
        """Starts before the seed window is full."""
        self.seed = []
        self.value = None

    def on_bar(self, ctx):
        """Updates and plots the average.

        Args:
            ctx: Script context.
        """
        length = int(ctx.input("length"))
        price = source_value(ctx.bar, str(ctx.input("source")))
        if self.value is None:
            self.seed.append(price)
            if len(self.seed) == length:
                self.value = sum(self.seed) / length
        else:
            alpha = 2 / (length + 1)
            self.value = alpha * price + (1 - alpha) * self.value
        ctx.plot("EMA", self.value, color=str(ctx.input("color")))
