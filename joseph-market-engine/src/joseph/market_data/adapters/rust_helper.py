# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Validates the origin of the private Rust Market helper.

The helper serves entitlement-protected data without its own access checks
(Market enforces them), so every adapter that reaches it accepts only a bare
HTTP(S) origin: no credentials, path, query or fragment.
"""

from __future__ import annotations

import urllib.parse

from joseph.market_data.adapters import http


def origin(client: http.VenueHttp) -> urllib.parse.SplitResult:
    """Checks that a client targets a bare HTTP(S) helper origin.

    Args:
        client: HTTP client configured from ``JOSEPH_RUST_MARKET_URL``.

    Returns:
        The parsed origin.

    Raises:
        ValueError: If the base URL is not an HTTP(S) origin, or carries
            credentials, a path, a query or a fragment.
    """
    url = urllib.parse.urlsplit(client.base_url)
    if (
        url.scheme not in ("http", "https")
        or not url.hostname
        or url.username is not None
        or url.password is not None
        or url.path
        or url.query
        or url.fragment
    ):
        raise ValueError("JOSEPH_RUST_MARKET_URL must be an HTTP(S) origin")
    return url
