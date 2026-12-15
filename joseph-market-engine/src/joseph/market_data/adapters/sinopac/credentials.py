# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shioaji market-data settings: credentials and query budgets."""

from __future__ import annotations

import dataclasses


@dataclasses.dataclass(frozen=True)
class SinopacConfig:
    """Shioaji market-data settings (credentials are redacted).

    Attributes:
        api_key: Shioaji API key, ``None`` when not configured.
        secret_key: Shioaji secret key, ``None`` when not configured.
        max_symbols: Codes streamed at once (two subscriptions each).
        intraday_ticks_calls: ``ticks`` queries spent per day in trading
            hours (Shioaji allows 10).
        intraday_kbars_calls: ``kbars`` queries spent per day in trading
            hours (Shioaji allows 270).
        seconds_history_days: Sessions of tick history (newest first) used
            for seconds bars and trades.
    """

    api_key: str | None = None
    secret_key: str | None = None
    max_symbols: int = 60
    intraday_ticks_calls: int = 8
    intraday_kbars_calls: int = 200
    seconds_history_days: int = 5

    def __repr__(self) -> str:
        """Returns a representation without the credentials."""
        return (
            f"SinopacConfig(api_key={'***' if self.api_key else None}, "
            f"secret_key={'***' if self.secret_key else None}, "
            f"max_symbols={self.max_symbols}, "
            f"intraday_ticks_calls={self.intraday_ticks_calls}, "
            f"intraday_kbars_calls={self.intraday_kbars_calls}, "
            f"seconds_history_days={self.seconds_history_days})"
        )

    @property
    def configured(self) -> bool:
        """Whether both credentials are set."""
        return bool(self.api_key and self.secret_key)
