# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Catalog of built-in and installed plugin scripts.

Every default indicator, strategy, filter and alert of the platform is a
concrete ``joseph_script`` subclass in ``joseph.scripts.builtin``. Installed
distributions add more through an entry point in the ``joseph.scripts``
group naming a zero-argument callable that returns a sequence of such
classes (or naming one class directly)::

    [project.entry-points."joseph.scripts"]
    example = "example_scripts:scripts"

Catalog ids are ``builtin:<ID>`` and ``plugin:<entry point>:<ID>``, so a plugin
can never shadow a built-in or a tenant script (tenant slugs contain no
colon). Built-in source is public and can be copied into the editor; plugin
source is protected. Built-in and plugin classes are trusted operator code:
the host runs them in process, while tenant source runs only in the isolated
runner.

Each entry point is an isolation point: a failure to import it, call its
factory or validate one of its classes is logged, recorded in the
``LoadReport`` and skipped. ``CatalogConfig`` selects the entry points,
disables ids and names ids that must load. With ``rust_builtins`` on (the
default), the Rust built-in indicators join the built-ins under their
OpenTern registry ids, ``builtin:<id>``
(``joseph.scripts.builtin.rust_indicators``): they take the place of the
Python built-ins of the same id, and the retired ids (``builtin:rust-<id>``
and the superseded Python built-ins) stay resolvable as ``Alias`` entries. A
missing ``rust`` extension is recorded as a failure of the "rust" entry and
leaves the Python built-ins in place. Check an installation with::

    python -m joseph.scripts.catalog --check
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import importlib.metadata
import inspect
import logging
import os
import pathlib
import re
import sys
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any
from typing import Literal
from typing import TypeAlias

import pydantic

import joseph_script
from joseph.domain import errors
from joseph.scripts import models

ENTRY_POINT_GROUP = "joseph.scripts"
"""Entry-point group of plugin script factories."""

ALL_PACKAGES = "*"
"""``CatalogConfig.packages`` value loading every entry point."""

NO_PACKAGES = "none"
"""``CatalogConfig.packages`` value loading no entry point."""

PACKAGES_ENV = "JOSEPH_SCRIPT_PLUGIN_PACKAGES"
"""Environment variable of ``CatalogConfig.packages``."""

DISABLED_ENV = "JOSEPH_SCRIPT_PLUGINS_DISABLED"
"""Environment variable of ``CatalogConfig.disabled`` (comma list)."""

REQUIRED_ENV = "JOSEPH_SCRIPT_PLUGINS_REQUIRED"
"""Environment variable of ``CatalogConfig.required`` (comma list)."""

RUST_BUILTINS_ENV = "JOSEPH_SCRIPT_RUST_BUILTINS"
"""Environment variable of ``CatalogConfig.rust_builtins`` (1/true/yes/on)."""

RUST_ENTRY = "rust"
"""``LoadFailure.entry_point`` of the Rust built-ins."""

RUST_WRAPPERS_MODULE = "joseph.scripts.builtin.rust_indicators"
"""Module of the generated Rust built-in wrapper classes."""

CatalogLanguage: TypeAlias = Literal["rust", "python", "pine"]
"""The language a catalog script runs in.

The generated Rust built-in wrappers are ``rust``, the Python built-ins
and plugins are ``python``; Pine scripts are tenant versions (the
``language`` of a script version) and never enter the catalog, but the
library's language filter spans all three.
"""

CATALOG_ID = re.compile(
    r"^(?:builtin|plugin:[a-z0-9_.-]{1,64}):[a-z][a-z0-9_-]{0,63}$"
)
"""Built-in or plugin catalog id."""

PERIOD_TIMEFRAMES = frozenset({"1d", "1w", "1M"})
"""Calendar periods a script may declare in ``PERIODS``."""

_SLUG = re.compile(r"^[a-z][a-z0-9_-]{0,63}$")
_ENTRY = re.compile(r"^[a-z0-9_.-]{1,64}$")
_LOG = logging.getLogger(__name__)


