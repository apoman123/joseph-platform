# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks catalog input overrides against their declared JSON types."""

from __future__ import annotations

import types
from typing import Any
from typing import cast

import pytest

from joseph.domain import errors
from joseph.scripts import jobs
from joseph.scripts import service


def _script(**defaults: Any) -> service.ResolvedScript:
    """Builds a catalog script declaring inputs with these defaults.

    Args:
        **defaults: Default value of each input.

    Returns:
        A resolved script whose entry declares unbounded inputs.
    """
    inputs = {
        name: {"default": value, "minimum": None, "maximum": None}
        | {"options": None}
        for name, value in defaults.items()
    }
    entry = types.SimpleNamespace(inputs=inputs)
    return cast(
        "service.ResolvedScript",
        types.SimpleNamespace(script_id="builtin:probe", entry=entry),
    )


@pytest.mark.parametrize(
    ("name", "value", "message"),
    [
        ("label", ["above"], "label must be a str"),
        ("label", 3, "label must be a str"),
        ("levels", "1,2", "levels must be a list"),
        ("style", ["x"], "style must be a dict"),
        ("length", "20", "length must be a int"),
        ("enabled", 1, "enabled must be a bool"),
    ],
)
def test_values_must_have_the_declared_json_type(
    name: str, value: object, message: str
) -> None:
    """Every JSON type is checked, not only booleans and numbers.

    Args:
        name: Input name.
        value: Override of another JSON type.
        message: Expected error.
    """
    script = _script(
        label="above", levels=[1], style={}, length=20, enabled=True
    )
    with pytest.raises(errors.ValidationFailedError, match=message):
        jobs.check_inputs(script, {name: value})


def test_values_of_the_declared_type_pass() -> None:
    """Matching types, including ints for float defaults, are accepted."""
    script = _script(label="above", levels=[1], style={}, scale=1.0)
    jobs.check_inputs(
        script, {"label": "below", "levels": [], "style": {"a": 1}, "scale": 2}
    )
