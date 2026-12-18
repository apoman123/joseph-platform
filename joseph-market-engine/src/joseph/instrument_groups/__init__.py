# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Preset and user-defined instrument groups, resolved in Rust.

The package wraps the ``joseph_instrument_groups_py`` binding: preset
metadata and membership rules live in the Rust crate, and the service
here supplies what the rules consume at run time — the live instrument
list from the registry, CoinGecko market caps for top-N groups and the
licensed S&P 500 constituent file — before calling the resolver. Every
resolution is stamped with its time and cached for a five-minute TTL.
User-defined groups follow the watchlist pattern
(``joseph/watchlists``): they belong to a tenant's user, carry a
revision, and resolve through the same service.
"""
