# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-order-alerts``.

``strategy_order_alerts.pine`` is its Pine twin: all three place the same
orders with the same alert arguments on the same bars, so they must get
the same fills and the same order-fill alerts. The template leaves out
``{{ticker}}``: the legs run on instruments whose tickers differ.
"""

import joseph_script


class OrderAlertsStrategy(joseph_script.Strategy):
    """Places orders whose fills raise templated alerts."""

    ID = "python_order_alerts_strategy"
    TITLE = "Order alerts strategy (Python)"
    PROPERTIES = {"pyramiding": 2}
    ALERT_MESSAGE = (
        "{{strategy.order.action}} {{strategy.order.contracts}} "
        "{{strategy.order.id}} msg={{strategy.order.alert_message}} "
        "pos={{strategy.position_size}} "
        "{{strategy.prev_market_position}}>{{strategy.market_position}} "
        "size={{strategy.market_position_size}} "
        "was={{strategy.prev_market_position_size}} "
        "@ {{strategy.order.price}} c={{strategy.order.comment}}"
    )

    def on_bar(self, ctx):
        """Places the alert-bearing orders on the first bars.

        Args:
            ctx: Script context with the broker emulator.
        """
        orders = ctx.strategy
        if ctx.bar_index == 0:
            orders.entry("L", "long", 2, alert_message="go long")
        elif ctx.bar_index == 1:
            orders.entry(
                "S", "short", 1, alert_message="go short", comment="rev"
            )
        elif ctx.bar_index == 2:
            orders.close_all(alert_message="flat")
        elif ctx.bar_index == 3:
            orders.entry(
                "Q", "long", 1, disable_alert=True, alert_message="quiet"
            )
        elif ctx.bar_index == 4:
            orders.entry("W", "long", 1, when=False)
        elif ctx.bar_index == 5:
            orders.entry("E", "long", 1, alert_message="in")
        elif ctx.bar_index == 8:
            orders.exit(
                "X",
                "E",
                profit=100,
                loss=100,
                alert_message="out",
                alert_profit="won",
                alert_loss="lost",
                alert_trailing="trailed",
            )
