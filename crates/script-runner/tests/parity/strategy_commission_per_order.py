# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-commission-per-order``.

``strategy_commission_per_order.pine`` is its Pine twin: all three send
the same orders on every bar, so they must get the same fills and the
same Strategy Report. It differs from its
``strategy_commission_per_contract`` sibling only in the declared
commission type: one fee per fill instead of one per contract.
"""

import joseph_script


class CommissionPerOrderStrategy(joseph_script.Strategy):
    """Pays one account-currency fee on every fill."""

    ID = "python_commission_per_order_strategy"
    TITLE = "Commission per order strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "strategy.commission.cash_per_order",
        "commission_value": 1.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary is the per-contract sibling's: two entries of
        different sizes, each closed by its own exit. The per-order fee
        ignores the size: every fill pays 1.0, so each round trip pays
        2.0 whatever it traded.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.entry("C1", "long", qty=2.0)
        elif index == 1:
            ctx.strategy.close("C1", comment="close-c1")
        elif index == 2:
            ctx.strategy.entry("C2", "long", qty=1.0)
        elif index == 3:
            ctx.strategy.close("C2", comment="close-c2")