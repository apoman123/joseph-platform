# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Guards of the session base, statement splitter and packaged catalogs."""

from __future__ import annotations

import importlib
import pathlib

import pytest

from joseph.platform import schema_migrations as sm

BASELINE = """CREATE TABLE IF NOT EXISTS items (
\tid TEXT NOT NULL,
\tPRIMARY KEY (id)
);
"""
"""A minimal baseline migration on both dialects."""


def _migration(version: int, name: str, sql: str) -> sm.Migration:
    """Builds a migration with the same SQL on both dialects.

    Args:
        version: Version number.
        name: Migration name.
        sql: File text.

    Returns:
        The migration.
    """
    return sm.Migration(version, name, {"sqlite": sql, "postgresql": sql})


def _package(
    monkeypatch: pytest.MonkeyPatch,
    root: pathlib.Path,
    name: str,
    files: dict[str, list[tuple[str, str]]],
) -> str:
    """Creates an importable package shipping migration files.

    Args:
        monkeypatch: Puts the package directory on the import path.
        root: Temporary directory holding the package.
        name: Package name; unique per case.
        files: File name and text per dialect directory.

    Returns:
        The importable package name.
    """
    package = root / name
    package.mkdir(parents=True)
    (package / "__init__.py").write_text("", encoding="utf-8")
    for dialect, entries in files.items():
        directory = package / "migrations" / dialect
        directory.mkdir(parents=True, exist_ok=True)
        for file_name, text in entries:
            (directory / file_name).write_text(text, encoding="utf-8")
    monkeypatch.syspath_prepend(str(root))
    importlib.invalidate_caches()
    importlib.import_module(name)
    return name


def test_session_base_leaves_every_operation_to_subclasses() -> None:
    """The session base raises NotImplementedError for all six operations."""
    session = sm._Session()
    with pytest.raises(NotImplementedError):
        session.rows("SELECT 1", {})
    with pytest.raises(NotImplementedError):
        session.write("UPDATE items SET id = 'x'", {})
    with pytest.raises(NotImplementedError):
        session.run("VACUUM")
    with pytest.raises(NotImplementedError):
        session.begin_locked()
    with pytest.raises(NotImplementedError):
        session.commit()
    with pytest.raises(NotImplementedError):
        session.rollback()


def test_split_statements_requires_terminated_lines() -> None:
    """Statements end at a semicolon; trailing text is refused."""
    sql = "SELECT 1;\n-- a note\nSELECT 2;"
    assert sm.split_statements(sql) == ["SELECT 1", "SELECT 2"]
    with pytest.raises(ValueError, match="semicolon"):
        sm.split_statements("SELECT 1")


def test_baseline_tables_need_a_table_name() -> None:
    """A CREATE TABLE header without a name is refused."""
    assert sm.baseline_tables(BASELINE) == [("items", ["id"])]
    with pytest.raises(ValueError, match="no table name"):
        sm.baseline_tables("CREATE TABLE (a TEXT);")


def test_validate_wraps_a_statement_that_does_not_split() -> None:
    """A migration whose SQL lacks a final semicolon fails validation."""
    catalog = sm.Catalog("test", (_migration(1, "baseline", "SELECT 1"),))
    with pytest.raises(sm.InvalidMigrationError, match="semicolon"):
        catalog.validate()


def test_from_package_refuses_mismatched_dialects(
    monkeypatch: pytest.MonkeyPatch, tmp_path: pathlib.Path
) -> None:
    """Dialect directories listing different files break the catalog."""
    name = _package(
        monkeypatch,
        tmp_path,
        "fmg_mismatch",
        {
            "sqlite": [("0001_baseline.sql", BASELINE)],
            "postgresql": [
                ("0001_baseline.sql", BASELINE),
                ("0002_more.sql", "SELECT 1;"),
            ],
        },
    )
    with pytest.raises(sm.InvalidMigrationError, match="different files"):
        sm.Catalog.from_package("test", name)


def test_from_package_refuses_a_bad_file_name(
    monkeypatch: pytest.MonkeyPatch, tmp_path: pathlib.Path
) -> None:
    """A migration file outside NNNN_name.sql breaks the catalog."""
    name = _package(
        monkeypatch,
        tmp_path,
        "fmg_badname",
        {
            "sqlite": [("oops.sql", BASELINE)],
            "postgresql": [("oops.sql", BASELINE)],
        },
    )
    with pytest.raises(sm.InvalidMigrationError, match=r"NNNN_name\.sql"):
        sm.Catalog.from_package("test", name)


def test_from_package_reads_a_valid_catalog(
    monkeypatch: pytest.MonkeyPatch, tmp_path: pathlib.Path
) -> None:
    """Matching, well-named migration files build the catalog."""
    name = _package(
        monkeypatch,
        tmp_path,
        "fmg_valid",
        {
            "sqlite": [("0001_baseline.sql", BASELINE)],
            "postgresql": [("0001_baseline.sql", BASELINE)],
        },
    )
    catalog = sm.Catalog.from_package("test", name)
    assert [migration.version for migration in catalog.migrations] == [1]
    assert catalog.migrations[0].file_name == "0001_baseline.sql"