def split_list(raw: str | None) -> tuple[str, ...]:
    """Splits a comma-separated setting into its non-empty items.

    Args:
        raw: Setting text, or None when unset.

    Returns:
        The stripped items, in order.
    """
    return tuple(
        part.strip() for part in (raw or "").split(",") if part.strip()
    )


def is_catalog_id(script_id: str) -> bool:
    """Tells a built-in or plugin id from a tenant script slug.

    Args:
        script_id: Any script identifier.

    Returns:
        True for ``builtin:...`` and ``plugin:...:...`` ids.
    """
    return bool(CATALOG_ID.fullmatch(script_id))


@dataclasses.dataclass(frozen=True, slots=True)
class CatalogConfig:
    """Which plugin packages load and which catalog ids are off or required.

    Attributes:
        packages: "*" loads every entry point, "none" none, and a
            comma-separated list only the entry points of those names.
        disabled: Catalog ids listed but not runnable; built-ins too.
        required: Catalog ids that must end up enabled, else ``build``
            raises ``errors.ValidationFailedError``.
        rust_builtins: Whether the Rust built-in indicators load as
            ``builtin:<id>``; on by default.
    """

    packages: str = ALL_PACKAGES
    disabled: tuple[str, ...] = ()
    required: tuple[str, ...] = ()
    rust_builtins: bool = True

    @classmethod
    def from_env(cls, env: Mapping[str, str] | None = None) -> CatalogConfig:
        """Reads the configuration from the four environment variables.

        Args:
            env: Mapping to read; defaults to ``os.environ``.

        Returns:
            The configuration (an unset or blank package list is "*").
        """
        source = os.environ if env is None else env
        return cls(
            packages=(source.get(PACKAGES_ENV) or "").strip() or ALL_PACKAGES,
            disabled=split_list(source.get(DISABLED_ENV)),
            required=split_list(source.get(REQUIRED_ENV)),
            rust_builtins=(source.get(RUST_BUILTINS_ENV) or "true")
            .strip()
            .lower()
            in {"1", "true", "yes", "on"},
        )


@dataclasses.dataclass(frozen=True, slots=True)
class CatalogEntry:
    """One runnable built-in or plugin script class.

    Attributes:
        script_id: ``builtin:<ID>`` or ``plugin:<entry point>:<ID>``.
        kind: indicator, strategy, library, filter or alert.
        cls: The trusted concrete script class.
        origin: "builtin" or "plugin".
        package: Distribution that provides a plugin, otherwise None.
        package_version: That distribution's version, otherwise None.
        title: Display name.
        short_title: Compact legend name.
        description: Catalog description.
        category: Optional catalog section.
        overlay: Whether plots share the price pane.
        inputs: Declared inputs as JSON objects, in display order.
        requests: Declared additional series as JSON objects.
        periods: Declared calendar periods read with ``ctx.period``.
        source: Public module source for built-ins; None (protected) for
            plugins.
        source_hash: SHA-256 identifying the exact installed code: the
            built-in's module source, or every Python source file of the
            plugin's distribution, so a code change is detected even
            without a version bump.
        language: The script's language: ``rust`` for the generated Rust
            built-in wrappers, ``python`` for the Python built-ins and
            plugins.
        enabled: False when disabled by configuration.
        metrics: Market data a filter needs beyond the snapshot
            (``joseph_script.FILTER_METRICS`` names); empty otherwise.
        strategy: A strategy's declared ``PROPERTIES`` (Pine ``strategy()``
            argument names); empty otherwise.
    """

    script_id: str
    kind: str
    cls: type
    origin: str
    package: str | None
    package_version: str | None
    title: str
    short_title: str
    description: str
    category: str
    overlay: bool
    inputs: dict[str, dict[str, Any]]
    requests: dict[str, dict[str, Any]]
    source: str | None
    source_hash: str
    language: CatalogLanguage = "python"
    enabled: bool = True
    periods: tuple[str, ...] = ()
    metrics: tuple[str, ...] = ()
    strategy: dict[str, Any] = dataclasses.field(default_factory=dict)

    @property
    def defaults(self) -> dict[str, Any]:
        """Default value of every declared input.

        Returns:
            Input name to default JSON value.
        """
        return {name: spec["default"] for name, spec in self.inputs.items()}

    def describe(self) -> dict[str, Any]:
        """Public JSON description without the class object.

        Returns:
            Catalog fields; ``source_available`` instead of the source text.
        """
        return {
            "script_id": self.script_id,
            "kind": self.kind,
            "origin": self.origin,
            "language": self.language,
            "package": self.package,
            "package_version": self.package_version,
            "title": self.title,
            "short_title": self.short_title,
            "description": self.description,
            "category": self.category,
            "overlay": self.overlay,
            "inputs": self.inputs,
            "requests": self.requests,
            "source_available": self.source is not None,
            "source_hash": self.source_hash,
            "enabled": self.enabled,
            "metrics": list(self.metrics),
            **({"strategy": dict(self.strategy)} if self.strategy else {}),
        }


