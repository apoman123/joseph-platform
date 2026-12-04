# SPDX-License-Identifier: AGPL-3.0-only

"""Python twin of the Rust guest ``guest-strategy-cross``."""

import joseph_script


class SmaCrossStrategy(joseph_script.Strategy):
    """Long while the fast simple average is above the slow one, with a stop."""

    ID = "python_sma_cross_strategy"
    TITLE = "SMA cross strategy (Python)"
    INPUTS = {
        "fast": joseph_script.Input(5, title="Fast length", minimum=1, maximum=500),
        "slow": joseph_script.Input(20, title="Slow length", minimum=2, maximum=2000),
        "quantity": joseph_script.Input(1.0, title="Quantity", minimum=0.0001),
        "stop_pct": joseph_script.Input(2.0, title="Stop %", minimum=0.1, maximum=50),
    }

    def __init__(self):
        """Starts without previous averages."""
        self.previous = None

    def on_bar(self, ctx):
        """Plots both averages and queues an entry, stop exit or cross exit.

        Args:
            ctx: Script context with the simulated account.
        """
        fast_length = int(ctx.input("fast"))
        slow_length = int(ctx.input("slow"))
        quantity = float(ctx.input("quantity"))
        stop_pct = float(ctx.input("stop_pct"))
        fast = ctx.sma("close", fast_length)
        slow = ctx.sma("close", slow_length)
        ctx.plot("Fast", fast, color="#26a69a")
        ctx.plot("Slow", slow, color="#ef5350")
        if fast is None or slow is None:
            return
        bar = ctx.bar
        stopped = (
            ctx.position_stop is not None
            and float(bar["low"]) <= ctx.position_stop
        )
        if ctx.position_size > 0 and stopped:
            ctx.close("stop")
        elif self.previous is not None:
            previous_fast, previous_slow = self.previous
            if (
                previous_fast <= previous_slow
                and fast > slow
                and ctx.position_size <= 0
            ):
                ctx.entry(
                    "long",
                    quantity,
                    stop=float(bar["close"]) * (1 - stop_pct / 100),
                    comment="fast above slow",
                )
            elif (
                previous_fast >= previous_slow
                and fast < slow
                and ctx.position_size > 0
            ):
                ctx.close("fast below slow")
        self.previous = (fast, slow)
