# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Static analysis of script files a user imports, without running them.

The user selects ``.py`` files or a folder (a repository of scripts and
their helper packages). Each file becomes a module named as Python would
name it: directories that hold an ``__init__.py`` are packages, so
``src/pkg/sub/mod.py`` is ``pkg.sub.mod`` when ``src/pkg`` and
``src/pkg/sub`` are packages, and a file outside any package is named by
its stem.

A file whose top-level class inherits ``joseph_script.Indicator``,
``Strategy``, ``Filter`` or ``Alert`` is a script. Its helper modules are
the selected modules it imports, directly or through other helpers, with
their parent packages (whose ``__init__`` runs, as in Python). Imports
guarded by ``if TYPE_CHECKING:`` are ignored. Anything else it imports must
be in the standard library or ``joseph_script``: those are all a script can
import in the runner.

A ``.pine`` file is a Pine script. Its role comes from its declaration
statement (``indicator()``, ``strategy()`` or ``library()``; ``study()`` is
an indicator), and its script id from the file's stem, or for a library
from its ``library()`` title, so ``import me/<title>/<version>`` resolves to
it. The Pine compiler checks it when it is saved.
"""

from __future__ import annotations

import ast
import dataclasses
import posixpath
import re
import sys
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Literal
from typing import TypeAlias

Kind: TypeAlias = Literal["indicator", "strategy", "filter", "alert", "library"]
"""Script role of a class found in a file."""

AVAILABLE = frozenset({"joseph_script", "__future__"})
"""Non-standard-library modules every script may import."""


@dataclasses.dataclass(frozen=True, slots=True)
class Candidate:
    """A selected file that defines one script class, or one Pine script.

    Attributes:
        path: Normalized file path.
        kind: indicator, strategy, filter or alert (library for Pine).
        class_name: Name of the class, or a Pine file's stem.
        source: File source.
        module: Dotted module name, or None outside an importable name.
        modules: Helper modules by name, with their source.
        error: Why the file cannot be imported, otherwise None.
        language: ``python`` or ``pine``.
        script_id: A Pine script's id; None for Python, whose id comes from
            its class ``ID``.
    """

    path: str
    kind: Kind
    class_name: str
    source: str
    module: str | None
    modules: dict[str, str]
    error: str | None = None
    language: Literal["python", "pine"] = "python"
    script_id: str | None = None


@dataclasses.dataclass(frozen=True, slots=True)
class Analysis:
    """Scripts found among the selected files.

    Attributes:
        scripts: Script files in path order.
        skipped: Files that cannot be read, by path, with the reason.
    """

    scripts: list[Candidate]
    skipped: list[tuple[str, str]]


def normalize(path: str) -> str | None:
    r"""Normalizes a selected relative file path.

    Args:
        path: Path as the browser reports it (``/`` or ``\\`` separators).

    Returns:
        The POSIX path, or None when it is absolute or leaves its folder.
    """
    text = path.replace("\\", "/").strip()
    if not text or text.startswith("/") or ":" in text.split("/")[0]:
        return None
    clean = posixpath.normpath(text)
    if clean.startswith("../") or clean in {"..", "."}:
        return None
    return clean


def module_names(paths: Iterable[str]) -> dict[str, str | None]:
    """Names the module of every file, as Python names it on ``sys.path``.

    A directory with an ``__init__.py`` is a package, and so is any
    directory inside a package (a namespace subpackage).

    Args:
        paths: Normalized ``.py`` paths.

    Returns:
        Path to dotted module name; None when a segment is no identifier.
    """
    listed = list(paths)
    packages = {
        posixpath.dirname(path)
        for path in listed
        if posixpath.basename(path) == "__init__.py"
    }

    def inside(directory: str) -> bool:
        """Tells whether a directory is a package or lies in one.

        Args:
            directory: Directory path.

        Returns:
            True for a package and for its subdirectories, which are
            namespace subpackages without an ``__init__.py``.
        """
        while directory:
            if directory in packages:
                return True
            directory = posixpath.dirname(directory)
        return False

    names: dict[str, str | None] = {}
    for path in listed:
        directory, base = posixpath.split(path)
        parts = [] if base == "__init__.py" else [base[:-3]]
        while directory and inside(directory):
            directory, segment = posixpath.split(directory)
            parts.insert(0, segment)
        valid = bool(parts) and all(part.isidentifier() for part in parts)
        names[path] = ".".join(parts) if valid else None
    return names


def _guarded(test: ast.expr) -> bool:
    """Tells whether an ``if`` test is ``TYPE_CHECKING``.

    Args:
        test: The test expression.

    Returns:
        True for ``TYPE_CHECKING`` and ``typing.TYPE_CHECKING``.
    """
    if isinstance(test, ast.Name):
        return test.id == "TYPE_CHECKING"
    return isinstance(test, ast.Attribute) and test.attr == "TYPE_CHECKING"


def _imports(tree: ast.AST) -> list[ast.Import | ast.ImportFrom]:
    """Lists the import statements that run, skipping type-only blocks.

    Args:
        tree: Parsed module.

    Returns:
        Import statements in source order.
    """
    found: list[ast.Import | ast.ImportFrom] = []
    pending: list[ast.AST] = [tree]
    while pending:
        node = pending.pop()
        if isinstance(node, (ast.Import, ast.ImportFrom)):
            found.append(node)
            continue
        if isinstance(node, ast.If) and _guarded(node.test):
            pending.extend(reversed(node.orelse))
            continue
        pending.extend(reversed(list(ast.iter_child_nodes(node))))
    return found


def imported(
    tree: ast.AST, module: str | None, *, package: bool
) -> tuple[list[str], list[str]]:
    """Lists the module names a file imports.

    Args:
        tree: Parsed file.
        module: The file's dotted module name, or None.
        package: Whether the file is a package ``__init__``.

    Returns:
        Required names (modules that must exist) and optional names
        (``from x import y`` targets that may be submodules ``x.y``).

    Raises:
        ValueError: For a relative import outside a package.
    """
    base = (module or "") if package else (module or "").rpartition(".")[0]
    required: list[str] = []
    optional: list[str] = []
    for node in _imports(tree):
        if isinstance(node, ast.Import):
            required.extend(alias.name for alias in node.names)
            continue
        target = node.module or ""
        if node.level:
            parts = base.split(".") if base else []
            if node.level - 1 >= len(parts):
                raise ValueError("relative import outside a package")
            prefix = ".".join(parts[: len(parts) - node.level + 1])
            target = f"{prefix}.{target}" if target else prefix
        required.append(target)
        optional.extend(
            f"{target}.{alias.name}"
            for alias in node.names
            if alias.name != "*"
        )
    return required, optional


def _role_names(tree: ast.Module) -> tuple[set[str], dict[str, str]]:
    """Finds the names a file binds to ``joseph_script`` and its bases.

    Args:
        tree: Parsed file.

    Returns:
        Aliases of the ``joseph_script`` module, and local names of role
        bases imported from it (``from joseph_script import Indicator``).
    """
    modules: set[str] = set()
    bases: dict[str, str] = {}
    for node in _imports(tree):
        if isinstance(node, ast.Import):
            for alias in node.names:
                if alias.name == "joseph_script":
                    modules.add(alias.asname or alias.name)
        elif node.module == "joseph_script" and not node.level:
            for alias in node.names:
                bases[alias.asname or alias.name] = alias.name
    return modules, bases


def _script_classes(tree: ast.Module) -> list[tuple[str, Kind]]:
    """Finds the top-level classes that inherit a ``joseph_script`` role.

    A base counts only when it is the ``joseph_script`` class itself
    (``joseph_script.Indicator`` or an imported ``Indicator``), never a
    class of the same name from another module.

    Args:
        tree: Parsed file.

    Returns:
        ``(class name, kind)`` pairs; kind ``library`` for Library classes.
    """
    kinds: dict[str, Kind] = {
        "Alert": "alert",
        "Filter": "filter",
        "Indicator": "indicator",
        "Library": "library",
        "Strategy": "strategy",
    }
    modules, imported_bases = _role_names(tree)
    found: list[tuple[str, Kind]] = []
    for node in tree.body:
        if not isinstance(node, ast.ClassDef):
            continue
        roles: set[str] = set()
        for base in node.bases:
            if (
                isinstance(base, ast.Attribute)
                and isinstance(base.value, ast.Name)
                and base.value.id in modules
            ):
                roles.add(base.attr)
            elif isinstance(base, ast.Name) and base.id in imported_bases:
                roles.add(imported_bases[base.id])
        matched = sorted(roles & set(kinds))
        if matched:
            found.append((node.name, kinds[matched[0]]))
    return found


def _parents(name: str) -> list[str]:
    """Lists a dotted name and its parent packages, outermost first.

    Args:
        name: Dotted module name.

    Returns:
        ``a``, ``a.b``, ``a.b.c`` for ``a.b.c``.
    """
    parts = name.split(".")
    return [".".join(parts[:end]) for end in range(1, len(parts) + 1)]


class _Graph:
    """The selected modules and their imports.

    Attributes:
        sources: Module source by name (unambiguous names only).
        ambiguous: Names two selected files share.
        packages: Package names (bundled or implied by a dotted name).
        trees: Parsed module by name.
        init: Names of the selected package ``__init__`` files.
        tops: Top-level names the selection provides.
    """

    def __init__(
        self,
        files: Mapping[str, str],
        names: Mapping[str, str | None],
        trees: Mapping[str, ast.Module],
    ) -> None:
        """Indexes the modules.

        Args:
            files: Source by normalized path.
            names: Module name by path.
            trees: Parsed source by path.
        """
        self.sources: dict[str, str] = {}
        self.trees: dict[str, ast.Module] = {}
        self.ambiguous: set[str] = set()
        self.init: set[str] = set()
        for path, name in names.items():
            if name is None or path not in trees:
                continue
            if name in self.sources:
                self.ambiguous.add(name)
            self.sources[name] = files[path]
            self.trees[name] = trees[path]
            if posixpath.basename(path) == "__init__.py":
                self.init.add(name)
        self.packages = set(self.init)
        for name in self.sources:
            self.packages.update(_parents(name)[:-1])
        self.tops = {name.split(".")[0] for name in self.sources}

    def provides(self, name: str) -> bool:
        """Tells whether a dotted name is a selected module or package.

        Args:
            name: Dotted module name.

        Returns:
            True when selected.
        """
        return name in self.sources or name in self.packages

    def closure(
        self,
        tree: ast.Module,
        module: str | None,
        *,
        package: bool,
    ) -> dict[str, str]:
        """Collects the helper modules a file needs.

        Args:
            tree: Parsed script file.
            module: Its module name.
            package: Whether it is a package ``__init__``.

        Returns:
            Helper module source by name.

        Raises:
            ValueError: For an import that is neither selected nor
                available in the runner, or a name two files share.
        """
        needed: dict[str, str] = {}
        stack: list[tuple[ast.Module, str | None, bool]] = [
            (tree, module, package)
        ]
        visited: set[str] = set()
        while stack:
            current, name, is_package = stack.pop()
            required, optional = imported(current, name, package=is_package)
            wanted = [
                *(item for item in required),
                *(item for item in optional if self.provides(item)),
            ]
            for target in wanted:
                top = target.split(".")[0]
                if top not in self.tops:
                    if top in AVAILABLE or top in sys.stdlib_module_names:
                        continue
                    raise ValueError(
                        f"imports {top}, which is neither among the "
                        "selected files nor the standard library or "
                        "joseph_script"
                    )
                for parent in _parents(target):
                    if parent in visited:
                        continue
                    if not self.provides(parent):
                        raise ValueError(
                            f"imports {parent}, which is not among the "
                            "selected files"
                        )
                    if parent in self.ambiguous:
                        raise ValueError(
                            f"two selected files are both module {parent}"
                        )
                    visited.add(parent)
                    if parent in self.sources:
                        needed[parent] = self.sources[parent]
                        stack.append(
                            (
                                self.trees[parent],
                                parent,
                                parent in self.init,
                            )
                        )
        return needed


_PINE_DECLARATION = re.compile(
    r"^(indicator|strategy|library|study)\s*\(", re.MULTILINE
)
"""The first Pine declaration statement of a source."""

_PINE_ROLES: dict[str, Kind] = {
    "indicator": "indicator",
    "study": "indicator",
    "strategy": "strategy",
    "library": "library",
}
"""The role of each Pine declaration statement."""

_PINE_TITLE = re.compile(
    r"^library\s*\(\s*(?:title\s*=\s*)?[\"']([^\"']*)[\"']", re.MULTILINE
)
"""A Pine library's title."""


