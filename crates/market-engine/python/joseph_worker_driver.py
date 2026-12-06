# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Python script worker of the Rust Market service.

The Rust Market service owns the scripts API, scheduling, storage and market
data; this process only imports the trusted built-in and plugin
``joseph_script`` classes (the Python service's catalog) and runs host-built
bundles on them with ``joseph.scripts.worker.run_class``, exactly as the
Python service's catalog processes do. It never executes source text.

Protocol: one JSON object per line. The worker writes ``{"op": "ready"}``
once its catalog is built (or ``{"op": "failed", "error"}``), then answers
each request line with one reply line carrying the request ``id``:

* ``{"id", "op": "catalog"}`` returns ``{"scripts": [...], "failures":
  [...]}``: each script is the catalog ``describe()`` plus ``source``,
  ``periods`` and ``language``.
* ``{"id", "op": "run", "script_id", "bundle", "timeout_s"}`` returns the
  worker result of ``run_class``, failing with ``Expired`` past
  ``timeout_s`` seconds.
* ``{"id", "op": "ping"}`` returns ``{}``.

Replies are ``{"id", "ok": true, "result"}`` or ``{"id", "ok": false,
"error": "Type: message"}``. The protocol uses a private copy of the
original standard output; scripts and plugins that print write to standard
error instead, so they cannot corrupt it.
"""

from __future__ import annotations

import json
import os
import signal
import sys
from typing import Any


def _reply(stream: Any, message: dict[str, Any]) -> None:
    """Writes one protocol line.

    Args:
        stream: Protocol stream.
        message: JSON object to send.
    """
    try:
        text = json.dumps(message, allow_nan=False, separators=(",", ":"))
    except ValueError as exc:
        text = json.dumps(
            {
                "id": message.get("id"),
                "ok": False,
                "error": f"ValueError: {str(exc)[:300]}",
            }
        )
    stream.write(text + "\n")
    stream.flush()


_FLOAT_FIELDS = ("minimum", "maximum", "step")
"""Input bounds the Python service's ``CatalogInput`` model reads as floats."""

_INPUT_FIELDS = (
    "default",
    "title",
    "minimum",
    "maximum",
    "options",
    "step",
    "group",
    "tooltip",
)
"""Fields of the ``CatalogInput`` model, in its order."""


def _public(entry: Any, source: str | None) -> str:
    """Serializes a catalog entry as the Python service's ``CatalogScript``.

    Args:
        entry: ``joseph.scripts.catalog.CatalogEntry``.
        source: Source text to include, or None.

    Returns:
        JSON text with the model's field order and float bounds.
    """
    described = entry.describe()
    inputs = {}
    for name, spec in described["inputs"].items():
        row = {field: spec.get(field) for field in _INPUT_FIELDS}
        for field in _FLOAT_FIELDS:
            if row[field] is not None:
                row[field] = float(row[field])
        inputs[name] = row
    described["inputs"] = inputs
    metrics = described.pop("metrics")
    described["source"] = source
    described["metrics"] = metrics
    return json.dumps(described, allow_nan=False, separators=(",", ":"))


def _describe(entry: Any) -> dict[str, Any]:
    """Describes a catalog entry for the host.

    Args:
        entry: ``joseph.scripts.catalog.CatalogEntry``.

    Returns:
        Public catalog fields plus the source, periods and language, and
        the ``CatalogScript`` JSON text without (``listed``) and with
        (``detail``) the source.
    """
    return {
        **entry.describe(),
        "source": entry.source,
        "periods": list(entry.periods),
        "language": "python",
        "listed": _public(entry, None),
        "detail": _public(entry, entry.source),
    }


class Expired(BaseException):
    """A run exceeded its time limit.

    A ``BaseException``, so the per-symbol ``except Exception`` of filter
    scans in ``run_class`` cannot swallow it and keep running.
    """


def _expired(signum: int, frame: Any) -> None:
    """Stops a run that exceeded its time limit.

    Args:
        signum: Signal number (unused).
        frame: Interrupted frame (unused).

    Raises:
        Expired: Always.
    """
    del signum, frame
    raise Expired("script run exceeded its time limit")


def main() -> int:
    """Serves protocol requests until standard input closes.

    Returns:
        Process exit status.
    """
    protocol = os.fdopen(os.dup(1), "w", encoding="utf-8")
    os.dup2(2, 1)
    sys.stdout = sys.stderr
    try:
        from joseph.scripts import catalog as catalog_lib  # noqa: PLC0415 - Imported after the protocol stream is private.
        from joseph.scripts import worker  # noqa: PLC0415 - Same as above.

        catalog = catalog_lib.build(catalog_lib.CatalogConfig.from_env())
    except Exception as exc:  # noqa: BLE001 - Reported to the host.
        _reply(
            protocol,
            {
                "op": "failed",
                "error": f"{type(exc).__name__}: {str(exc)[:300]}",
            },
        )
        return 1
    _reply(protocol, {"op": "ready"})
    for line in sys.stdin:
        if not line.strip():
            continue
        request_id = None
        try:
            request = json.loads(line)
            request_id = request.get("id")
            op = request.get("op")
            if op == "catalog":
                result: Any = {
                    "scripts": [
                        _describe(entry) for entry in catalog.entries()
                    ],
                    "failures": [
                        {
                            "entry_point": failure.entry_point,
                            "distribution": failure.distribution,
                            "reason": failure.reason,
                        }
                        for failure in catalog.report.failures
                    ],
                }
            elif op == "run":
                entry = catalog.get(str(request["script_id"]))
                limit = float(request.get("timeout_s") or 0)
                if limit > 0:
                    signal.signal(signal.SIGALRM, _expired)
                    signal.setitimer(signal.ITIMER_REAL, limit)
                try:
                    result = worker.run_class(entry.cls, request["bundle"])
                finally:
                    signal.setitimer(signal.ITIMER_REAL, 0)
            elif op == "ping":
                result = {}
            else:
                raise ValueError(f"unknown op {op!r}")
        except (Exception, Expired) as exc:  # noqa: BLE001 - Reported to the host.
            _reply(
                protocol,
                {
                    "id": request_id,
                    "ok": False,
                    "error": f"{type(exc).__name__}: {str(exc)[:300]}",
                },
            )
            continue
        _reply(protocol, {"id": request_id, "ok": True, "result": result})
    return 0


if __name__ == "__main__":
    sys.exit(main())
