# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Rust built-in indicators called from Python.

The parity cases come from ``crates/indicators-py/tests/fixtures/parity.json``,
which a Rust test regenerates from ``joseph_indicators::run_batch``; the
binding must reproduce every value exactly. Tests skip when the ``rust`` extra
(the ``joseph_indicators`` extension) is not installed.
"""

from __future__ import annotations

import json
import math
import pathlib
from collections.abc import Mapping
from typing import Any
from typing import ClassVar
from typing import NoReturn

import pytest

import joseph_script
from joseph.scripts import builtin
from joseph.scripts import catalog
from joseph.scripts import worker
from joseph.scripts.builtin import rust_indicators
from joseph_script import ta

FIXTURE = (
    pathlib.Path(__file__).resolve().parents[4]
    / "crates"
    / "indicators-py"
    / "tests"
    / "fixtures"
    / "parity.json"
)

pytestmark = pytest.mark.skipif(
    not ta.available() or not FIXTURE.is_file(),
    reason="needs the rust extra (uv sync --extra rust) and the repository",
)


@pytest.fixture(scope="module")
def parity() -> dict[str, Any]:
    """Loads the Rust-generated parity fixture.

    Returns:
        Bars, context and expected output of every case.
    """
    loaded: dict[str, Any] = json.loads(FIXTURE.read_text())
    return loaded


def _missing(series: list[Any]) -> list[Any]:
    """Replaces NaN with None, as the fixture's JSON writes it.

    Args:
        series: Values from the extension.

    Returns:
        The same values with None for NaN.
    """
    return [
        None if isinstance(value, float) and math.isnan(value) else value
        for value in series
    ]


def _bars(parity: dict[str, Any]) -> list[dict[str, Any]]:
    """Converts the fixture's tuple bars to context bar dictionaries.

    Args:
        parity: Loaded fixture.

    Returns:
        Closed bars with end_ms and is_final, as the host supplies them.
    """
    interval = int(parity["interval_ms"])
    return [
        {
            "time_ms": row[0],
            "end_ms": row[0] + interval,
            "is_final": True,
            "open": row[1],
            "high": row[2],
            "low": row[3],
            "close": row[4],
            "volume": row[5],
        }
        for row in parity["bars"]
    ]


def test_binding_matches_rust_run_batch(parity: dict[str, Any]) -> None:
    """Every case returns exactly the values joseph_indicators computed."""
    native = ta.native()
    assert len(parity["cases"]) >= 102
    for case in parity["cases"]:
        result = native.run_batch(
            case["id"],
            parity["bars"],
            case["params"],
            interval_ms=parity["interval_ms"],
            time_zone=parity["time_zone"],
        )
        plots = {
            key: _missing(series) for key, series in result["plots"].items()
        }
        assert plots == case["plots"], case["id"]
        assert result["colors"] == case["colors"], case["id"]
        fills = {
            str(key): value for key, value in result["fill_colors"].items()
        }
        assert fills == case["fill_colors"], case["id"]
        assert result["drawings"] == case["drawings"], case["id"]


def test_ta_run_and_stream_match_the_fixture(parity: dict[str, Any]) -> None:
    """The typed API and a bar-by-bar stream return the same series."""
    for case in parity["cases"]:
        batch = ta.run(
            case["id"],
            _bars(parity),
            case["params"],
            interval_ms=parity["interval_ms"],
        )
        assert batch.plots == case["plots"], case["id"]
        stream = ta.Stream(
            case["id"], case["params"], interval_ms=parity["interval_ms"]
        )
        steps = [stream.update(row) for row in parity["bars"]]
        for plot_id, expected in case["plots"].items():
            assert [step.values[plot_id] for step in steps] == expected
        assert stream.drawings() == case["drawings"], case["id"]


def test_provisional_updates_roll_back(parity: dict[str, Any]) -> None:
    """An unconfirmed bar never changes the closed state."""
    bars = _bars(parity)
    expected = ta.run("rsi", bars).plots["rsi"]
    stream = ta.Stream("rsi")
    for bar in bars[:-1]:
        stream.update(bar)
    forming = dict(bars[-1], close=bars[-1]["close"] * 1.05)
    first = stream.update(forming, confirmed=False)
    assert stream.update(forming, confirmed=False) == first
    assert stream.update(bars[-1]).values["rsi"] == expected[-1]
    saved = stream.checkpoint()
    later = stream.update(bars[0])
    stream.restore(saved)
    assert stream.update(bars[0]) == later


def test_specs_and_validation_are_plain_data() -> None:
    """Specs, offsets and resolved inputs come back as plain dicts."""
    # The 102 baseline built-ins plus the cross-symbol correlation.
    assert len(ta.ids()) == 103
    spec = ta.spec("bb")
    assert spec["placement"] == "overlay"
    assert [plot["id"] for plot in spec["plots"]] == ["basis", "upper", "lower"]
    assert spec["plots"][0]["color"].startswith("#")
    assert spec["fills"][0]["kind"] == "plots"
    resolved = ta.validate("bb", {"mult": 3, "length": 10.0})
    assert resolved["params"]["mult"] == 3.0
    assert resolved["params"]["length"] == 10
    assert set(resolved["offsets"]) == {"basis", "upper", "lower"}
    assert ta.timeframe_ms("4h") == 14_400_000
    assert ta.timeframe_ms("1M") == 0


@pytest.mark.parametrize(
    ("call", "error", "message"),
    [
        (lambda: ta.spec("nope"), "UnknownIndicatorError", "unknown indicator"),
        (
            lambda: ta.validate("ema", {"nope": 1}),
            "UnknownInputError",
            "unknown input `nope`",
        ),
        (
            lambda: ta.validate("ema", {"length": 0}),
            "InvalidInputError",
            "between 1 and 5000",
        ),
        (
            lambda: ta.validate("ema", {"length": [1]}),
            "InvalidInputError",
            "expected a number",
        ),
        (
            lambda: ta.run("ema", [{"time_ms": 0, "open": 1}]),
            "InvalidBarError",
            "bar 0: `high` is missing",
        ),
        (
            lambda: ta.run("ema", [], time_zone="Nowhere/Atlantis"),
            "InvalidTimeZoneError",
            "Nowhere/Atlantis",
        ),
    ],
)
def test_errors_map_to_python_exceptions(
    call: Any, error: str, message: str
) -> None:
    """Rejections raise IndicatorError subclasses with clear messages."""
    expected = getattr(ta.native(), error)
    assert issubclass(expected, ValueError)
    with pytest.raises(expected, match=message):
        call()


def test_time_zones_accept_iana_names_and_offsets() -> None:
    """IANA names are read as TZif data; offsets and UTC parse directly."""
    bars = [(0, 1.0, 1.0, 1.0, 1.0, 1.0)]
    for zone in ("UTC", "+05:30", "America/New_York"):
        assert ta.run("sessions", bars, time_zone=zone).plots is not None


def test_bars_accept_columns_strings_and_missing_volume() -> None:
    """Column mappings, decimal strings and None volumes are accepted."""
    rows = [
        (index * 60_000, 1.0, 2.0, 0.5, float(index), 1.0)
        for index in range(30)
    ]
    columns = {
        "time_ms": [row[0] for row in rows],
        "open": [str(row[1]) for row in rows],
        "high": [row[2] for row in rows],
        "low": [row[3] for row in rows],
        "close": [row[4] for row in rows],
    }
    by_rows = ta.run("sma", rows).plots
    assert ta.run("sma", columns).plots == by_rows
    bar = {"time_ms": 0, "open": 1, "high": 1, "low": 1, "close": 1}
    assert ta.run("obv", [bar | {"volume": None}]).plots["obv"]


class StepProbe(joseph_script.Indicator):
    """Plots the Rust RSI through ``ta.step``; a fixture script."""

    ID = "step-probe"
    INPUTS: ClassVar[dict[str, joseph_script.Input]] = {}

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots the RSI twice to check that a bar is fed once.

        Args:
            ctx: Script context.
        """
        ctx.plot("RSI", ta.step(ctx, "rsi", length=7).values["rsi"])
        ctx.plot("Again", ta.step(ctx, "rsi", length=7).values["rsi"])


