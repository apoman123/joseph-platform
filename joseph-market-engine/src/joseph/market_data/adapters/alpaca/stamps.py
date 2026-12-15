# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""RFC-3339 timestamp parsing and New York date helpers.

Alpaca stamps every bar, trade and quote with an RFC-3339 text
time and the session calendar is New York time; these helpers
convert between that text and UTC epoch milliseconds.
"""

from __future__ import annotations

import contextlib
import datetime
import re
import zoneinfo

_NY = zoneinfo.ZoneInfo("America/New_York")

_PLAIN_STAMP_LEN = len("2026-11-20T14:30:00Z")


def rfc3339_ms(text: str) -> int:
    """Parses an RFC-3339 timestamp with up to nanosecond precision.

    Args:
        text: E.g. ``2022-01-03T09:00:00.086175744Z``.

    Returns:
        UTC epoch milliseconds (truncated).

    Raises:
        ValueError: For malformed text.
    """
    if len(text) == _PLAIN_STAMP_LEN and text[-1] == "Z" and text[10] == "T":
        # Fast path for bar stamps such as ``2026-11-20T14:30:00Z``.
        with contextlib.suppress(ValueError):
            moment = datetime.datetime.fromisoformat(text)
            if moment.tzinfo is not None:
                return int(moment.timestamp()) * 1000
    match = re.match(
        r"^(\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2})(\.(\d+))?(Z|[+-]\d{2}:\d{2})$",
        text.strip(),
    )
    if match is None:
        raise ValueError(f"not an RFC-3339 timestamp: {text!r}")
    zone = "+00:00" if match.group(4) == "Z" else match.group(4)
    moment = datetime.datetime.fromisoformat(match.group(1) + zone)
    millis = int((match.group(3) or "0")[:3].ljust(3, "0"))
    return int(moment.timestamp()) * 1000 + millis


def rfc3339(ts_ms: int) -> str:
    """Formats epoch milliseconds as RFC-3339 UTC.

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Text such as ``2026-11-20T14:30:00.000Z``.
    """
    moment = datetime.datetime.fromtimestamp(ts_ms / 1000, datetime.UTC)
    return moment.strftime("%Y-%m-%dT%H:%M:%S.") + f"{ts_ms % 1000:03d}Z"


def ny_date(ts_ms: int) -> datetime.date:
    """Returns the New York date of an instant.

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Local date.
    """
    return datetime.datetime.fromtimestamp(ts_ms / 1000, _NY).date()
