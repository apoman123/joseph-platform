# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Structural JSON patches between study results a client already holds.

A live chart refreshes every study every few seconds, while usually only
the provisional bar's points and a few drawings change. A client sends the
etag of the result it holds; the engine answers with a patch against that
result instead of the whole result. Patch nodes are exactly one of::

    {"$v": value}                       replace with value
    {"$o": {key: node}, "$d": [key]}    patch or add keys, delete keys
    {"$l": length, "$p": {"i": node}}   resize a list, patch or add items

An empty object is an unchanged result. Applying a patch never needs the
engine's state: ``apply(base, diff(base, new))`` is ``new``, with the same
JSON types. Values compare as JSON, not as Python: ``true`` differs from
``1`` and ``1`` from ``1.0``, so a patch never leaves the client's old type
behind. Deleted keys (``$d``) are sorted, so both Market services send the
same patch.
"""

from __future__ import annotations

import collections
import hashlib
import pickle
from collections.abc import Iterable
from typing import Any

_REPLACE_ABOVE = 0.5
"""Changed share of a list's shared items above which it is replaced."""

_PATCH_SHORT = 8
"""Lists of at most this many shared items are always patched by item.

Short lists (the plots of a study) usually change in every item a little;
long lists that change in most items (points shifted by a new window) are
smaller sent whole.
"""


def etag(encoded: bytes) -> str:
    """Names an encoded result by content.

    Args:
        encoded: Canonical JSON bytes of one result.

    Returns:
        First 32 hexadecimal digits of its SHA-256.
    """
    return hashlib.sha256(encoded).hexdigest()[:32]


def same(old: Any, new: Any) -> bool:
    """Tells whether two decoded JSON values are equal as JSON.

    Python's ``==`` treats ``True`` as ``1`` and ``1`` as ``1.0``; a patch
    built on it would keep the client's old ``1`` where the result now holds
    ``true``. Values of different JSON types, and integers and floats,
    differ here; floats compare by value, so ``-0.0`` equals ``0.0``.

    Args:
        old: Decoded JSON value.
        new: Decoded JSON value.

    Returns:
        Whether the values and the types of all their parts are equal.
    """
    kind = type(old)
    if kind is not type(new):
        return False
    if kind is dict:
        return len(old) == len(new) and all(
            key in new and same(value, new[key]) for key, value in old.items()
        )
    if kind is list:
        return len(old) == len(new) and all(
            same(item, other) for item, other in zip(old, new, strict=True)
        )
    return bool(old == new)


def diff(old: Any, new: Any) -> dict[str, Any]:
    """Describes how to turn one JSON value into another.

    Args:
        old: JSON value the client holds.
        new: JSON value it should end with.

    Returns:
        A patch node; ``{}`` only when the top-level values are the same
        JSON (see ``same``).
    """
    node = _node(old, new)
    return {} if node is None else node


def _changed(old: Any, new: Any, keys: Iterable[Any]) -> list[Any]:
    """Finds the keys or indices whose values are not the same JSON.

    Python's ``==`` runs in C and never calls different JSON equal, so it
    settles every unequal part. The parts it calls equal are confirmed
    together by their pickles, which also encode types; only when those
    differ (a type changed under ``==``) are they compared one by one.

    Args:
        old: Held dict or list.
        new: Wanted value of the same type.
        keys: Keys or indices present in both, in order.

    Returns:
        The keys or indices that changed, in order.
    """
    keys = list(keys)
    changed = {key for key in keys if old[key] != new[key]}
    kept = [key for key in keys if key not in changed]
    if pickle.dumps([old[key] for key in kept], protocol=5) != pickle.dumps(
        [new[key] for key in kept], protocol=5
    ):
        changed.update(key for key in kept if not same(old[key], new[key]))
    return [key for key in keys if key in changed]


def _node(old: Any, new: Any) -> dict[str, Any] | None:
    """Builds the patch node of two JSON values.

    Args:
        old: Held value.
        new: Wanted value.

    Returns:
        A replacement, object or list node; None when the values are the
        same JSON (see ``same``).
    """
    kind = type(old)
    if kind is not type(new):
        return {"$v": new}
    if kind is dict:
        return _object_node(old, new)
    if kind is list:
        return _list_node(old, new)
    return None if old == new else {"$v": new}


