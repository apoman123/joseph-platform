# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-sizing-fixed``.

``strategy_sizing_fixed.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report. It is one of three siblings sharing the itinerary and
declaring different ``default_qty_type``: the 2-contract fixed default sizes the entry, so one round trip of two contracts trades exactly two contracts.
"""

import joseph_script


class SizingFixedStrategy(joseph_script.Strategy):
    """Sizes orders with a fixed number of contracts."""

    ID = "python_sizing_fixed_strategy"
    TITLE = "Sizing fixed strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "default_qty_type": "strategy.fixed",
        "default_qty_value": 2.0,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary enters without a quantity, so the fixed default sizes it: two contracts at the fill's price.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("D", "long")
        elif index == 1:
            ctx.strategy.close_all(comment="end")
