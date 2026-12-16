# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Error paths of the script catalog: unreadable sources and bad plugins."""

from __future__ import annotations

import dataclasses
import functools
import importlib.metadata
import pathlib
import runpy
import sys
import types
from typing import Any
from typing import ClassVar
from typing import cast

import pytest

import joseph_script
from joseph.domain import errors
from joseph.scripts import catalog
from joseph.scripts import worker


class Echo(joseph_script.Indicator):
    """Plots the close; a valid plugin fixture."""

    ID = "echo"
    TITLE = "Echo"

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots the close.

        Args:
            ctx: Script context.
        """
        ctx.plot("Echo", ctx.bar["close"])


class Sourceless(joseph_script.Indicator):
    """A built-in whose module source cannot be read; a fixture."""

    ID = "sourceless"
    TITLE = "Sourceless"

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots nothing.

        Args:
            ctx: Script context.
        """
        ctx.plot("Sourceless", None)


class BadInputs(joseph_script.Indicator):
    """Declares an INPUTS value that is not an Input; a broken fixture."""

    ID = "bad-inputs"
    TITLE = "Bad Inputs"
    INPUTS: ClassVar[Any] = {"scale": "not-an-input"}

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots nothing.

        Args:
            ctx: Script context.
        """
        ctx.plot("Bad Inputs", None)


class Incomplete(joseph_script.Indicator):
    """Leaves the role's abstract method unimplemented; a fixture."""

    ID = "incomplete"
    TITLE = "Incomplete"


class Dup(joseph_script.Indicator):
    """Declares a slug its factory returns twice; a fixture."""

    ID = "dup"
    TITLE = "Dup"

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots nothing.

        Args:
            ctx: Script context.
        """
        ctx.plot("Dup", None)


@dataclasses.dataclass
class FakeDistribution:
    """Distribution metadata of a fake entry point.

    Attributes:
        name: Distribution name.
        version: Distribution version.
    """

    name: str
    version: str


@dataclasses.dataclass
class FakePoint:
    """An entry point returning a fixed object.

    Attributes:
        name: Entry-point name.
        value: Object returned by ``load``.
        dist: Providing distribution.
    """

    name: str
    value: Any
    dist: FakeDistribution | None = None

    def load(self) -> Any:
        """Returns the configured object.

        Returns:
            The value.
        """
        return self.value


@dataclasses.dataclass
class FakeFile:
    """A distribution file whose recorded path may not exist.

    Attributes:
        name: Distribution-relative path, as ``str`` reports it.
        located: Filesystem path ``locate`` reports.
    """

    name: str
    located: str

    @property
    def suffix(self) -> str:
        """The path suffix the catalog filters on.

        Returns:
            The extension of the recorded name.
        """
        return pathlib.PurePosixPath(self.name).suffix

    def __str__(self) -> str:
        """Formats the recorded path.

        Returns:
            The distribution-relative name.
        """
        return self.name

    def locate(self) -> str:
        """Reports the installed filesystem path.

        Returns:
            The located path.
        """
        return self.located


@dataclasses.dataclass
class FakeDist:
    """Stands in for ``importlib.metadata.Distribution``.

    Attributes:
        files: Recorded files of the distribution.
    """

    files: list[FakeFile]


def _points(points: list[FakePoint]) -> list[importlib.metadata.EntryPoint]:
    """Casts fake points to the entry-point sequence ``build`` accepts.

    Args:
        points: Fake entry points.

    Returns:
        The same points cast for the production signature.
    """
    return cast("list[importlib.metadata.EntryPoint]", points)


def _register_unreadable_module(
    monkeypatch: pytest.MonkeyPatch, name: str, *, missing_file: bool
) -> None:
    """Registers a module whose source ``inspect`` cannot read.

    Args:
        monkeypatch: Restores ``sys.modules`` after the test.
        name: Module name to register.
        missing_file: True points ``__file__`` at a path that does not
            exist (an ``OSError`` on read); False leaves it unset (a
            ``TypeError``).
    """
    module = types.ModuleType(name)
    located = "/nonexistent/joseph_sourceless.py" if missing_file else None
    module.__file__ = located
    monkeypatch.setitem(sys.modules, name, module)


def _empty_catalog() -> catalog.ScriptCatalog:
    """Builds a catalog without entries or plugins.

    Returns:
        An empty, failure-free catalog.
    """
    return catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False),
        builtins=[],
        points=[],
    )


def _build_returning(
    config: catalog.CatalogConfig, built: catalog.ScriptCatalog
) -> catalog.ScriptCatalog:
    """Returns the fixed catalog whatever the configuration asks.

    Args:
        config: Ignored catalog configuration.
        built: Catalog to return.

    Returns:
        The fixed catalog.
    """
    del config
    return built


def _build_raising(config: catalog.CatalogConfig) -> catalog.ScriptCatalog:
    """Fails the build the way a broken installation does.

    Args:
        config: Ignored catalog configuration.

    Returns:
        Never returns.

    Raises:
        errors.ValidationFailedError: Always.
    """
    del config
    raise errors.ValidationFailedError("boom")


def test_builtin_without_readable_source_fails(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A built-in class whose module source is unreadable is refused."""
    for missing_file in (True, False):
        _register_unreadable_module(
            monkeypatch, "joseph_sourceless_missing", missing_file=missing_file
        )
        monkeypatch.setattr(
            Sourceless, "__module__", "joseph_sourceless_missing"
        )
        with pytest.raises(
            errors.ValidationFailedError, match="has no readable source"
        ):
            catalog.make_entry(Sourceless, origin="builtin")


