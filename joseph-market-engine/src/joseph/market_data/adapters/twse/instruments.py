# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Exchange listings, tick ladders, closures and official reports."""

from __future__ import annotations

import contextlib
import dataclasses
import datetime
import decimal
import html
import logging
from collections.abc import Iterable
from collections.abc import Mapping
from typing import Any

from joseph.domain import decimals
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import sessions
from joseph.domain import timeframes
from joseph.market_data.adapters.twse import dates
from joseph.market_data.domain import session_bars

_LOG = logging.getLogger(__name__)

REST_SOURCE = "twse.rest"

_D1 = timeframes.Timeframe.D1

BOARD_LOT = decimal.Decimal(1000)

_PRICE_LIMIT = decimal.Decimal(10)

_LEVERAGED_LIMIT = decimal.Decimal(20)

_ZERO_TICK = decimal.Decimal("0.01")

STOCK_TICKS: tuple[instruments.TickStep, ...] = tuple(
    instruments.TickStep(decimal.Decimal(p), decimal.Decimal(t))
    for p, t in (
        ("0", "0.01"),
        ("10", "0.05"),
        ("50", "0.1"),
        ("100", "0.5"),
        ("500", "1"),
        ("1000", "5"),
    )
)
"""TWSE stock ticks (營業細則 §62), confirmed by MIS quote ladders."""

ETF_TICKS: tuple[instruments.TickStep, ...] = (
    instruments.TickStep(decimal.Decimal("0"), decimal.Decimal("0.01")),
    instruments.TickStep(decimal.Decimal("50"), decimal.Decimal("0.05")),
)
"""TWSE ETF ticks (below 50 TWD 0.01, from 50 TWD 0.05)."""

_FOREIGN_CURRENCY = frozenset("KMSC")

_TRADING_DAY_MARKERS = ("開始交易", "最後交易")


@dataclasses.dataclass(frozen=True, slots=True)
class ListingMeta:
    """Per-security listing facts used by the adapter.

    Attributes:
        name: Short Chinese name.
        listed: Listing date, when published.
        etf: True for exchange-traded funds.
    """

    name: str
    listed: datetime.date | None
    etf: bool


def _fund_is_foreign(fund: Mapping[str, Any]) -> bool:
    """Checks whether a fund holds foreign constituents (no price limit).

    Args:
        fund: ``t187ap47_L`` row.

    Returns:
        True when the fund reports foreign constituents.
    """
    return str(fund.get("是否包含國外成分股", "")).strip() == "是"


def etf_asset_class(
    code: str, fund: Mapping[str, Any]
) -> instruments.AssetClass:
    """Classifies an ETF as BOND or EQUITY.

    Args:
        code: Security code (``B`` as sixth character marks bond ETFs).
        fund: ``t187ap47_L`` row.

    Returns:
        ``BOND`` for a ``B`` code, a bond fund type (債券) or a bond index
        (債券/公債 without 股), else ``EQUITY``.
    """
    kind = str(fund.get("基金類型", ""))
    index = str(fund.get("標的指數/追蹤指數名稱", ""))
    if len(code) == 6 and code[5] == "B":
        return instruments.AssetClass.BOND
    if "債券" in kind:
        return instruments.AssetClass.BOND
    if ("債券" in index or "公債" in index) and "股" not in index:
        return instruments.AssetClass.BOND
    return instruments.AssetClass.EQUITY


def etf_price_limit(
    code: str, fund: Mapping[str, Any]
) -> decimal.Decimal | None:
    """Returns an ETF's daily price limit in percent.

    Verified with MIS limit prices 2026-11-23: funds with foreign
    constituents (e.g. 00646, 00865B, 00680L, 00635U) are unlimited (MIS
    shows 9999.95), domestic 2x leveraged funds (00631L) move 20 %, other
    domestic funds (0050, 00632R, 00400A) 10 %.

    Args:
        code: Security code.
        fund: ``t187ap47_L`` row.

    Returns:
        Limit, or ``None`` when unlimited.
    """
    if _fund_is_foreign(fund):
        return None
    if code.endswith("L"):
        return _LEVERAGED_LIMIT
    return _PRICE_LIMIT


