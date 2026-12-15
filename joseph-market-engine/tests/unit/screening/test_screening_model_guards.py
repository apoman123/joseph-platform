# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Validation guards of the screening request models."""

from __future__ import annotations

import math

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.screening import models


def _screen(
    universe: models.ScreenUniverse | None = None,
    columns: list[models.ScreenColumn] | None = None,
    filters: list[models.ScreenFilter] | None = None,
    max_symbols: int = 500,
    history_bars: int = 300,
) -> models.ScreenInput:
    """Builds a screen around one valid column and one valid filter.

    Args:
        universe: Universe override; a venue universe by default.
        columns: Value columns; one RSI column by default.
        filters: Filters; one above filter by default.
        max_symbols: Symbol cap under test.
        history_bars: History depth under test.

    Returns:
        The screen request.
    """
    return models.ScreenInput(
        universe=universe
        or models.ScreenUniverse(kind="venue", venue=instruments.Venue.BINANCE),
        columns=columns
        if columns is not None
        else [models.ScreenColumn(column_id="rsi14", script_id="builtin:rsi")],
        filters=filters
        if filters is not None
        else [models.ScreenFilter(column="rsi14", op="above", value=70.0)],
        max_symbols=max_symbols,
        history_bars=history_bars,
    )


def test_watchlist_universe_takes_only_its_id() -> None:
    """A watchlist universe needs its id and nothing else."""
    models.check_screen(
        _screen(
            universe=models.ScreenUniverse(kind="watchlist", watchlist_id="w1")
        )
    )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(universe=models.ScreenUniverse(kind="watchlist"))
        )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                universe=models.ScreenUniverse(
                    kind="watchlist",
                    watchlist_id="w1",
                    venue=instruments.Venue.BINANCE,
                )
            )
        )


def test_preset_universe_takes_only_its_preset() -> None:
    """A preset universe needs its preset id and nothing else."""
    models.check_screen(
        _screen(universe=models.ScreenUniverse(kind="preset", preset_id="p1"))
    )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(universe=models.ScreenUniverse(kind="preset"))
        )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                universe=models.ScreenUniverse(
                    kind="preset",
                    preset_id="p1",
                    market_type=instruments.MarketType.PERP,
                )
            )
        )


def test_venue_universe_needs_a_venue_and_a_short_query() -> None:
    """A venue universe requires its venue and a query of at most 120."""
    models.check_screen(
        _screen(
            universe=models.ScreenUniverse(
                kind="venue",
                venue=instruments.Venue.BINANCE,
                market_type=instruments.MarketType.PERP,
                query="btc",
            )
        )
    )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(universe=models.ScreenUniverse(kind="venue"))
        )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                universe=models.ScreenUniverse(
                    kind="venue",
                    venue=instruments.Venue.BINANCE,
                    watchlist_id="w1",
                )
            )
        )
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                universe=models.ScreenUniverse(
                    kind="venue",
                    venue=instruments.Venue.BINANCE,
                    query="x" * 121,
                )
            )
        )


def test_columns_enforce_ids_scripts_and_pairs() -> None:
    """Columns check their count, ids, script refs and read targets."""
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                columns=[
                    models.ScreenColumn(
                        column_id=f"col{index}", script_id="builtin:rsi"
                    )
                    for index in range(16)
                ]
            )
        )
    broken = [
        models.ScreenColumn(column_id="1rsi", script_id="builtin:rsi"),
        models.ScreenColumn(column_id="price", script_id="builtin:rsi"),
        models.ScreenColumn(column_id="rsi14", script_id="BAD ID"),
        models.ScreenColumn(column_id="rsi14", script_id="own", version=0),
        models.ScreenColumn(
            column_id="rsi14", script_id="own", plot="p", alertcondition="a"
        ),
        models.ScreenColumn(column_id="rsi14", script_id="own", plot="x" * 65),
        models.ScreenColumn(column_id="rsi14", script_id="own", title="t" * 65),
    ]
    for column in broken:
        with pytest.raises(errors.ValidationFailedError):
            models.check_screen(_screen(columns=[column]))
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                columns=[
                    models.ScreenColumn(
                        column_id="rsi14", script_id="builtin:rsi"
                    ),
                    models.ScreenColumn(
                        column_id="rsi14", script_id="builtin:rsi"
                    ),
                ]
            )
        )


def test_filters_validate_ops_bounds_and_pairs() -> None:
    """Filters check their count, columns, operands and cross windows."""
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(
            _screen(
                filters=[
                    models.ScreenFilter(column="rsi14", op="above", value=1.0)
                    for _ in range(21)
                ]
            )
        )
    broken = [
        models.ScreenFilter(column="nope", op="above", value=1.0),
        models.ScreenFilter(
            column="rsi14", op="between", value=1.0, value2=2.0, against="price"
        ),
        models.ScreenFilter(column="rsi14", op="between", value=1.0),
        models.ScreenFilter(
            column="rsi14", op="between", value=3.0, value2=2.0
        ),
        models.ScreenFilter(column="rsi14", op="above", value=1.0, value2=2.0),
        models.ScreenFilter(column="rsi14", op="above"),
        models.ScreenFilter(
            column="rsi14", op="above", value=1.0, against="price"
        ),
        models.ScreenFilter(column="rsi14", op="above", against="nope"),
        models.ScreenFilter(column="rsi14", op="above", value=1.0, within=0),
        models.ScreenFilter(column="rsi14", op="above", value=1.0, within=2),
    ]
    for rule in broken:
        with pytest.raises(errors.ValidationFailedError):
            models.check_screen(_screen(filters=[rule]))
    models.check_screen(
        _screen(
            filters=[
                models.ScreenFilter(
                    column="rsi14", op="crossed_above", value=70.0, within=3
                )
            ]
        )
    )


def test_screen_bounds_its_sizes() -> None:
    """Symbol and history limits bound the request."""
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(_screen(max_symbols=0))
    with pytest.raises(errors.ValidationFailedError):
        models.check_screen(_screen(history_bars=10))


def test_normalize_name_strips_and_bounds() -> None:
    """Names strip their whitespace and stay within 64 characters."""
    assert models.normalize_name("  ok  ") == "ok"
    with pytest.raises(errors.ValidationFailedError):
        models.normalize_name("   ")
    with pytest.raises(errors.ValidationFailedError):
        models.normalize_name("x" * 65)


def test_setup_view_lists_known_columns_only() -> None:
    """A setup view hides at most 25 known columns."""
    models.check_setup(
        models.ScreenerSetupInput(
            name="Screener",
            screen=_screen(),
            view=models.ScreenView(hidden=["rsi14"], sort_column="price"),
        )
    )
    with pytest.raises(errors.ValidationFailedError):
        models.check_setup(
            models.ScreenerSetupInput(
                name="Screener",
                screen=_screen(),
                view=models.ScreenView(
                    hidden=[f"c{index}" for index in range(26)]
                ),
            )
        )
    with pytest.raises(errors.ValidationFailedError):
        models.check_setup(
            models.ScreenerSetupInput(
                name="Screener",
                screen=_screen(),
                view=models.ScreenView(hidden=["nope"]),
            )
        )


def test_finite_keeps_only_finite_numbers() -> None:
    """The finite helper drops missing and non-finite values."""
    assert models.finite(1.5) == 1.5
    assert models.finite(None) is None
    assert models.finite(math.nan) is None
    assert models.finite(math.inf) is None