def _object_node(
    old: dict[str, Any], new: dict[str, Any]
) -> dict[str, Any] | None:
    """Builds the patch node of two objects.

    Args:
        old: Held object.
        new: Wanted object.

    Returns:
        An object node; None when the objects are the same JSON.
    """
    changes: dict[str, Any] = {}
    for key in _changed(old, new, (key for key in new if key in old)):
        child = _node(old[key], new[key])
        if child is not None:
            changes[key] = child
    changes.update(
        {key: {"$v": value} for key, value in new.items() if key not in old}
    )
    removed = sorted(key for key in old if key not in new)
    if not changes and not removed:
        return None
    node: dict[str, Any] = {"$o": changes}
    if removed:
        node["$d"] = removed
    return node


def _list_node(old: list[Any], new: list[Any]) -> dict[str, Any] | None:
    """Builds the patch node of two lists.

    Args:
        old: Held list.
        new: Wanted list.

    Returns:
        A list node, or a replacement when most shared items changed; None
        when the lists are the same JSON.
    """
    shared = min(len(old), len(new))
    changed = _changed(old, new, range(shared))
    if shared > _PATCH_SHORT and len(changed) > shared * _REPLACE_ABOVE:
        return {"$v": new}
    if not changed and len(old) == len(new):
        return None
    items: dict[str, Any] = {}
    for index in changed:
        child = _node(old[index], new[index])
        if child is not None:
            items[str(index)] = child
    items.update(
        {str(index): {"$v": new[index]} for index in range(shared, len(new))}
    )
    return {"$l": len(new), "$p": items}


def apply(base: Any, patch: dict[str, Any]) -> Any:
    """Applies a patch without modifying the base value.

    Args:
        base: JSON value the patch was made against.
        patch: Node from ``diff``.

    Returns:
        The patched value; unchanged parts are shared with base.

    Raises:
        ValueError: If the patch does not fit the base.
    """
    if not patch:
        return base
    if "$v" in patch:
        return patch["$v"]
    if "$o" in patch and isinstance(base, dict):
        removed = set(patch.get("$d", ()))
        value = {key: item for key, item in base.items() if key not in removed}
        for key, node in patch["$o"].items():
            value[key] = apply(base.get(key), node)
        return value
    if "$l" in patch and isinstance(base, list):
        items = list(base[: patch["$l"]])
        items.extend([None] * (patch["$l"] - len(items)))
        for index, node in patch["$p"].items():
            position = int(index)
            items[position] = apply(
                base[position] if position < len(base) else None, node
            )
        return items
    raise ValueError("patch does not fit its base")


class Delivered:
    """Recently delivered results by tenant and etag, bounded by bytes.

    Results are kept as their encoded JSON, the most compact form.
    """

    def __init__(
        self, *, max_bytes: int = 128_000_000, max_entries: int = 2048
    ) -> None:
        """Allocates an empty LRU store.

        Args:
            max_bytes: Positive encoded-byte budget; default 128 MB.
            max_entries: Positive result count; default 2048.

        Raises:
            ValueError: Unless both bounds are positive.
        """
        if max_bytes <= 0 or max_entries <= 0:
            raise ValueError("delivered result bounds must be positive")
        self._max_bytes = max_bytes
        self._max_entries = max_entries
        self._bytes = 0
        self._entries: collections.OrderedDict[tuple[str, str], bytes] = (
            collections.OrderedDict()
        )

    def get(self, tenant_id: str, tag: str) -> bytes | None:
        """Reads a result this tenant was sent.

        Args:
            tenant_id: Owning tenant; other tenants' results are invisible.
            tag: Etag the client holds.

        Returns:
            Encoded result, or None when unknown or evicted.
        """
        found = self._entries.get((tenant_id, tag))
        if found is not None:
            self._entries.move_to_end((tenant_id, tag))
        return found

    def put(self, tenant_id: str, tag: str, encoded: bytes) -> None:
        """Remembers a result sent to a tenant.

        Args:
            tenant_id: Owning tenant.
            tag: The result's etag.
            encoded: Its canonical JSON bytes.
        """
        key = (tenant_id, tag)
        previous = self._entries.pop(key, None)
        self._bytes -= len(previous) if previous is not None else 0
        if len(encoded) > self._max_bytes:
            return
        self._entries[key] = encoded
        self._bytes += len(encoded)
        while (
            self._bytes > self._max_bytes
            or len(self._entries) > self._max_entries
        ):
            _, removed = self._entries.popitem(last=False)
            self._bytes -= len(removed)
