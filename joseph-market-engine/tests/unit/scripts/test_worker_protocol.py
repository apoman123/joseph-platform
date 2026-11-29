# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks bounded stdin frames and legacy worker compatibility."""

from __future__ import annotations

import base64
import gzip
import io
import json
import os
import signal
import struct
import sys
import types
from unittest import mock

import pytest

from joseph.scripts import worker


@pytest.mark.parametrize(
    "data",
    [
        b"",
        struct.pack("!I", 8_000_001),
        struct.pack("!I", 10) + b"short",
        struct.pack("!I", 8) + b"not-json",
    ],
)
def test_bad_stdin_frames_return_bounded_json_errors(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    data: bytes,
) -> None:
    """Invalid stdin frames never reach source execution."""
    monkeypatch.setattr(sys, "argv", ["worker", "--stdin"])
    monkeypatch.setattr(
        sys, "stdin", types.SimpleNamespace(buffer=io.BytesIO(data))
    )
    monkeypatch.setattr(signal, "alarm", mock.Mock())
    assert worker.main() == 1
    output = json.loads(capsys.readouterr().out)
    assert output["ok"] is False
    assert len(output["error"]) < 500


def test_legacy_environment_frames_keep_working(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
) -> None:
    """Updated workers still accept legacy environment bundles."""
    monkeypatch.setattr(sys, "argv", ["worker"])
    payload = gzip.compress(b"x" * 8_000_001)
    monkeypatch.setenv("JOSEPH_SCRIPT_INPUT_COUNT", "1")
    monkeypatch.setenv(
        "JOSEPH_SCRIPT_INPUT_0", base64.b64encode(payload).decode()
    )
    assert worker.main() == 1
    output = json.loads(capsys.readouterr().out)
    assert "eight MB" in output["error"]
    assert "JOSEPH_SCRIPT_INPUT_COUNT" not in os.environ


@pytest.mark.parametrize("oversized", [False, True])
def test_valid_stdin_frames_bound_the_final_output(
    monkeypatch: pytest.MonkeyPatch,
    capsys: pytest.CaptureFixture[str],
    oversized: bool,
) -> None:
    """Valid frames return JSON and bound oversized output."""
    data = b"{}"
    monkeypatch.setattr(sys, "argv", ["worker", "--stdin"])
    monkeypatch.setattr(
        sys,
        "stdin",
        types.SimpleNamespace(
            buffer=io.BytesIO(struct.pack("!I", len(data)) + data)
        ),
    )
    monkeypatch.setattr(signal, "alarm", mock.Mock())
    result: dict[str, object] = (
        {"payload": "x" * 16_000_001} if oversized else {"plots": []}
    )
    monkeypatch.setattr(worker, "evaluate", mock.Mock(return_value=result))
    assert worker.main() == (1 if oversized else 0)
    output = json.loads(capsys.readouterr().out)
    assert output["ok"] is not oversized