def test_step_feeds_each_bar_once(parity: dict[str, Any]) -> None:
    """``ta.step`` inside a script reproduces the batch series."""
    bars = _bars(parity)
    result = worker.run_class(
        StepProbe, {"kind": "indicator", "bars": bars, "timeframe": "1h"}
    )
    expected = ta.run("rsi", bars, {"length": 7}).plots["rsi"]
    for series in result["plots"]:
        assert [point["value"] for point in series["points"]] == expected


def test_catalog_lists_rust_builtins_under_opentern_ids() -> None:
    """By default 102 builtin:<id> wrappers replace the aliased built-ins."""
    plain = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False)
    )
    built = catalog.build(catalog.CatalogConfig(packages="none"))
    rust = [
        entry
        for entry in built.entries()
        if issubclass(entry.cls, rust_indicators.RustIndicator)
    ]
    assert len(rust) == 102
    assert built.entries()[:102] == rust
    assert len({entry.source_hash for entry in rust}) == 102
    assert {entry.category for entry in rust} == set(
        rust_indicators.CATEGORIES.values()
    )
    retired = {
        "builtin:sma",
        "builtin:ema",
        "builtin:rsi",
        "builtin:atr",
        "builtin:bollinger_bands",
        "builtin:pivot_points",
    }
    kept = {entry.script_id for entry in plain.entries()} - retired
    assert {entry.script_id for entry in built.entries()} == kept | {
        entry.script_id for entry in rust
    }
    entry = built.get("builtin:bb")
    assert (entry.title, entry.category) == (
        "Bollinger Bands",
        "Bands and channels",
    )
    assert entry.overlay is True
    assert entry.inputs["length"]["default"] == 20
    assert built.get("builtin:sma").inputs["length"]["default"] == 9
    assert built.get("builtin:zigzag").category == "Trend"
    assert "builtin:correlation" not in built
    assert all(catalog.is_catalog_id(item.script_id) for item in rust)
    assert catalog.CatalogConfig().rust_builtins
    assert catalog.CatalogConfig.from_env({}).rust_builtins
    assert not catalog.CatalogConfig.from_env(
        {catalog.RUST_BUILTINS_ENV: "false"}
    ).rust_builtins