@dataclasses.dataclass(frozen=True, slots=True)
class LoadFailure:
    """An entry point or class that failed to load and was skipped.

    Attributes:
        entry_point: Entry-point name, or "builtin".
        distribution: Providing distribution, if known.
        reason: What went wrong.
    """

    entry_point: str
    distribution: str | None
    reason: str


@dataclasses.dataclass(frozen=True, slots=True)
class LoadReport:
    """Outcome of building the catalog.

    Attributes:
        loaded: Catalog ids that loaded, in catalog order.
        failures: Entry points or classes that were skipped.
    """

    loaded: tuple[str, ...]
    failures: tuple[LoadFailure, ...]


@dataclasses.dataclass(frozen=True, slots=True)
class Alias:
    """A retired catalog id, or retired inputs of an id, that still resolve.

    Saved studies, alerts and API callers keep using retired ids and input
    names; ``ScriptCatalog.canonical`` runs them as the target with
    translated inputs. Keys the target declares pass through unchanged, so
    an alias of an id to itself only removes or renames retired inputs.

    Attributes:
        script_id: Catalog id the alias runs.
        inputs: Retired input name to the target's input name.
        values: Retired input name to a map from retired text values to the
            target's values, applied before the rename.
        colors: Retired color input to the target plot it colors; the
            terminal moves the color to that plot's style, the engine drops
            the input.
        levels: Retired level input to the target level whose value it sets;
            handled like ``colors``.
        plots: Retired plot name to the target's plot name, for saved
            per-plot styles.
        dropped: Retired inputs the target has no use for.
    """

    script_id: str
    inputs: Mapping[str, str] = dataclasses.field(default_factory=dict)
    values: Mapping[str, Mapping[str, Any]] = dataclasses.field(
        default_factory=dict
    )
    colors: Mapping[str, str] = dataclasses.field(default_factory=dict)
    levels: Mapping[str, str] = dataclasses.field(default_factory=dict)
    plots: Mapping[str, str] = dataclasses.field(default_factory=dict)
    dropped: tuple[str, ...] = ()

    def translate(
        self, declared: Mapping[str, Any], inputs: Mapping[str, Any]
    ) -> dict[str, Any]:
        """Translates retired input overrides to the target's inputs.

        Args:
            declared: The target's declared inputs.
            inputs: Overrides given for the retired id.

        Returns:
            The overrides for the target: declared names unchanged, retired
            names renamed with their values mapped, style and dropped inputs
            removed, and unknown names kept so validation reports them.
        """
        removed = {*self.colors, *self.levels, *self.dropped}
        translated: dict[str, Any] = {}
        for name, value in inputs.items():
            if name in declared and name not in self.inputs:
                translated[name] = value
                continue
            if name in removed:
                continue
            mapped = self.values.get(name, {})
            translated[self.inputs.get(name, name)] = (
                mapped[value]
                if isinstance(value, str) and value in mapped
                else value
            )
        return translated

    def describe(self) -> dict[str, Any]:
        """Public JSON description (contract ``CatalogAlias``).

        Returns:
            The alias's fields as JSON values.
        """
        return {
            "script_id": self.script_id,
            "inputs": dict(self.inputs),
            "values": {name: dict(map_) for name, map_ in self.values.items()},
            "colors": dict(self.colors),
            "levels": dict(self.levels),
            "plots": dict(self.plots),
            "dropped": list(self.dropped),
        }