def pine_slug(text: str) -> str | None:
    """Makes a script id from a Pine file stem or library title.

    Args:
        text: The stem or title.

    Returns:
        Lowercase, with ``_``, spaces and other separators as ``-``; None
        when no valid script id results.
    """
    slug = re.sub(r"[^a-z0-9]+", "-", text.lower().replace("_", "-"))
    slug = slug.strip("-")[:63].rstrip("-")
    if not slug or not slug[0].isalpha():
        return None
    return slug


def _pine_candidate(path: str, source: str) -> Candidate:
    """Reads a ``.pine`` file's role and script id.

    Args:
        path: Normalized file path.
        source: File source.

    Returns:
        The candidate, with an error when it declares nothing or its name
        makes no script id.
    """
    stem = posixpath.splitext(posixpath.basename(path))[0]
    found = _PINE_DECLARATION.search(source)
    kind = _PINE_ROLES[found.group(1) if found else "indicator"]
    name = stem
    if kind == "library":
        title = _PINE_TITLE.search(source)
        name = title.group(1) if title else stem
    script_id = pine_slug(name)
    error = None
    if found is None:
        error = "no indicator(), strategy() or library() declaration"
    elif script_id is None:
        error = f"{name!r} makes no script id; rename the file or library"
    return Candidate(
        path=path,
        kind=kind,
        class_name=stem,
        source=source,
        module=None,
        modules={},
        error=error,
        language="pine",
        script_id=script_id,
    )


