# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-session``."""

import joseph_script


class SessionStrategy(joseph_script.Strategy):
    """Trades two entries around a session boundary under a fill cap."""

    ID = "python_session_strategy"
    TITLE = "Intraday session risk strategy (Python)"

    def on_bar(self, ctx):
        """Enters, closes, enters again and closes under the fill cap.

        The cap resets on the instrument exchange's local day, so the
        second entry fills once the exchange's day has turned, even
        while UTC still sees the first day.

        Args:
            ctx: Script context with the simulated account.
        """
        index = ctx.bar_index
        if index == 0:
            ctx.strategy.risk.max_intraday_filled_orders(2)
            ctx.entry("long", 1.0)
        elif index == 1:
            ctx.close("done")
        elif index == 2:
            ctx.entry("long", 1.0)
        elif index == 3:
            ctx.close("done")
