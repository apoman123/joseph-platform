# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-cancel``."""

import joseph_script


class CancelStrategy(joseph_script.Strategy):
    """Places original-API entries, cancels some, lets one fill."""

    ID = "python_cancel_strategy"
    TITLE = "Original-API cancel strategy (Python)"

    def on_bar(self, ctx):
        """Cancels the entries of the first two bars, lets the third fill.

        Plots whether ``cancel`` found a waiting entry and the position.

        Args:
            ctx: Script context with the simulated account.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.entry("long", 2.0)
            ctx.plot("Cancelled", 1.0 if ctx.cancel() else 0.0)
        elif index == 1:
            stop = float(ctx.bar["close"]) * 1.05
            ctx.entry("short", 1.0, stop=stop)
            ctx.plot("Cancelled", 1.0 if ctx.cancel() else 0.0)
        elif index == 2:
            stop = float(ctx.bar["close"]) * 0.95
            ctx.entry("long", 1.0, stop=stop)
            ctx.plot("Cancelled", 0.0)
        elif index == 3:
            ctx.plot("Cancelled", 1.0 if ctx.cancel() else 0.0)
        elif index == 4:
            ctx.close("done")
        ctx.plot("Position", ctx.position_size)