def test_catalog_entries_carry_their_language() -> None:
    """The Rust wrappers say rust; every other entry stays python."""
    built = catalog.build(catalog.CatalogConfig(packages="none"))
    plain = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False)
    )
    rust = [
        entry
        for entry in built.entries()
        if issubclass(entry.cls, rust_indicators.RustIndicator)
    ]
    assert len(rust) == 102
    # The module-based derivation must agree with the wrapper base class.
    for entry in built.entries():
        language = (
            "rust"
            if issubclass(entry.cls, rust_indicators.RustIndicator)
            else "python"
        )
        assert entry.language == language
        assert entry.describe()["language"] == language
    assert built.get("builtin:ema").language == "rust"
    assert built.get("builtin:supertrend").language == "rust"
    assert built.get("builtin:anchored_vwap").language == "python"
    assert built.get("builtin:regression_channel").language == "python"
    assert built.get("builtin:volume_delta").language == "python"
    assert plain.get("builtin:ema").language == "python"
    assert plain.get("builtin:ema").describe()["language"] == "python"


def _spec(built: catalog.ScriptCatalog, script_id: str) -> Mapping[str, Any]:
    """Reads the Rust spec of a catalog wrapper.

    Args:
        built: Catalog.
        script_id: Wrapper's catalog id.

    Returns:
        The wrapper's spec dict.
    """
    cls = built.get(script_id).cls
    assert issubclass(cls, rust_indicators.RustIndicator)
    return cls.SPEC


