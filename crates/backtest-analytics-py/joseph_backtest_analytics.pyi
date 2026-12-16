# SPDX-License-Identifier: MIT
"""Type stub of the native backtest analytics bindings.

Requests and replies are JSON text: the request carries the return series
(``returns`` + ``timestamps``, optional ``benchmark`` +
``benchmark_timestamps``, ``periods_per_year``, ``rf`` and an optional
``meta`` passthrough); the reply is the frozen metrics-contract bundle
(``schema_version`` 1: meta, categories, metrics, series, drawdown_details).
"""

__version__: str


def metrics_bundle(request: str) -> str:
    """Computes the metrics bundle for a request.

    Args:
        request: JSON with ``returns`` (array of numbers), ``timestamps``
            (array of ``YYYY-MM-DD[ HH:MM:SS]`` strings), optional
            ``benchmark``/``benchmark_timestamps``, ``periods_per_year``
            (default 252), ``rf`` (default 0) and optional ``meta``.

    Returns:
        JSON metrics bundle; ``{"error": "…"}`` for a malformed request.
        Benchmark-dependent metrics are ``null`` without a benchmark.
    """


def version() -> str:
    """Returns the bindings' crate version."""