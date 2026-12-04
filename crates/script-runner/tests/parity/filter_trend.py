# SPDX-License-Identifier: AGPL-3.0-only

"""Python twin of the Rust guest ``guest-filter-trend``."""

import joseph_script


class AboveAverage(joseph_script.Filter):
    """Keeps instruments closing above their simple moving average."""

    ID = "python_above_average"
    TITLE = "Above average (Python)"
    INPUTS = {
        "length": joseph_script.Input(20, title="Length", minimum=1, maximum=500),
        "min_gap_pct": joseph_script.Input(0.0, title="Min gap %", minimum=0),
    }

    def matches(self, ctx):
        """Decides from the replayed history.

        Args:
            ctx: Script context.

        Returns:
            Whether the last close is at least the gap above the average.

        Raises:
            joseph_script.Unavailable: Without enough closed bars.
        """
        length = int(ctx.input("length"))
        gap = float(ctx.input("min_gap_pct"))
        average = ctx.sma("close", length)
        if average is None or not ctx.history:
            raise joseph_script.Unavailable(
                f"needs {length} closed bars, has {len(ctx.history)}"
            )
        return float(ctx.history[-1]["close"]) >= average * (1 + gap / 100)
