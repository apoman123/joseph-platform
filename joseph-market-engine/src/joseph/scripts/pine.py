# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Pine Script versions: compile, declare and run through the Rust engine.

The Pine engine (``crates/pine``) and Joseph's host for it
(``crates/pine-host``) are Rust; this module reaches them through the
``joseph_pine`` extension module (``crates/pine-py``, the market engine's
``rust`` extra). The Rust Market service calls the same host code
directly, and requests and replies are the same JSON text, so a Pine
script gives byte-identical results in either service.

Pine has no I/O and the engine is memory-safe Rust: it cannot open files,
sockets or processes, and it bounds loop iterations and time per bar, the
history it keeps and the drawings and collections a script allocates. A
run therefore needs no Docker sandbox; it runs in this process on a worker
thread with the GIL released, under a wall-clock timeout the engine
enforces between bars.
"""

from __future__ import annotations

import asyncio
import importlib
import json
from collections.abc import Mapping
from typing import Any
from typing import Protocol
from typing import cast

from joseph.domain import errors
from joseph.scripts import models

MODULE = "joseph_pine"
"""Import name of the Rust extension module."""

TIMEOUT_S = 10.0
"""Wall-clock limit of one Pine run, in seconds."""

GRAPH_NODES = 64
"""Most library versions one resolved import graph holds."""

GRAPH_BYTES = 1_000_000
"""Most source bytes one resolved import graph holds."""

GRAPH_DEPTH = 16
"""Deepest library import chain."""

UNAVAILABLE = (
    "Pine scripts need the market engine's rust extra (the joseph_pine "
    "extension); install it with `uv sync --extra rust`"
)
"""Message of a Pine request without the extension."""


class _Engine(Protocol):
    """The functions of the ``joseph_pine`` extension module."""

    def compile(self, request: str) -> str:
        """Compiles Pine source.

        Args:
            request: JSON compile request.

        Returns:
            The JSON report.
        """

    def run(self, request: str) -> str:
        """Runs a Pine script.

        Args:
            request: JSON run bundle.

        Returns:
            The JSON outcome.
        """

    def imports(self, source: str) -> str:
        """Lists imported library paths.

        Args:
            source: Pine source.

        Returns:
            A JSON array of paths.
        """

    def library_script_id(self, path: str) -> str | None:
        """Maps an unpinned import path to a tenant script id.

        Args:
            path: ``publisher/name/version``.

        Returns:
            The script id, or None.
        """


def _engine() -> _Engine:
    """Imports the extension module.

    Returns:
        The module.

    Raises:
        errors.UnsupportedError: If the extension is not installed.
    """
    try:
        return cast(_Engine, importlib.import_module(MODULE))
    except ImportError:
        raise errors.UnsupportedError(UNAVAILABLE) from None


def available() -> bool:
    """Tells whether the Pine engine extension is installed.

    Returns:
        True when ``joseph_pine`` imports.
    """
    try:
        _engine()
    except errors.UnsupportedError:
        return False
    return True


def imports(source: str) -> list[str]:
    """Lists the library paths a Pine source imports.

    Args:
        source: Pine source.

    Returns:
        ``publisher/name/version`` paths in order, once each.
    """
    return cast(list[str], json.loads(_engine().imports(source)))


def library_script_id(path: str) -> str | None:
    """Maps an unpinned import path to the tenant script id it names.

    Args:
        path: ``publisher/name/version``.

    Returns:
        The name as a script slug; None for a bundled library or an
        invalid path.
    """
    return _engine().library_script_id(path)


def library_version(path: str) -> int:
    """Reads the version of an import path.

    Args:
        path: ``publisher/name/version``.

    Returns:
        The version, or 0 when it does not parse.
    """
    version = path.rsplit("/", 1)[-1]
    return int(version) if version.isdigit() else 0


def compile_source(
    script: models.ScriptInput,
    libraries: Mapping[str, str],
    instrument: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """Compiles a Pine version without running it.

    Args:
        script: The version; its kind is checked against the declaration.
        libraries: Library sources by import path.
        instrument: Contract instrument to compile for; DEMO when None.

    Returns:
        The report: ``valid``, ``message``, ``diagnostics`` and the
        ``declaration`` of a valid script.
    """
    request = {
        "source": script.source,
        "script_id": script.script_id,
        "kind": script.kind,
        "libraries": dict(libraries),
        "instrument": dict(instrument) if instrument is not None else None,
    }
    return cast(
        dict[str, Any], json.loads(_engine().compile(json.dumps(request)))
    )


def declaration_of(
    script: models.ScriptInput,
    libraries: Mapping[str, str],
    instrument: Mapping[str, Any] | None = None,
) -> dict[str, Any]:
    """Compiles a Pine version and returns its declaration.

    Args:
        script: The version.
        libraries: Library sources by import path.
        instrument: Contract instrument to compile for, so its requests
            name the chart's symbol; None when there is no chart.

    Returns:
        The declaration, with the compiler's warnings under
        ``diagnostics``.

    Raises:
        errors.ScriptError: If the source does not compile or declares
            another role, with line and column diagnostics.
    """
    report = compile_source(script, libraries, instrument)
    if not report.get("valid"):
        raise errors.ScriptError(
            str(report.get("message") or "invalid Pine source")[:1000],
            diagnostics=models.diagnostics_of(report.get("diagnostics")),
        )
    declaration = dict(report["declaration"])
    declaration["diagnostics"] = models.diagnostics_of(
        report.get("diagnostics")
    )
    return declaration


def apply_declaration(
    script: models.ScriptInput, declaration: Mapping[str, Any]
) -> models.ScriptInput:
    """Takes a Pine version's settings from its declarations.

    The name, overlay, short title, inputs and default input values come
    from the source; the defaults keep values the author set for declared
    inputs.

    Args:
        script: The version as submitted.
        declaration: Its compiled declaration.

    Returns:
        The version to save.

    Raises:
        errors.ValidationFailedError: If a declaration breaks the contract
            (for example more than two hundred inputs).
    """
    try:
        inputs = {
            str(input_id): models.InputSpec.model_validate(spec)
            for input_id, spec in declaration["inputs"]
        }
        pine = models.PineDeclaration.model_validate(
            {
                key: value
                for key, value in declaration.items()
                if key in models.PineDeclaration.model_fields
            }
        )
        defaults = {
            input_id: script.defaults.get(input_id, spec.default)
            for input_id, spec in inputs.items()
        }
        title = str(declaration.get("title") or script.name).strip()
        return models.ScriptInput.model_validate(
            {
                **script.model_dump(exclude={"pine"}),
                "name": title[:120] or script.name,
                "overlay": bool(declaration.get("overlay", script.overlay)),
                "short_title": str(declaration.get("short_title", ""))[:40],
                "inputs": {
                    key: spec.model_dump() for key, spec in inputs.items()
                },
                "defaults": defaults,
                "pine": pine.model_dump(),
            },
            strict=False,
        )
    except Exception as exc:  # noqa: BLE001 - Any malformed declaration is the script's error.
        raise errors.ValidationFailedError(
            f"the Pine declaration does not fit the script contract: {exc}"[
                :500
            ]
        ) from None


def failure(outcome: Mapping[str, Any]) -> errors.ScriptError:
    """Builds the error of a failed run.

    Args:
        outcome: The engine's run outcome with an ``error``.

    Returns:
        A script error with the diagnostics and the run's log lines.
    """
    error = outcome.get("error") or {}
    return errors.ScriptError(
        str(error.get("message") or "the Pine run failed")[:1000],
        diagnostics=models.diagnostics_of(error.get("diagnostics")),
        console=models.console_of(error.get("console")),
    )


async def run(bundle: Mapping[str, Any]) -> dict[str, Any]:
    """Runs a Pine script on a worker thread.

    Args:
        bundle: The run bundle (source, libraries, instrument, timeframe,
            bars, inputs, series, symbols).

    Returns:
        The engine's outcome: ``result``, ``wanted`` and ``error``.
    """
    engine = _engine()
    request = json.dumps({**bundle, "timeout_ms": int(TIMEOUT_S * 1000)})
    reply = await asyncio.to_thread(engine.run, request)
    return cast(dict[str, Any], json.loads(reply))