def test_retired_ids_resolve_as_aliases() -> None:
    """builtin:rust-<id> and superseded ids run their target's inputs."""
    built = catalog.build(catalog.CatalogConfig(packages="none"))
    aliases = built.aliases_of("indicator")
    assert set(aliases) == {
        f"builtin:rust-{entry.script_id.removeprefix('builtin:')}"
        for entry in built.entries()[:102]
    } | {
        "builtin:sma",
        "builtin:ema",
        "builtin:rsi",
        "builtin:atr",
        "builtin:bollinger_bands",
        "builtin:pivot_points",
    }
    assert built.aliases_of("filter") == {}
    assert built.canonical("builtin:rust-macd", {"fast": 8}) == (
        "builtin:macd",
        {"fast": 8},
    )
    assert built.canonical(
        "builtin:pivot_points",
        {
            "period": "1w",
            "pivots_back": 5,
            "show_labels": False,
            "pivot_color": "#ffffff",
        },
    ) == ("builtin:pivots_std", {"tf": "Weekly", "back": 5, "labels": False})
    assert built.canonical(
        "builtin:rsi",
        {"length": 10, "upper": 80, "color": "#000000", "nope": 1},
    ) == ("builtin:rsi", {"length": 10, "nope": 1})
    assert built.canonical(
        "builtin:bollinger_bands", {"mult": 3.0, "fill_color": "#000000"}
    ) == ("builtin:bb", {"mult": 3.0})
    assert built.canonical("builtin:anchored_vwap", {"anchor": "Week"}) == (
        "builtin:anchored_vwap",
        {"anchor": "Week"},
    )
    level = aliases["builtin:rsi"].describe()["levels"]["upper"]
    assert level in rust_indicators.level_names(_spec(built, "builtin:rsi"))
    for alias in aliases.values():
        target = built.get(alias.script_id)
        spec = _spec(built, alias.script_id)
        plots = set(rust_indicators.plot_names(spec).values())
        assert set(alias.colors.values()) <= plots
        assert set(alias.plots.values()) <= plots
        assert set(alias.inputs.values()) <= set(target.inputs)


def _unavailable() -> NoReturn:
    """Stands in for ``ta.native`` without the extension.

    Raises:
        RustUnavailableError: Always.
    """
    raise ta.RustUnavailableError("not installed")


