# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Reads an operator-supplied S&P 500 membership and classification file."""

from __future__ import annotations

import asyncio
import csv
import decimal
import io
import pathlib
import re

from joseph.domain import errors
from joseph.market_data.adapters import us_equities

_MAX_BYTES = 1_048_576
_MAX_MEMBERS = 550
_SYMBOL = re.compile(r"[A-Z0-9]{1,8}(?:\.[A-Z0-9]{1,3})?")
_FIELDS = {"Symbol", "Name", "Exchange", "Sector"}


class LicensedSp500:
    """Loads point-in-time constituent metadata from a configured CSV."""

    def __init__(self, path: pathlib.Path) -> None:
        """Stores the file path for each scheduled refresh.

        Args:
            path: Operator-configured path to a UTF-8 constituent CSV.
        """
        self._path = path

    async def members(self) -> list[us_equities.ScreenerRow]:
        """Loads the current membership within the file size limit.

        Returns:
            Validated unique constituents with no imported quote data.

        Raises:
            errors.VenueUnavailableError: If the file cannot be read or
                violates the expected schema or size limit.
        """
        return await asyncio.to_thread(self._read)

    def _read(self) -> list[us_equities.ScreenerRow]:
        """Reads and parses the bounded file on a worker thread.

        Returns:
            Metadata rows for the configured constituents.

        Raises:
            errors.VenueUnavailableError: If the file is unavailable,
                exceeds one MiB, or does not match the CSV schema.
        """
        try:
            with self._path.open("rb") as source:
                return _parse(source.read(_MAX_BYTES + 1))
        except (
            OSError,
            ValueError,
            csv.Error,
            decimal.InvalidOperation,
        ) as err:
            raise errors.VenueUnavailableError(
                "licensed S&P 500 membership file is unavailable or invalid"
            ) from err


def _parse(data: bytes) -> list[us_equities.ScreenerRow]:
    """Parses a constituent CSV read up to one byte past the size limit.

    Args:
        data: File prefix of at most ``_MAX_BYTES + 1`` bytes.

    Returns:
        Unique constituents in file order.

    Raises:
        ValueError: If the file exceeds the size limit, is not UTF-8, lacks
            or repeats a column, repeats a symbol, lists no members or more
            than ``_MAX_MEMBERS``, or has an invalid member.
        csv.Error: If the CSV is malformed.
        decimal.InvalidOperation: If a capitalization is not decimal text.
    """
    if len(data) > _MAX_BYTES:
        raise ValueError("file exceeds size limit")
    reader = csv.DictReader(
        io.StringIO(data.decode("utf-8-sig"), newline=""),
        strict=True,
    )
    if reader.fieldnames is None or not _FIELDS.issubset(reader.fieldnames):
        raise ValueError("required membership columns are missing")
    if len(set(reader.fieldnames)) != len(reader.fieldnames):
        raise ValueError("duplicate membership columns")
    rows: dict[str, us_equities.ScreenerRow] = {}
    for record in reader:
        row = _member(record)
        if row.symbol in rows or len(rows) >= _MAX_MEMBERS:
            raise ValueError("duplicate symbols or too many members")
        rows[row.symbol] = row
    if not rows:
        raise ValueError("empty membership")
    return list(rows.values())


def _member(record: dict[str, str | None]) -> us_equities.ScreenerRow:
    """Normalizes a constituent row without accepting quote or return fields.

    Args:
        record: CSV row with symbol, name, exchange, sector and optional
            industry and positive USD market capitalization.

    Returns:
        A metadata-only US equity row.

    Raises:
        ValueError: If the symbol, exchange, name, sector, or cap is invalid.
        decimal.InvalidOperation: If capitalization is not decimal text.
    """
    symbol = (record.get("Symbol") or "").strip()
    name = (record.get("Name") or "").strip()
    exchange = us_equities.EXCHANGES.get(
        (record.get("Exchange") or "").strip().lower()
    )
    sector = (record.get("Sector") or "").strip()
    industry = (record.get("Industry") or "").strip()
    cap_text = (record.get("Market Cap USD") or "").strip()
    cap = decimal.Decimal(cap_text) if cap_text else None
    if (
        not _SYMBOL.fullmatch(symbol)
        or not name
        or exchange is None
        or not sector
        or max(len(name), len(sector), len(industry)) > 160
        or (cap is not None and (not cap.is_finite() or not 0 < cap < 10**18))
    ):
        raise ValueError("invalid S&P 500 member")
    return us_equities.ScreenerRow(
        symbol=symbol,
        name=name,
        exchange=exchange,
        sector=sector,
        industry=industry or None,
        last=None,
        change_pct=None,
        volume=None,
        market_cap=cap,
    )