def _module_source(cls: type) -> str:
    """Reads the source text of the module defining a built-in class.

    Args:
        cls: Built-in script class.

    Returns:
        The module's source text.

    Raises:
        errors.ValidationFailedError: If the source cannot be read.
    """
    module = sys.modules.get(cls.__module__)
    try:
        return inspect.getsource(module) if module else inspect.getsource(cls)
    except (OSError, TypeError):
        raise errors.ValidationFailedError(
            f"built-in script {cls.__qualname__} has no readable source"
        ) from None


def _plugin_sources(cls: type, package: str | None) -> list[bytes]:
    """Reads the code a plugin class runs, for its source hash.

    Args:
        cls: Plugin script class.
        package: Providing distribution, if known.

    Returns:
        Path and contents of every Python file of the distribution, sorted
        by path; else the source of the class's module; else nothing.
    """
    parts: list[bytes] = []
    if package is not None:
        try:
            files = importlib.metadata.distribution(package).files or ()
        except importlib.metadata.PackageNotFoundError:
            files = ()
        for path in sorted(files, key=str):
            if path.suffix != ".py":
                continue
            try:
                data = pathlib.Path(path.locate()).read_bytes()
            except OSError:
                continue
            parts.append(f"{path}\n".encode() + data)
    if parts:
        return parts
    module = sys.modules.get(cls.__module__)
    try:
        return [inspect.getsource(module or cls).encode()]
    except (OSError, TypeError):
        return []


def plugin_digest(
    cls: type, package: str | None, package_version: str | None
) -> str:
    """Identifies the installed code of a plugin class.

    Args:
        cls: Plugin script class.
        package: Providing distribution, if known.
        package_version: That distribution's version.

    Returns:
        Hex SHA-256 of the distribution, version, class and the source of
        the code it runs (see ``_plugin_sources``).
    """
    digest = hashlib.sha256(
        f"{package}=={package_version}:{cls.__module__}."
        f"{cls.__qualname__}".encode()
    )
    for part in _plugin_sources(cls, package):
        digest.update(b"\0")
        digest.update(part)
    return digest.hexdigest()


@dataclasses.dataclass(frozen=True, slots=True)
class Declarations:
    """Validated class declarations of a script.

    Attributes:
        slug: The class ``ID``.
        title: Display name, at most 120 characters.
        short_title: Compact legend name, at most 40 characters.
        description: Catalog description, at most 500 characters.
        category: Catalog section, at most 60 characters.
        overlay: Whether plots share the price pane.
        inputs: Declared inputs as JSON objects, in display order.
        requests: Declared additional series as JSON objects.
        periods: Declared calendar periods.
        metrics: Declared filter metrics.
        strategy: Declared strategy properties.
    """

    slug: str
    title: str
    short_title: str
    description: str
    category: str
    overlay: bool
    inputs: dict[str, dict[str, Any]]
    requests: dict[str, dict[str, Any]]
    periods: tuple[str, ...]
    metrics: tuple[str, ...]
    strategy: dict[str, Any] = dataclasses.field(default_factory=dict)

    @property
    def defaults(self) -> dict[str, Any]:
        """Default value of every declared input.

        Returns:
            Input name to default JSON value.
        """
        return {name: spec["default"] for name, spec in self.inputs.items()}


