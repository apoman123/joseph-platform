# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alpaca credentials, feed choice and authentication headers.

``AlpacaConfig`` carries the API key pair and the
``JOSEPH_ALPACA_FEED`` selection, builds the request headers and
reports the entitlement delay and closing-print support of the
chosen feed; ``Feed`` names the three data feeds.
"""

from __future__ import annotations

import dataclasses
import enum
import os
from collections.abc import Mapping

_DELAY_MS = 900_000
"""Delay of the ``delayed_sip`` feed (15 minutes)."""


class Feed(enum.StrEnum):
    """Alpaca stock data feed (``JOSEPH_ALPACA_FEED``)."""

    IEX = "iex"
    """Real time, IEX trades and quotes only (free)."""
    SIP = "sip"
    """Real-time consolidated tape (paid)."""
    DELAYED_SIP = "delayed_sip"
    """Consolidated tape delayed at least 15 minutes (free)."""


@dataclasses.dataclass(frozen=True)
class AlpacaConfig:
    """Alpaca credentials and feed choice (secrets are redacted).

    Attributes:
        key_id: API key id, ``None`` when not configured.
        secret_key: API secret, ``None`` when not configured.
        feed: Data feed.
        seconds_history_ms: Longest window of seconds bars built on demand
            from historical trades and quotes.
    """

    key_id: str | None = None
    secret_key: str | None = None
    feed: Feed = Feed.IEX
    seconds_history_ms: int = 30 * 60_000

    def __repr__(self) -> str:
        """Returns a representation without the credentials."""
        return (
            f"AlpacaConfig(key_id={'***' if self.key_id else None}, "
            f"secret_key={'***' if self.secret_key else None}, "
            f"feed={self.feed.value!r}, "
            f"seconds_history_ms={self.seconds_history_ms})"
        )

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None) -> AlpacaConfig:
        """Reads ``JOSEPH_ALPACA_*`` variables.

        Args:
            env: Mapping to read (defaults to ``os.environ``).

        Returns:
            Configuration.

        Raises:
            ValueError: For an unknown feed or a non-integer
                ``JOSEPH_ALPACA_SECONDS_HISTORY_MS``.
        """
        source = os.environ if env is None else env
        return cls(
            key_id=source.get("JOSEPH_ALPACA_KEY_ID") or None,
            secret_key=source.get("JOSEPH_ALPACA_SECRET_KEY") or None,
            feed=Feed(source.get("JOSEPH_ALPACA_FEED", "iex").strip().lower()),
            seconds_history_ms=int(
                source.get("JOSEPH_ALPACA_SECONDS_HISTORY_MS", str(30 * 60_000))
            ),
        )

    @property
    def configured(self) -> bool:
        """Whether both credentials are set."""
        return bool(self.key_id and self.secret_key)

    @property
    def rest_feed(self) -> str:
        """The historical ``feed`` parameter (``iex`` or ``sip``)."""
        return "iex" if self.feed is Feed.IEX else "sip"

    @property
    def delay_ms(self) -> int:
        """How far behind real time the entitled data is, in milliseconds."""
        return _DELAY_MS if self.feed is Feed.DELAYED_SIP else 0

    @property
    def closing_prints(self) -> bool:
        """Whether minute bars get the closing prints folded in.

        Only the consolidated feeds carry the listing exchange's closing
        cross; IEX runs none for Nasdaq, NYSE or Cboe listings.
        """
        return self.feed is not Feed.IEX

    def headers(self) -> dict[str, str]:
        """Returns the authentication headers.

        Returns:
            Headers (empty without credentials).
        """
        if not self.configured:
            return {}
        if self.key_id is None or self.secret_key is None:
            raise AssertionError("configured implies both credentials")
        return {
            "APCA-API-KEY-ID": self.key_id,
            "APCA-API-SECRET-KEY": self.secret_key,
        }
