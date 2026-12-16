# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The terminal action contract: the operation allowlist and arguments."""

from __future__ import annotations

import pydantic
import pytest

from joseph.mcp import terminal


def test_operation_allowlist_covers_viewport_and_replay_trade() -> None:
    """The viewport and replay-trade operations validate on the transport."""
    viewport = terminal.TerminalAction.model_validate(
        {"operation": "viewport", "arguments": {"action": "set_range"}}
    )
    assert viewport.operation == "viewport"
    assert viewport.command_id is None
    assert viewport.arguments == {"action": "set_range"}
    trade = terminal.TerminalAction.model_validate(
        {"operation": "replay_trade", "arguments": {"side": "buy"}}
    )
    assert trade.operation == "replay_trade"
    assert trade.arguments == {"side": "buy"}


def test_unknown_operations_and_extra_fields_are_refused() -> None:
    """Only the registered operations cross the transport, with no extras."""
    with pytest.raises(pydantic.ValidationError):
        terminal.TerminalAction.model_validate(
            {"operation": "eval", "arguments": {"source": "untrusted"}}
        )
    with pytest.raises(pydantic.ValidationError):
        terminal.TerminalAction.model_validate(
            {"operation": "theme", "arguments": {}, "extra": 1}
        )
    with pytest.raises(pydantic.ValidationError):
        terminal.TerminalAction.model_validate({"arguments": {}})


def test_arguments_default_to_an_empty_object() -> None:
    """An action without arguments carries an empty JSON object."""
    action = terminal.TerminalAction.model_validate({"operation": "theme"})
    assert action.arguments == {}