def check_declarations(
    raw: Mapping[str, Any], *, kind: str, name: str
) -> Declarations:
    """Validates declarations read by ``joseph_script.declarations``.

    Built-in and plugin classes are read in process; imported tenant classes
    are read inside the isolated runner, so ``raw`` is untrusted JSON there.

    Args:
        raw: The declarations mapping.
        kind: The class's script role.
        name: Class name used in messages and as the fallback title.

    Returns:
        The validated declarations.

    Raises:
        errors.ValidationFailedError: For malformed declarations.
    """
    slug = raw.get("id")
    if not isinstance(slug, str) or not _SLUG.fullmatch(slug):
        raise errors.ValidationFailedError(
            f"{name}.ID must be a lowercase slug"
        )
    inputs = raw.get("inputs")
    if not isinstance(inputs, Mapping) or not all(
        isinstance(key, str)
        and key.isidentifier()
        and isinstance(spec, Mapping)
        and "default" in spec
        for key, spec in inputs.items()
    ):
        raise errors.ValidationFailedError(
            f"{name}.INPUTS needs identifier keys and Input values"
        )
    requests = raw.get("requests")
    if not isinstance(requests, Mapping) or not all(
        isinstance(alias, str) and alias.isidentifier() for alias in requests
    ):
        raise errors.ValidationFailedError(
            f"{name}.REQUESTS needs identifier keys and Request values"
        )
    if len(requests) > 4:
        raise errors.ValidationFailedError(
            f"{name} declares more than four requests"
        )
    for alias, spec in requests.items():
        try:
            models.SeriesRequest.model_validate(spec, strict=False)
        except pydantic.ValidationError:
            raise errors.ValidationFailedError(
                f"{name}.REQUESTS[{alias!r}] is invalid"
            ) from None
    periods = tuple(raw.get("periods") or ())
    if any(period not in PERIOD_TIMEFRAMES for period in periods):
        raise errors.ValidationFailedError(
            f"{name}.PERIODS accepts only 1d, 1w and 1M"
        )
    metrics = tuple(raw.get("metrics") or ())
    if (kind != "filter" and metrics) or not set(metrics) <= set(
        joseph_script.FILTER_METRICS
    ):
        raise errors.ValidationFailedError(
            f"{name}.METRICS must name filter metrics: "
            + ", ".join(joseph_script.FILTER_METRICS)
        )
    strategy = raw.get("strategy") or {}
    if not isinstance(strategy, Mapping) or (kind != "strategy" and strategy):
        raise errors.ValidationFailedError(
            f"{name}.PROPERTIES belongs to strategies only"
        )
    unknown = sorted(set(strategy) - set(joseph_script.STRATEGY_PROPERTIES))
    if unknown or not all(
        value is None or isinstance(value, (bool, int, float, str))
        for value in strategy.values()
    ):
        raise errors.ValidationFailedError(
            f"{name}.PROPERTIES holds unknown or non-scalar properties: "
            + ", ".join(unknown or ["values"])
        )
    title = str(raw.get("title") or name)
    return Declarations(
        slug=slug,
        title=title[:120],
        short_title=str(raw.get("short_title") or title)[:40],
        description=str(raw.get("description") or "")[:500],
        category=str(raw.get("category") or "")[:60],
        overlay=bool(raw.get("overlay", True)),
        inputs={key: dict(spec) for key, spec in inputs.items()},
        requests={key: dict(spec) for key, spec in requests.items()},
        periods=periods,
        metrics=metrics,
        strategy=dict(strategy),
    )


