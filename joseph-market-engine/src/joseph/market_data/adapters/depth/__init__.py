# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Venue order-book feeds: REST books and live L2 book connections.

Each module mirrors the Rust ``*_book`` module of ``joseph-market-feeds``
for one venue, so both services return the same contract JSON for the same
venue messages. The shared synthetic fixtures in ``fixtures/books/`` are
replayed by both test suites.
"""
