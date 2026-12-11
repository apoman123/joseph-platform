# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-orders``.

``strategy_orders.pine`` is its Pine twin: all three send the same orders on
every bar, so they must get the same fills and the same Strategy Report.
"""

import joseph_script


class OrdersStrategy(joseph_script.Strategy):
    """A moving-average cross with a limit entry, a stop entry and brackets."""

    ID = "python_orders_strategy"
    TITLE = "Orders strategy (Python)"
    INPUTS = {
        "fast": joseph_script.Input(5, title="Fast length", minimum=1),
        "slow": joseph_script.Input(20, title="Slow length", minimum=2),
    }
    PROPERTIES = {
        "initial_capital": 10000,
        "default_qty_type": "percent_of_equity",
        "default_qty_value": 20,
        "pyramiding": 2,
        "commission_type": "percent",
        "commission_value": 0.05,
        "slippage": 2,
    }

    def __init__(self):
        """Starts without previous averages."""
        self.previous = None

    def on_bar(self, ctx):
        """Plots both averages and places the bar's orders.

        Args:
            ctx: Script context with the broker emulator.
        """
        fast = ctx.sma("close", int(ctx.input("fast")))
        slow = ctx.sma("close", int(ctx.input("slow")))
        ctx.plot("Fast", fast, color="#26a69a")
        ctx.plot("Slow", slow, color="#ef5350")
        crossed_up = crossed_down = False
        if fast is not None and slow is not None:
            if self.previous is not None:
                previous_fast, previous_slow = self.previous
                crossed_up = previous_fast <= previous_slow and fast > slow
                crossed_down = previous_fast >= previous_slow and fast < slow
            self.previous = (fast, slow)
        bar = ctx.bar
        if crossed_up:
            ctx.strategy.entry(
                "Long",
                "long",
                limit=float(bar["close"]) - 0.5,
                comment="fast above slow",
            )
        if crossed_down:
            ctx.strategy.entry(
                "Short",
                "short",
                stop=float(bar["low"]) - 0.25,
                comment="fast below slow",
            )
        ctx.strategy.exit(
            "XL",
            "Long",
            profit=400.0,
            loss=300.0,
            trail_points=200.0,
            trail_offset=100.0,
        )
        ctx.strategy.exit("XS", "Short", profit=400.0, loss=300.0)
        if ctx.bar_index > 0 and ctx.bar_index % 60 == 0:
            ctx.strategy.close_all(comment="periodic")
