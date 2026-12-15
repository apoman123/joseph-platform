# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Built-in and plugin script catalog and in-process execution."""

from __future__ import annotations

import dataclasses
import importlib
import importlib.metadata
import pathlib
import sys
from typing import Any
from typing import ClassVar
from typing import cast

import pytest

import joseph_script
from joseph.domain import errors
from joseph.scripts import builtin
from joseph.scripts import catalog
from joseph.scripts import models
from joseph.scripts import worker


class Echo(joseph_script.Indicator):
    """Plots the close; a plugin fixture."""

    ID = "echo"
    TITLE = "Echo"
    INPUTS: ClassVar[dict[str, joseph_script.Input]] = {
        "scale": joseph_script.Input(1.0, minimum=0)
    }

    def on_bar(self, ctx: worker.Context) -> None:
        """Plots the scaled close.

        Args:
            ctx: Script context.
        """
        ctx.plot("Echo", ctx.bar["close"] * float(ctx.input("scale")))


class NoId(joseph_script.Filter):
    """Lacks a catalog id; a broken plugin fixture."""

    def matches(self, ctx: worker.Context) -> bool:
        """Accepts everything.

        Args:
            ctx: Script context.

        Returns:
            True.
        """
        del ctx
        return True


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


def _bars(closes: list[float]) -> list[dict[str, Any]]:
    """Builds closed one-minute bars.

    Args:
        closes: Close prices.

    Returns:
        Bars with open=high=low=close.
    """
    return [
        {
            "time_ms": index * 60_000,
            "end_ms": (index + 1) * 60_000,
            "is_final": True,
            "open": close,
            "high": close,
            "low": close,
            "close": close,
            "volume": 1.0,
        }
        for index, close in enumerate(closes)
    ]


def test_builtins_are_valid_tenant_source() -> None:
    """Every built-in is one role subclass whose public source validates."""
    # The Rust wrappers share one generated module; tenants cannot run it.
    built = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False)
    )
    assert built.entries(), "the platform ships built-in scripts"
    for entry in built.entries():
        assert entry.origin == "builtin"
        assert entry.script_id.startswith("builtin:")
        assert entry.source is not None
        assert "from joseph." not in entry.source.replace(
            "from joseph.scripts import worker", ""
        )
        models.validate_source(
            models.ScriptInput(
                script_id=entry.script_id.split(":")[1].replace("_", "-"),
                kind=entry.kind,  # type: ignore[arg-type]  # A catalog kind is a ScriptKind string.
                name=entry.title,
                source=entry.source,
            )
        )
    assert len(builtin.classes()) == len(built.entries())


def test_run_class_computes_builtin_ema() -> None:
    """The EMA built-in seeds with the first close and smooths after it."""
    cls = builtin.script_class("indicators.ema")
    result = worker.run_class(
        cls,
        {
            "kind": "indicator",
            "bars": _bars([10, 20, 30]),
            "inputs": {
                "length": 3,
                "source": "close",
                "offset": 0,
                "color": "#2962ff",
            },
        },
    )
    values = [point["value"] for point in result["plots"][0]["points"]]
    assert values == pytest.approx([10.0, 15.0, 22.5])


def test_run_class_rejects_wrong_role() -> None:
    """A class only runs in the role it implements."""
    with pytest.raises(ValueError, match="selected role"):
        worker.run_class(Echo, {"kind": "strategy", "bars": _bars([1])})


def test_plugins_load_namespaced_and_isolate_failures() -> None:
    """Plugins get namespaced ids; a broken package is skipped and reported."""
    built = catalog.build(
        catalog.CatalogConfig(),
        points=cast(
            "list[importlib.metadata.EntryPoint]",
            [
                FakePoint(
                    "good", lambda: [Echo], FakeDistribution("pkg", "1.2")
                ),
                FakePoint("bad", lambda: [NoId]),
                FakePoint("class", Echo),
            ],
        ),
    )
    entry = built.get("plugin:good:echo")
    assert entry.source is None
    assert entry.package == "pkg"
    assert entry.package_version == "1.2"
    assert entry.defaults == {"scale": 1.0}
    assert "plugin:class:echo" in built
    assert [failure.entry_point for failure in built.report.failures] == ["bad"]


def test_entries_describe_their_language() -> None:
    """Built-ins and plugins report python; the description carries it."""
    built = catalog.build(
        catalog.CatalogConfig(packages="none", rust_builtins=False),
        points=cast(
            "list[importlib.metadata.EntryPoint]",
            [
                FakePoint(
                    "good", lambda: [Echo], FakeDistribution("pkg", "1.2")
                ),
            ],
        ),
    )
    builtin_entry = built.get("builtin:ema")
    assert builtin_entry.language == "python"
    assert builtin_entry.describe()["language"] == "python"
    plugin = built.get("plugin:good:echo")
    assert plugin.language == "python"
    assert plugin.describe()["language"] == "python"


def test_disabled_and_required_ids() -> None:
    """Disabled ids stay listed but refuse to run; required ids must load."""
    built = catalog.build(
        catalog.CatalogConfig(disabled=("builtin:ema",)), points=[]
    )
    assert "builtin:ema" in built
    with pytest.raises(errors.UnsupportedError):
        built.get("builtin:ema")
    with pytest.raises(errors.ValidationFailedError, match="plugin:x:y"):
        catalog.build(
            catalog.CatalogConfig(required=("plugin:x:y",)), points=[]
        )


def test_catalog_ids_are_distinct_from_tenant_slugs() -> None:
    """Tenant slugs never parse as catalog ids."""
    assert catalog.is_catalog_id("builtin:ema")
    assert catalog.is_catalog_id("plugin:pkg.one:echo")
    assert not catalog.is_catalog_id("my-ema")