def make_entry(
    cls: type,
    *,
    origin: str,
    entry_point: str | None = None,
    package: str | None = None,
    package_version: str | None = None,
) -> CatalogEntry:
    """Validates one trusted script class and describes it.

    Args:
        cls: Concrete subclass of exactly one ``joseph_script`` role.
        origin: "builtin" or "plugin".
        entry_point: Entry-point name for plugins.
        package: Providing distribution for plugins.
        package_version: That distribution's version.

    Returns:
        The catalog entry.

    Raises:
        errors.ValidationFailedError: If the class is not a concrete script
            of one role or its declarations are invalid.
    """
    kind = joseph_script.role_of(cls)
    if kind is None or inspect.isabstract(cls):
        raise errors.ValidationFailedError(
            f"{getattr(cls, '__qualname__', cls)!r} is not a concrete"
            " subclass of exactly one joseph_script role"
        )
    try:
        raw = joseph_script.declarations(cls)
    except TypeError as exc:
        raise errors.ValidationFailedError(str(exc)) from None
    declared = check_declarations(raw, kind=kind, name=cls.__qualname__)
    slug = declared.slug
    if origin == "builtin":
        script_id = f"builtin:{slug}"
        text = _module_source(cls)
        source: str | None = text
        # Generated wrappers share one module; their build identity (the
        # Rust extension version and spec) tells their versions apart.
        identity = str(getattr(cls, "BUILD_IDENTITY", "") or "")
        digest = hashlib.sha256(f"{text}{identity}".encode()).hexdigest()
    else:
        if entry_point is None or not _ENTRY.fullmatch(entry_point):
            raise errors.ValidationFailedError(
                "plugin entry-point names must be lowercase slugs"
            )
        script_id = f"plugin:{entry_point}:{slug}"
        source = None
        digest = plugin_digest(cls, package, package_version)
    # The generated Rust wrappers live in their own module; every other
    # catalog class runs as Python.
    language: CatalogLanguage = (
        "rust" if cls.__module__ == RUST_WRAPPERS_MODULE else "python"
    )
    return CatalogEntry(
        script_id=script_id,
        kind=kind,
        cls=cls,
        origin=origin,
        package=package,
        package_version=package_version,
        title=declared.title,
        short_title=declared.short_title,
        description=declared.description,
        category=declared.category,
        overlay=declared.overlay,
        inputs=declared.inputs,
        requests=declared.requests,
        source=source,
        source_hash=digest,
        language=language,
        periods=declared.periods,
        metrics=declared.metrics,
        strategy=declared.strategy,
    )


def _classes(loaded: object) -> list[type]:
    """Turns an entry point's object into script classes.

    Args:
        loaded: A class, or a zero-argument factory returning classes.

    Returns:
        The classes in factory order.

    Raises:
        TypeError: If the object yields something other than classes.
    """
    if isinstance(loaded, type):
        return [loaded]
    if not callable(loaded):
        raise TypeError("entry point is neither a class nor a factory")
    produced = loaded()
    if isinstance(produced, type) or not isinstance(produced, Iterable):
        raise TypeError("factory must return a sequence of classes")
    classes = list(produced)
    if not all(isinstance(item, type) for item in classes):
        raise TypeError("factory must return a sequence of classes")
    return classes


def entry_points(packages: str) -> list[importlib.metadata.EntryPoint]:
    """Lists the selected entry points of the script group, sorted by name.

    Args:
        packages: "*", "none" or a comma-separated list of names.

    Returns:
        Selected entry points ordered by name and distribution.
    """
    if packages.strip().lower() == NO_PACKAGES:
        return []
    found = list(importlib.metadata.entry_points(group=ENTRY_POINT_GROUP))
    wanted = set(split_list(packages))
    if packages.strip() != ALL_PACKAGES:
        found = [point for point in found if point.name in wanted]
    return sorted(
        found,
        key=lambda point: (
            point.name,
            point.dist.name if point.dist is not None else "",
        ),
    )


