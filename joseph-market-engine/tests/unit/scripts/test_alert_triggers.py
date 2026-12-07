# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Tests of alert frequencies, price conditions, expiry and placeholders."""

from __future__ import annotations

import decimal

import pytest

from joseph.scripts import alert_triggers

D = decimal.Decimal


def _bar(close: str, start_ms: int = 0, **values: str) -> alert_triggers.Bar:
    """Builds a one-minute bar.

    Args:
        close: Close price.
        start_ms: Bar start.
        **values: Other prices (open, high, low, volume).

    Returns:
        The bar.
    """
    return alert_triggers.Bar(
        start_ms=start_ms,
        end_ms=start_ms + 60_000,
        open=D(values.get("open", close)),
        high=D(values.get("high", close)),
        low=D(values.get("low", close)),
        close=D(close),
        volume=D(values.get("volume", "1")),
        is_final=False,
    )


def _feed(operator: str, prices: list[str], level: str = "100") -> list[bool]:
    """Feeds prices to a fresh watch.

    Args:
        operator: Price operator.
        prices: Closes in order.
        level: The value.

    Returns:
        Whether each price triggers.
    """
    watch = alert_triggers.PriceWatch()
    return [watch.observe(operator, D(price), D(level)) for price in prices]


def test_crossings_need_the_other_side() -> None:
    """A crossing fires only when the price comes from the other side."""
    assert _feed("crossing_up", ["99", "101", "102", "99", "101"]) == [
        False,
        True,
        False,
        False,
        True,
    ]
    assert _feed("crossing_down", ["101", "99", "101"]) == [False, True, False]
    assert _feed("crossing", ["101", "99", "101"]) == [False, True, True]
    # No previous side: the first price never crosses.
    assert _feed("crossing", ["101"]) == [False]


def test_touching_the_level_is_not_a_crossing() -> None:
    """Touching the level and returning is not a crossing (OpenTern fires)."""
    assert _feed("crossing_up", ["101", "100", "101"]) == [False] * 3
    assert _feed("crossing_up", ["99", "100", "101"]) == [False, False, True]
    assert _feed("crossing", ["100", "100", "101"]) == [False] * 3


def test_greater_and_less_than_are_states() -> None:
    """Greater than and less than hold on every price past the level."""
    assert _feed("greater_than", ["99", "100", "101", "102"]) == [
        False,
        False,
        True,
        True,
    ]
    assert _feed("less_than", ["99", "100", "101"]) == [True, False, False]


def test_sources_compare_exact_sums() -> None:
    """Averages compare their sum with the value times the divisor."""
    bar = _bar("103", open="100", high="104", low="97")
    assert alert_triggers.source_value("close", bar) == (D("103"), 1)
    assert alert_triggers.source_value("open", bar) == (D("100"), 1)
    assert alert_triggers.source_value("high", bar) == (D("104"), 1)
    assert alert_triggers.source_value("low", bar) == (D("97"), 1)
    assert alert_triggers.source_value("hl2", bar) == (D("201"), 2)
    assert alert_triggers.source_value("hlc3", bar) == (D("304"), 3)
    assert alert_triggers.source_value("ohlc4", bar) == (D("404"), 4)
    # hlc3 = 101.333...: above 101.33 without any rounding.
    watch = alert_triggers.PriceWatch()
    assert watch.observe("greater_than", D("304"), D("101.33") * 3)
    assert not watch.observe("greater_than", D("304"), D("101.34") * 3)


def test_only_once_fires_on_the_first_trigger() -> None:
    """Only once has no bar or time memory; the job stops after it."""
    assert alert_triggers.should_fire(
        "only_once",
        bar_start_ms=0,
        now_ms=5,
        fired_bar_ms=None,
        last_fired_ms=None,
    )


def test_once_per_bar_fires_once_in_each_bar() -> None:
    """Once per bar fires on the first trigger of each bar."""
    fired_bar = None
    fires = []
    for now, bar in ((0, 0), (1, 0), (60_000, 60_000), (60_500, 60_000)):
        fire = alert_triggers.should_fire(
            "once_per_bar",
            bar_start_ms=bar,
            now_ms=now,
            fired_bar_ms=fired_bar,
            last_fired_ms=None,
        )
        if fire:
            fired_bar = bar
        fires.append(fire)
    assert fires == [True, False, True, False]


