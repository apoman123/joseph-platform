# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-sizing-percent``.

``strategy_sizing_percent.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report. It is one of three siblings sharing the itinerary and
declaring different ``default_qty_type``: the 10%-of-equity default sizes the entry to ten contracts at the fill's price of 100.
"""

import joseph_script


class SizingPercentStrategy(joseph_script.Strategy):
    """Sizes orders with a percentage of the account equity."""

    ID = "python_sizing_percent_strategy"
    TITLE = "Sizing percent of equity strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "default_qty_type": "strategy.percent_of_equity",
        "default_qty_value": 10.0,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary enters without a quantity, so the percent-of-equity default sizes it: ten percent of the 10,000 equity at the fill's price, ten contracts at 100.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("D", "long")
        elif index == 1:
            ctx.strategy.close_all(comment="end")
