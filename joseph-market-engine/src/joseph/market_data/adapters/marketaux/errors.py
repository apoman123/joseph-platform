# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Domain errors of the Marketaux news adapter.

``MarketauxNotConfiguredError`` carries the contract code
``VENUE_UNAVAILABLE``, which ``joseph.api.errors`` renders as HTTP 503,
so a missing token answers a clean "not configured" response instead of
a crash or a 400.
"""

from __future__ import annotations

from joseph.domain import errors


class MarketauxNotConfiguredError(errors.VenueUnavailableError):
    """The Marketaux news API token is missing from the environment.

    The message names ``JOSEPH_MARKETAUX_API_KEY`` and the free tier, so
    the rendered 503 ``ErrorResponse`` tells the operator exactly which
    variable to set.

    Attributes:
        retryable: ``False``: setting the token is an operator action,
            not something retrying the same request can achieve.
    """

    retryable = False
