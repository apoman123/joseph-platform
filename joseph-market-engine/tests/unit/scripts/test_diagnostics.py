# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks script diagnostics, the bounded console and runner replies."""

from __future__ import annotations

import json
from typing import Any

import pytest

from joseph.domain import errors
from joseph.scripts import models
from joseph.scripts import runner
from joseph.scripts import worker

_HEAD = "from joseph_script import Indicator\n\n\nclass Mine(Indicator):\n"
"""Source lines 1-4 of a tenant indicator; its body starts on line 5."""


def _script(source: str, kind: str = "indicator") -> models.ScriptInput:
    """Builds a script input.

    Args:
        source: Python source.
        kind: Script role.

    Returns:
        The input.
    """
    return models.ScriptInput.model_validate(
        {"script_id": "mine", "kind": kind, "name": "Mine", "source": source}
    )


def _invalid(source: str, kind: str = "indicator") -> dict[str, Any]:
    """Validates source that must fail and returns its one diagnostic.

    Args:
        source: Python source.
        kind: Script role.

    Returns:
        The diagnostic; the error's message must repeat its message.
    """
    with pytest.raises(errors.ScriptError) as caught:
        models.validate_source(_script(source, kind))
    (diagnostic,) = caught.value.diagnostics
    assert caught.value.message == diagnostic["message"]
    assert caught.value.console is None
    return diagnostic


def _bars(count: int) -> list[dict[str, Any]]:
    """Builds closed one-minute bars with rising closes.

    Args:
        count: Number of bars.

    Returns:
        Script bars.
    """
    return [
        {
            "time_ms": index * 60_000,
            "end_ms": (index + 1) * 60_000,
            "is_final": True,
            "open": 1.0,
            "high": 3.0,
            "low": 0.5,
            "close": 1.5 + index,
            "volume": 1.0,
        }
        for index in range(count)
    ]


def _bundle(
    source: str, kind: str = "indicator", **extra: Any
) -> dict[str, Any]:
    """Builds a tenant run bundle with a unique source hash.

    Args:
        source: Python source.
        kind: Script role.
        **extra: Further bundle fields.

    Returns:
        The bundle.
    """
    return {
        "script_id": "mine",
        "kind": kind,
        "source": source,
        "source_hash": f"sha256:{abs(hash((source, kind)))}",
        "libraries": {},
        "bars": _bars(3),
        "inputs": {},
        **extra,
    }


def test_syntax_errors_mark_the_parser_position() -> None:
    """A parse error names and marks its line, column and range."""
    diagnostic = _invalid(_HEAD + "    def on_bar(self, ctx)\n        pass\n")
    assert diagnostic == {
        "severity": "error",
        "message": "invalid Python source at line 5: expected ':'",
        "line": 5,
        "column": 26,
        "end_line": 5,
        "end_column": 27,
        "code": "SyntaxError",
    }
    assert _invalid("def")["code"] == "SyntaxError"
    assert _invalid("x = 1\n  y = 2\n")["code"] == "IndentationError"


def test_structure_errors_mark_the_statement_at_fault() -> None:
    """Class and entry-point errors mark the statement's first line."""
    wrong_arguments = _invalid(_HEAD + "    def on_bar(self):\n        pass\n")
    assert (
        wrong_arguments["line"],
        wrong_arguments["column"],
        wrong_arguments["end_column"],
    ) == (5, 5, 22)
    missing = _invalid(_HEAD + "    def other(self, ctx):\n        pass\n")
    assert (missing["line"], missing["column"]) == (4, 1)
    assert missing["message"] == (
        "implement on_bar with the required self/context arguments"
    )
    two = _invalid(
        _HEAD
        + "    def on_bar(self, ctx):\n        pass\n\n\n"
        + "class Other(Indicator):\n    pass\n"
    )
    assert two["line"] == 9
    wrong_kind = _invalid(
        _HEAD + "    def on_bar(self, ctx):\n        pass\n", "strategy"
    )
    assert (wrong_kind["line"], wrong_kind["code"]) == (4, "ScriptStructure")
    none = _invalid("x = 1\n")
    assert (none["line"], none["end_line"]) == (1, None)


