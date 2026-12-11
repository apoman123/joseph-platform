# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Watchlist request and response models and their rules.

The models mirror ``watchlist.schema.json``. Request models check only the
JSON types; ``normalize`` applies the limits with the messages the Rust
Market service repeats word for word (``crates/market-engine/src/
watchlists.rs``), so both services refuse the same input alike.
"""

from __future__ import annotations

import re
from collections.abc import Sequence

import pydantic

from joseph.domain import errors

MAX_NAME = 64
"""Longest list name or section title, in characters."""

MAX_SECTIONS = 50
"""Most sections of one list."""

MAX_INSTRUMENTS = 1000
"""Most instruments of one list."""

MAX_WATCHLISTS = 50
"""Most lists of one user."""

_SECTION_ID = re.compile(r"[A-Za-z0-9_-]{1,32}")
_INSTRUMENT_ID = re.compile(
    r"(bybit|okx|coinbase|kraken|deriv|binance|hyperliquid|lighter"
    r"|bitget|mexc|twse|tpex|nasdaq|nyse|cboe|treasury|mock)"
    r":(perp|spot|future|stock|etf|rate):[A-Za-z0-9._/-]{1,64}"
)
INSTRUMENT_EXAMPLE = "an instrument id such as binance:perp:BTCUSDT"
"""How a refusal describes the instrument ids it expects."""


class _Strict(pydantic.BaseModel):
    """A request model that refuses unknown fields."""

    model_config = pydantic.ConfigDict(extra="forbid")


class WatchlistSectionInput(_Strict):
    """A section to save.

    Attributes:
        section_id: Section id, or None to have one assigned.
        title: Heading; empty only for the first section.
        collapsed: Whether the Terminal shows it folded.
        instrument_ids: Instruments in order.
    """

    section_id: str | None = None
    title: str = ""
    collapsed: bool = False
    instrument_ids: list[str] = pydantic.Field(default_factory=list)


class WatchlistInput(_Strict):
    """Body of ``POST /v1/watchlists`` and ``PUT /v1/watchlists/{id}``.

    Attributes:
        name: List name, 1 to 64 characters.
        sections: Sections, or None to keep (or, for a new list, create
            one empty untitled) section.
        revision: On ``PUT``, the revision the change was made from; a
            newer stored revision answers 409.
    """

    name: str
    sections: list[WatchlistSectionInput] | None = None
    revision: int | None = None


class WatchlistItemInput(_Strict):
    """Body of ``POST /v1/watchlists/{id}/items``.

    Attributes:
        instrument_id: Instrument to append.
        section_id: Section to append to, or None for the last one.
    """

    instrument_id: str
    section_id: str | None = None


class WatchlistSection(pydantic.BaseModel):
    """A saved section (contract ``WatchlistSection``).

    Attributes:
        section_id: Section id.
        title: Heading; empty for an untitled first section.
        collapsed: Whether the Terminal shows it folded.
        instrument_ids: Instruments in order.
    """

    section_id: str
    title: str
    collapsed: bool
    instrument_ids: list[str]


class Watchlist(pydantic.BaseModel):
    """A saved watchlist (contract ``Watchlist``).

    Attributes:
        watchlist_id: ``wl_`` and 16 hexadecimal digits.
        name: List name.
        sections: Sections in order.
        revision: Grows by one on every change.
        created_at_ms: Creation time.
        updated_at_ms: Time of the last change.
    """

    watchlist_id: str
    name: str
    sections: list[WatchlistSection]
    revision: int
    created_at_ms: int
    updated_at_ms: int

    def instrument_ids(self) -> list[str]:
        """Lists the instruments of every section in order.

        Returns:
            Instrument ids.
        """
        found: list[str] = []
        for section in self.sections:
            found.extend(section.instrument_ids)
        return found


class WatchlistList(pydantic.BaseModel):
    """The caller's watchlists (contract ``WatchlistList``).

    Attributes:
        watchlists: Lists, oldest first.
        as_of_ms: Service time of the answer.
    """

    watchlists: list[Watchlist]
    as_of_ms: int


def valid_instrument_id(text: str) -> bool:
    """Tells whether a text is a canonical instrument id.

    Args:
        text: Candidate id.

    Returns:
        True when it matches the contract ``InstrumentId`` pattern.
    """
    return _INSTRUMENT_ID.fullmatch(text) is not None


def valid_section_id(text: str) -> bool:
    """Tells whether a text is a section id.

    Args:
        text: Candidate id.

    Returns:
        True for 1 to 32 ASCII letters, digits, ``_`` or ``-``.
    """
    return _SECTION_ID.fullmatch(text) is not None


def normalize_name(name: str) -> str:
    """Checks a list name.

    Args:
        name: Requested name.

    Returns:
        The name without surrounding spaces.

    Raises:
        errors.ValidationFailedError: If it is empty or too long.
    """
    name = name.strip()
    if not 1 <= len(name) <= MAX_NAME:
        raise errors.ValidationFailedError(
            f"name must have 1 to {MAX_NAME} characters"
        )
    return name


def normalize_sections(  # noqa: PLR0912 - The rules read best in one pass.
    sections: Sequence[WatchlistSectionInput],
) -> list[WatchlistSection]:
    """Checks sections and assigns the missing section ids.

    Args:
        sections: Requested sections.

    Returns:
        The sections with titles stripped and every id set: a missing id
        becomes ``s<n>`` with the smallest unused ``n``.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    if not 1 <= len(sections) <= MAX_SECTIONS:
        raise errors.ValidationFailedError(
            f"a watchlist has 1 to {MAX_SECTIONS} sections"
        )
    used: set[str] = set()
    listed: set[str] = set()
    for i, section in enumerate(sections):
        if section.section_id is not None:
            if not valid_section_id(section.section_id):
                raise errors.ValidationFailedError(
                    f"sections[{i}].section_id must be 1 to 32 letters, "
                    "digits, _ or -"
                )
            if section.section_id in used:
                raise errors.ValidationFailedError(
                    f"section id {section.section_id} is used twice"
                )
            used.add(section.section_id)
        title = section.title.strip()
        if len(title) > MAX_NAME:
            raise errors.ValidationFailedError(
                f"sections[{i}].title must have at most {MAX_NAME} characters"
            )
        if i > 0 and not title:
            raise errors.ValidationFailedError(
                f"sections[{i}].title is empty; only the first section may "
                "be untitled"
            )
        for j, item in enumerate(section.instrument_ids):
            if not valid_instrument_id(item):
                raise errors.ValidationFailedError(
                    f"sections[{i}].instrument_ids[{j}] is not "
                    f"{INSTRUMENT_EXAMPLE}"
                )
            if item in listed:
                raise errors.ValidationFailedError(f"{item} is listed twice")
            listed.add(item)
    if len(listed) > MAX_INSTRUMENTS:
        raise errors.ValidationFailedError(
            f"a watchlist holds at most {MAX_INSTRUMENTS} instruments"
        )
    result = []
    number = 1
    for section in sections:
        section_id = section.section_id
        if section_id is None:
            while f"s{number}" in used:
                number += 1
            section_id = f"s{number}"
            used.add(section_id)
        result.append(
            WatchlistSection(
                section_id=section_id,
                title=section.title.strip(),
                collapsed=section.collapsed,
                instrument_ids=list(section.instrument_ids),
            )
        )
    return result
