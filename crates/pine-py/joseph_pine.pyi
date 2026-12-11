# SPDX-License-Identifier: MIT
"""Type stub of the Rust Pine Script engine bindings.

Requests and replies are JSON text, exactly as the Rust Market service
builds and reads them (``joseph-pine-host``).
"""

__version__: str

def compile(request: str) -> str:
    """Compiles Pine source.

    Args:
        request: JSON ``{"source", "script_id", "kind", "libraries",
            "instrument"}``.

    Returns:
        JSON ``{"valid", "message", "diagnostics", "declaration"}``.
    """

def run(request: str) -> str:
    """Runs a Pine script on a run bundle.

    Args:
        request: JSON run bundle (source, libraries, instrument, timeframe,
            bars, inputs, series, symbols, timeout_ms).

    Returns:
        JSON ``{"result", "wanted", "error"}``.
    """

def imports(source: str) -> str:
    """Returns the JSON array of ``publisher/name/version`` paths imported."""

def library_script_id(path: str) -> str | None:
    """Returns the tenant script id of an unpinned import path, or None."""
