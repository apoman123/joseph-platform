# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Alerts from a study's plots, alert conditions and ``alert()`` calls.

A script alert job may carry a ``StudyCondition`` that selects which
outputs of its script fire it (docs/scripting/ALERTS.md, "Alerts from a
study's plots and alert conditions"):

* ``plot``: a plot compared with a fixed value or with another plot of the
  same run, with the price alerts' operators and crossing rules;
* ``alertcondition``: one alert condition, by its title;
* ``alert``: any ``alert()`` call.

``study_events`` turns one run's result into the events that the usual
alert pipeline (checkpoints, frequencies, deduplication) judges. The Rust
Market service implements the same rules in
``crates/market-engine/src/alerts/triggers.rs`` (``study_events``).
"""

from __future__ import annotations

import decimal

from joseph.domain import decimals
from joseph.domain import errors
from joseph.scripts import alert_triggers
from joseph.scripts import models


def validate(study: models.StudyCondition) -> None:
    """Checks that a study condition has exactly its kind's fields.

    Args:
        study: Study condition of a request.

    Raises:
        errors.ValidationFailedError: When a field is missing or does not
            belong to the kind.
    """
    plot_fields = (study.plot, study.operator, study.value, study.other_plot)
    if study.kind == "plot":
        if (
            study.plot is None
            or study.operator is None
            or (study.value is None) == (study.other_plot is None)
            or study.name is not None
        ):
            raise errors.ValidationFailedError(
                "a plot condition needs a plot, an operator and either a "
                "value or another plot"
            )
    elif study.kind == "alertcondition":
        if study.name is None or any(f is not None for f in plot_fields):
            raise errors.ValidationFailedError(
                "an alertcondition condition needs only the condition's name"
            )
    elif study.name is not None or any(f is not None for f in plot_fields):
        raise errors.ValidationFailedError(
            "an alert() condition takes no plot, operator, value or name"
        )


def summary(study: models.StudyCondition) -> str:
    """Describes a study condition, for example ``RSI crossing up 70``.

    Args:
        study: A validated study condition.

    Returns:
        One-line summary.
    """
    if study.kind == "alertcondition":
        return study.name or ""
    if study.kind == "alert":
        return "Any alert() call"
    words = alert_triggers.operator_words(study.operator or "")
    target = (
        decimals.format_decimal(decimal.Decimal(study.value))
        if study.value is not None
        else study.other_plot or ""
    )
    return f"{study.plot} {words} {target}"


def _plot(result: models.ScriptResult, name: str) -> models.PlotSeries:
    """Finds a plot of a run by name.

    Args:
        result: Script run result.
        name: Plot name.

    Returns:
        The plot.

    Raises:
        errors.ValidationFailedError: When the script has no such plot.
    """
    for series in result.plots:
        if series.name == name:
            return series
    raise errors.ValidationFailedError(f'the script has no plot named "{name}"')


def _plot_events(
    study: models.StudyCondition, result: models.ScriptResult
) -> list[models.ScriptAlertEvent]:
    """Judges a plot condition on every point of a run.

    Points where the plot (or the other plot at the same time) has no
    value are skipped without changing which side the plot was on.

    Args:
        study: A validated plot condition.
        result: Script run result.

    Returns:
        One event per point where the condition holds.
    """
    series = _plot(result, study.plot or "")
    others: dict[int, float | None] | None = None
    if study.other_plot is not None:
        others = {
            point.time_ms: point.value
            for point in _plot(result, study.other_plot).points
        }
    level = float(study.value) if study.value is not None else None
    operator = study.operator or "crossing"
    message = summary(study)
    side = 0
    events = []
    for point in sorted(series.points, key=lambda point: point.time_ms):
        target = level if others is None else others.get(point.time_ms)
        if point.value is None or target is None:
            continue
        previous = side
        if point.value > target:
            side = 1
        elif point.value < target:
            side = -1
        up = previous == -1 and side == 1
        down = previous == 1 and side == -1
        hit = {
            "greater_than": point.value > target,
            "less_than": point.value < target,
            "crossing_up": up,
            "crossing_down": down,
        }.get(operator, up or down)
        if hit:
            events.append(
                models.ScriptAlertEvent(
                    name=operator, message=message, time_ms=point.time_ms
                )
            )
    return events


def study_events(
    study: models.StudyCondition | None, result: models.ScriptResult
) -> list[models.ScriptAlertEvent]:
    """Returns the events of a run that a job's study condition selects.

    Args:
        study: The job's study condition, or None for every alert event.
        result: Script run result shared by the jobs of one script.

    Returns:
        Events in the run's order: all of them without a study condition;
        ``alert()`` events (and Python's, which carry no source) for
        ``alert``; the named condition's events for ``alertcondition``;
        and the plot condition's hits for ``plot``.

    Raises:
        errors.ValidationFailedError: When a plot condition names a plot
            the script does not have.
    """
    if study is None:
        return list(result.alerts)
    if study.kind == "alert":
        return [
            event for event in result.alerts if event.source in {None, "alert"}
        ]
    if study.kind == "alertcondition":
        return [
            event
            for event in result.alerts
            if event.name == study.name
            and event.source in {None, "alertcondition"}
        ]
    return _plot_events(study, result)
