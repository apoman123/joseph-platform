# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alpaca option chains and unusual-activity screens for US underlyings.

Ports TradingMCP's ``options_service`` use cases onto Alpaca. The chain
endpoint (``/v1beta1/options/snapshots/{underlying}``) serves the latest
trade, quote, daily bar, implied volatility and greeks of every contract
of an underlying; the Trading API's contract master list
(``/v2/options/contracts``) adds the open interest and the expiration
dates. The free plan serves both through the ``indicative`` options feed
(verified against the live API on 2026-12-16: ``opra`` answers HTTP 403
until an OPRA agreement is signed).

``option_chain`` returns one expiry's calls and puts in the shape
TradingMCP's ``get_options_chain`` published; ``unusual_options_activity``
ranks contracts by today's volume over standing open interest like
``get_unusual_options_activity``. Unlike the Yahoo original, contracts
whose open interest Alpaca does not publish are left out of the ranking
(a ratio against an unknown OI is noise, not zero) but still count
towards the aggregate volumes. The in-the-money flag is computed from
the underlying's last price because Alpaca publishes none.

The underlying price and its previous close come from the stock
snapshots endpoint on the configured feed; failures raise domain errors
instead of the error dicts TradingMCP returned.
"""

from __future__ import annotations

import contextlib
import datetime
import decimal
import re
from collections.abc import Mapping
from typing import Any

from joseph.domain import errors
from joseph.market_data.adapters import base
from joseph.market_data.adapters import http
from joseph.market_data.adapters.alpaca import credentials
from joseph.market_data.adapters.alpaca import rest
from joseph.market_data.adapters.alpaca import stamps

CHAIN_PATH = "/v1beta1/options/snapshots/{underlying}"
"""Option chain snapshots of one underlying (Market Data API)."""

CONTRACTS_PATH = "/v2/options/contracts"
"""Contract master list with open interest (Trading API)."""

TRADING_URL = "https://paper-api.alpaca.markets"
"""Trading API host serving the contract master list.