def test_alias_and_module_errors_carry_no_diagnostics() -> None:
    """Settings outside the source stay plain validation errors."""
    source = _HEAD + "    def on_bar(self, ctx):\n        pass\n"
    script = models.ScriptInput(
        script_id="mine",
        kind="indicator",
        name="Mine",
        source=source,
        modules={"helpers": "def"},
    )
    with pytest.raises(errors.ValidationFailedError) as caught:
        models.validate_source(script)
    assert not isinstance(caught.value, errors.ScriptError)


def test_runtime_errors_point_at_the_script_line() -> None:
    """A run error is located at its line with the console printed so far."""
    source = (
        _HEAD
        + "    def on_bar(self, ctx):\n"
        + "        print('close', ctx.bar['close'])\n"
        + "        if ctx.bar['close'] > 2:\n"
        + "            value = {'é': 1}['é' + 'missing']\n"
    )
    reply = worker.respond(_bundle(source))
    assert reply == {
        "ok": False,
        "error": "KeyError: 'émissing'",
        "diagnostics": [
            {
                "severity": "error",
                "message": "KeyError: 'émissing'",
                "line": 8,
                "column": 21,
                "end_line": 8,
                "end_column": 46,
                "code": "KeyError",
            }
        ],
        "console": {"lines": ["close 1.5", "close 2.5"], "truncated": False},
    }


def test_errors_inside_the_sdk_point_at_the_calling_line() -> None:
    """A failure inside the SDK marks the script call that caused it."""
    source = (
        _HEAD
        + "    def on_bar(self, ctx):\n"
        + "        ctx.plot('x', ctx.sma(length=-1))\n"
    )
    (diagnostic,) = worker.respond(_bundle(source))["diagnostics"]
    assert (diagnostic["line"], diagnostic["column"]) == (6, 23)
    assert diagnostic["code"] == "ValueError"


def test_errors_inside_a_library_point_at_the_importing_line() -> None:
    """A library failure marks the script line that called the library."""
    library = (
        "from joseph_script import Library\n\n\nclass Tools(Library):\n"
        "    def exports(self):\n"
        "        def fail(value):\n"
        "            raise ValueError('library failed')\n"
        "        return {'fail': fail}\n"
    )
    source = (
        "from joseph_script import Indicator\n"
        "from libraries import tools\n\n\n"
        "class Mine(Indicator):\n"
        "    def on_bar(self, ctx):\n"
        "        tools.fail(ctx.bar['close'])\n"
    )
    bundle = _bundle(
        source,
        libraries={
            "tools": {
                "script_id": "tools",
                "kind": "library",
                "source": library,
                "source_hash": "sha256:tools",
                "libraries": {},
            }
        },
    )
    (diagnostic,) = worker.respond(bundle)["diagnostics"]
    assert diagnostic["line"] == 7
    assert diagnostic["message"] == "ValueError: library failed"


def test_errors_outside_script_frames_mark_the_entry_method() -> None:
    """A host-side check failure marks the script's entry method."""
    source = (
        "from joseph_script import Filter\n\n\nclass Mine(Filter):\n"
        "    def matches(self, ctx):\n        return 1\n"
    )
    (diagnostic,) = worker.respond(_bundle(source, "filter"))["diagnostics"]
    assert (diagnostic["line"], diagnostic["column"]) == (5, 1)
    assert diagnostic["message"] == (
        "ValueError: Filter.matches must return a boolean"
    )


def test_compile_errors_mark_the_parser_position() -> None:
    """Source that never validated still reports the parser's position."""
    (diagnostic,) = worker.respond(_bundle("x = (\n"))["diagnostics"]
    assert (diagnostic["line"], diagnostic["column"]) == (1, 5)
    assert diagnostic["code"] == "SyntaxError"


