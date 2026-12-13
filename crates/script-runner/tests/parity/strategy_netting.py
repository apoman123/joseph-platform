# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-netting``.

``strategy_netting.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class NettingStrategy(joseph_script.Strategy):
    """Nets a position with ``strategy.order`` instead of reversing it."""

    ID = "python_netting_strategy"
    TITLE = "Netting strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's netting orders on the parity series' bars.

        The itinerary shows what ``strategy.order`` does differently from
        ``strategy.entry``: it nets against the position as it stands.
        N1 buys 1, N2 sells 0.4 against it (reducing to 0.6 instead of
        reversing), and N3 sells 1 (reducing the 0.6 and opening 0.4
        short), before ``close_all`` ends the run flat.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.order("N1", "long", qty=1.0)
        elif index == 2:
            ctx.strategy.order("N2", "short", qty=0.4)
        elif index == 4:
            ctx.strategy.order("N3", "short", qty=1.0)
        elif index == 6:
            ctx.strategy.close_all(comment="end")