def test_plugin_sourceless_class_still_enters_the_catalog(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A plugin whose source cannot be read hashes its identity alone."""
    _register_unreadable_module(
        monkeypatch, "joseph_sourceless_plugin", missing_file=True
    )
    monkeypatch.setattr(Sourceless, "__module__", "joseph_sourceless_plugin")
    entry = catalog.make_entry(
        Sourceless, origin="plugin", entry_point="sourceless", package=None
    )
    assert entry.script_id == "plugin:sourceless:sourceless"
    assert entry.source is None


def test_plugin_digest_skips_unreadable_distribution_files(
    monkeypatch: pytest.MonkeyPatch, tmp_path: pathlib.Path
) -> None:
    """Non-Python and unreadable distribution files drop out of the hash."""
    real = tmp_path / "real.py"
    real.write_bytes(b"VALUE = 1.0\n")
    skipped = [
        FakeFile("hashprobe/readme.txt", str(tmp_path / "gone.txt")),
        FakeFile("hashprobe/gone.py", str(tmp_path / "gone.py")),
    ]

    def _dist(name: str) -> FakeDist:
        """Reports the fixed file list.

        Args:
            name: Ignored distribution name.

        Returns:
            The distribution holding every recorded file.
        """
        del name
        return FakeDist([*skipped, FakeFile("hashprobe/real.py", str(real))])

    monkeypatch.setattr(importlib.metadata, "distribution", _dist)
    with_skips = catalog.plugin_digest(Echo, "hashprobe", "1.0")

    def _dist_clean(name: str) -> FakeDist:
        """Reports only the readable Python file.

        Args:
            name: Ignored distribution name.

        Returns:
            The distribution holding the one real file.
        """
        del name
        return FakeDist([FakeFile("hashprobe/real.py", str(real))])

    monkeypatch.setattr(importlib.metadata, "distribution", _dist_clean)
    assert catalog.plugin_digest(Echo, "hashprobe", "1.0") == with_skips


def test_plugin_digest_tolerates_a_missing_distribution() -> None:
    """A package name that resolves to nothing hashes the module source."""
    digest = catalog.plugin_digest(Echo, "joseph-ghost-distribution", "9.9")
    assert len(digest) == 64


def test_declarations_expose_their_defaults() -> None:
    """The validated declarations report every input's default."""
    declared = catalog.check_declarations(
        {
            "id": "sample",
            "inputs": {"length": {"default": 3}, "label": {"default": "x"}},
            "requests": {},
        },
        kind="indicator",
        name="Sample",
    )
    assert declared.defaults == {"length": 3, "label": "x"}


def test_check_declarations_refuses_malformed_tables() -> None:
    """Bad INPUTS, REQUESTS and METRICS declarations fail validation."""
    base: dict[str, Any] = {"id": "sample", "inputs": {}, "requests": {}}
    cases = (
        ({**base, "inputs": {"9bad": {"default": 1}}}, "indicator", "INPUTS"),
        ({**base, "inputs": {"ok": "scalar"}}, "indicator", "INPUTS"),
        ({**base, "requests": None}, "indicator", "REQUESTS"),
        ({**base, "requests": {"bad key": {}}}, "indicator", "REQUESTS"),
        (
            {**base, "requests": {f"r{index}": {} for index in range(5)}},
            "indicator",
            "more than four requests",
        ),
        ({**base, "metrics": ["order_book"]}, "indicator", "METRICS"),
        ({**base, "metrics": ["volume"]}, "filter", "METRICS"),
    )
    for raw, kind, match in cases:
        with pytest.raises(errors.ValidationFailedError, match=match):
            catalog.check_declarations(raw, kind=kind, name="Sample")


def test_make_entry_refuses_non_scripts_and_broken_input_tables() -> None:
    """Non-role classes, abstract classes and bad INPUTS are refused."""
    with pytest.raises(errors.ValidationFailedError, match="not a concrete"):
        catalog.make_entry(object, origin="builtin")
    with pytest.raises(errors.ValidationFailedError, match="not a concrete"):
        catalog.make_entry(Incomplete, origin="builtin")
    with pytest.raises(errors.ValidationFailedError, match="INPUTS"):
        catalog.make_entry(BadInputs, origin="builtin")


def test_plugin_entry_point_names_are_validated() -> None:
    """A plugin needs a lowercase-slug entry-point name."""
    for entry_point in (None, "Bad Name", ""):
        with pytest.raises(
            errors.ValidationFailedError, match="lowercase slugs"
        ):
            catalog.make_entry(Echo, origin="plugin", entry_point=entry_point)


def test_plugin_factories_returning_junk_are_reported() -> None:
    """Entry points yielding non-classes are skipped with a reason."""
    built = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False),
        builtins=[],
        points=_points(
            [
                FakePoint("scalar", 42),
                FakePoint("number", lambda: 42),
                FakePoint("mixed", lambda: [Echo, 42]),
                FakePoint("one-class", lambda: Echo),
            ]
        ),
    )
    reasons = {
        failure.entry_point: failure.reason for failure in built.report.failures
    }
    assert reasons["scalar"] == (
        "TypeError: entry point is neither a class nor a factory"
    )
    assert reasons["number"] == (
        "TypeError: factory must return a sequence of classes"
    )
    assert reasons["mixed"] == (
        "TypeError: factory must return a sequence of classes"
    )
    assert reasons["one-class"] == (
        "TypeError: factory must return a sequence of classes"
    )
    assert built.entries() == []


