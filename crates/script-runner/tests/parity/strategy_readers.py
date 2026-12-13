# SPDX-License-Identifier: MIT

"""Python twin of the Rust guest ``guest-strategy-readers``.

``strategy_readers.pine`` is its Pine twin: all three trade the same
moving-average cross and read the same strategy aggregates on every bar,
so they must get the same fills, the same close comments and the same
plot values.
"""

import joseph_script


class ReadersStrategy(joseph_script.Strategy):
    """Trades a moving-average cross and plots the strategy aggregates."""

    ID = "python_readers_strategy"
    TITLE = "Readers strategy (Python)"

    def __init__(self):
        """Starts without previous averages."""
        self.previous = None

    def on_bar(self, ctx):
        """Trades the crosses and plots every aggregate reader.

        Args:
            ctx: Script context with the broker emulator.
        """
        fast = ctx.sma("close", 5)
        slow = ctx.sma("close", 20)
        crossed_up = crossed_down = False
        if fast is not None and slow is not None:
            if self.previous is not None:
                previous_fast, previous_slow = self.previous
                crossed_up = previous_fast <= previous_slow and fast > slow
                crossed_down = previous_fast >= previous_slow and fast < slow
            self.previous = (fast, slow)
        orders = ctx.strategy
        size = orders.position_size
        if crossed_up and size < 0:
            orders.close_all(
                comment=f"{orders.account_currency}|{orders.position_entry_name}"
            )
        elif crossed_up and size == 0:
            orders.entry("Long", "long", 1, comment="cross up")
        if crossed_down and size > 0:
            orders.close_all(
                comment=f"{orders.account_currency}|{orders.position_entry_name}"
            )
        elif crossed_down and size == 0:
            orders.entry("Short", "short", 1, comment="cross down")
        plot_readers(ctx, orders, float(ctx.bar["close"]))


def plot_readers(ctx, orders, close):
    """Plots every strategy aggregate on the current bar.

    Args:
        ctx: Script context.
        orders: The strategy order API.
        close: The current close, for the size and conversion readers.
    """
    ctx.plot("AvgTrade", orders.avg_trade)
    ctx.plot("AvgTradePercent", orders.avg_trade_percent)
    ctx.plot("AvgWinningTrade", orders.avg_winning_trade)
    ctx.plot("AvgWinningTradePercent", orders.avg_winning_trade_percent)
    ctx.plot("AvgLosingTrade", orders.avg_losing_trade)
    ctx.plot("AvgLosingTradePercent", orders.avg_losing_trade_percent)
    ctx.plot("GrossProfit", orders.gross_profit)
    ctx.plot("GrossProfitPercent", orders.gross_profit_percent)
    ctx.plot("GrossLoss", orders.gross_loss)
    ctx.plot("GrossLossPercent", orders.gross_loss_percent)
    ctx.plot("WinTrades", orders.win_trades)
    ctx.plot("LossTrades", orders.loss_trades)
    ctx.plot("EvenTrades", orders.even_trades)
    ctx.plot("MaxRunup", orders.max_runup)
    ctx.plot("MaxRunupPercent", orders.max_runup_percent)
    ctx.plot("MaxDrawdown", orders.max_drawdown)
    ctx.plot("MaxDrawdownPercent", orders.max_drawdown_percent)
    ctx.plot("MarginLiquidationPrice", orders.margin_liquidation_price)
    ctx.plot("MaxContractsHeldAll", orders.max_contracts_held_all)
    ctx.plot("MaxContractsHeldLong", orders.max_contracts_held_long)
    ctx.plot("MaxContractsHeldShort", orders.max_contracts_held_short)
    ctx.plot("DefaultEntryQty", orders.default_entry_qty(close))
    ctx.plot("ConvertToAccount", orders.convert_to_account(100.0))
    ctx.plot("ConvertToSymbol", orders.convert_to_symbol(100.0))
