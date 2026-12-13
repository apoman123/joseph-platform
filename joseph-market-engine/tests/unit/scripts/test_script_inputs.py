# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Typed kinds and UI parameters of ``joseph_script.Input``."""

from __future__ import annotations

from typing import Any
from typing import ClassVar
from typing import cast

import pytest

import joseph_script
from joseph.scripts import catalog
from joseph.scripts import models


class Typed(joseph_script.Indicator):
    """Declares one input of every interesting kind; a test fixture."""

    ID = "typed_inputs"
    INPUTS: ClassVar[dict[str, joseph_script.Input]] = {
        "length": joseph_script.Input(
            20,
            kind="int",
            title="Length",
            minimum=1.0,
            maximum=500.0,
            step=1.0,
            group="Params",
            display=("status_line", "data_window"),
        ),
        "use_filter": joseph_script.Input(
            True,
            kind="bool",
            title="Use filter",
            confirm=True,
            inline="filters",
        ),
        "mode": joseph_script.Input(
            "Fast",
            kind="enum",
            title="Mode",
            options=("Fast", "Slow"),
        ),
        "active_length": joseph_script.Input(
            10,
            kind="int",
            title="Active length",
            active=lambda values: bool(values.get("use_filter", True)),
        ),
    }


def test_typed_input_serializes_the_new_keys() -> None:
    """Checks the new keys follow the fixed ones, only when set."""
    assert joseph_script.Input(20, kind="int", title="Length").to_json() == {
        "default": 20,
        "title": "Length",
        "minimum": None,
        "maximum": None,
        "options": None,
        "step": None,
        "group": "",
        "tooltip": "",
        "type": "int",
    }
    styled = joseph_script.Input(
        10,
        kind="int",
        title="Active length",
        confirm=True,
        display=("status_line",),
        active=lambda values: True,
    )
    spec = styled.to_json()
    assert spec["type"] == "int"
    assert spec["confirm"] is True
    assert spec["display"] == ["status_line"]
    assert spec["active_rule"] is True
    # An input without the new fields keeps the classic eight-key shape.
    assert joseph_script.Input(1).to_json() == {
        "default": 1,
        "title": "",
        "minimum": None,
        "maximum": None,
        "options": None,
        "step": None,
        "group": "",
        "tooltip": "",
    }


def test_every_kind_accepts_its_default_family() -> None:
    """Checks each kind declares with a fitting default and refuses others."""
    defaults: dict[str, Any] = {
        "int": 20,
        "float": 1.5,
        "bool": True,
        "string": "text",
        "color": "#F23645FF",
        "source": "close",
        "symbol": "BINANCE:BTCUSDT",
        "timeframe": "60",
        "session": "0930-1600",
        "time": 1767225600000,
        "price": 100.5,
        "text_area": "hello",
        "enum": "Fast",
    }
    assert tuple(defaults) == joseph_script.INPUT_KINDS
    for kind, default in defaults.items():
        assert joseph_script.Input(default, kind=kind).kind == kind
    # A boolean never passes as a number; numbers never pass as text.
    with pytest.raises(TypeError):
        joseph_script.Input(True, kind="int")
    with pytest.raises(TypeError):
        joseph_script.Input(1, kind="bool")
    with pytest.raises(TypeError):
        joseph_script.Input("x", kind="int")
    with pytest.raises(TypeError):
        joseph_script.Input(1.5, kind="int")
    with pytest.raises(TypeError):
        joseph_script.Input(20, kind="date")


def test_unknown_display_surface_and_active_are_refused() -> None:
    """Checks the UI parameters validate at declaration time."""
    with pytest.raises(TypeError):
        joseph_script.Input(1, display=("pane",))
    with pytest.raises(TypeError):
        joseph_script.Input(1, active=cast(Any, "always"))


def test_declarations_record_the_active_rule_only() -> None:
    """Checks the declaration carries the marker, never the rule."""
    declared = joseph_script.declarations(Typed)
    inputs = declared["inputs"]
    assert inputs["length"]["type"] == "int"
    assert inputs["length"]["display"] == ["status_line", "data_window"]
    assert inputs["use_filter"]["confirm"] is True
    assert inputs["use_filter"]["inline"] == "filters"
    assert inputs["mode"]["options"] == ["Fast", "Slow"]
    assert inputs["active_length"]["active_rule"] is True
    assert "active" not in inputs["active_length"]
    # The catalog accepts the same declarations.
    checked = catalog.check_declarations(
        declared, kind="indicator", name="Typed"
    )
    assert checked.inputs["active_length"]["active_rule"] is True


def test_input_spec_accepts_the_declared_shape() -> None:
    """Checks the dialog wire model accepts every new key."""
    for spec in Typed.INPUTS.values():
        model = models.InputSpec.model_validate(spec.to_json(), strict=True)
        assert model.default == spec.default
    length = models.InputSpec.model_validate(
        Typed.INPUTS["length"].to_json(), strict=True
    )
    assert length.type == "int"
    assert length.minimum == 1.0
    assert length.display == ["status_line", "data_window"]
    active = models.InputSpec.model_validate(
        Typed.INPUTS["active_length"].to_json(), strict=True
    )
    assert active.active_rule is True