def test_entry_points_select_by_package_name() -> None:
    """The package selection filters the installed entry points."""
    assert catalog.entry_points("none") == []
    assert catalog.entry_points(" NONE ") == []
    everything = catalog.entry_points("*")
    assert all(point.name for point in everything)
    assert catalog.entry_points("joseph-ghost-package") == []
    first = everything[0].name if everything else ""
    assert all(point.name == first for point in catalog.entry_points(first))


def test_duplicate_ids_are_refused() -> None:
    """Two entries sharing an id fail catalog construction."""
    entry = catalog.make_entry(
        Echo, origin="plugin", entry_point="echo", package=None
    )
    with pytest.raises(
        errors.ValidationFailedError, match="duplicate script id"
    ):
        catalog.ScriptCatalog([entry, entry], catalog.LoadReport((), ()))


def test_plugin_id_clash_inside_one_batch_is_reported() -> None:
    """One factory returning two classes of a slug fails that package."""
    built = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False),
        builtins=[],
        points=_points(
            [
                FakePoint(
                    "twice",
                    lambda: [Dup, Dup],
                    FakeDistribution("pkg", "1.0"),
                )
            ]
        ),
    )
    assert built.entries() == []
    assert built.report.failures == (
        catalog.LoadFailure(
            "twice", "pkg", "ValidationFailedError: duplicate script ids"
        ),
    )


def test_get_reports_uninstalled_ids() -> None:
    """Looking up an id no package provides raises NotFoundError."""
    with pytest.raises(errors.NotFoundError, match="not installed"):
        _empty_catalog().get("builtin:ghost")


def test_format_report_lists_entries_and_failures() -> None:
    """The operator report shows every entry and every failure."""
    built = catalog.build(
        catalog.CatalogConfig(
            packages="none",
            rust_builtins=False,
            disabled=("plugin:good:echo",),
        ),
        builtins=[],
        points=_points(
            [
                FakePoint(
                    "good", lambda: [Echo], FakeDistribution("pkg", "1.0")
                ),
                FakePoint("bad", 42),
            ]
        ),
    )
    lines = catalog.format_report(built).splitlines()
    assert "plugin:good:echo\tindicator\tdisabled" in lines
    failed = next(line for line in lines if line.startswith("FAILED"))
    assert failed == (
        "FAILED bad (None): TypeError: entry point is neither a class"
        " nor a factory"
    )


def test_main_prints_the_report_and_exit_codes(
    monkeypatch: pytest.MonkeyPatch, capsys: pytest.CaptureFixture[str]
) -> None:
    """The CLI prints the catalog and signals failures through its status."""
    clean = _empty_catalog()
    with_failed = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False),
        builtins=[],
        points=_points([FakePoint("bad", 42)]),
    )
    monkeypatch.setattr(
        catalog, "build", functools.partial(_build_returning, built=clean)
    )
    assert catalog.main([]) == 0
    monkeypatch.setattr(
        catalog,
        "build",
        functools.partial(_build_returning, built=with_failed),
    )
    assert catalog.main(["--check"]) == 1
    assert "FAILED bad" in capsys.readouterr().out
    monkeypatch.setattr(catalog, "build", _build_raising)
    assert catalog.main([]) == 1
    assert "boom" in capsys.readouterr().err


def test_module_entry_point_exits(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """``python -m joseph.scripts.catalog`` exits with the catalog status."""
    monkeypatch.setattr(sys, "argv", ["catalog"])
    with pytest.raises(SystemExit) as exit_info:
        runpy.run_module("joseph.scripts.catalog", run_name="__main__")
    assert exit_info.value.code in (0, 1)
