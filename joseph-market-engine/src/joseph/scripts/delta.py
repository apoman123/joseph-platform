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
engine's state: ``apply(base, diff(base, new)) == new``.
"""

from __future__ import annotations

import collections
import hashlib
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


def diff(old: Any, new: Any) -> dict[str, Any]:
    """Describes how to turn one JSON value into another.

    Args:
        old: JSON value the client holds.
        new: JSON value it should end with.

    Returns:
        A patch node; ``{}`` only when the top-level values are equal.
    """
    if old == new:
        return {}
    return _node(old, new)


def _node(old: Any, new: Any) -> dict[str, Any]:
    """Builds the patch node of two different JSON values.

    Args:
        old: Held value.
        new: Different wanted value.

    Returns:
        A replacement, object or list node.
    """
    if isinstance(old, dict) and isinstance(new, dict):
        changes = {
            key: _node(old[key], value) if key in old else {"$v": value}
            for key, value in new.items()
            if key not in old or old[key] != value
        }
        node: dict[str, Any] = {"$o": changes}
        removed = [key for key in old if key not in new]
        if removed:
            node["$d"] = removed
        return node
    if isinstance(old, list) and isinstance(new, list):
        shared = min(len(old), len(new))
        changed = [index for index in range(shared) if old[index] != new[index]]
        if shared > _PATCH_SHORT and len(changed) > shared * _REPLACE_ABOVE:
            return {"$v": new}
        items = {str(index): _node(old[index], new[index]) for index in changed}
        items.update(
            {
                str(index): {"$v": new[index]}
                for index in range(shared, len(new))
            }
        )
        return {"$l": len(new), "$p": items}
    return {"$v": new}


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