def _unlimited_codes(
    rows: Iterable[Mapping[str, Any]], today: datetime.date
) -> set[str]:
    """Returns codes in their first five trading days (no price limit).

    Args:
        rows: ``TWT88U`` rows.
        today: Taipei date.

    Returns:
        Codes.
    """
    codes = set()
    for row in rows:
        try:
            fifth = dates.roc_date(str(row.get("5thTradingDate", "")))
        except ValueError:
            continue
        if today <= fifth:
            codes.add(str(row.get("SecurCode", "")).strip())
    return codes


def _halted_codes(
    rows: Iterable[Mapping[str, Any]], today: datetime.date
) -> set[str]:
    """Returns codes whose trading is suspended today.

    Args:
        rows: ``TWTAWU`` rows.
        today: Taipei date.

    Returns:
        Codes.
    """
    codes = set()
    for row in rows:
        try:
            halted = dates.roc_date(str(row.get("TradingHaltDate", "")))
        except ValueError:
            continue
        try:
            resumes = dates.roc_date(str(row.get("TradingResumptionDate", "")))
        except ValueError:
            resumes = None
        if halted <= today and (resumes is None or today < resumes):
            codes.add(str(row.get("Code", "")).strip())
    return codes


def parse_instruments(
    day_all: Iterable[Mapping[str, Any]],
    companies: Iterable[Mapping[str, Any]],
    funds: Iterable[Mapping[str, Any]],
    first_five: Iterable[Mapping[str, Any]],
    halts: Iterable[Mapping[str, Any]],
    *,
    now_ms: int,
) -> tuple[list[instruments.Instrument], dict[str, ListingMeta]]:
    """Builds TWSE stock and ETF instruments.

    Args:
        day_all: ``STOCK_DAY_ALL`` rows (the listed universe).
        companies: ``t187ap03_L`` rows.
        funds: ``t187ap47_L`` rows.
        first_five: ``TWT88U`` rows.
        halts: ``TWTAWU`` rows.
        now_ms: Fetch time.

    Returns:
        Instruments and listing metadata per code.
    """
    today = dates.taipei_date(now_ms)
    by_company = {str(r.get("公司代號", "")).strip(): r for r in companies}
    by_fund = {str(r.get("基金代號", "")).strip(): r for r in funds}
    unlimited = _unlimited_codes(first_five, today)
    halted = _halted_codes(halts, today)
    rows: list[instruments.Instrument] = []
    meta: dict[str, ListingMeta] = {}
    for record in day_all:
        code = str(record.get("Code", "")).strip()
        name = str(record.get("Name", "")).strip()
        company = by_company.get(code)
        fund = by_fund.get(code)
        english = ""
        if company is not None:
            english = str(company.get("英文簡稱") or "")
            market_type = instruments.MarketType.STOCK
            ladder = STOCK_TICKS
            asset = instruments.AssetClass.EQUITY
            limit: decimal.Decimal | None = _PRICE_LIMIT
            listed_text = str(company.get("上市日期", ""))
        elif fund is not None and not (
            len(code) == 6 and code[5] in _FOREIGN_CURRENCY
        ):
            english = str(fund.get("基金英文名稱") or "")
            market_type = instruments.MarketType.ETF
            ladder = ETF_TICKS
            asset = etf_asset_class(code, fund)
            limit = etf_price_limit(code, fund)
            listed_text = str(fund.get("上市日期", ""))
        else:
            continue
        try:
            listed: datetime.date | None = dates.listing_date(listed_text)
        except ValueError:
            listed = None
        if code in unlimited:
            limit = None
        instrument_id = instruments.InstrumentId(
            instruments.Venue.TWSE, market_type, code
        )
        rows.append(
            instruments.Instrument(
                key=instruments.InstrumentKey(
                    instrument_id=instrument_id,
                    canonical_base=code,
                    quote="TWD",
                    settlement="TWD",
                ),
                display_symbol=code,
                tick_size=_ZERO_TICK,
                lot_size=decimals.ONE,
                min_qty=decimals.ONE,
                contract_multiplier=decimals.ONE,
                linear=True,
                status=(
                    instruments.InstrumentStatus.HALTED
                    if code in halted
                    else instruments.InstrumentStatus.TRADING
                ),
                asset_class=asset,
                source=REST_SOURCE,
                as_of_ms=now_ms,
                listing_exchange="TWSE",
                tick_ladder=ladder,
                price_limit_pct=limit,
                board_lot=BOARD_LOT,
                name=html.unescape(english).strip() or None,
                local_name=html.unescape(name) or None,
            )
        )
        meta[code] = ListingMeta(
            name, listed, market_type is instruments.MarketType.ETF
        )
    return rows, meta