The live host ``api.alpaca.markets`` rejected the verified keys with
HTTP 401 (no live-trading authorisation) on 2026-12-16 while the paper
host serves the same public contract catalogue.
"""

OPTION_FEED = "indicative"
"""Free options feed (``opra`` needs a signed OPRA agreement)."""

_SOURCE = "alpaca"
"""Provenance label of the responses."""

_CHAIN_PAGE_LIMIT = 1000
"""Snapshots per chain page (the endpoint maximum)."""

_CONTRACTS_PAGE_LIMIT = 10_000
"""Contracts per master-list page."""

_MAX_PAGES = 20
"""Pages per paged read (matches ``constants.MAX_PAGES``)."""

_EXPIRY_HORIZON_DAYS = 400
"""Days ahead the contract master list is read for."""

_SYMBOL_PATTERN = re.compile(r"^([A-Z]{1,6})(\d{6})([CP])(\d{8})$")


def parse_contract_symbol(
    symbol: str,
) -> tuple[datetime.date, str, decimal.Decimal] | None:
    """Parses an OCC option symbol into expiry, side and strike.

    Args:
        symbol: E.g. ``SPY261216C00600000``.

    Returns:
        ``(expiry, "call" or "put", strike)``, or ``None`` when the text
        is not an OCC option symbol.
    """
    match = _SYMBOL_PATTERN.match(symbol.strip().upper())
    if match is None:
        return None
    digits = match.group(2)
    try:
        expiry = datetime.date(
            2000 + int(digits[0:2]), int(digits[2:4]), int(digits[4:6])
        )
    except ValueError:
        return None
    side = "call" if match.group(3) == "C" else "put"
    return expiry, side, decimal.Decimal(int(match.group(4))) / 1000


def _round(value: decimal.Decimal | None, places: int) -> float | None:
    """Rounds a value to ``places`` decimals for the JSON response.

    Args:
        value: Value, possibly ``None``.
        places: Decimal places kept.

    Returns:
        Rounded float, or ``None`` for a missing value.
    """
    return None if value is None else float(round(value, places))


def _quote_price(value: object) -> decimal.Decimal | None:
    """Parses a quote price, treating the feed's zero as absent.

    Args:
        value: Raw ``bp`` or ``ap`` value.

    Returns:
        Positive price, or ``None`` for a missing or zero quote.
    """
    parsed = base.opt_dec(value)
    return parsed if parsed is not None and parsed > 0 else None


def _change_pct(
    price: decimal.Decimal | None, reference: decimal.Decimal | None
) -> float | None:
    """Percentage change from ``reference`` to ``price``.

    Args:
        price: Newer price.
        reference: Reference close.

    Returns:
        Percentage rounded to two decimals, or ``None`` without both
        prices or with a zero reference.
    """
    if price is None or reference is None or reference == 0:
        return None
    return float(round((price - reference) / reference * 100, 2))


def _strike_key(row: Mapping[str, Any]) -> tuple[int, decimal.Decimal]:
    """The sort key ordering contract rows by strike, strikeless last.

    Args:
        row: Contract dict carrying a ``strike``.

    Returns:
        ``(0, strike)`` for a priced contract, ``(1, 0)`` otherwise.
    """
    strike = row.get("strike")
    if strike is None:
        return 1, decimal.Decimal(0)
    return 0, decimal.Decimal(str(strike))


async def _chain_snapshots(
    source: rest.AlpacaSource,
    underlying: str,
    params: Mapping[str, Any],
    feed: str,
) -> dict[str, Mapping[str, Any]]:
    """Pages the chain endpoint into one mapping keyed by contract.

    Args:
        source: Shared Alpaca state (authenticated data client).
        underlying: Underlying symbol.
        params: Extra filters (``expiration_date`` and friends).
        feed: Options feed (``indicative`` or ``opra``).

    Returns:
        Snapshots per contract symbol, capped at ``_MAX_PAGES`` pages.
    """
    out: dict[str, Mapping[str, Any]] = {}
    token: str | None = None
    for _ in range(_MAX_PAGES):
        query: dict[str, Any] = {
            "feed": feed,
            "limit": _CHAIN_PAGE_LIMIT,
            **params,
        }
        if token:
            query["page_token"] = token
        payload = await source.get(
            CHAIN_PATH.format(underlying=underlying), query
        )
        snapshots = payload.get("snapshots") or {}
        if isinstance(snapshots, Mapping):
            out.update(snapshots)
        token = payload.get("next_page_token")
        if not token:
            break
    return out


async def _contract_rows(
    source: rest.AlpacaSource,
    contracts: http.VenueHttp,
    underlying: str,
    day: datetime.date,
) -> tuple[dict[str, Mapping[str, Any]], list[str]]:
    """Reads the active contracts of an underlying from the master list.

    Args:
        source: Shared Alpaca state (credentials).
        contracts: Trading API client for ``TRADING_URL``.
        underlying: Underlying symbol.
        day: First expiration included (today, New York).

    Returns:
        Contract rows keyed by symbol and the sorted distinct expiration
        dates, both reaching ``_EXPIRY_HORIZON_DAYS`` past ``day``.

    Raises:
        errors.VenueUnavailableError: On HTTP 401/403 (key or plan hint).
    """
    rows: dict[str, Mapping[str, Any]] = {}
    expiries: set[str] = set()
    horizon = day + datetime.timedelta(days=_EXPIRY_HORIZON_DAYS)
    token: str | None = None
    for _ in range(_MAX_PAGES):
        query: dict[str, Any] = {
            "underlying_symbols": underlying,
            "status": "active",
            "expiration_date_gte": day.isoformat(),
            "expiration_date_lte": horizon.isoformat(),
            "limit": _CONTRACTS_PAGE_LIMIT,
        }
        if token:
            query["page_token"] = token
        try:
            payload = await contracts.get(
                CONTRACTS_PATH, query, headers=source.config.headers()
            )
        except http.HttpStatusError as err:
            if err.status_code in (401, 403):
                raise errors.VenueUnavailableError(
                    f"alpaca rejected {CONTRACTS_PATH} with HTTP "
                    f"{err.status_code}: check the Alpaca keys and that "
                    "the account may read option contracts",
                    retryable=False,
                ) from err
            raise
        for row in payload.get("option_contracts") or []:
            if not isinstance(row, Mapping):
                continue
            symbol = str(row.get("symbol") or "")
            if symbol:
                rows[symbol] = row
            expiry = row.get("expiration_date")
            if expiry:
                expiries.add(str(expiry))
        token = payload.get("next_page_token")
        if not token:
            break
    return rows, sorted(expiries)


async def _underlying_prices(
    source: rest.AlpacaSource, symbol: str
) -> tuple[decimal.Decimal | None, decimal.Decimal | None]:
    """Reads the underlying's last price and previous daily close.

    Args:
        source: Shared Alpaca state.
        symbol: Underlying symbol.

    Returns:
        ``(last price, previous close)``, either ``None`` when the
        snapshot lacks it.
    """
    config = source.config
    feed = (
        credentials.Feed.DELAYED_SIP.value
        if config.feed is credentials.Feed.DELAYED_SIP
        else config.rest_feed
    )
    payload = await source.get(
        "/v2/stocks/snapshots", {"symbols": symbol, "feed": feed}
    )
    body = payload
    if isinstance(body, Mapping) and "snapshots" in body:
        body = body["snapshots"]
    row = body.get(symbol) if isinstance(body, Mapping) else None
    row = row if isinstance(row, Mapping) else {}
    last = base.opt_dec((row.get("latestTrade") or {}).get("p"))
    previous = base.opt_dec((row.get("prevDailyBar") or {}).get("c"))
    return last, previous


def _contract_row(
    symbol: str,
    snapshot: Mapping[str, Any],
    master: Mapping[str, Any] | None,
    spot: decimal.Decimal | None,
) -> dict[str, Any]:
    """Flattens one chain snapshot into the public contract shape.

    Args:
        symbol: OCC contract symbol (the snapshot key).
        snapshot: Chain snapshot carrying ``latestTrade``,
            ``latestQuote``, ``dailyBar`` and ``impliedVolatility``.
        master: Master-list row supplying the open interest, or ``None``.
        spot: Underlying price for the in-the-money flag.

    Returns:
        TradingMCP-shaped contract dict; callers sort by strike.
    """
    parsed = parse_contract_symbol(symbol)
    if parsed is not None:
        expiry: datetime.date | None = parsed[0]
        side = parsed[1]
        strike: decimal.Decimal | None = parsed[2]
    else:
        row = master or {}
        raw_expiry = str(row.get("expiration_date") or "")
        expiry = None
        if raw_expiry:
            with contextlib.suppress(ValueError):
                expiry = datetime.date.fromisoformat(raw_expiry)
        side = str(row.get("type") or "")
        strike = base.opt_dec(row.get("strike_price"))
    trade = snapshot.get("latestTrade") or {}
    quote = snapshot.get("latestQuote") or {}
    daily = snapshot.get("dailyBar") or {}
    open_interest = base.opt_dec((master or {}).get("open_interest"))
    in_the_money: bool | None = None
    if spot is not None and strike is not None and spot != 0:
        if side == "call":
            in_the_money = strike < spot
        elif side == "put":
            in_the_money = strike > spot
    return {
        "contract_symbol": symbol,
        "side": side,
        "strike": _round(strike, 2),
        "last_price": _round(base.opt_dec(trade.get("p")), 2),
        "bid": _round(_quote_price(quote.get("bp")), 2),
        "ask": _round(_quote_price(quote.get("ap")), 2),
        "volume": int(base.opt_dec(daily.get("v")) or 0),
        "open_interest": None if open_interest is None else int(open_interest),
        "implied_volatility": _round(
            base.opt_dec(snapshot.get("impliedVolatility")), 4
        ),
        "in_the_money": in_the_money,
        "expiration": expiry.isoformat() if expiry else None,
    }


async def option_chain(
    source: rest.AlpacaSource,
    contracts: http.VenueHttp,
    symbol: str,
    expiry: str | None = None,
    *,
    feed: str = OPTION_FEED,
) -> dict[str, Any]:
    """Returns one expiry's calls and puts of an underlying.

    Port of TradingMCP's ``get_options_chain``: without ``expiry`` the
    nearest expiration is used, and ``available_expiries`` lists every
    expiration the contract master list publishes for the underlying.

    Args:
        source: Shared Alpaca state (data client and credentials).
        contracts: Trading API client for the contract master list.
        symbol: Underlying symbol (e.g. ``SPY``).
        expiry: Requested expiration ``YYYY-MM-DD``; nearest when ``None``.
        feed: Options feed (``indicative`` when omitted).

    Returns:
        Chain dict with ``symbol``, ``underlying_price``,
        ``underlying_change_pct``, ``requested_expiry``,
        ``available_expiries``, ``call_count``, ``put_count``, ``calls``
        and ``puts``; a ``note`` explains empty contract lists.

    Raises:
        errors.NotFoundError: For an underlying or expiry without
            contracts.
        errors.VenueUnavailableError: When Alpaca rejects or fails.
    """
    underlying = symbol.strip().upper()
    today = stamps.ny_date(source.clock.now_ms())
    master, expiries = await _contract_rows(
        source, contracts, underlying, today
    )
    if not expiries:
        raise errors.NotFoundError(
            f"no active option contracts for {underlying}"
        )
    if expiry is None:
        requested = expiries[0]
    else:
        requested = expiry.strip()
        if requested not in expiries:
            raise errors.NotFoundError(
                f"expiry {requested} not available for {underlying}; "
                f"the nearest is {expiries[0]}"
            )
    price, previous = await _underlying_prices(source, underlying)
    snapshots = await _chain_snapshots(
        source, underlying, {"expiration_date": requested}, feed
    )
    calls: list[dict[str, Any]] = []
    puts: list[dict[str, Any]] = []
    for contract, snapshot in snapshots.items():
        row = _contract_row(contract, snapshot, master.get(contract), price)
        (calls if row["side"] == "call" else puts).append(row)
    calls.sort(key=_strike_key)
    puts.sort(key=_strike_key)
    result: dict[str, Any] = {
        "symbol": underlying,
        "underlying_price": _round(price, 2),
        "underlying_change_pct": _change_pct(price, previous),
        "requested_expiry": requested,
        "available_expiries": expiries,
        "call_count": len(calls),
        "put_count": len(puts),
        "calls": calls,
        "puts": puts,
        "source": _SOURCE,
    }
    if not calls and not puts:
        result["note"] = "no contracts returned for this expiry"
    return result


def _activity_key(row: Mapping[str, Any]) -> tuple[float, int, str]:
    """The ranking key: ratio, then volume, then symbol descending.

    Args:
        row: Ranked-contract dict.

    Returns:
        Negated ratio and volume plus the symbol, so equal ratios order
        deterministically by the day's volume.
    """
    return (
        -float(row["v_oi_ratio"]),
        -int(row["volume"]),
        str(row["contract_symbol"]),
    )


async def unusual_options_activity(
    source: rest.AlpacaSource,
    contracts: http.VenueHttp,
    symbol: str,
    *,
    top_n: int = 10,
    min_volume: int = 100,
    expiries: int = 4,
    feed: str = OPTION_FEED,
) -> dict[str, Any]:
    """Ranks contracts by today's volume over standing open interest.

    Port of TradingMCP's ``get_unusual_options_activity``: scans the
    ``expiries`` soonest expirations, keeps contracts trading at least
    ``min_volume`` contracts and returns the ``top_n`` highest volume
    over open-interest ratios with the aggregate call/put volumes and
    their ratio. A brand-new strike with zero open interest still ranks
    (its ratio is the volume itself); contracts whose open interest Alpaca
    does not publish are left out of the ranking but count towards the
    aggregate volumes. An expiry whose chain request fails is skipped
    like the Yahoo original skipped broken expiries.

    Args:
        source: Shared Alpaca state (data client and credentials).
        contracts: Trading API client for the contract master list.
        symbol: Underlying symbol.
        top_n: Contracts returned, ratio descending.
        min_volume: Volume floor dropping illiquid noise.
        expiries: Soonest expirations scanned.
        feed: Options feed (``indicative`` when omitted).

    Returns:
        Activity dict with ``symbol``, ``underlying_price``,
        ``expiries_scanned``, ``total_call_volume``,
        ``total_put_volume``, ``put_call_volume_ratio``, ``filter`` and
        ``unusual`` (each row: contract, side, strike, expiration,
        volume, open interest, ``v_oi_ratio``, last price, implied
        volatility, ITM flag and ``strike_vs_spot_pct``).

    Raises:
        errors.NotFoundError: For an underlying without contracts.
        errors.MissingDataError: When no scanned expiry returned any
            contract.
        errors.VenueUnavailableError: When Alpaca rejects or fails.
    """
    underlying = symbol.strip().upper()
    today = stamps.ny_date(source.clock.now_ms())
    master, all_expiries = await _contract_rows(
        source, contracts, underlying, today
    )
    if not all_expiries:
        raise errors.NotFoundError(
            f"no active option contracts for {underlying}"
        )
    scan = all_expiries[: max(1, expiries)]
    price, _previous = await _underlying_prices(source, underlying)
    fetched: list[str] = []
    rows: list[dict[str, Any]] = []
    for expiry in scan:
        try:
            snapshots = await _chain_snapshots(
                source, underlying, {"expiration_date": expiry}, feed
            )
        except errors.JosephError:
            # A broken expiry is skipped, never failing the whole call.
            continue
        fetched.append(expiry)
        for contract, snapshot in snapshots.items():
            rows.append(
                _contract_row(contract, snapshot, master.get(contract), price)
            )
    if not rows:
        raise errors.MissingDataError(
            f"no option contracts returned across {underlying} expiries {scan}"
        )
    total_call = 0
    total_put = 0
    for row in rows:
        volume = int(row["volume"])
        if row["side"] == "call":
            total_call += volume
        else:
            total_put += volume
    ranked: list[dict[str, Any]] = []
    for row in rows:
        volume = int(row["volume"])
        open_interest = row["open_interest"]
        if volume < min_volume or open_interest is None:
            continue
        strike = row["strike"]
        moneyness: float | None = None
        if price is not None and strike is not None and price != 0:
            moneyness = _change_pct(decimal.Decimal(str(strike)), price)
        ranked.append(
            {
                "contract_symbol": row["contract_symbol"],
                "side": row["side"],
                "strike": strike,
                "expiration": row["expiration"],
                "volume": volume,
                "open_interest": open_interest,
                "v_oi_ratio": float(
                    round(decimal.Decimal(volume) / max(open_interest, 1), 2)
                ),
                "last_price": row["last_price"],
                "implied_volatility": row["implied_volatility"],
                "in_the_money": row["in_the_money"],
                "strike_vs_spot_pct": moneyness,
            }
        )
    ranked.sort(key=_activity_key)
    return {
        "symbol": underlying,
        "underlying_price": _round(price, 2),
        "expiries_scanned": fetched,
        "total_call_volume": total_call,
        "total_put_volume": total_put,
        "put_call_volume_ratio": (
            float(round(decimal.Decimal(total_put) / total_call, 2))
            if total_call > 0
            else None
        ),
        "filter": {
            "min_volume": min_volume,
            "top_n": top_n,
            "expiries_checked": len(fetched),
        },
        "unusual": ranked[: max(1, top_n)],
        "source": _SOURCE,
    }
