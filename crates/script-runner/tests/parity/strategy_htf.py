# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-htf``.

``strategy_htf.pine`` is its Pine twin: all three read the same closed 4h
bars, so they must get the same fills and the same Strategy Report.
"""

import joseph_script


class HtfFilterStrategy(joseph_script.Strategy):
    """Long while the last closed 4h bar is bullish, flat when bearish."""

    ID = "python_htf_filter_strategy"
    TITLE = "HTF filter strategy (Python)"
    REQUESTS = {"htf": joseph_script.Request(tf="4h")}

    def on_bar(self, ctx):
        """Enters one unit long on a bullish 4h bar and flattens otherwise.

        Args:
            ctx: Script context with the broker emulator.
        """
        closes = ctx.request("htf", "close")
        opens = ctx.request("htf", "open")
        if not closes or not opens:
            return
        if closes[-1] > opens[-1]:
            if ctx.position_size <= 0:
                ctx.strategy.entry("Long", "long", 1.0, comment="htf up")
        elif ctx.position_size > 0:
            ctx.strategy.close_all(comment="htf down")