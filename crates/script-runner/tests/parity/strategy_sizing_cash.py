# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-sizing-cash``.

``strategy_sizing_cash.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report. It is one of three siblings sharing the itinerary and
declaring different ``default_qty_type``: the 500-cash default sizes the entry to five contracts at the fill's price of 100.
"""

import joseph_script


class SizingCashStrategy(joseph_script.Strategy):
    """Sizes orders with a fixed amount of account currency."""

    ID = "python_sizing_cash_strategy"
    TITLE = "Sizing cash strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "default_qty_type": "strategy.cash",
        "default_qty_value": 500.0,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary enters without a quantity, so the cash default sizes it: 500 of account currency at the fill's price, five contracts at 100.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("D", "long")
        elif index == 1:
            ctx.strategy.close_all(comment="end")