class Chatty(joseph_script.Alert):
    """Raises one alert per bar; a fixture for the event limit."""

    ID = "chatty"

    def on_bar(self, ctx: worker.Context) -> None:
        """Alerts on every bar.

        Args:
            ctx: Script context.
        """
        ctx.alert(f"bar {ctx.bar_index}", name="every-bar")


def test_alert_limit_keeps_the_newest_events() -> None:
    """Long runs keep the newest ALERT_LIMIT events instead of failing."""
    count = worker.ALERT_LIMIT + 25
    result = worker.run_class(
        Chatty,
        {"kind": "alert", "bars": _bars([1.0] * count), "inputs": {}},
    )
    alerts = result["alerts"]
    assert len(alerts) == worker.ALERT_LIMIT
    assert alerts[-1]["message"] == f"bar {count - 1}"
    assert alerts[0]["message"] == "bar 25"


_PLUGIN = '''
import joseph_script

from hashprobe import helpers


class Probe(joseph_script.Indicator):
    """Plots a helper value."""

    ID = "probe"

    def on_bar(self, ctx):
        """Plots."""
        ctx.plot("Probe", helpers.VALUE)
'''
"""Source of a plugin module whose code lives partly in a helper."""


def _install_probe(root: pathlib.Path, helper: str) -> type:
    """Writes the ``hashprobe`` distribution and imports its class afresh.

    Args:
        root: Directory added to ``sys.path``.
        helper: Source of ``hashprobe/helpers.py``.

    Returns:
        The plugin class.
    """
    package = root / "hashprobe"
    package.mkdir(exist_ok=True)
    (package / "__init__.py").write_text(_PLUGIN)
    (package / "helpers.py").write_text(helper)
    info = root / "hashprobe-1.0.dist-info"
    info.mkdir(exist_ok=True)
    (info / "METADATA").write_text(
        "Metadata-Version: 2.1\nName: hashprobe\nVersion: 1.0\n"
    )
    (info / "RECORD").write_text(
        "hashprobe/__init__.py,,\nhashprobe/helpers.py,,\n"
    )
    for name in ("hashprobe", "hashprobe.helpers"):
        sys.modules.pop(name, None)
    importlib.invalidate_caches()
    module = importlib.import_module("hashprobe")
    return cast("type", module.Probe)


def test_plugin_hash_follows_its_source(
    tmp_path: pathlib.Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """A code change without a version bump changes the plugin hash."""
    monkeypatch.syspath_prepend(str(tmp_path))
    first = catalog.make_entry(
        _install_probe(tmp_path, "VALUE = 1.0\n"),
        origin="plugin",
        entry_point="probe",
        package="hashprobe",
        package_version="1.0",
    )
    same = catalog.make_entry(
        _install_probe(tmp_path, "VALUE = 1.0\n"),
        origin="plugin",
        entry_point="probe",
        package="hashprobe",
        package_version="1.0",
    )
    changed = catalog.make_entry(
        _install_probe(tmp_path, "VALUE = 2.0\n"),
        origin="plugin",
        entry_point="probe",
        package="hashprobe",
        package_version="1.0",
    )
    assert first.source_hash == same.source_hash
    assert changed.source_hash != first.source_hash
    assert changed.package_version == first.package_version
    for name in ("hashprobe", "hashprobe.helpers"):
        sys.modules.pop(name, None)


def test_plugin_hash_without_distribution_reads_the_module() -> None:
    """An entry point without metadata hashes its class's module source."""
    entry = catalog.make_entry(
        Echo, origin="plugin", entry_point="echo", package=None
    )
    expected = catalog.plugin_digest(Echo, None, None)
    assert entry.source_hash == expected
    assert expected != catalog.plugin_digest(NoId, None, None)


class Sized(joseph_script.Strategy):
    """Declares its strategy properties; a plugin fixture.

    Attributes:
        PROPERTIES: Capital, pyramiding and commission.
    """

    ID = "sized"
    PROPERTIES: ClassVar[dict[str, Any]] = {
        "initial_capital": 5000,
        "pyramiding": 2,
        "commission_type": "percent",
        "commission_value": 0.1,
    }

    def on_bar(self, ctx: worker.Context) -> None:
        """Does nothing.

        Args:
            ctx: Script context.
        """


def test_strategy_properties_reach_the_catalog() -> None:
    """Declared PROPERTIES are read, checked and described."""
    entry = catalog.make_entry(
        Sized, origin="plugin", entry_point="sized", package=None
    )
    assert entry.strategy == Sized.PROPERTIES
    assert entry.describe()["strategy"] == Sized.PROPERTIES
    plain = catalog.make_entry(
        Echo, origin="plugin", entry_point="echo", package=None
    )
    assert "strategy" not in plain.describe()
    assert "strategy" not in joseph_script.declarations(Echo)


def test_bad_strategy_properties_are_refused() -> None:
    """Unknown names, values and properties outside strategies fail."""
    raw = joseph_script.declarations(Sized)
    for strategy, kind in (
        ({"title": "x"}, "strategy"),
        ({"pyramiding": [1]}, "strategy"),
        ({"pyramiding": 1}, "indicator"),
    ):
        with pytest.raises(errors.ValidationFailedError, match="PROPERTIES"):
            catalog.check_declarations(
                {**raw, "strategy": strategy}, kind=kind, name="Sized"
            )

    with pytest.raises(TypeError, match="PROPERTIES"):
        joseph_script.declarations(_Broken)


class _Broken(Sized):
    """Declares properties that are not a mapping.

    Attributes:
        PROPERTIES: A list, which is refused.
    """

    PROPERTIES: ClassVar[Any] = ["pyramiding"]
