# SPDX-License-Identifier: AGPL-3.0-only

"""Python twin of the Rust guest ``guest-alert-cross``."""

import joseph_script


class SmaCross(joseph_script.Alert):
    """Alerts when the close crosses its simple moving average."""

    ID = "python_sma_cross_alert"
    TITLE = "SMA cross alert (Python)"
    INPUTS = {
        "length": joseph_script.Input(10, title="Length", minimum=1, maximum=2000),
    }

    def __init__(self):
        """Starts without a previous bar."""
        self.previous = None

    def on_bar(self, ctx):
        """Compares the close with its average and alerts on a cross.

        Args:
            ctx: Script context.
        """
        length = int(ctx.input("length"))
        average = ctx.sma("close", length)
        if average is None:
            return
        close = float(ctx.bar["close"])
        if self.previous is not None:
            previous_close, previous_average = self.previous
            ctx.alertcondition(
                previous_close <= previous_average and close > average,
                "cross_up",
                f"close crossed above SMA({length})",
            )
            ctx.alertcondition(
                previous_close >= previous_average and close < average,
                "cross_down",
                f"close crossed below SMA({length})",
                severity="WARNING",
            )
        self.previous = (close, average)
        ctx.plot("SMA", average)
