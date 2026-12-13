# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-close-any``.

``strategy_close_any.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report. It differs from its ``strategy_close_fifo`` sibling
only in the declared ``close_entries_rule``: an exit closes the entry
it names instead of the oldest one.
"""

import joseph_script


class CloseAnyStrategy(joseph_script.Strategy):
    """Closes the entry an exit names (the ANY close rule)."""

    ID = "python_close_any_strategy"
    TITLE = "Close ANY strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "pyramiding": 2,
        "close_entries_rule": "any",
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary is the FIFO sibling's: two entries at different
        prices (A, then B) and a close of B by name. Under the ANY rule
        the close takes the entry it names (B), so the first trade
        profits from B's dearer entry and the second from A's.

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