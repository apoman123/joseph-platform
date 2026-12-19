# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests of the description rule the group requests enforce.

The limit answers through the store's create and replace paths, the way
the API exercises them: a description past the maximum is refused with
the maximum named in its message, and a valid one is stored stripped.
"""

from __future__ import annotations

import pytest
import sqlalchemy as sa

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import identity
from joseph.instrument_groups import models
from joseph.instrument_groups import store
from joseph.platform import db

_NOW = 1_795_277_530_000
"""Capture time of the venue fixtures; every clock starts here."""

_PRINCIPAL = identity.Principal(tenant_id="t1", user_id="u1")
_BTC = "mock:perp:BTCUSD"


def _engine() -> sa.Engine:
    """Builds a fresh migrated in-memory database.

    Returns:
        The engine.
    """
    return db.create_engine("sqlite://")


def _store() -> store.UserGroupStore:
    """Builds the store on a clock pinned to the capture time.

    Returns:
        The empty store.
    """
    return store.UserGroupStore(_engine(), clock_lib.ManualClock(_NOW).now_ms)


def test_create_with_an_over_long_description_names_the_maximum() -> None:
    """An over-long description is refused on create, naming the maximum."""
    user_groups = _store()
    with pytest.raises(errors.ValidationFailedError) as caught:
        user_groups.create(
            _PRINCIPAL,
            models.UserGroupInput(
                name="Long",
                description="d" * (models.MAX_DESCRIPTION + 1),
                instrument_ids=[_BTC],
            ),
        )
    assert caught.value.message == (
        f"description must have at most {models.MAX_DESCRIPTION} characters"
    )


def test_update_with_an_over_long_description_names_the_maximum() -> None:
    """The same over-long description is refused on replace."""
    user_groups = _store()
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC]),
    )
    with pytest.raises(errors.ValidationFailedError) as caught:
        user_groups.replace(
            _PRINCIPAL,
            created.group_id,
            models.UserGroupInput(
                name="Mine", description="d" * (models.MAX_DESCRIPTION + 1)
            ),
        )
    assert caught.value.message == (
        f"description must have at most {models.MAX_DESCRIPTION} characters"
    )


def test_a_valid_description_is_stored_stripped() -> None:
    """A valid description is stored without its surrounding spaces."""
    user_groups = _store()
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(
            name="Mine", description="  first  ", instrument_ids=[_BTC]
        ),
    )
    assert created.description == "first"
    edited = user_groups.replace(
        _PRINCIPAL,
        created.group_id,
        models.UserGroupInput(name="Mine", description="  second  "),
    )
    assert edited.description == "second"
    assert edited.instrument_ids == [_BTC]
