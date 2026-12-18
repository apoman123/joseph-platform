# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests of the user-group store's edit paths.

The store mirrors the watchlist contract in memory: an edit that names no
new membership source keeps the stored one and bumps the revision, and a
group the caller does not have answers the store's unknown-group error --
including a delete that races the edit between its read and its write.
"""

from __future__ import annotations

import pytest

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import identity
from joseph.instrument_groups import models
from joseph.instrument_groups import store

_NOW = 1_795_277_530_000
"""Capture time of the venue fixtures; every clock starts here."""

_PRINCIPAL = identity.Principal(tenant_id="t1", user_id="u1")
_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"


class _RacingClock:
    """A clock that deletes the stored group while an edit stamps it.

    Attributes:
        store: Store to delete from, set once the group exists.
        group_id: Id of the stored group the clock deletes.
    """

    def __init__(self) -> None:
        """Initializes the clock without a store to race."""
        self.store: store.UserGroupStore | None = None
        self.group_id = ""

    def now_ms(self) -> int:
        """Answers the capture time after dropping the stored group.

        Returns:
            The capture time.
        """
        if self.store is not None:
            self.store.delete(_PRINCIPAL, self.group_id)
        return _NOW


def test_rename_without_a_new_source_keeps_the_stored_membership() -> None:
    """A name-only edit keeps the members and bumps the revision."""
    clock = clock_lib.ManualClock(_NOW)
    user_groups = store.UserGroupStore(clock.now_ms)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC, _ETH]),
    )
    clock.advance(1_000)
    renamed = user_groups.replace(
        _PRINCIPAL,
        created.group_id,
        models.UserGroupInput(name="Renamed", revision=1),
    )
    assert renamed.name == "Renamed"
    assert renamed.preset_id is None
    assert renamed.instrument_ids == [_BTC, _ETH]
    assert renamed.revision == 2
    assert renamed.updated_at_ms == _NOW + 1_000


def test_description_edit_of_a_preset_mirror_keeps_the_preset() -> None:
    """A description-only edit keeps the mirrored preset reference."""
    user_groups = store.UserGroupStore(clock_lib.ManualClock(_NOW).now_ms)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Top", preset_id="crypto-top-n"),
    )
    edited = user_groups.replace(
        _PRINCIPAL,
        created.group_id,
        models.UserGroupInput(name="Top", description="Largest coins"),
    )
    assert edited.description == "Largest coins"
    assert edited.preset_id == "crypto-top-n"
    assert edited.instrument_ids == []
    assert edited.revision == 2


def test_update_of_an_unknown_group_is_not_found() -> None:
    """An id the caller never owned answers the unknown-group error."""
    user_groups = store.UserGroupStore(clock_lib.ManualClock(_NOW).now_ms)
    with pytest.raises(errors.NotFoundError) as caught:
        user_groups.replace(
            _PRINCIPAL,
            "ug_0000000000000000",
            models.UserGroupInput(name="Ghost"),
        )
    assert caught.value.message == (
        "unknown instrument group ug_0000000000000000"
    )
    assert caught.value.code == "NOT_FOUND"


def test_update_racing_a_concurrent_delete_reports_unknown() -> None:
    """A delete landing between the read and the write still 404s."""
    clock = _RacingClock()
    user_groups = store.UserGroupStore(clock.now_ms)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC]),
    )
    clock.store = user_groups
    clock.group_id = created.group_id
    with pytest.raises(errors.NotFoundError) as caught:
        user_groups.replace(
            _PRINCIPAL,
            created.group_id,
            models.UserGroupInput(name="Renamed"),
        )
    assert caught.value.message == (
        f"unknown instrument group {created.group_id}"
    )