def schedule_closures(
    entries: Iterable[tuple[datetime.date, str]], today: datetime.date
) -> set[datetime.date]:
    """Selects future weekday closures from TWSE holiday-schedule entries.

    Args:
        entries: ``(date, name)`` pairs.
        today: Taipei date (earlier dates are covered by the table).

    Returns:
        Weekday dates without a session.
    """
    return {
        day
        for day, name in entries
        if day >= today
        and day.weekday() < 5
        and not any(marker in name for marker in _TRADING_DAY_MARKERS)
    }


def parse_holidays_openapi(
    payload: Iterable[Mapping[str, Any]],
) -> list[tuple[datetime.date, str]]:
    """Parses ``openapi.../holidaySchedule/holidaySchedule``.

    Args:
        payload: Rows ``{Name, Date: "1160101", Weekday, Description}``.

    Returns:
        ``(date, name)`` pairs.
    """
    out = []
    for row in payload:
        with contextlib.suppress(ValueError):
            out.append(
                (
                    dates.roc_date(str(row.get("Date", ""))),
                    str(row.get("Name", "")),
                )
            )
    return out


def parse_holidays_rwd(
    payload: Mapping[str, Any],
) -> list[tuple[datetime.date, str]]:
    """Parses ``www.../rwd/zh/holidaySchedule/holidaySchedule``.

    Args:
        payload: ``{stat, data: [["2026-01-01", name, description], ...]}``.

    Returns:
        ``(date, name)`` pairs (empty when the year is not published).
    """
    out = []
    for row in payload.get("data") or []:
        with contextlib.suppress(ValueError, IndexError, TypeError):
            out.append((datetime.date.fromisoformat(str(row[0])), str(row[1])))
    return out


def parse_stock_day(
    payload: Mapping[str, Any],
    instrument_id: instruments.InstrumentId,
    now_ms: int,
) -> list[market.Candle]:
    """Converts one ``STOCK_DAY`` month to daily candles.

    Args:
        payload: ``{stat: "OK", fields, data: [[date, shares, value, open,
            high, low, close, change, transactions, note], ...]}``.
        instrument_id: Instrument.
        now_ms: Receipt time.

    Returns:
        Ascending candles, final once their session has closed (days
        without a trade or outside XTAI sessions are skipped; empty unless
        ``stat`` is ``OK``).
    """
    if str(payload.get("stat", "")).upper() != "OK":
        return []
    calendar = sessions.XTAI
    out = []
    for row in payload.get("data") or []:
        try:
            day = dates.roc_date(str(row[0]))
        except (ValueError, IndexError):
            continue
        prices = [dates.number(row[i]) for i in (3, 4, 5, 6)]
        volume = dates.number(row[1])
        if any(p is None for p in prices) or volume is None:
            continue
        session = calendar.session(day)
        if session is None:
            _LOG.debug("twse %s: %s is not an XTAI session", instrument_id, day)
            continue
        open_, high, low, close = (p for p in prices if p is not None)
        count = dates.number(row[8])
        out.append(
            session_bars.candle(
                instrument_id=instrument_id,
                timeframe=_D1,
                start_ms=session.open_ms,
                open_=open_,
                high=high,
                low=low,
                close=close,
                base_volume=volume,
                now_ms=now_ms,
                source=REST_SOURCE,
                is_final=session.close_ms <= now_ms,
                quote_turnover=dates.number(row[2]),
                trade_count=None if count is None else int(count),
            )
        )
    return out
