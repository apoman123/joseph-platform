# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-risk-direction``.

``strategy_risk_direction.pine`` is its Pine twin: all three send the
same orders on every bar, so they must get the same fills and the same
Strategy Report.
"""

import joseph_script


class RiskDirectionStrategy(joseph_script.Strategy):
    """Trades under a direction filter and a position-size cap."""

    ID = "python_risk_direction_strategy"
    TITLE = "Risk direction strategy (Python)"
    PROPERTIES = {
        "initial_capital": 10000,
        "pyramiding": 3,
        "commission_type": "percent",
        "commission_value": 0.0,
        "slippage": 0,
    }

    def on_bar(self, ctx):
        """Places the itinerary's orders on the parity series' bars.

        The itinerary shows what the two soft risk rules do: an entry
        against the allowed direction only closes the position (S1 closes
        L1, S2 closes L2) or is ignored while flat (S3), and an entry past
        the position cap fills only up to it (L2 orders 5, fills 2; L3's
        order finds the position already at the cap and fills nothing).

        Args:
            ctx: Script context with the broker emulator.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.risk.allow_entry_in("long")
            ctx.strategy.risk.max_position_size(2.0)
            ctx.strategy.entry("L1", "long", qty=1.0)
        elif index == 1:
            ctx.strategy.entry("S1", "short", qty=1.0)
        elif index == 2:
            ctx.strategy.entry("L2", "long", qty=5.0)
        elif index == 3:
            ctx.strategy.entry("L3", "long", qty=1.0)
        elif index == 4:
            ctx.strategy.entry("S2", "short", qty=1.0)
        elif index == 5:
            ctx.strategy.entry("S3", "short", qty=1.0)