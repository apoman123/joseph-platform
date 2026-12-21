# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Python script worker of the Rust Market service.

The Rust Market service owns the scripts API, scheduling, storage and market
data; this process only imports the trusted built-in and plugin
``joseph_script`` classes (the Python service's catalog) and runs host-built
bundles on them with ``joseph.scripts.worker.run_class``, exactly as the
Python service's catalog processes do. It never executes source text: for
tenant scripts it only parses and validates source with the Python
service's own models (``ast`` and pydantic), while the source itself runs in
the isolated Docker runner.

Protocol: one JSON object per line. The worker writes ``{"op": "ready"}``
once its catalog is built (or ``{"op": "failed", "error"}``), then answers
each request line with one reply line carrying the request ``id``:

* ``{"id", "op": "catalog"}`` returns ``{"scripts": [...], "failures":
  [...], "aliases": {...}}``: each script is the catalog ``describe()`` plus
  ``source``, ``periods`` and ``language``; ``aliases`` maps each retired
  catalog id to its ``Alias.describe()``.
* ``{"id", "op": "run", "script_id", "bundle", "timeout_s"}`` returns the
  worker result of ``run_class``, failing with ``Expired`` past
  ``timeout_s`` seconds. With ``_checkpoint_enabled`` "raw" (the host's
  result cache), the snapshot of an INCREMENTAL indicator travels as
  base64 of its raw pickle in ``_checkpoint``, both ways: the Python
  service keeps the same raw bytes in its own memory. The host only stores
  and returns it; a snapshot that does not decode is ignored.
* ``{"id", "op": "ping"}`` returns ``{}``.
* ``{"id", "op": "check_script", "script"}`` validates a ``ScriptInput``
  body: ``{"errors": [{"loc", "msg"}]}`` for request validation errors,
  else ``{"script_json", "source_error", "source_diagnostics"}``
  (``validate_source``'s message and its diagnostics, or nulls).
* ``{"id", "op": "declare", "script_json", "declarations"}`` applies class
  declarations read in the runner (``apply_declarations``);
  ``{"id", "op": "imported", "script_json", "described"}`` also renames the
  script to its class ``ID`` (``imported_script``). Both return
  ``{"script_json", "source_hash"}`` or ``{"error"}``.
* ``{"id", "op": "version", "script_json", "version", "created_at_ms"}``
  returns the stored ``ScriptVersion`` body, ``{"body_json",
  "source_hash"}``.
* ``{"id", "op": "pine_declare", "script_json", "declaration"}`` applies a
  Pine declaration the Rust host compiled (``pine.apply_declaration``):
  ``{"script_json"}`` or ``{"error"}``.
* ``{"id", "op": "analyze_import", "body"}`` validates a ``ScriptImport``
  (``{"errors"}``) and analyzes its files (``importer.analyze``):
  ``{"candidates": [{"path", "kind", "class_name", "modules", "error",
  "script_json"}], "skipped": [{"path", "reason"}], "files", "bytes"}``.

Replies are ``{"id", "ok": true, "result"}`` or ``{"id", "ok": false,
"error": "Type: message"}``. The protocol uses a private copy of the
original standard output; scripts and plugins that print write to standard
error instead, so they cannot corrupt it.
"""

from __future__ import annotations

import base64
import binascii
import contextlib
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
        JSON text with the model's field order; integer bounds stay
        integers, as ``CatalogInput`` keeps them.
    """
    described = entry.describe()
    inputs = {}
    for name, spec in described["inputs"].items():
        inputs[name] = {field: spec.get(field) for field in _INPUT_FIELDS}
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


def _run(worker: Any, cls: type, bundle: dict[str, Any]) -> dict[str, Any]:
    """Runs a catalog class, carrying raw snapshots as base64 text.

    Args:
        worker: The ``joseph.scripts.worker`` module.
        cls: Catalog class.
        bundle: Host-built bundle, with an optional base64 ``_checkpoint``
            when ``_checkpoint_enabled`` is "raw".

    Returns:
        The worker result; a raw ``_checkpoint`` as base64 text.
    """
    raw = bundle.get("_checkpoint_enabled") == "raw"
    token = bundle.pop("_checkpoint", None)
    if raw and isinstance(token, str):
        with contextlib.suppress(binascii.Error, ValueError):
            bundle["_checkpoint"] = base64.b64decode(token, validate=True)
    result = worker.run_class(cls, bundle)
    if raw and isinstance(result.get("_checkpoint"), bytes):
        result["_checkpoint"] = base64.b64encode(result["_checkpoint"]).decode()
    return result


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


def _field_errors(exc: Any) -> dict[str, Any]:
    """Lists a pydantic error's locations as FastAPI reports request bodies.

    Args:
        exc: ``pydantic.ValidationError``.

    Returns:
        ``{"errors": [{"loc", "msg"}]}`` with ``body`` first in each loc.
    """
    return {
        "errors": [
            {"loc": ["body", *error["loc"]], "msg": str(error["msg"])}
            for error in exc.errors()
        ]
    }


def _check_script(data: Any) -> dict[str, Any]:
    """Validates a ``ScriptInput`` body and its source without running it.

    Args:
        data: Decoded request body.

    Returns:
        Field errors, or the script JSON, the source error and its
        diagnostics (or Nones).
    """
    import pydantic  # noqa: PLC0415 - Imported after the protocol stream is private.

    from joseph.domain import errors  # noqa: PLC0415 - Same as above.
    from joseph.scripts import models  # noqa: PLC0415 - Same as above.

    try:
        script = models.ScriptInput.model_validate(data)
    except pydantic.ValidationError as exc:
        return _field_errors(exc)
    source_error = None
    source_diagnostics = None
    try:
        models.validate_source(script)
    except errors.ScriptError as exc:
        source_error = exc.message
        source_diagnostics = exc.diagnostics
    except errors.ValidationFailedError as exc:
        source_error = exc.message
    return {
        "script_json": script.model_dump_json(),
        "source_error": source_error,
        "source_diagnostics": source_diagnostics,
    }


def _declared(script_json: str, raw: Any, *, imported: bool) -> dict[str, Any]:
    """Applies class declarations, renaming imported scripts to their ID.

    Args:
        script_json: ``ScriptInput`` JSON.
        raw: Declarations (``declare``) or the runner's description
            (``imported``).
        imported: Whether this is an imported script.

    Returns:
        The declared script JSON and its content hash, or an error.
    """
    from joseph.domain import errors  # noqa: PLC0415 - Imported after the protocol stream is private.
    from joseph.scripts import models  # noqa: PLC0415 - Same as above.
    from joseph.scripts import repository  # noqa: PLC0415 - Same as above.
    from joseph.scripts import service  # noqa: PLC0415 - Same as above.

    script = models.ScriptInput.model_validate_json(script_json)
    try:
        if imported:
            declared = service.imported_script(script, raw)
        else:
            declared = service.apply_declarations(script, raw)
    except errors.ValidationFailedError as exc:
        return {"error": exc.message}
    return {
        "script_json": declared.model_dump_json(),
        "source_hash": repository.content_hash(declared),
    }


def _pine_declare(script_json: str, declaration: Any) -> dict[str, Any]:
    """Takes a Pine version's settings from its compiled declaration.

    Args:
        script_json: ``ScriptInput`` JSON.
        declaration: The declaration the Rust host compiled.

    Returns:
        The declared script JSON, or an error.
    """
    from joseph.domain import errors  # noqa: PLC0415 - Imported after the protocol stream is private.
    from joseph.scripts import models  # noqa: PLC0415 - Same as above.
    from joseph.scripts import pine  # noqa: PLC0415 - Same as above.

    from joseph.scripts import repository  # noqa: PLC0415 - Same as above.

    script = models.ScriptInput.model_validate_json(script_json)
    try:
        declared = pine.apply_declaration(script, declaration)
    except errors.ValidationFailedError as exc:
        return {"error": exc.message}
    return {
        "script_json": declared.model_dump_json(),
        "source_hash": repository.content_hash(declared),
    }


def _version(
    script_json: str, version: int, created_at_ms: int
) -> dict[str, Any]:
    """Builds the stored body of a new immutable version.

    Args:
        script_json: ``ScriptInput`` JSON.
        version: New version number.
        created_at_ms: Creation time.

    Returns:
        ``ScriptVersion`` JSON and its content hash.
    """
    from joseph.scripts import models  # noqa: PLC0415 - Imported after the protocol stream is private.
    from joseph.scripts import repository  # noqa: PLC0415 - Same as above.

    script = models.ScriptInput.model_validate_json(script_json)
    row = models.ScriptVersion(
        **script.model_dump(exclude={"expected_version"}),
        version=version,
        source_hash=repository.content_hash(script),
        created_at_ms=created_at_ms,
    )
    return {"body_json": row.model_dump_json(), "source_hash": row.source_hash}


def _analyze_import(body: Any) -> dict[str, Any]:
    """Validates and analyzes an import as ``ScriptService.import_files``.

    Args:
        body: Decoded ``ScriptImport`` request body.

    Returns:
        Field errors, or the analyzed script files and skipped files.
    """
    import pydantic  # noqa: PLC0415 - Imported after the protocol stream is private.

    from joseph.domain import errors  # noqa: PLC0415 - Same as above.
    from joseph.scripts import importer  # noqa: PLC0415 - Same as above.
    from joseph.scripts import models  # noqa: PLC0415 - Same as above.
    from joseph.scripts import service  # noqa: PLC0415 - Same as above.

    try:
        request = models.ScriptImport.model_validate(body)
    except pydantic.ValidationError as exc:
        return _field_errors(exc)
    analysis = importer.analyze(
        [(item.path, item.source) for item in request.files]
    )
    candidates = []
    for candidate in analysis.scripts:
        row: dict[str, Any] = {
            "path": candidate.path,
            "kind": candidate.kind,
            "class_name": candidate.class_name,
            "modules": len(candidate.modules),
            "error": candidate.error,
            "script_json": None,
        }
        if candidate.error is None:
            try:
                script = service.candidate_script(candidate)
                models.validate_source(script)
                row["script_json"] = script.model_dump_json()
            except pydantic.ValidationError as exc:
                row["error"] = str(exc.errors()[0]["msg"])
            except errors.ValidationFailedError as exc:
                row["error"] = exc.message
        candidates.append(row)
    return {
        "candidates": candidates,
        "skipped": [
            {"path": path, "reason": reason}
            for path, reason in analysis.skipped
        ],
        "files": len(request.files),
        "bytes": sum(len(item.source.encode()) for item in request.files),
    }


def _tenant_op(op: object, request: dict[str, Any]) -> dict[str, Any]:
    """Answers a ``ping`` or one of the tenant-script operations.

    Args:
        op: Operation name.
        request: Request with the operation's fields.

    Returns:
        The operation's result.

    Raises:
        ValueError: For an unknown operation.
    """
    if op == "ping":
        return {}
    if op == "check_script":
        return _check_script(request["script"])
    if op in {"declare", "imported"}:
        return _declared(
            str(request["script_json"]),
            request.get("declarations", request.get("described")),
            imported=op == "imported",
        )
    if op == "version":
        return _version(
            str(request["script_json"]),
            int(request["version"]),
            int(request["created_at_ms"]),
        )
    if op == "analyze_import":
        return _analyze_import(request["body"])
    if op == "pine_declare":
        return _pine_declare(
            str(request["script_json"]), request["declaration"]
        )
    raise ValueError(f"unknown op {op!r}")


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
                    "aliases": {
                        script_id: alias.describe()
                        for script_id, alias in catalog.aliases_of().items()
                    },
                }
            elif op == "run":
                entry = catalog.get(str(request["script_id"]))
                limit = float(request.get("timeout_s") or 0)
                # SIGALRM is Unix-only; the Rust pool enforces the same
                # limit itself (it kills the worker past the grace), so a
                # platform without SIGALRM skips the driver-side alarm.
                # getattr, not direct access: the Windows signal module
                # lacks these names entirely.
                alarm = getattr(signal, "SIGALRM", None)
                timer = getattr(signal, "ITIMER_REAL", None)
                arm = getattr(signal, "setitimer", None)
                if (
                    limit > 0
                    and alarm is not None
                    and arm is not None
                    and timer is not None
                ):
                    signal.signal(alarm, _expired)
                    arm(timer, limit)
                try:
                    result = _run(worker, entry.cls, request["bundle"])
                finally:
                    if timer is not None and arm is not None:
                        arm(timer, 0)
            else:
                result = _tenant_op(op, request)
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
