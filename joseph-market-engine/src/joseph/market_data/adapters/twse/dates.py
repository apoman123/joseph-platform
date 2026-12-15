# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Taipei calendar, ROC date and decimal-string helpers."""

from __future__ import annotations

import datetime
import decimal
import zoneinfo

_TPE = zoneinfo.ZoneInfo("Asia/Taipei")


def roc_date(text: str) -> datetime.date:
    """Parses a Republic of China calendar date.

    Args:
        text: ``1151120`` or ``115/11/20`` (ROC year 115 = 2026).

    Returns:
        Gregorian date.

    Raises:
        ValueError: For malformed text.
    """
    digits = text.strip().replace("/", "")
    if len(digits) < 7 or not digits.isdigit():
        raise ValueError(f"not a ROC date: {text!r}")
    year = int(digits[:-4]) + 1911
    return datetime.date(year, int(digits[-4:-2]), int(digits[-2:]))


def listing_date(text: str) -> datetime.date:
    """Parses a listing date in either form TWSE publishes.

    ``t187ap03_L`` uses Gregorian ``19940905``; ``t187ap47_L`` uses ROC
    ``0920630`` (verified 2026-11-23).

    Args:
        text: Eight-digit Gregorian or seven-digit ROC date.

    Returns:
        Date.

    Raises:
        ValueError: For malformed text.
    """
    digits = text.strip()
    if len(digits) == 8 and digits.isdigit():
        return datetime.date(int(digits[:4]), int(digits[4:6]), int(digits[6:]))
    return roc_date(digits)


def number(text: object) -> decimal.Decimal | None:
    """Parses a TWSE number (comma groups; dashes or empty text are missing).

    Args:
        text: Raw value.

    Returns:
        Decimal, or ``None`` when the value is missing (empty, one to four
        dashes, ``X0.00``) or not a number.
    """
    raw = str(text).replace(",", "").strip()
    if raw in ("", "-", "--", "---", "----", "X0.00"):
        return None
    try:
        return decimal.Decimal(raw)
    except decimal.InvalidOperation:
        return None


def taipei_ms(day: datetime.date) -> int:
    """Returns Taipei midnight of a date.

    Args:
        day: Taipei date.

    Returns:
        UTC epoch milliseconds.
    """
    moment = datetime.datetime.combine(day, datetime.time(0), tzinfo=_TPE)
    return int(moment.timestamp() * 1000)


def taipei_date(ts_ms: int) -> datetime.date:
    """Returns the Taipei date of an instant.

    Args:
        ts_ms: UTC epoch milliseconds.

    Returns:
        Local date.
    """
    return datetime.datetime.fromtimestamp(ts_ms / 1000, _TPE).date()