def _read(
    files: Sequence[tuple[str, str]],
) -> tuple[
    dict[str, str],
    dict[str, ast.Module],
    list[tuple[str, str]],
    dict[str, str],
]:
    """Normalizes and parses the selected files.

    Args:
        files: ``(path, source)`` pairs as selected.

    Returns:
        Source and parsed module by normalized Python path, skipped files,
        and Pine sources by normalized path.
    """
    sources: dict[str, str] = {}
    pine: dict[str, str] = {}
    skipped: list[tuple[str, str]] = []
    for raw, source in files:
        path = normalize(raw)
        if path is None or not path.endswith((".py", ".pine")):
            skipped.append((raw, "not a relative .py or .pine file path"))
        elif path in sources or path in pine:
            skipped.append((raw, "selected twice"))
        elif path.endswith(".pine"):
            pine[path] = source
        else:
            sources[path] = source
    trees: dict[str, ast.Module] = {}
    for path, source in sources.items():
        try:
            trees[path] = ast.parse(source, filename=path)
        except (SyntaxError, ValueError, RecursionError) as exc:
            line = getattr(exc, "lineno", None) or 1
            skipped.append((path, f"invalid Python at line {line}"))
    return sources, trees, skipped, pine


def analyze(files: Sequence[tuple[str, str]]) -> Analysis:
    """Finds the scripts among selected files and each one's helpers.

    Args:
        files: ``(path, source)`` pairs as selected.

    Returns:
        Scripts with their helper modules or the reason they cannot be
        imported, and unreadable files. Pine files come first, libraries
        before the scripts that may import them, each group by path.
    """
    sources, trees, skipped, pine = _read(files)
    names = module_names(sources)
    graph = _Graph(sources, names, trees)
    pine_candidates = [
        _pine_candidate(path, pine[path]) for path in sorted(pine)
    ]
    scripts: list[Candidate] = sorted(
        pine_candidates, key=lambda candidate: candidate.kind != "library"
    )
    for path in sorted(trees):
        found = _script_classes(trees[path])
        if not found:
            continue
        error: str | None = None
        if len(found) > 1:
            error = (
                f"defines {len(found)} script classes; put each in its own file"
            )
        elif found[0][1] == "library":
            error = (
                "library scripts are not imported; import the scripts that"
                " use them"
            )
        modules: dict[str, str] = {}
        if error is None:
            try:
                modules = graph.closure(
                    trees[path],
                    names[path],
                    package=posixpath.basename(path) == "__init__.py",
                )
            except ValueError as exc:
                error = str(exc)
        scripts.append(
            Candidate(
                path=path,
                kind=found[0][1],
                class_name=found[0][0],
                source=sources[path],
                module=names[path],
                modules=modules,
                error=error,
            )
        )
    return Analysis(scripts=scripts, skipped=skipped)
