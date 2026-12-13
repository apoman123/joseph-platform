# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-risk-drawdown``.

``strategy_risk_drawdown.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class RiskDrawdownStrategy(joseph_script.Strategy):
    """Trades until the drawdown rule stops it for good."""

    ID = "python_risk_drawdown_strategy"
    TITLE = "Risk drawdown strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Sets the drawdown rule, then places the itinerary's entries.

        The itinerary shows what ``max_drawdown`` does on daily bars
        (where every bar is a session): the crash bar takes equity far
        below the running peak, which closes the position with a "Risk
        management" fill and stops trading for good — the entry placed
        on the last bar never fills and is dropped.

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.risk.max_drawdown(40.0)
            ctx.strategy.entry("L1", "long", qty=10.0)
        elif index == 3:
            ctx.strategy.entry("L2", "long", qty=10.0)