# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-reversal``.

``strategy_reversal.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class ReversalStrategy(joseph_script.Strategy):
    """Reverses a position with an opposite ``strategy.entry``."""

    ID = "python_reversal_strategy"
    TITLE = "Reversal strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary shows what ``strategy.entry`` does differently from
        ``strategy.order``: an entry the other way reverses the position
        — it closes everything first, then opens the new side (R2 closes
        the long 1 and opens the short 1 in one order), before
        ``close_all`` ends the run flat.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("R1", "long", qty=1.0)
        elif index == 2:
            ctx.strategy.entry("R2", "short", qty=1.0)
        elif index == 4:
            ctx.strategy.close_all(comment="end")