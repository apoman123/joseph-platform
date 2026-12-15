# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Capability notes describing what each venue data source serves."""

from __future__ import annotations

from joseph.market_data.adapters import sinopac as sinopac_lib

MIS_NOTES: tuple[str, ...] = (
    "Intraday bars (1m and above) are rebuilt from MIS "
    "snapshots recorded while the engine runs; there is no "
    "intraday history before recording started. They count "
    "regular board-lot trading only (no odd lots).",
    "MIS data refreshes irregularly: per-symbol data times "
    "advanced every 4-120 s in testing and identical queries are "
    "served from a server cache. Volume between two snapshots is "
    "assigned to the bar just before the newer one; highs and "
    "lows printed between snapshots of different bars can be "
    "missed (they are exact when the day high/low moves inside "
    "one bar), and volume without a known trade price leaves "
    "that bar without buy volume (or without the bar).",
    "MIS publishes no trade feed or aggressor side: derived "
    "trades (volume increments) are classified with the quote "
    "rule against the previous snapshot's best bid/ask and the "
    "tick test as fallback (taker_buy_method = classified); "
    "they are not exposed as public trades.",
    "Order books are MIS 5-level snapshots (sizes converted "
    "from board lots to shares); there is no WebSocket, no "
    "funding, open interest or taker volume.",
)
"""Capability notes shared by the venues whose live data is MIS."""

MIS_SECONDS_NOTE = (
    "Seconds timeframes are not offered: 5-second snapshots cannot make "
    "honest seconds bars."
)
"""Seconds note of the official sources (MIS)."""

_FALLBACK_SECONDS_NOTE = (
    "Fallback: MIS snapshots cannot make honest seconds bars, so "
    "seconds bars need Shioaji."
)
"""Replaces ``MIS_SECONDS_NOTE`` when Shioaji serves seconds bars."""


def sinopac_notes(config: sinopac_lib.SinopacConfig) -> tuple[str, ...]:
    """Capability notes of the SinoPac Shioaji source.

    Args:
        config: Shioaji settings (budgets).

    Returns:
        Notes.
    """
    return (
        "Bars, trades and books come from SinoPac Shioaji "
        "(JOSEPH_TW_DATA_SOURCE=sinopac with a Shioaji API key; "
        f"{sinopac_lib.DOCS_URL}): 1m from Shioaji kbars (history from "
        "2020-03-02; 3m-12h aggregated on the XTAI grid), live 1m and "
        "seconds (1s-30s) bars from the tick stream, seconds history from "
        f"the per-day tick history of the newest "
        f"{config.seconds_history_days} sessions, books from the 5-level "
        "bid/ask stream. Volumes are board lots in shares; odd lots, "
        "after-hours fixed-price and block trades are excluded. Data is "
        "real time (no delay). Listings, tick ladders, price limits and "
        "names stay the official lists; 1d, 1w and 1M stay the official "
        "daily reports.",
        "Buy volume is Shioaji's tick_type (1 外盤 at the ask: buy, 2 內盤 "
        "at the bid: sell, 0 undetermined). SinoPac does not document it "
        "as the exchange's aggressor flag (code 0 '無法判定' marks a "
        "classification, and its C# docs swap 1 and 2), so "
        "taker_buy_method = classified; a bar with an undetermined tick "
        "has no buy volume. Public trades carry the same classified side.",
        "Shioaji quotas: 50 market-data queries per 10 s; in trading hours "
        "at most 10 tick-history and 270 kbar queries a day (this engine "
        f"spends at most {config.intraday_ticks_calls} and "
        f"{config.intraday_kbars_calls}); a daily data allowance of 500 MB "
        "(2 GB / 10 GB with 30-day API trading value 1-100M / over 100M "
        "TWD), reset 08:00 Taipei, beyond which queries come back empty; "
        "200 subscriptions (a tick and a bid/ask one per code, at most "
        f"{config.max_symbols} codes); 5 connections per person (the "
        "execution engine uses one) and 1,000 logins a day.",
        "Coverage: the tick stream's cumulative day volume proves that no "
        "trade was missed (a jump starts a new segment whose first bar is "
        "partial); bid/ask updates prove delivery up to 2 s before their "
        "time. Kbars are labeled by the end of their minute; Shioaji "
        "timestamps are Taipei wall-clock time (inferred from SinoPac's "
        "examples).",
        "Fallback: when Shioaji cannot serve (login, data allowance, "
        "outage, query budget, missing SDK) the official sources below "
        "serve bars, books and snapshots (source twse.mis or tpex.mis); a "
        "bar never mixes sources, an aggregate spanning both is not "
        "emitted, and live sessions show feed_state POLL, transport "
        "REST_POLL and DEGRADED health with the reason. Seconds bars and "
        "trades need Shioaji.",
    )
