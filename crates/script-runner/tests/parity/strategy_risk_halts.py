# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-risk-halts``.

``strategy_risk_halts.pine`` is its Pine twin: all three send the same
orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class RiskHaltsStrategy(joseph_script.Strategy):
    """Trades until the halting risk rules stop it."""

    ID = "python_risk_halts_strategy"
    TITLE = "Risk halts strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Sets the halting rules, then places the itinerary's entries.

        The itinerary shows what the halting rules do on daily bars
        (where every bar is a session): the first session's losing bar
        trips ``max_intraday_loss``, which closes the position and stops
        trading for that session only; the second losing bar trips it
        again; and two losing sessions in a row then trip
        ``max_cons_loss_days``, which stops trading for good — the entry
        placed on the last bar never fills.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.risk.max_intraday_loss(50.0)
            ctx.strategy.risk.max_cons_loss_days(2)
            ctx.strategy.entry("L1", "long", qty=10.0)
        elif index == 2:
            ctx.strategy.entry("L2", "long", qty=10.0)
        elif index == 4:
            ctx.strategy.entry("L3", "long", qty=10.0)