def test_successful_runs_return_their_console() -> None:
    """A run's prints, standard error included, come back when asked for."""
    source = (
        "import sys\n" + _HEAD + "    def on_bar(self, ctx):\n"
        "        print('bar', ctx.bar_index, end='')\n"
        "        print(' done')\n"
        "        print('warn', file=sys.stderr)\n"
    )
    assert "console" not in worker.respond(_bundle(source))["result"]
    reply = worker.respond(_bundle(source, _console=True))
    assert reply["ok"] is True
    assert reply["result"]["console"] == {
        "lines": [
            "bar 0 done",
            "warn",
            "bar 1 done",
            "warn",
            "bar 2 done",
            "warn",
        ],
        "truncated": False,
    }


def test_descriptions_and_scans_carry_no_console() -> None:
    """Only tenant runs get a console and diagnostics."""
    described = worker.respond(
        {"describe": {"modules": {}, "scripts": []}, "source": "x"}
    )
    assert described == {"ok": True, "result": {"scripts": []}}
    failed = worker.respond({"describe": None, "source": "x"})
    assert failed["ok"] is False
    assert "diagnostics" not in failed


@pytest.mark.parametrize(
    ("text", "lines", "last"),
    [
        ("x\n" * 300, 200, "x"),
        (("y" * 100 + "\n") * 200, 163, "y" * 21),
        ("z" * 2_500, 1, "z" * 2_000),
    ],
)
def test_console_cuts_output_at_the_first_limit(
    text: str, lines: int, last: str
) -> None:
    """Lines, bytes and line length are bounded; later output is dropped.

    Args:
        text: Printed text.
        lines: Lines kept.
        last: Last line kept.
    """
    console = worker.Console()
    console.write(text)
    console.write("after the limit\n")
    snapshot = console.snapshot()
    assert len(snapshot["lines"]) == lines
    assert snapshot["lines"][-1] == last
    assert snapshot["truncated"] is True
    encoded = sum(len(line.encode()) + 1 for line in snapshot["lines"])
    assert encoded <= worker.CONSOLE_BYTES


def test_console_keeps_valid_utf8_and_an_unfinished_line() -> None:
    """Lone surrogates are replaced and a last line without break is kept."""
    console = worker.Console()
    console.write("bad \ud800 text\r\nlast")
    assert console.snapshot() == {
        "lines": ["bad ? text", "last"],
        "truncated": False,
    }
    models.ScriptConsole.model_validate(console.snapshot())


def _reply(reply: Any, status: int = 1) -> dict[str, Any]:
    """Reads a worker reply the way the host does.

    Args:
        reply: Reply object.
        status: Container exit status.

    Returns:
        The result for a successful reply.
    """
    return runner.read_reply(json.dumps(reply).encode(), status)


def test_host_keeps_only_valid_diagnostics_and_console() -> None:
    """Untrusted diagnostics are filtered and a bad console is dropped."""
    good = {
        "severity": "error",
        "message": "ValueError: boom",
        "line": 3,
        "column": 2,
    }
    with pytest.raises(errors.ScriptError) as caught:
        _reply(
            {
                "ok": False,
                "error": "ValueError: boom",
                "diagnostics": [
                    good,
                    {**good, "line": 0},
                    {**good, "line": True},
                    {**good, "extra": 1},
                    "text",
                    *([good] * 30),
                ],
                "console": {"lines": ["x"] * 201, "truncated": False},
            }
        )
    assert caught.value.message == "ValueError: boom"
    assert len(caught.value.diagnostics) == models.MAX_DIAGNOSTICS
    assert caught.value.diagnostics[0] == {
        **good,
        "end_line": None,
        "end_column": None,
        "code": None,
    }
    assert caught.value.console is None


def test_host_reads_old_and_new_replies() -> None:
    """Replies without diagnostics stay plain errors; results pass through."""
    with pytest.raises(errors.ValidationFailedError) as caught:
        _reply({"ok": False, "error": "ValueError: boom"})
    assert not isinstance(caught.value, errors.ScriptError)
    with pytest.raises(errors.ScriptError) as scripted:
        _reply({"ok": False, "error": "E", "diagnostics": ["bad"]})
    assert scripted.value.diagnostics == []
    console = {"lines": ["a"], "truncated": False}
    assert _reply({"ok": True, "result": {"console": console}}, 0) == {
        "console": console
    }
    with pytest.raises(errors.ValidationFailedError):
        _reply({"ok": True, "result": {}}, 1)
