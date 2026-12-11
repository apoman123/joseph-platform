# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Static analysis of imported script files: modules, scripts, helpers."""

from __future__ import annotations

import pytest

from joseph.scripts import importer

INDICATOR = (
    "import joseph_script\n"
    "from helpers import shapes\n"
    "class Wave(joseph_script.Indicator):\n"
    "    ID = 'wave'\n"
    "    def on_bar(self, ctx):\n"
    "        ctx.plot('W', shapes.mid(ctx.bar))\n"
)
"""An indicator importing a helper package."""


def test_module_names_follow_python_packages() -> None:
    """Directories with ``__init__.py`` are packages; others are roots."""
    names = importer.module_names(
        [
            "repo/src/helpers/__init__.py",
            "repo/src/helpers/shapes.py",
            "repo/src/helpers/deep/__init__.py",
            "repo/src/helpers/deep/x.py",
            "repo/scripts/wave.py",
            "repo/scripts/my-script.py",
        ]
    )
    assert names == {
        "repo/src/helpers/__init__.py": "helpers",
        "repo/src/helpers/shapes.py": "helpers.shapes",
        "repo/src/helpers/deep/__init__.py": "helpers.deep",
        "repo/src/helpers/deep/x.py": "helpers.deep.x",
        "repo/scripts/wave.py": "wave",
        "repo/scripts/my-script.py": None,
    }


@pytest.mark.parametrize(
    ("path", "expected"),
    [
        ("a/b.py", "a/b.py"),
        ("a\\b.py", "a/b.py"),
        ("./a/./b.py", "a/b.py"),
        ("/etc/x.py", None),
        ("../x.py", None),
        ("C:/x.py", None),
    ],
)
def test_normalize_rejects_paths_outside_the_folder(
    path: str, expected: str | None
) -> None:
    """Absolute and escaping paths are refused.

    Args:
        path: Selected path.
        expected: Normalized path or None.
    """
    assert importer.normalize(path) == expected


def test_script_bundles_only_the_helpers_it_imports() -> None:
    """Helpers are the imported modules and their parent packages."""
    analysis = importer.analyze(
        [
            ("r/src/helpers/__init__.py", "VERSION = 1\n"),
            ("r/src/helpers/shapes.py", "def mid(bar):\n    return 1\n"),
            ("r/src/helpers/unused.py", "import numpy\n"),
            ("r/scripts/wave.py", INDICATOR),
            ("r/README.md", "text"),
        ]
    )
    (script,) = analysis.scripts
    assert script.error is None
    assert (script.kind, script.class_name, script.module) == (
        "indicator",
        "Wave",
        "wave",
    )
    assert sorted(script.modules) == ["helpers", "helpers.shapes"]
    assert analysis.skipped == [
        ("r/README.md", "not a relative .py or .pine file path")
    ]


def test_relative_and_type_checking_imports() -> None:
    """Relative imports resolve; ``if TYPE_CHECKING`` imports are ignored."""
    source = (
        "from __future__ import annotations\n"
        "from typing import TYPE_CHECKING\n"
        "import joseph_script\n"
        "from . import util\n"
        "from .sub.deep import value\n"
        "if TYPE_CHECKING:\n"
        "    from joseph.scripts import worker\n"
        "class Up(joseph_script.Alert):\n"
        "    ID = 'up'\n"
        "    def on_bar(self, ctx):\n"
        "        import collections\n"
    )
    analysis = importer.analyze(
        [
            ("pkg/__init__.py", ""),
            ("pkg/util.py", "from pkg.sub import deep\n"),
            ("pkg/sub/deep.py", "value = 2\n"),
            ("pkg/up.py", source),
        ]
    )
    (script,) = analysis.scripts
    assert script.error is None
    assert script.module == "pkg.up"
    assert sorted(script.modules) == ["pkg", "pkg.sub.deep", "pkg.util"]


@pytest.mark.parametrize(
    ("files", "message"),
    [
        (
            [("s.py", INDICATOR.replace("helpers", "numpy"))],
            "imports numpy, which is neither among the selected files",
        ),
        (
            [
                ("helpers/__init__.py", ""),
                (
                    "s.py",
                    INDICATOR.replace(
                        "from helpers import shapes", "import helpers.shapes"
                    ),
                ),
            ],
            "imports helpers.shapes, which is not among the selected files",
        ),
        (
            [
                ("a/helpers/__init__.py", ""),
                ("a/helpers/shapes.py", ""),
                ("b/helpers/__init__.py", ""),
                ("s.py", INDICATOR),
            ],
            "two selected files are both module helpers",
        ),
        (
            [("s.py", INDICATOR + INDICATOR.replace("Wave", "Two"))],
            "defines 2 script classes",
        ),
        (
            [("s.py", "from . import x\n" + INDICATOR)],
            "relative import outside a package",
        ),
    ],
)
def test_unresolvable_scripts_report_why(
    files: list[tuple[str, str]], message: str
) -> None:
    """A script whose imports cannot be satisfied fails with a reason.

    Args:
        files: Selected files.
        message: Expected start of the error.
    """
    (script,) = [
        item for item in importer.analyze(files).scripts if item.path == "s.py"
    ]
    assert script.error is not None
    assert script.error.startswith(message)


def test_libraries_and_invalid_files() -> None:
    """Library classes are not imported; unparsable files are skipped."""
    analysis = importer.analyze(
        [
            (
                "lib.py",
                "import joseph_script\n"
                "class L(joseph_script.Library):\n"
                "    def exports(self):\n        return {}\n",
            ),
            ("bad.py", "def (:\n"),
            ("bad.py", "x = 1\n"),
        ]
    )
    (library,) = analysis.scripts
    assert library.kind == "library"
    assert library.error is not None
    assert ("bad.py", "selected twice") in analysis.skipped
    assert ("bad.py", "invalid Python at line 1") in analysis.skipped


def test_only_joseph_script_bases_make_scripts() -> None:
    """A same-named base from another module is a helper, not a script."""
    analysis = importer.analyze(
        [
            ("algo/__init__.py", ""),
            ("algo/base.py", "class Indicator:\n    pass\n"),
            (
                "algo/bands.py",
                "from algo import base\nclass Bands(base.Indicator):\n"
                "    pass\n",
            ),
            (
                "alias.py",
                "from joseph_script import Strategy as S\n"
                "class Trend(S):\n    def on_bar(self, ctx):\n        pass\n",
            ),
            (
                "module_alias.py",
                "import joseph_script as js\n"
                "class Gate(js.Filter):\n    def matches(self, ctx):\n"
                "        return True\n",
            ),
        ]
    )
    assert [(item.path, item.kind) for item in analysis.scripts] == [
        ("alias.py", "strategy"),
        ("module_alias.py", "filter"),
    ]
