# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Generates the NSE (XNSE) trading-day table from observed daily sessions.

NSE's own holiday files may not be collected automatically, so the table is
observed: a weekday is a closure when none of a basket of liquid NSE
listings (the NIFTY 50 index and four large members) has a daily bar on it,
and a Saturday or Sunday is a session when most of them do (budget-day and
other special full sessions). Yahoo's daily bars skip the one-hour Muhurat
evening sessions, so those never appear; the Rust calendar does not model
them. Only dates, never prices, are written.

The output is ``crates/market-core/calendar_data/xnse.json`` in the format
of the XTAI table. Usage, from the repository root (needs network access)::

    python3 tools/generate_xnse_calendar.py [--start 2008-01-01]

Yahoo's terms allow personal, non-commercial use only; run this from a
personal deployment and review the diff before committing it.
"""

from __future__ import annotations

import argparse
import datetime
import json
import pathlib
import time
import urllib.parse
import urllib.request
import zoneinfo

_CHART = "https://query2.finance.yahoo.com/v8/finance/chart/"
_BASKET = ("^NSEI", "RELIANCE.NS", "TCS.NS", "HDFCBANK.NS", "INFY.NS")
_INDIA = zoneinfo.ZoneInfo("Asia/Kolkata")
_OUT = (
    pathlib.Path(__file__).resolve().parents[1]
    / "crates/market-core/calendar_data/xnse.json"
)
_AGENT = "Mozilla/5.0 (compatible; joseph-calendar-tool/1.0)"
# Christmas is an NSE trading holiday every year; later years are added
# when NSE publishes them and the table is regenerated.
_SCHEDULED = ("2026-12-25",)


def _session_days(ticker: str, start: datetime.date) -> set[datetime.date]:
    """Downloads the India-local dates of one listing's daily bars.

    Args:
        ticker: Yahoo ticker, such as ``RELIANCE.NS``.
        start: First date requested.

    Returns:
        Dates with a daily bar whose close is not null.
    """
    first = int(
        datetime.datetime.combine(start, datetime.time(), _INDIA).timestamp()
    )
    query = urllib.parse.urlencode(
        {
            "period1": first,
            "period2": int(time.time()),
            "interval": "1d",
            "includePrePost": "false",
        }
    )
    # _CHART is a fixed HTTPS URL, so no other scheme can be opened.
    url = f"{_CHART}{urllib.parse.quote(ticker)}?{query}"
    request = urllib.request.Request(  # noqa: S310 - fixed HTTPS URL
        url, headers={"User-Agent": _AGENT}
    )
    with urllib.request.urlopen(request, timeout=30) as response:  # noqa: S310
        body = json.load(response)
    result = body["chart"]["result"][0]
    closes = result["indicators"]["quote"][0]["close"]
    days = set()
    for stamp, close in zip(result["timestamp"], closes, strict=True):
        if close is not None:
            days.add(datetime.datetime.fromtimestamp(stamp, _INDIA).date())
    return days


def main() -> None:
    """Writes the observed XNSE closures and weekend sessions."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--start", default="2008-01-01")
    args = parser.parse_args()
    start = datetime.date.fromisoformat(args.start)
    observed = []
    for ticker in _BASKET:
        observed.append(_session_days(ticker, start))
        time.sleep(1.0)
    today = datetime.datetime.now(_INDIA).date()
    through = today - datetime.timedelta(days=1)
    closures = []
    weekend = []
    day = start
    while day <= through:
        votes = sum(day in days for days in observed)
        if day.weekday() < 5 and votes == 0:
            closures.append(day.isoformat())
        if day.weekday() >= 5 and votes * 2 > len(observed):
            weekend.append(day.isoformat())
        day += datetime.timedelta(days=1)
    scheduled = [day for day in _SCHEDULED if day > through.isoformat()]
    table = {
        "calendar": "XNSE",
        "source": (
            "Observed daily sessions of ^NSEI and four NIFTY 50 members "
            "(dates only); scheduled Christmas closures"
        ),
        "generated_on": today.isoformat(),
        "observed_from": start.isoformat(),
        "observed_through": through.isoformat(),
        "closures": closures + scheduled,
        "weekend_sessions": weekend,
        "scheduled_through": max([through.isoformat(), *scheduled]),
    }
    _OUT.write_text(json.dumps(table, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