class ScriptCatalog:
    """Immutable lookup of the installed built-in and plugin scripts.

    Attributes:
        report: What loaded and what was skipped.
        aliases: Retired catalog id to the alias that resolves it.
    """

    def __init__(
        self,
        entries: Sequence[CatalogEntry],
        report: LoadReport,
        aliases: Mapping[str, Alias] | None = None,
    ) -> None:
        """Indexes validated entries.

        Args:
            entries: Entries in catalog order; ids must be unique.
            report: Load outcome.
            aliases: Retired ids; those whose target is not installed are
                left out.

        Raises:
            errors.ValidationFailedError: If two entries share an id.
        """
        self._entries: dict[str, CatalogEntry] = {}
        for entry in entries:
            if entry.script_id in self._entries:
                raise errors.ValidationFailedError(
                    f"duplicate script id {entry.script_id}"
                )
            self._entries[entry.script_id] = entry
        self.report = report
        self.aliases = {
            script_id: alias
            for script_id, alias in (aliases or {}).items()
            if alias.script_id in self._entries
        }

    def canonical(
        self, script_id: str, inputs: Mapping[str, Any]
    ) -> tuple[str, dict[str, Any]]:
        """Resolves a retired id and its retired inputs.

        Args:
            script_id: Requested catalog id or tenant slug.
            inputs: Requested input overrides.

        Returns:
            The id to run and the overrides for it; unchanged when the id
            is not an alias.
        """
        alias = self.aliases.get(script_id)
        if alias is None:
            return script_id, dict(inputs)
        target = self._entries[alias.script_id]
        return alias.script_id, alias.translate(target.inputs, inputs)

    def aliases_of(self, kind: str | None = None) -> dict[str, Alias]:
        """Lists the aliases whose target has a role.

        Args:
            kind: Optional role filter.

        Returns:
            Retired id to alias, sorted by retired id.
        """
        return {
            script_id: self.aliases[script_id]
            for script_id in sorted(self.aliases)
            if kind is None
            or self._entries[self.aliases[script_id].script_id].kind == kind
        }

    def entries(self, kind: str | None = None) -> list[CatalogEntry]:
        """Lists entries in catalog order.

        Args:
            kind: Optional role filter.

        Returns:
            Matching entries, enabled or not.
        """
        return [
            entry
            for entry in self._entries.values()
            if kind is None or entry.kind == kind
        ]

    def get(self, script_id: str) -> CatalogEntry:
        """Finds an enabled entry.

        Args:
            script_id: Catalog id.

        Returns:
            The entry.

        Raises:
            errors.NotFoundError: If no such script is installed.
            errors.UnsupportedError: If it is disabled by configuration.
        """
        entry = self._entries.get(script_id)
        if entry is None:
            raise errors.NotFoundError(f"script {script_id} is not installed")
        if not entry.enabled:
            raise errors.UnsupportedError(
                f"script {script_id} is disabled by configuration"
            )
        return entry

    def __contains__(self, script_id: object) -> bool:
        """Tells whether an id is installed (enabled or not).

        Args:
            script_id: Candidate id.

        Returns:
            True when installed.
        """
        return script_id in self._entries


def _rust_entries(
    failures: list[LoadFailure],
) -> tuple[list[CatalogEntry], dict[str, Alias]]:
    """Generates the entries of the Rust built-in indicators.

    Args:
        failures: Receives a "rust" failure when the extension is missing.

    Returns:
        One ``builtin:<id>`` entry per Rust built-in, and the aliases of the
        ids they retire; both empty without the extension.
    """
    from joseph.scripts.builtin import rust_indicators  # noqa: PLC0415 - Defer the extension import until the setting asks for it.

    try:
        classes = rust_indicators.classes()
    except ImportError as exc:
        reason = f"{type(exc).__name__}: {str(exc)[:300]}"
        _LOG.warning("Rust built-in indicators skipped: %s", reason)
        failures.append(LoadFailure(RUST_ENTRY, "joseph-indicators", reason))
        return [], {}
    entries = [make_entry(cls, origin="builtin") for cls in classes]
    aliases = {
        f"builtin:{retired}": Alias(
            script_id=f"builtin:{alias['script_id']}",
            inputs=alias.get("inputs", {}),
            values=alias.get("values", {}),
            colors=alias.get("colors", {}),
            levels=alias.get("levels", {}),
            plots=alias.get("plots", {}),
            dropped=tuple(alias.get("dropped", ())),
        )
        for retired, alias in rust_indicators.aliases(
            [entry.script_id.removeprefix("builtin:") for entry in entries]
        ).items()
    }
    return entries, aliases


