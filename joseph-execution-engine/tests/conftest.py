# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared pytest fixtures for the execution engine test suite."""

from __future__ import annotations

import importlib.util
import json
import os
import pathlib
import uuid
from collections.abc import Callable
from collections.abc import Iterator

import jsonschema
import pytest
import referencing
import sqlalchemy as sa
from sqlalchemy import pool as sa_pool

from joseph_execution.adapters.persistence import sql
from joseph_execution.platform import config
from joseph_execution.testing import harness

_DEFAULT_CONTRACTS = (
    pathlib.Path(__file__).resolve().parents[2]
    / "joseph-terminal"
    / "packages"
    / "contracts"
    / "schemas"
)
_BASE_URI = "https://schemas.joseph.local/v1/"


def _contracts_dir() -> pathlib.Path:
    """Returns the directory holding the canonical JSON Schemas.

    Returns:
        ``$JOSEPH_CONTRACTS_DIR`` or the sibling public terminal package.
    """
    return pathlib.Path(
        os.environ.get("JOSEPH_CONTRACTS_DIR", str(_DEFAULT_CONTRACTS))
    )


def _build_registry() -> referencing.Registry:
    """Loads every schema file into a ``referencing`` registry.

    Returns:
        Registry keyed by each schema's ``$id``.
    """
    resources = []
    for path in sorted(_contracts_dir().glob("*.schema.json")):
        contents = json.loads(path.read_text(encoding="utf-8"))
        resources.append(
            (contents["$id"], referencing.Resource.from_contents(contents))
        )
    return referencing.Registry().with_resources(resources)


@pytest.fixture(scope="session")
def contract_validate() -> Callable[[str, str, object], None]:
    """Provides ``validate(schema_file, definition, instance)``.

    The callable raises ``jsonschema.ValidationError`` when ``instance`` does
    not conform to ``{schema_file}#/$defs/{definition}``.

    Returns:
        The validation callable.
    """
    registry = _build_registry()

    def validate(schema_file: str, definition: str, instance: object) -> None:
        """Validates ``instance`` against one contract definition.

        Args:
            schema_file: File name such as ``market.schema.json``.
            definition: ``$defs`` entry such as ``Candle``.
            instance: JSON-compatible value to validate.

        Raises:
            jsonschema.ValidationError: ``instance`` does not conform.
        """
        schema = {"$ref": f"{_BASE_URI}{schema_file}#/$defs/{definition}"}
        validator = jsonschema.Draft202012Validator(
            schema,
            registry=registry,
            format_checker=jsonschema.FormatChecker(),
        )
        validator.validate(instance)

    return validate


@pytest.fixture(autouse=True)
def postgres_harness(
    monkeypatch: pytest.MonkeyPatch,
) -> Iterator[str | None]:
    """Runs harness-built engines on PostgreSQL when it is configured.

    With ``JOSEPH_TEST_POSTGRES_URL`` (a ``postgres://`` URL) set and
    ``psycopg`` importable (``uv run --with "psycopg[binary]"``), every
    ``testing.harness`` engine that does not choose its own database uses a
    fresh schema of that server per settings call, dropped after the test;
    engines the test builds are disposed first. Otherwise the test is
    unchanged.

    Args:
        monkeypatch: Patches the harness settings and the engine factory.

    Yields:
        The server SQLAlchemy URL, or ``None`` when PostgreSQL is off.
    """
    server = os.environ.get("JOSEPH_TEST_POSTGRES_URL")
    if not server or importlib.util.find_spec("psycopg") is None:
        yield None
        return
    admin_url = server.replace("postgres://", "postgresql+psycopg://", 1)
    separator = "&" if "?" in admin_url else "?"
    admin = sa.create_engine(admin_url, poolclass=sa_pool.NullPool)
    schemas: list[str] = []

    def fresh_schema() -> str:
        """Creates an empty schema, like a new in-memory database.

        Returns:
            SQLAlchemy URL scoped to the schema.
        """
        schema = f"joseph_pytest_{os.getpid()}_{uuid.uuid4().hex[:12]}"
        with admin.begin() as conn:
            conn.execute(sa.text(f"CREATE SCHEMA {schema}"))
        schemas.append(schema)
        return f"{admin_url}{separator}options=-c%20search_path%3D{schema}"

    engines: list[sa.Engine] = []
    create_engine = sql.create_engine

    def tracked_engine(url: str) -> sa.Engine:
        """Creates an engine and remembers it for disposal.

        Args:
            url: SQLAlchemy URL.

        Returns:
            The engine.
        """
        engine = create_engine(url)
        engines.append(engine)
        return engine

    base_settings = harness.settings

    def settings(**overrides: object) -> config.Settings:
        """Returns harness settings on a new PostgreSQL schema.

        Each call gets its own schema, as each in-memory SQLite engine is
        its own database.

        Args:
            **overrides: ``Settings`` field overrides.

        Returns:
            Settings.
        """
        if "database_url" not in overrides:
            overrides["database_url"] = fresh_schema()
        return base_settings(**overrides)

    monkeypatch.setattr(sql, "create_engine", tracked_engine)
    monkeypatch.setattr(harness, "settings", settings)
    try:
        yield admin_url
    finally:
        for engine in engines:
            engine.dispose()
        with admin.begin() as conn:
            for schema in schemas:
                conn.execute(sa.text(f"DROP SCHEMA IF EXISTS {schema} CASCADE"))
        admin.dispose()
