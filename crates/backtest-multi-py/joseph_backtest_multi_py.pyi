# SPDX-License-Identifier: MIT
"""Type stub of the native cross-instrument backtest aggregation bindings.

Requests and replies are JSON text: the request carries the multi-run
window (``from_ms``, ``to_ms``), ``periods_per_year``, ``rf``,
``account_currency`` and one entry per instrument (``instrument_id``,
``venue``, ``asset_class``, ``market_type``, ``initial_equity``,
``equity_curve`` points and ``trades``); the reply is the frozen
aggregate-bundle contract (``meta``, ``headline``, ``per_symbol``,
``leaderboard``, ``correlation``, ``contributions``, ``breakdown``,
``tags``, ``exposure``, ``open_trades`` and ``drawdown``).
"""

__version__: str


def multi_bundle(json: str) -> str:
    """Computes the aggregate report bundle for a multi-run request.

    Args:
        json: JSON with ``from_ms``/``to_ms`` (epoch milliseconds),
            ``periods_per_year``, ``rf`` (default 0), ``account_currency``
            and a non-empty ``instruments`` array; each entry carries
            ``instrument_id``, ``venue``, ``asset_class``, ``market_type``,
            ``initial_equity``, ``equity_curve`` (``[time_ms, equity]``
            pairs, oldest first) and ``trades``.

    Returns:
        JSON aggregate bundle; ``{"error": "…"}`` for a malformed request.
        Every non-finite metric is ``null``.
    """


def version() -> str:
    """Returns the bindings' crate version."""