# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Configuration of the order management service."""

from __future__ import annotations

import dataclasses
import decimal

from joseph_execution.domain import risk
from joseph_execution.oms import preview


@dataclasses.dataclass(frozen=True, slots=True)
class OmsSettings:
    """OMS configuration.

    Attributes:
        live_trading_enabled: Global LIVE gate (default False); passed to
            the risk checks.
        emergency_halt: Platform halt (blocks all new exposure).
        fees: Fee assumptions of the cost estimates.
        submit_timeout_s: Timeout of each venue submit, cancel and order
            query, in seconds.
        max_resubmits: Resubmissions allowed after the venue confirms an
            order absent.
        retry_backoff_ms: Base delay of reconciliation retries, in
            milliseconds; it doubles per attempt up to 64 times the base.
        max_reconcile_attempts: Failed venue queries before an order is
            flagged for manual intervention.
        inline_dispatch: Send right after commit (else only the outbox
            worker sends).
        queue_closed_market_orders: Let DAY market orders for securities
            queue for the next open while the exchange is closed (where
            the broker allows it); otherwise they are rejected.
        twd_limit_factor: Multiplier of USD-sized money risk limits for
            TWD accounts (``JOSEPH_TWD_LIMIT_FACTOR``).
    """

    live_trading_enabled: bool = False
    emergency_halt: bool = False
    fees: preview.FeeSchedule = dataclasses.field(
        default_factory=preview.FeeSchedule
    )
    submit_timeout_s: float = 5.0
    max_resubmits: int = 2
    retry_backoff_ms: int = 1_000
    max_reconcile_attempts: int = 8
    inline_dispatch: bool = True
    queue_closed_market_orders: bool = False
    twd_limit_factor: decimal.Decimal = risk.DEFAULT_TWD_LIMIT_FACTOR