def test_missing_extension_is_a_load_failure(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Without the extension the Python built-ins keep their ids."""
    monkeypatch.setattr(ta, "native", _unavailable)
    built = catalog.build(catalog.CatalogConfig(packages="none"))
    plain = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False)
    )
    assert [failure.entry_point for failure in built.report.failures] == [
        "rust"
    ]
    assert [entry.script_id for entry in built.entries()] == [
        entry.script_id for entry in plain.entries()
    ]
    assert built.aliases == {}


def test_every_wrapper_runs_and_matches_its_series(
    parity: dict[str, Any],
) -> None:
    """Each wrapper runs in process and plots the Rust values."""
    bars = _bars(parity)
    expected = {
        case["id"]: case for case in parity["cases"] if not case["params"]
    }
    for cls in rust_indicators.classes():
        assert issubclass(cls, rust_indicators.RustIndicator)
        inputs = catalog.make_entry(cls, origin="builtin").defaults
        result = worker.run_class(
            cls,
            {
                "kind": "indicator",
                "bars": bars,
                "inputs": inputs,
                "timeframe": "1h",
            },
        )
        case = expected[cls.SPEC_ID]
        names = rust_indicators.plot_names(cls.SPEC)
        published = {
            series["name"]: [point["value"] for point in series["points"]]
            for series in result["plots"]
        }
        for plot in cls.SPEC["plots"]:
            if plot["style"] == "background":
                continue
            values = case["plots"][plot["id"]]
            bounded = [
                None if value is not None and abs(value) > 1e15 else value
                for value in values
            ]
            assert published[names[plot["id"]]] == bounded, cls.SPEC_ID
        if case["drawings"]:
            assert result["visuals"], cls.SPEC_ID


def _python_builtin(
    module: str, bars: list[dict[str, Any]], inputs: dict[str, Any]
) -> dict[str, list[float | None]]:
    """Runs a Python built-in and collects its plots.

    Args:
        module: Built-in module such as "indicators.ema".
        bars: Closed bars.
        inputs: Inputs over the class defaults.

    Returns:
        Values per plot name.
    """
    cls = builtin.script_class(module)
    defaults = catalog.make_entry(cls, origin="builtin").defaults
    result = worker.run_class(
        cls,
        {"kind": "indicator", "bars": bars, "inputs": defaults | inputs},
    )
    return {
        series["name"]: [point["value"] for point in series["points"]]
        for series in result["plots"]
    }


def _close(
    python: list[float | None], rust: list[float | None], start: int
) -> None:
    """Asserts two series agree from ``start`` on within 1e-9 relative.

    Args:
        python: Python built-in values.
        rust: Rust built-in values.
        start: First index compared.
    """
    assert len(python) == len(rust)
    assert all(value is not None for value in rust[start:])
    assert python[start:] == pytest.approx(rust[start:], rel=1e-9)


def test_python_builtins_agree_with_rust(parity: dict[str, Any]) -> None:
    """SMA, RSI, ATR and Bollinger Bands agree; EMA converges.

    Conventions: the Python EMA seeds with the first source value and
    publishes from bar one, while the Rust EMA seeds with the simple average
    of the first ``length`` values and stays missing until then, so the EMA
    is compared only after the seed's weight has decayed below 1e-9. The
    Python Bollinger Bands use the population standard deviation, as Rust
    does.
    """
    bars = _bars(parity)
    sma = _python_builtin("indicators.sma", bars, {"length": 20})["SMA"]
    _close(sma, ta.run("sma", bars, {"length": 20}).plots["ma"], 19)
    rsi = _python_builtin("indicators.rsi", bars, {"length": 14})["RSI"]
    _close(rsi, ta.run("rsi", bars, {"length": 14}).plots["rsi"], 14)
    atr = _python_builtin("indicators.atr", bars, {"length": 14})["ATR"]
    _close(atr, ta.run("atr", bars, {"length": 14}).plots["atr"], 13)
    bands = _python_builtin(
        "indicators.bollinger_bands", bars, {"length": 20, "mult": 2.0}
    )
    rust_bands = ta.run("bb", bars, {"length": 20, "mult": 2.0}).plots
    for python_name, rust_id in (
        ("Basis", "basis"),
        ("Upper", "upper"),
        ("Lower", "lower"),
    ):
        _close(bands[python_name], rust_bands[rust_id], 19)
    ema = _python_builtin("indicators.ema", bars, {"length": 10})["EMA"]
    rust_ema = ta.run("ema", bars, {"length": 10}).plots["ma"]
    assert ema[0] == bars[0]["close"]
    assert rust_ema[:9] == [None] * 9
    assert ema[200:] == pytest.approx(rust_ema[200:], rel=1e-9)


def test_seasonality_table_keeps_every_month_and_the_year() -> None:
    """The wrapper publishes the 14-column table: date, 12 months, year."""
    cls = next(
        cls
        for cls in rust_indicators.classes()
        if issubclass(cls, rust_indicators.RustIndicator)
        and cls.SPEC_ID == "seasonality"
    )
    day = 86_400_000
    start = 1_704_067_200_000  # 2024-01-01T00:00Z.
    bars = [
        {
            "time_ms": start + index * day,
            "end_ms": start + (index + 1) * day,
            "is_final": True,
            "open": 100.0 + index,
            "high": 101.0 + index,
            "low": 99.0 + index,
            "close": 100.5 + index,
            "volume": 10.0,
        }
        for index in range(800)
    ]
    inputs = catalog.make_entry(cls, origin="builtin").defaults
    result = worker.run_class(
        cls,
        {
            "kind": "indicator",
            "bars": bars,
            "inputs": inputs,
            "timeframe": "1d",
        },
    )
    tables = [row for row in result["visuals"] if row["kind"] == "table"]
    assert len(tables) == 1
    rows = tables[0]["data"]["rows"]
    assert rows[0][-5:] == ["Sep", "Oct", "Nov", "Dec", "Year"]
    assert all(len(row) == 14 for row in rows)
