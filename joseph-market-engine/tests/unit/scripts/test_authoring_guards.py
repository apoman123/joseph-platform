# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Guards of the authoring helpers: scopes, declarations and library pins."""

from __future__ import annotations

import dataclasses

import pytest

from joseph.domain import errors
from joseph.domain import identity
from joseph.scripts import authoring
from joseph.scripts import models


@dataclasses.dataclass
class FakeRepository:
    """Serves one fixed script for every library lookup.

    Attributes:
        library: The script every ``get`` returns.
    """

    library: models.ScriptInput

    def get(
        self, tenant_id: str, script_id: str, version: int
    ) -> models.ScriptInput:
        """Returns the fixed script.

        Args:
            tenant_id: Ignored owner.
            script_id: Ignored slug.
            version: Ignored version.

        Returns:
            The fixed script.
        """
        del tenant_id, script_id, version
        return self.library


def _script(**overrides: object) -> models.ScriptInput:
    """Builds a minimal indicator input.

    Args:
        **overrides: ScriptInput fields replacing the defaults.

    Returns:
        The script input.
    """
    fields: dict[str, object] = {
        "script_id": "my-script",
        "kind": "indicator",
        "name": "My Script",
        "source": "value = 1\n",
    }
    fields.update(overrides)
    return models.ScriptInput.model_validate(fields, strict=False)


def test_require_write_enforces_the_write_scope() -> None:
    """An explicitly scoped principal needs the strategy:write scope."""
    with pytest.raises(errors.ForbiddenError, match="strategy:write"):
        authoring.require_write(
            identity.Principal(
                "tenant", "user", scopes=frozenset({"strategy:read"})
            )
        )
    authoring.require_write(
        identity.Principal(
            "tenant", "user", scopes=frozenset({"strategy:write"})
        )
    )
    authoring.require_write(identity.Principal("tenant", "user"))


def test_apply_declarations_rejects_malformed_and_unusable_fields() -> None:
    """A non-mapping declaration and an unknown input field both fail."""
    script = _script()
    with pytest.raises(errors.ValidationFailedError, match="malformed"):
        authoring.apply_declarations(script, "declarations")
    with pytest.raises(
        errors.ValidationFailedError, match="invalid declaration"
    ):
        authoring.apply_declarations(
            script,
            {
                "id": "sample",
                "inputs": {"ok": {"default": 1, "bogus": True}},
                "requests": {},
            },
        )


def test_imported_script_reports_a_failed_load() -> None:
    """A class the runner could not load fails the import."""
    with pytest.raises(
        errors.ValidationFailedError, match="failed to load: boom"
    ):
        authoring.imported_script(_script(), {"error": "boom"})


def test_bundle_enforces_its_budget_depth_and_cycles() -> None:
    """Budget, depth and self-reference checks refuse before any lookup."""
    operations = authoring.AuthoringOperations()
    with pytest.raises(errors.ValidationFailedError, match="source budget"):
        operations.bundle("tenant", _script(), budget=[65, 0])
    with pytest.raises(
        errors.ValidationFailedError, match="depth exceeds sixteen"
    ):
        operations.bundle(
            "tenant",
            _script(),
            seen=frozenset((f"lib-{index}", 1) for index in range(16)),
        )
    cyclic = _script(
        script_id="cycle-script",
        libraries={
            "self": models.LibraryRef(script_id="cycle-script", version=1)
        },
    )
    with pytest.raises(errors.ValidationFailedError, match="circular"):
        operations.bundle("tenant", cyclic)


def test_bundle_refuses_a_non_library_dependency(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A pinned import that is not a library script fails the bundle."""
    operations = authoring.AuthoringOperations()
    library = _script(script_id="lib", name="Lib")
    monkeypatch.setattr(
        operations, "repository", FakeRepository(library), raising=False
    )
    script = _script(
        libraries={"a": models.LibraryRef(script_id="lib", version=1)}
    )
    with pytest.raises(
        errors.ValidationFailedError, match="only library scripts"
    ):
        operations.bundle("tenant", script)
