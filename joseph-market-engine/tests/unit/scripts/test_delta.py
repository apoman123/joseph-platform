# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks structural result patches and the delivered-result store."""

from __future__ import annotations

import copy
import json
import random
from typing import Any

import pytest

from joseph.scripts import delta


def _value(generator: random.Random, depth: int) -> Any:
    """Builds a random JSON value.

    Args:
        generator: Seeded source of randomness.
        depth: Remaining nesting depth.

    Returns:
        A scalar, list or object.
    """
    roll = generator.random()
    if depth == 0 or roll < 0.3:
        return generator.choice(
            [None, True, 1, 2.5, -0.0, "a", "b", generator.random()]
        )
    if roll < 0.65:
        return [
            _value(generator, depth - 1) for _ in range(generator.randrange(6))
        ]
    return {
        generator.choice("abcdef$"): _value(generator, depth - 1)
        for _ in range(generator.randrange(5))
    }


def _mutate(generator: random.Random, value: Any, depth: int) -> Any:
    """Changes a few parts of a JSON value.

    Args:
        generator: Seeded source of randomness.
        value: Value to change; not modified.
        depth: Remaining nesting depth.

    Returns:
        A changed copy.
    """
    if generator.random() < 0.2 or depth == 0:
        return _value(generator, depth)
    if isinstance(value, list):
        items = [
            _mutate(generator, item, depth - 1)
            if generator.random() < 0.3
            else item
            for item in value
        ]
        if generator.random() < 0.5:
            items.append(_value(generator, depth - 1))
        elif items and generator.random() < 0.3:
            items.pop()
        return items
    if isinstance(value, dict):
        changed = {
            key: _mutate(generator, item, depth - 1)
            if generator.random() < 0.3
            else item
            for key, item in value.items()
            if generator.random() < 0.9
        }
        if generator.random() < 0.4:
            changed[generator.choice("ghij")] = _value(generator, depth - 1)
        return changed
    return _value(generator, depth)


@pytest.mark.parametrize("seed", range(200))
def test_patches_rebuild_the_new_value_without_touching_the_base(
    seed: int,
) -> None:
    """apply(old, diff(old, new)) == new and old stays unchanged."""
    generator = random.Random(seed)
    old = _value(generator, 4)
    new = _mutate(generator, old, 4)
    frozen = copy.deepcopy(old)
    patch = delta.diff(old, new)
    assert delta.same(delta.apply(old, patch), new)
    assert delta.same(old, frozen)
    assert (patch == {}) is delta.same(old, new)


def test_appended_points_send_only_the_tail() -> None:
    """A changed last point and a new point patch two list items."""
    points = [{"time_ms": index, "value": index} for index in range(5000)]
    old: dict[str, Any] = {
        "plots": [{"name": "EMA", "points": points}],
        "bars_count": 5000,
    }
    new = copy.deepcopy(old)
    new["plots"][0]["points"][-1]["value"] = -1
    new["plots"][0]["points"].append({"time_ms": 5000, "value": 5})
    new["bars_count"] = 5001
    patch = delta.diff(old, new)
    assert patch == {
        "$o": {
            "plots": {
                "$l": 1,
                "$p": {
                    "0": {
                        "$o": {
                            "points": {
                                "$l": 5001,
                                "$p": {
                                    "4999": {"$o": {"value": {"$v": -1}}},
                                    "5000": {
                                        "$v": {"time_ms": 5000, "value": 5}
                                    },
                                },
                            }
                        }
                    }
                },
            },
            "bars_count": {"$v": 5001},
        }
    }
    shifted = {**old, "plots": [{"name": "EMA", "points": points[1:]}]}
    replaced = delta.diff(old, shifted)["$o"]["plots"]["$p"]["0"]
    assert replaced == {"$o": {"points": {"$v": points[1:]}}}


@pytest.mark.parametrize(
    ("old", "new"),
    [
        (1, True),
        (0, False),
        (1, 1.0),
        (True, 1.0),
        ([1, 2], [True, 2]),
        ({"a": 0}, {"a": False}),
        ([{"v": 1}] * 10, [{"v": 1}] * 9 + [{"v": 1.0}]),
    ],
)
def test_type_changes_are_patched(old: Any, new: Any) -> None:
    """A value equal under Python's == but of another JSON type is sent."""
    assert old == new
    assert not delta.same(old, new)
    patched = delta.apply(old, delta.diff(old, new))
    assert json.dumps(patched) == json.dumps(new)


def test_equal_values_need_no_patch() -> None:
    """-0.0 equals 0.0, and key order does not matter."""
    assert (
        delta.diff(
            {"a": [0.0, {"b": 1, "c": 2}]}, {"a": [-0.0, {"c": 2, "b": 1}]}
        )
        == {}
    )
    assert delta.same([None, "x", 2.5], [None, "x", 2.5])
    assert not delta.same({"a": 1}, {"b": 1})
    assert not delta.same([1], [1, 2])


def test_deleted_keys_are_sorted() -> None:
    """$d lists removed keys in sorted order, whatever the held order."""
    old = {"z": 1, "b": 2, "keep": 3, "a": 4}
    assert delta.diff(old, {"keep": 3}) == {"$o": {}, "$d": ["a", "b", "z"]}


def test_mismatched_patches_are_rejected() -> None:
    """A list or object patch never applies to another kind of value."""
    with pytest.raises(ValueError, match="does not fit"):
        delta.apply(1, {"$l": 1, "$p": {}})
    with pytest.raises(ValueError, match="does not fit"):
        delta.apply([], {"$o": {}})


def test_delivered_results_are_tenant_scoped_and_bounded() -> None:
    """Results are visible only to their tenant and evicted by size."""
    store = delta.Delivered(max_bytes=10, max_entries=2)
    store.put("a", "x", b"12345")
    assert store.get("a", "x") == b"12345"
    assert store.get("b", "x") is None
    store.put("a", "y", b"123456")
    assert store.get("a", "x") is None
    store.put("a", "z", b"1")
    store.put("a", "w", b"1")
    assert store.get("a", "y") is None
    store.put("a", "big", b"x" * 11)
    assert store.get("a", "big") is None
    assert delta.etag(b"{}") == delta.etag(b"{}")
    with pytest.raises(ValueError, match="positive"):
        delta.Delivered(max_entries=0)
