# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Instrument-group request and response models and their rules.

The models follow the watchlist conventions (``joseph/watchlists/models.py``):
request bodies refuse unknown fields, normalization applies the limits with
the messages the API repeats verbatim, and saved rows carry a ``revision``
that grows by one on every change. Preset metadata and rule snapshots come
from the Rust resolver binding, never from Python copies.
"""

from __future__ import annotations

from collections.abc import Sequence

import pydantic

from joseph.domain import errors
from joseph.domain import instruments

MAX_NAME = 64
"""Longest group name, in characters."""

MAX_DESCRIPTION = 200
"""Longest group description, in characters."""

MAX_INSTRUMENTS = 1000
"""Most instruments of one user group."""

MAX_USER_GROUPS = 50
"""Most user groups of one user."""

INSTRUMENT_EXAMPLE = "an instrument id such as binance:perp:BTCUSDT"
"""How a refusal describes the instrument ids it expects."""


class _Strict(pydantic.BaseModel):
    """A request model that refuses unknown fields."""

    model_config = pydantic.ConfigDict(extra="forbid")


class PresetSummary(pydantic.BaseModel):
    """One preset group as listed by the API (contract ``PresetSummary``).

    Attributes:
        group_id: Stable preset id such as ``crypto-top-n``.
        name: Human-readable name.
        description: One line on what the group covers.
        rule_kind: How membership resolves (``static_ids``,
            ``top_n_by_market_cap``, ``index_constituents`` or
            ``asset_class_filter``).
    """

    group_id: str
    name: str
    description: str
    rule_kind: str


class ResolvedGroup(pydantic.BaseModel):
    """One resolved group (contract ``ResolvedGroup``).

    Attributes:
        group_id: The group the members were resolved for.
        members: Resolved instrument ids in the resolver's order.
        resolved_at_ms: When the membership was resolved, UTC epoch
            milliseconds; a cached answer keeps its own stamp.
        rule: The rule snapshot as it resolved, straight from Rust.
    """

    group_id: str
    members: list[str]
    resolved_at_ms: int
    rule: dict[str, object]


class UserGroupInput(_Strict):
    """Body of ``POST /v1/instrument-groups`` and its ``PUT``.

    Attributes:
        name: Group name, 1 to 64 characters.
        description: Free text; None keeps the stored one on a ``PUT``.
        preset_id: Preset the group mirrors, or None for an explicit set.
        instrument_ids: Explicit member ids; exactly one of this list or
            ``preset_id`` is required, and None keeps the stored source on
            a ``PUT``.
        revision: On ``PUT``, the revision the change was made from; a
            newer stored revision answers 409.
    """

    name: str
    description: str | None = None
    preset_id: str | None = None
    instrument_ids: list[str] | None = None
    revision: int | None = None


class UserGroup(pydantic.BaseModel):
    """A saved user group (contract ``UserGroup``).

    Attributes:
        group_id: ``ug_`` and 16 hexadecimal digits.
        name: Group name.
        description: Free text; empty when unset.
        preset_id: Preset the group mirrors, or None.
        instrument_ids: Explicit members in order; empty for a preset
            reference.
        revision: Grows by one on every change.
        created_at_ms: Creation time.
        updated_at_ms: Time of the last change.
    """

    group_id: str
    name: str
    description: str
    preset_id: str | None
    instrument_ids: list[str]
    revision: int
    created_at_ms: int
    updated_at_ms: int


class InstrumentGroupList(pydantic.BaseModel):
    """The group catalogue for one caller (contract ``InstrumentGroupList``).

    Attributes:
        presets: System presets in the crate's declaration order.
        user_groups: The caller's own groups, oldest first.
        as_of_ms: Service time of the answer.
    """

    presets: list[PresetSummary]
    user_groups: list[UserGroup]
    as_of_ms: int


def valid_instrument_id(text: str) -> bool:
    """Tells whether a text is a canonical instrument id.

    Args:
        text: Candidate id.

    Returns:
        True when it parses to a contract ``InstrumentId``.
    """
    try:
        instruments.InstrumentId.parse(text)
    except ValueError:
        return False
    return True


def normalize_name(name: str) -> str:
    """Checks a group name.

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


def normalize_description(description: str) -> str:
    """Checks a group description.

    Args:
        description: Requested free text.

    Returns:
        The description without surrounding spaces.

    Raises:
        errors.ValidationFailedError: If it is too long.
    """
    description = description.strip()
    if len(description) > MAX_DESCRIPTION:
        raise errors.ValidationFailedError(
            f"description must have at most {MAX_DESCRIPTION} characters"
        )
    return description


def normalize_source(
    preset_id: str | None,
    instrument_ids: Sequence[str],
) -> tuple[str | None, list[str]]:
    """Checks the membership source of a user group.

    Exactly one source is required: a preset reference or an explicit id
    list. Ids are checked against the contract ``InstrumentId`` pattern
    and must not repeat.

    Args:
        preset_id: Requested preset id, or None.
        instrument_ids: Requested member ids.

    Returns:
        The preset id without surrounding spaces (or None) and the
        validated ids in order.

    Raises:
        errors.ValidationFailedError: On the first broken rule.
    """
    preset = preset_id.strip() if preset_id is not None else None
    if not preset:
        preset = None
    if preset is not None and instrument_ids:
        raise errors.ValidationFailedError(
            "a group takes a preset_id or instrument_ids, not both"
        )
    if len(instrument_ids) > MAX_INSTRUMENTS:
        raise errors.ValidationFailedError(
            f"a group holds at most {MAX_INSTRUMENTS} instruments"
        )
    seen: set[str] = set()
    for index, item in enumerate(instrument_ids):
        if not valid_instrument_id(item):
            raise errors.ValidationFailedError(
                f"instrument_ids[{index}] is not {INSTRUMENT_EXAMPLE}"
            )
        if item in seen:
            raise errors.ValidationFailedError(f"{item} is listed twice")
        seen.add(item)
    if preset is None and not instrument_ids:
        raise errors.ValidationFailedError(
            "a group needs a preset_id or instrument_ids"
        )
    return preset, list(instrument_ids)
