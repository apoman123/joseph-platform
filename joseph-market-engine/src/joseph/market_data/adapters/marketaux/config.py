# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Marketaux credentials and the daily request budget from the environment.

``JOSEPH_MARKETAUX_API_KEY`` holds the provider token (free tier: about
100 requests per day at marketaux.com); ``JOSEPH_MARKETAUX_DAILY_BUDGET``
optionally caps the client's live fetches per UTC day below that
(default 90). Secrets are redacted from representations, mirroring
``alpaca.credentials``.
"""

from __future__ import annotations

import dataclasses
import os
from collections.abc import Mapping

DEFAULT_DAILY_BUDGET = 90
"""Live Marketaux requests allowed per UTC day (the free tier allows ~100)."""


@dataclasses.dataclass(frozen=True)
class MarketauxConfig:
    """Marketaux credentials and budget (the token is redacted).

    Attributes:
        api_key: Provider token, ``None`` when not configured.
        daily_budget: Live requests allowed per UTC day.
    """

    api_key: str | None = None
    daily_budget: int = DEFAULT_DAILY_BUDGET

    def __repr__(self) -> str:
        """Returns a representation without the API token."""
        return (
            f"MarketauxConfig(api_key={'***' if self.api_key else None}, "
            f"daily_budget={self.daily_budget})"
        )

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None) -> MarketauxConfig:
        """Reads the ``JOSEPH_MARKETAUX_*`` variables.

        Args:
            env: Mapping to read (defaults to ``os.environ``).

        Returns:
            Configuration with the token set when the variable holds a
            non-empty value.

        Raises:
            ValueError: If ``JOSEPH_MARKETAUX_DAILY_BUDGET`` is not an
                integer.
        """
        source = os.environ if env is None else env
        budget = source.get("JOSEPH_MARKETAUX_DAILY_BUDGET")
        return cls(
            api_key=source.get("JOSEPH_MARKETAUX_API_KEY") or None,
            daily_budget=(
                DEFAULT_DAILY_BUDGET if budget is None else int(budget)
            ),
        )

    @property
    def configured(self) -> bool:
        """Whether the API token is set."""
        return bool(self.api_key)
