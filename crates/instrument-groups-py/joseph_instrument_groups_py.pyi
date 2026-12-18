# SPDX-License-Identifier: MIT
"""Type stub of the native instrument-group resolver bindings.

Requests and replies are JSON text: the request carries the group spec
(``group``: id, name and rule), the live ``instruments`` list, optional
runtime data (``market_caps``, ``constituents``, ``top_n``) and the required
``resolved_at_ms``; the reply is the resolution (``group_id``, ``members``,
``resolved_at_ms`` and the ``rule`` snapshot).
"""

__version__: str


def resolve_group(json: str) -> str:
    """Resolves one group request.

    Args:
        json: JSON with ``group`` (``id``, ``name``, ``rule``), the live
            ``instruments`` array, optional ``market_caps``/``constituents``/
            ``top_n`` runtime data and ``resolved_at_ms`` (epoch
            milliseconds).

    Returns:
        JSON resolution (``group_id``, ``members``, ``resolved_at_ms``,
        ``rule``); ``{"error": "…"}`` for a malformed request or missing
        runtime data.
    """


def presets() -> str:
    """Returns every preset group definition.

    Returns:
        JSON array of ``{id, name, description, rule}`` objects in the
        crate's declaration order; ``{"error": "…"}`` only if serialization
        fails, which cannot happen for built JSON values.
    """


def version() -> str:
    """Returns the bindings' crate version."""
