# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-commission-per-contract``.

``strategy_commission_per_contract.pine`` is its Pine twin: all three
send the same orders on every bar, so they must get the same fills and
the same Strategy Report. Its ``strategy_commission_per_order`` sibling
declares ``commission_type = "strategy.commission.cash_per_order"``
instead, charging one fee per fill.
"""

import joseph_script


class CommissionPerContractStrategy(joseph_script.Strategy):
    """Pays account currency per contract on every fill."""

    ID = "python_commission_per_contract_strategy"
    TITLE = "Commission per contract strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "strategy.commission.cash_per_contract",
        "commission_value": 0.5,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary trades two entries of different sizes, each
        closed by its own exit, so the per-contract fee shows up in
        every trade: the 2-contract round trip pays 1.0 on entry and
        1.0 on exit, the 1-contract one 0.5 each way.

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