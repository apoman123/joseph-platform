# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Outcomes of an order preview and an intent submission."""

from __future__ import annotations

import dataclasses

from joseph_execution.domain import decimals
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.domain import orders
from joseph_execution.domain import risk
from joseph_execution.oms import preview


@dataclasses.dataclass(frozen=True, slots=True)
class SubmitResult:
    """Outcome of an intent submission.

    Attributes:
        intent: Stored intent.
        decision: Risk decision recorded with the intent.
        orders: Orders of the intent (primary and protective) in their
            current state, oldest first; empty when risk denied it.
        replayed: True when an idempotency key was replayed.
    """

    intent: intents.OrderIntent
    decision: risk.RiskDecision
    orders: tuple[orders.Order, ...]
    replayed: bool

    def to_contract(self) -> dict[str, object]:
        """Serializes to the contract ``SubmitIntentResponse``.

        Returns:
            JSON-compatible dict.
        """
        return {
            "intent": self.intent.to_contract(),
            "risk": self.decision.to_contract(),
            "orders": [o.to_contract() for o in self.orders],
            "replayed": self.replayed,
        }


@dataclasses.dataclass(frozen=True, slots=True)
class PreviewResult:
    """Order preview.

    Attributes:
        allowed: Whether the risk decision is ALLOW.
        normalized: Normalized request the token binds.
        estimates: Cost estimates.
        quote: Quote used, if any.
        decision: Risk decision.
        warnings: Normalization warnings, then the messages of WARN checks.
        token: Preview token.
        expires_at_ms: Token expiry, epoch milliseconds.
        protection: Contract ``ProtectionInfo``: how protective orders
            would be held.
    """

    allowed: bool
    normalized: intents.OrderIntentRequest
    estimates: preview.Estimates
    quote: market.MarketQuote | None
    decision: risk.RiskDecision
    warnings: tuple[str, ...]
    token: str
    expires_at_ms: int
    protection: dict[str, object]

    def to_contract(self) -> dict[str, object]:
        """Serializes to the contract ``OrderPreview``.

        Unknown notional, fee and margin are serialized as ``"0"``.

        Returns:
            JSON-compatible dict.
        """
        est = self.estimates
        zero = decimals.ZERO
        return {
            "allowed": self.allowed,
            "normalized": self.normalized.to_contract(),
            "notional": decimals.fmt(est.notional or zero),
            "estimated_fee": decimals.fmt(est.fee or zero),
            "estimated_slippage_pct": decimals.fmt_optional(est.slippage_pct),
            "margin_required": decimals.fmt(est.margin_required or zero),
            "mark_price": decimals.fmt_optional(
                None if self.quote is None else self.quote.mark
            ),
            "best_bid": decimals.fmt_optional(
                None if self.quote is None else self.quote.best_bid
            ),
            "best_ask": decimals.fmt_optional(
                None if self.quote is None else self.quote.best_ask
            ),
            "risk": self.decision.to_contract(),
            "warnings": list(self.warnings),
            "preview_token": self.token,
            "expires_at_ms": self.expires_at_ms,
            "protection": self.protection,
        }
