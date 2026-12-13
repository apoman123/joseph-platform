# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-order-types``.

``strategy_order_types.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class OrderTypesStrategy(joseph_script.Strategy):
    """Exercises stop-limit entries, a partial exit and two OCA groups."""

    ID = "python_order_types_strategy"
    TITLE = "Order types strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "pyramiding": 5,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary targets the fixed parity series (``make_bars`` in
        ``generate.py``): bar 0 enters at market and brackets half of it
        with a profit target; bar 3 places a stop-limit entry; bars 21 and
        22 place two pairs of limit entries, one in a cancel group and one
        in a reduce group, whose limits sit inside the next bars' falling
        range; bar 24 closes everything. The test asserts the partial
        exit, the cancelled and reduced legs and the stop-limit fill.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        close = float(ctx.bar["close"])
        if index == 0:
            ctx.strategy.entry("M", "long", qty=1.0, comment="market-entry")
            ctx.strategy.exit(
                "P",
                "M",
                qty_percent=50.0,
                profit=200.0,
                comment="partial",
            )
        elif index == 3:
            ctx.strategy.entry(
                "SL",
                "long",
                qty=1.0,
                stop=close + 0.3,
                limit=close + 0.8,
                comment="stop-limit",
            )
        elif index == 21:
            ctx.strategy.entry(
                "OC1",
                "long",
                qty=1.0,
                limit=close - 2.0,
                oca_name="oc-a",
                oca_type="cancel",
                comment="oca-one",
            )
            ctx.strategy.entry(
                "OC2",
                "long",
                qty=1.0,
                limit=close - 2.5,
                oca_name="oc-a",
                oca_type="cancel",
                comment="oca-two",
            )
        elif index == 22:
            ctx.strategy.entry(
                "OR1",
                "long",
                qty=0.3,
                limit=close - 0.2,
                oca_name="oc-b",
                oca_type="reduce",
                comment="oca-red-1",
            )
            ctx.strategy.entry(
                "OR2",
                "long",
                qty=0.5,
                limit=close - 0.8,
                oca_name="oc-b",
                oca_type="reduce",
                comment="oca-red-2",
            )
        elif index == 24:
            ctx.strategy.close_all(comment="end")