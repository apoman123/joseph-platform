# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Replay of the shared order-book fixtures in ``fixtures/books/``.

The Rust suite (``joseph-market-feeds`` ``depth::fixtures``) replays the
same files, so both services must reach the same contract JSON. A case
lists ``messages`` (``transport`` ``ws`` or ``rest``, ``received_at_ms``,
``text`` and an optional REST ``status``), the expected ``outcomes`` (one
per message: ``skipped`` when it holds no update, ``error`` when it is
rejected, otherwise each update's ``changed``, ``ignored`` or sync-loss
reason joined by ``+``), the ``view`` to take and the expected contract
``book``. ``params`` holds venue settings and ``live_depth`` overrides the
feed's depth.
"""

from __future__ import annotations

import json
import pathlib
from collections.abc import Callable
from typing import Any

import pytest

from joseph.domain import errors
from joseph.domain import instruments
from joseph.market_data.adapters.depth import common
from joseph.market_data.domain import local_book

_FIXTURES = pathlib.Path(__file__).resolve().parents[4] / "fixtures" / "books"

Rest = Callable[[int, str, int], local_book.BookSnapshot]
"""Parses a REST reply ``(status, body, received_at_ms)``."""


class BookFixtures:
    """Loads and replays the shared order-book fixtures."""

    def cases(self, venue: str) -> list[tuple[str, dict[str, Any]]]:
        """Returns the cases of ``venue`` as ``(file name, case)`` pairs.

        Args:
            venue: Fixture directory name.

        Returns:
            Cases sorted by file name.
        """
        paths = sorted((_FIXTURES / venue).glob("*.json"))
        assert paths, f"no fixtures for {venue}"
        return [
            (path.name, json.loads(path.read_text(encoding="utf-8")))
            for path in paths
        ]

    def replay(  # noqa: PLR0913 - mirrors the Rust harness
        self,
        name: str,
        case: dict[str, Any],
        decoder: common.Decoder,
        rest: Rest,
        rule: local_book.SequenceRule,
        live_depth: int,
    ) -> None:
        """Replays ``case`` and checks its outcomes and final view.

        Args:
            name: File name for messages.
            case: Fixture case.
            decoder: Venue decoder of one connection.
            rest: Venue REST parser.
            rule: Numbering rule of the book.
            live_depth: Levels kept unless the case overrides it.
        """
        instrument = instruments.InstrumentId.parse(case["instrument_id"])
        book = local_book.LocalBook(rule, case.get("live_depth", live_depth))
        outcomes = []
        for message in case["messages"]:
            at, text = message["received_at_ms"], message["text"]
            try:
                if message["transport"] == "rest":
                    updates: list[local_book.BookUpdate] = [
                        rest(message.get("status", 200), text, at)
                    ]
                else:
                    updates = decoder.frame(text, at)
            except errors.JosephError:
                outcomes.append("error")
                continue
            if not updates:
                outcomes.append("skipped")
                continue
            results = []
            for update in updates:
                try:
                    results.append(book.apply(update).value)
                except local_book.OutOfSyncError as err:
                    results.append(err.reason.value)
            outcomes.append("+".join(results))
        assert outcomes == case["outcomes"], name
        view = case["view"]
        actual = book.view(
            instrument,
            view["source"],
            view["depth"],
            view["now_ms"],
            view["stale_after_ms"],
        )
        assert actual.to_contract() == case["book"], name


@pytest.fixture
def book_fixtures() -> BookFixtures:
    """Returns the shared order-book fixture loader.

    Returns:
        Loader.
    """
    return BookFixtures()
