# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-calc-on-fills``.

``strategy_calc_on_fills.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report. It declares ``calc_on_order_fills = true``: the script
recalculates on every fill group, so the follow-up entry it places once
F1 has filled still sees the same bar.
"""

import joseph_script


class CalcOnFillsStrategy(joseph_script.Strategy):
    """Adds a follow-up entry after its first fill on the same bar."""

    ID = "python_calc_on_fills_strategy"
    TITLE = "Calc on order fills strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "pyramiding": 2,
        "calc_on_order_fills": True,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary buys one contract on bar 0 and, once it has
        filled (bar 1's open), adds a second contract on the same bar:
        with ``calc_on_order_fills`` the script recalculates after the
        fill and sees its position, so the follow-up still places on
        bar 1. ``close_all`` ends the run flat.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("F1", "long", qty=1.0)
        elif index == 1 and ctx.position_size > 0:
            ctx.strategy.entry("F2", "long", qty=1.0)
        elif index == 3:
            ctx.strategy.close_all(comment="end")