def build(
    config: CatalogConfig | None = None,
    *,
    builtins: Sequence[type] | None = None,
    points: Sequence[importlib.metadata.EntryPoint] | None = None,
) -> ScriptCatalog:
    """Builds the catalog: built-ins first, then plugins by entry point.

    Args:
        config: Package selection, disabled and required ids.
        builtins: Built-in classes; defaults to ``joseph.scripts.builtin``.
        points: Entry points; defaults to the installed selection.

    Returns:
        The catalog.

    Raises:
        errors.ValidationFailedError: If a built-in is invalid or a required
            id is missing or disabled.
    """
    settings = config or CatalogConfig()
    if builtins is None:
        from joseph.scripts import builtin  # noqa: PLC0415 - Defer built-in imports to catalog construction.

        builtins = builtin.classes()
    entries: list[CatalogEntry] = [
        make_entry(cls, origin="builtin") for cls in builtins
    ]
    failures: list[LoadFailure] = []
    aliases: dict[str, Alias] = {}
    if settings.rust_builtins:
        rust, aliases = _rust_entries(failures)
        # The Rust built-ins replace the Python built-ins they alias or
        # whose id they take, and list first.
        replaced = {entry.script_id for entry in rust} | set(aliases)
        entries = rust + [
            entry for entry in entries if entry.script_id not in replaced
        ]
    taken = {entry.script_id for entry in entries}
    for point in entry_points(settings.packages) if points is None else points:
        distribution = point.dist.name if point.dist is not None else None
        version = point.dist.version if point.dist is not None else None
        try:
            classes = _classes(point.load())
            batch = [
                make_entry(
                    cls,
                    origin="plugin",
                    entry_point=point.name,
                    package=distribution,
                    package_version=version,
                )
                for cls in classes
            ]
            ids = [entry.script_id for entry in batch]
            if len(set(ids)) != len(ids) or taken & set(ids):
                raise errors.ValidationFailedError("duplicate script ids")
        except Exception as exc:  # noqa: BLE001 - One plugin package must not stop the engine.
            reason = f"{type(exc).__name__}: {str(exc)[:300]}"
            _LOG.warning(
                "script plugin %s skipped: %s",
                point.name,
                reason,
            )
            failures.append(LoadFailure(point.name, distribution, reason))
            continue
        entries.extend(batch)
        taken.update(ids)
    disabled = set(settings.disabled)
    entries = [
        dataclasses.replace(entry, enabled=entry.script_id not in disabled)
        for entry in entries
    ]
    enabled = {entry.script_id for entry in entries if entry.enabled}
    missing = [item for item in settings.required if item not in enabled]
    if missing:
        raise errors.ValidationFailedError(
            "required scripts did not load: " + ", ".join(missing)
        )
    report = LoadReport(
        tuple(entry.script_id for entry in entries), tuple(failures)
    )
    return ScriptCatalog(entries, report, aliases)


def format_report(catalog: ScriptCatalog) -> str:
    """Formats a catalog for operators.

    Args:
        catalog: Built catalog.

    Returns:
        One line per script and per failure.
    """
    lines = [
        f"{entry.script_id}\t{entry.kind}\t"
        f"{'enabled' if entry.enabled else 'disabled'}"
        for entry in catalog.entries()
    ]
    lines.extend(
        f"FAILED {failure.entry_point} ({failure.distribution}): "
        f"{failure.reason}"
        for failure in catalog.report.failures
    )
    return "\n".join(lines)


def main(argv: Sequence[str] | None = None) -> int:
    """Prints the installed catalog; exit status 1 on any failure.

    Args:
        argv: Command-line arguments (``--check``).

    Returns:
        Process exit status.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--check", action="store_true")
    parser.parse_args(argv)
    try:
        catalog = build(CatalogConfig.from_env())
    except errors.JosephError as exc:
        sys.stderr.write(f"{exc.message}\n")
        return 1
    sys.stdout.write(format_report(catalog) + "\n")
    return 1 if catalog.report.failures else 0


if __name__ == "__main__":
    sys.exit(main())