def test_once_per_bar_close_fires_once_per_closed_bar() -> None:
    """A bar that already fired never fires again."""
    assert alert_triggers.should_fire(
        "once_per_bar_close",
        bar_start_ms=60_000,
        now_ms=120_000,
        fired_bar_ms=0,
        last_fired_ms=60_000,
    )
    assert not alert_triggers.should_fire(
        "once_per_bar_close",
        bar_start_ms=60_000,
        now_ms=120_000,
        fired_bar_ms=60_000,
        last_fired_ms=60_000,
    )


def test_every_time_is_limited_to_once_a_second() -> None:
    """Every time fires at most once a second."""
    last = None
    fires = []
    for now in (0, 400, 999, 1_000, 1_500, 2_100):
        fire = alert_triggers.should_fire(
            "every_time",
            bar_start_ms=0,
            now_ms=now,
            fired_bar_ms=0,
            last_fired_ms=last,
        )
        if fire:
            last = now
        fires.append(fire)
    assert fires == [True, False, False, True, False, True]


def test_expiry_is_inclusive() -> None:
    """A job expires at its expiry time; None never expires."""
    assert not alert_triggers.expired(None, 10**15)
    assert not alert_triggers.expired(1_000, 999)
    assert alert_triggers.expired(1_000, 1_000)


@pytest.mark.parametrize(
    ("job", "event", "expected"),
    [
        ("once_per_bar_close", None, "once_per_bar_close"),
        ("once_per_bar", "alert.freq_all", "every_time"),
        ("every_time", "freq_once_per_bar", "once_per_bar"),
        ("once_per_bar", "once_per_bar_close", "once_per_bar_close"),
        ("only_once", "alert.freq_all", "only_once"),
        ("every_time", "unknown", "every_time"),
        ("bogus", None, "once_per_bar_close"),
    ],
)
def test_script_frequency_hook(
    job: str, event: str | None, expected: str
) -> None:
    """A Pine alert() frequency overrides the job's unless only once."""
    assert alert_triggers.effective_frequency(job, event) == expected


def test_placeholders_follow_tradingview() -> None:
    """Placeholders fill from the instrument, timeframe, bar and fire time."""
    bar = _bar(
        "64210.50",
        start_ms=1_795_538_820_000,
        open="64000",
        high="64300.25",
        low="63990",
        volume="12.500",
    )
    values = alert_triggers.placeholders(
        "binance:perp:BTCUSDT", "1m", bar, 1_795_538_833_250
    )
    message = alert_triggers.render_message(
        "{{ticker}} on {{exchange}} {{interval}}: {{close}} "
        "(O {{open}} H {{ high }} L {{low}} V {{volume}}) at {{time}}, "
        "sent {{timenow}}; {{plot_0}} stays",
        values,
    )
    assert message == (
        "BTCUSDT on BINANCE 1m: 64210.5 (O 64000 H 64300.25 L 63990 V 12.5) "
        "at 2026-11-24T16:47:00Z, sent 2026-11-24T16:47:13Z; {{plot_0}} stays"
    )
    no_bar = alert_triggers.placeholders("mock:perp:BTCUSD", "1h", None, 0)
    assert alert_triggers.render_message("{{close}} {{ticker}}", no_bar) == (
        "{{close}} BTCUSD"
    )
    assert alert_triggers.render_message("{{ticker", no_bar) == "{{ticker"
    assert alert_triggers.render_message("{{{ticker}}}", no_bar) == "{BTCUSD}"
    assert set(values) == set(alert_triggers.PLACEHOLDERS)


def test_price_summary_names_source_operator_and_value() -> None:
    """Summaries read like TradingView's alert list."""
    assert (
        alert_triggers.price_summary("crossing_up", "100.50")
        == "Price crossing up 100.5"
    )
    assert (
        alert_triggers.price_summary("less_than", "7", "hl2")
        == "HL2 less than 7"
    )
