# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the operator-supplied S&P 500 membership file."""

from __future__ import annotations

import decimal
import pathlib

import pytest

from joseph.domain import errors
from joseph.market_data.adapters import licensed_sp500

_HEADER = "Symbol,Name,Exchange,Sector,Industry,Market Cap USD\n"


def _write(tmp_path: pathlib.Path, contents: str | bytes) -> pathlib.Path:
    """Writes a membership file under the test's directory.

    Args:
        tmp_path: Per-test temporary directory.
        contents: File contents; text is encoded as UTF-8.

    Returns:
        The file path.
    """
    path = tmp_path / "members.csv"
    if isinstance(contents, str):
        path.write_text(contents, encoding="utf-8")
    else:
        path.write_bytes(contents)
    return path


def _rows(count: int) -> str:
    """Builds distinct valid constituent rows.

    Args:
        count: Number of rows.

    Returns:
        CSV lines without the header.
    """
    return "".join(
        f"S{index},Issuer {index},nyse,Industrials,,1000\n"
        for index in range(count)
    )


def _member(cap: str, symbol: str = "AAA", name: str = "A") -> str:
    """Builds a file with one NYSE energy constituent.

    Args:
        cap: Market capitalization text.
        symbol: Ticker text.
        name: Issuer name.

    Returns:
        The file contents.
    """
    return f"{_HEADER}{symbol},{name},nyse,Energy,,{cap}\n"


async def test_reads_metadata_without_quotes(tmp_path: pathlib.Path) -> None:
    """Valid rows keep metadata and caps and carry no quote data."""
    path = _write(
        tmp_path,
        f"﻿{_HEADER}"
        "BRK.B,Berkshire Hathaway,nyse,Financials,Insurance,1.5E12\n"
        "AAPL,Apple,nasdaq,Information Technology,,\n",
    )
    rows = await licensed_sp500.LicensedSp500(path).members()
    assert [row.symbol for row in rows] == ["BRK.B", "AAPL"]
    assert rows[0].exchange == "NYSE"
    assert rows[0].industry == "Insurance"
    assert rows[0].market_cap == decimal.Decimal("1.5E12")
    assert rows[1].industry is None
    assert rows[1].market_cap is None
    assert all(row.last is None and row.volume is None for row in rows)


async def test_accepts_the_member_cap(tmp_path: pathlib.Path) -> None:
    """Exactly 550 members are accepted."""
    path = _write(tmp_path, f"{_HEADER}{_rows(550)}")
    assert len(await licensed_sp500.LicensedSp500(path).members()) == 550


@pytest.mark.parametrize(
    "contents",
    [
        pytest.param(f"{_HEADER}{_rows(551)}", id="over-550-members"),
        pytest.param(
            f"{_HEADER}{_rows(1)}S0,Again,nasdaq,Energy,,5\n",
            id="duplicate-symbol",
        ),
        pytest.param(
            "Symbol,Name,Exchange,Sector,Sector\nAAA,A,nyse,Energy,Energy\n",
            id="duplicate-column",
        ),
        pytest.param("Symbol,Name,Exchange\nAAA,A,nyse\n", id="missing-column"),
        pytest.param(_HEADER, id="empty"),
        pytest.param(_member("0"), id="zero-cap"),
        pytest.param(_member("-5"), id="negative-cap"),
        pytest.param(_member("NaN"), id="nan-cap"),
        pytest.param(_member("Infinity"), id="infinite-cap"),
        pytest.param(_member("1E18"), id="huge-cap"),
        pytest.param(_member("$5"), id="text-cap"),
        pytest.param(_member("5", symbol="aaa"), id="bad-symbol"),
        pytest.param(f"{_HEADER}AAA,A,otc,Energy,,5\n", id="bad-exchange"),
        pytest.param(_member("5", name="N" * 161), id="long-name"),
        pytest.param(_member("5", name="\xe9").encode("latin-1"), id="latin-1"),
        pytest.param(f"{_member('5')}{'#' * 1_048_576}", id="over-1-mib"),
    ],
)
async def test_rejects_invalid_files(
    tmp_path: pathlib.Path, contents: str | bytes
) -> None:
    """A file breaking a limit or the schema is unavailable, never partial.

    Args:
        tmp_path: Per-test temporary directory.
        contents: Invalid membership file contents.
    """
    path = _write(tmp_path, contents)
    with pytest.raises(errors.VenueUnavailableError):
        await licensed_sp500.LicensedSp500(path).members()


async def test_missing_file_is_unavailable(tmp_path: pathlib.Path) -> None:
    """An unreadable path maps to the source being unavailable."""
    source = licensed_sp500.LicensedSp500(tmp_path / "absent.csv")
    with pytest.raises(errors.VenueUnavailableError):
        await source.members()
