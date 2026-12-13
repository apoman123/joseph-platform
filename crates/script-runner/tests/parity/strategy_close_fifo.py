# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-close-fifo``.

``strategy_close_fifo.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report. Its ``strategy_close_any`` sibling declares
``close_entries_rule = "any"`` and closes the entry the exit names
instead of the oldest one.
"""

import joseph_script


class CloseFifoStrategy(joseph_script.Strategy):
    """Closes the oldest entry first (the default close rule)."""

    ID = "python_close_fifo_strategy"
    TITLE = "Close FIFO strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "pyramiding": 2,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary opens two entries at different prices (A, then B)
        and closes B by name: under the FIFO rule the close takes the
        oldest entry (A) whichever entry the exit names, so the first
        trade profits from A's cheaper entry and the second from B's.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("A", "long", qty=1.0)
        elif index == 2:
            ctx.strategy.entry("B", "long", qty=1.0)
        elif index == 3:
            ctx.strategy.close("B", comment="close-b")
        elif index == 4:
            ctx.strategy.close_all(comment="end")