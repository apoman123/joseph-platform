# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alerts from a study's plots, alert conditions and ``alert()`` calls."""

from __future__ import annotations

from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import pydantic
import pytest

from joseph.domain import errors
from joseph.scripts import models
from joseph.scripts import study_alerts


def _result(
    plots: Mapping[str, Sequence[float | None]],
    alerts: list[dict[str, Any]] | None = None,
) -> models.ScriptResult:
    """Builds a run result whose plots have one point per minute.

    Args:
        plots: Plot name to values, the first at time 0.
        alerts: Alert events.

    Returns:
        The result.
    """
    return models.ScriptResult.model_validate(
        {
            "script_id": "study",
            "version": 1,
            "kind": "indicator",
            "source_hash": "h",
            "instrument_id": "mock:perp:BTCUSD",
            "tf": "1m",
            "bars_count": 5,
            "feed_state": "DEMO",
            "data_source": "mock",
            "complete": True,
            "overlay": True,
            "plots": [
                {
                    "name": name,
                    "points": [
                        {"time_ms": index * 60_000, "value": value}
                        for index, value in enumerate(values)
                    ],
                }
                for name, values in plots.items()
            ],
            "fills": [],
            "equity_curve": [],
            "metrics": {},
            "alerts": alerts or [],
        }
    )


def _study(**fields: Any) -> models.StudyCondition:
    """Builds a study condition.

    Args:
        **fields: Its fields.

    Returns:
        The condition.
    """
    return models.StudyCondition.model_validate(fields)


def _times(events: list[models.ScriptAlertEvent]) -> list[int]:
    """Returns the bar index of each event.

    Args:
        events: Events.

    Returns:
        Minutes since time 0.
    """
    return [event.time_ms // 60_000 for event in events]


RSI: list[float | None] = [65.0, 69.0, 70.0, 71.0, 69.0, 72.0]
"""Touches 70, crosses up, down and up again."""


@pytest.mark.parametrize(
    ("operator", "expected"),
    [
        ("crossing_up", [3, 5]),
        ("crossing_down", [4]),
        ("crossing", [3, 4, 5]),
        ("greater_than", [3, 5]),
        ("less_than", [0, 1, 4]),
    ],
)
def test_plot_against_a_value(operator: str, expected: list[int]) -> None:
    """Each operator follows the price alerts' rules on plot values."""
    events = study_alerts.study_events(
        _study(kind="plot", plot="RSI", operator=operator, value="70"),
        _result({"RSI": RSI}),
    )
    assert _times(events) == expected
    assert {event.name for event in events} <= {operator}
    if events:
        words = operator.replace("_", " ")
        assert events[0].message == f"RSI {words} 70"
        assert events[0].severity == "INFO"
        assert events[0].source is None and events[0].freq is None


def test_plot_against_another_plot_and_gaps() -> None:
    """Missing values on either plot are skipped without losing the side."""
    events = study_alerts.study_events(
        _study(
            kind="plot", plot="Fast", operator="crossing", other_plot="Slow"
        ),
        _result(
            {
                "Fast": [1.0, None, 3.0, 2.0, 5.0],
                "Slow": [2.0, 2.0, None, 2.5, 2.5],
            }
        ),
    )
    # Bar 2 has no Slow value; bar 4 crosses up from the side of bar 3.
    assert _times(events) == [4]
    assert events[0].message == "Fast crossing Slow"


def test_value_formatting_follows_price_summaries() -> None:
    """Values print as plain decimals, as in price alert titles."""
    study = _study(
        kind="plot", plot="ATR", operator="greater_than", value="1.500"
    )
    assert study_alerts.summary(study) == "ATR greater than 1.5"


def test_missing_plot_is_an_error() -> None:
    """A plot the script does not have is reported."""
    with pytest.raises(errors.ValidationFailedError, match='plot named "X"'):
        study_alerts.study_events(
            _study(kind="plot", plot="X", operator="crossing", value="1"),
            _result({"RSI": RSI}),
        )
    with pytest.raises(errors.ValidationFailedError, match='plot named "Y"'):
        study_alerts.study_events(
            _study(
                kind="plot", plot="RSI", operator="crossing", other_plot="Y"
            ),
            _result({"RSI": RSI}),
        )


ALERTS = [
    {"name": "Long", "message": "a", "time_ms": 0, "source": "alertcondition"},
    {"name": "Short", "message": "b", "time_ms": 0, "source": "alertcondition"},
    {"name": "alert", "message": "c", "time_ms": 0, "source": "alert"},
    {"name": "Long", "message": "d", "time_ms": 0},
    {"name": "fill", "message": "e", "time_ms": 0, "source": "order_fill"},
]
"""One event of each source."""


def test_event_filters() -> None:
    """The alert and alertcondition kinds select their events."""
    result = _result({}, ALERTS)
    every = study_alerts.study_events(None, result)
    assert [event.message for event in every] == list("abcde")
    alert = study_alerts.study_events(_study(kind="alert"), result)
    assert [event.message for event in alert] == ["c", "d"]
    long = study_alerts.study_events(
        _study(kind="alertcondition", name="Long"), result
    )
    assert [event.message for event in long] == ["a", "d"]


@pytest.mark.parametrize(
    "fields",
    [
        {"kind": "plot", "plot": "RSI", "operator": "crossing"},
        {
            "kind": "plot",
            "plot": "RSI",
            "operator": "crossing",
            "value": "1",
            "other_plot": "MA",
        },
        {"kind": "plot", "operator": "crossing", "value": "1"},
        {"kind": "plot", "plot": "RSI", "value": "1"},
        {
            "kind": "plot",
            "plot": "RSI",
            "operator": "crossing",
            "value": "1",
            "name": "x",
        },
        {"kind": "alertcondition"},
        {"kind": "alertcondition", "name": "Long", "plot": "RSI"},
        {"kind": "alert", "name": "Long"},
        {"kind": "alert", "operator": "crossing"},
    ],
)
def test_validation_refuses_fields_of_other_kinds(
    fields: dict[str, Any],
) -> None:
    """Each kind takes exactly its own fields."""
    with pytest.raises(errors.ValidationFailedError):
        study_alerts.validate(_study(**fields))


def test_titles() -> None:
    """Summaries name the condition."""
    assert (
        study_alerts.summary(
            _study(
                kind="plot", plot="Fast", operator="crossing", other_plot="Slow"
            )
        )
        == "Fast crossing Slow"
    )
    assert (
        study_alerts.summary(_study(kind="alertcondition", name="Long entry"))
        == "Long entry"
    )
    assert study_alerts.summary(_study(kind="alert")) == "Any alert() call"


def test_models_are_sparse_and_strict() -> None:
    """Unset fields stay out of the JSON; unknown values are refused."""
    study = _study(kind="alert")
    assert study.model_dump_json() == '{"kind":"alert"}'
    sound = models.AlertSound.model_validate({"tone": "harp"})
    assert sound.model_dump_json() == '{"tone":"harp"}'
    for bad in ({"tone": "bell"}, {"repeat": 101}, {"repeat": -1}):
        with pytest.raises(pydantic.ValidationError):
            models.AlertSound.model_validate(bad)
    with pytest.raises(pydantic.ValidationError):
        _study(kind="line")
