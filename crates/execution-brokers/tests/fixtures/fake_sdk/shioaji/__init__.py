# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""A fake ``shioaji`` package for the sidecar end-to-end test (no network).

Placed first on ``PYTHONPATH``, it shadows the real SDK. It wraps
``joseph_execution.testing.fake_shioaji``; orders fill completely at their
limit price right after they are acknowledged, so a test sees the order
and deal callbacks cross the real sidecar.
"""

from __future__ import annotations

from typing import Any

from joseph_execution.testing import fake_shioaji

__version__ = "0.0.0-fake"

StockOrder = fake_shioaji.FakeStockOrder


class Unit:
    """``sj.Unit``.

    Attributes:
        Share: Share unit.
    """

    Share = "Share"


class Shioaji(fake_shioaji.FakeShioaji):
    """``sj.Shioaji`` whose orders fill at once."""

    def __init__(self, simulation: bool = True) -> None:
        """Initializes the client.

        Args:
            simulation: Simulation mode.
        """
        super().__init__()
        self.simulation = simulation

    def place_order(self, contract: Any, order: Any, timeout: int = 0) -> Any:
        """Places an order and fills it at its price.

        Args:
            contract: Contract.
            order: Order.
            timeout: Milliseconds.

        Returns:
            Trade.
        """
        trade = super().place_order(contract, order, timeout)
        self.deal(trade, trade.order.quantity, trade.order.price, "9001")
        return trade
