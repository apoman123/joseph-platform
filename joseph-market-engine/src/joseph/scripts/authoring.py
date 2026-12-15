# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Script authoring: declarations, validation, saves and imports.

``require_write`` guards write access, ``apply_declarations``
applies declared inputs to a script, ``candidate_script`` and
``imported_script`` build importable scripts from analyzed files,
and ``AuthoringOperations`` bundles, validates, saves, declares and
imports tenant script versions.
"""

from __future__ import annotations

from collections.abc import Mapping
from typing import TYPE_CHECKING
from typing import Any

import pydantic

from joseph.domain import errors
from joseph.domain import identity
from joseph.scripts import catalog as catalog_lib
from joseph.scripts import importer
from joseph.scripts import models
from joseph.scripts import pine
from joseph.scripts import repository
from joseph.scripts import runner


def require_write(principal: identity.Principal) -> None:
    """Applies the same authoring permission policy.

    Applies the same authoring permission policy as existing strategy versions.

    Args:
        principal: Authenticated caller, optionally carrying explicit scopes.

    Returns:
        None if unscoped development identity or strategy:write is granted.

    Raises:
        errors.ForbiddenError: If explicit scopes do not permit authoring.
    """
    if principal.scopes and not principal.has_scope("strategy:write"):
        raise errors.ForbiddenError("strategy:write scope required")


def apply_declarations(
    script: models.ScriptInput, raw: object
) -> models.ScriptInput:
    """Replaces a declared script's settings with its class declarations.

    Args:
        script: The declared script.
        raw: Declarations the runner read from its class.

    Returns:
        The script with name, overlay, defaults, requests, inputs,
        titles, category, periods, metrics and strategy properties from
        the class.

    Raises:
        errors.ValidationFailedError: If the declarations are invalid.
    """
    if not isinstance(raw, Mapping):
        raise errors.ValidationFailedError(
            "the runner returned malformed declarations"
        )
    declared = catalog_lib.check_declarations(
        raw, kind=script.kind, name=script.name
    )
    data = script.model_dump()
    data.update(
        name=declared.title,
        short_title=declared.short_title,
        description=declared.description,
        category=declared.category,
        overlay=declared.overlay,
        inputs=declared.inputs,
        defaults=declared.defaults,
        requests=declared.requests,
        periods=list(declared.periods),
        metrics=list(declared.metrics),
        strategy=dict(declared.strategy) if declared.strategy else None,
        declared=True,
    )
    try:
        return models.ScriptInput.model_validate(data, strict=False)
    except pydantic.ValidationError as exc:
        first = exc.errors()[0]
        where = ".".join(str(part) for part in first["loc"])
        raise errors.ValidationFailedError(
            f"invalid declaration {where}: {first['msg']}"
        ) from None


def candidate_script(candidate: importer.Candidate) -> models.ScriptInput:
    """Builds the script an analyzed import file becomes.

    Args:
        candidate: The analyzed file.

    Returns:
        A declared Python script (renamed to its class ``ID`` later) or a
        Pine script under its file's script id.

    Raises:
        pydantic.ValidationError: If the file breaks the script contract.
    """
    if candidate.language == "pine":
        return models.ScriptInput.model_validate(
            {
                "script_id": candidate.script_id,
                "kind": candidate.kind,
                "name": candidate.class_name[:120] or str(candidate.script_id),
                "source": candidate.source,
                "language": "pine",
            },
            strict=False,
        )
    return models.ScriptInput.model_validate(
        {
            "script_id": "imported",
            "kind": candidate.kind,
            "name": candidate.class_name[:120],
            "source": candidate.source,
            "declared": True,
            "module": candidate.module,
            "modules": candidate.modules,
        },
        strict=False,
    )


def imported_script(
    script: models.ScriptInput, described: Mapping[str, Any]
) -> models.ScriptInput:
    """Applies an imported class's declarations and its id.

    Args:
        script: Declared script before its declarations apply.
        described: What the runner read from its class.

    Returns:
        The script under its class ``ID`` ("_" becomes "-").

    Raises:
        errors.ValidationFailedError: If the class failed to load or its
            declarations or id are invalid.
    """
    if described.get("error"):
        raise errors.ValidationFailedError(
            f"failed to load: {described['error']}"
        )
    declared = apply_declarations(script, described.get("declarations"))
    slug = catalog_lib.check_declarations(
        described["declarations"], kind=script.kind, name=script.name
    ).slug.replace("_", "-")[:63]
    try:
        return models.ScriptInput.model_validate(
            {**declared.model_dump(), "script_id": slug}, strict=False
        )
    except pydantic.ValidationError:
        raise errors.ValidationFailedError(
            f"class ID {slug} is not a valid script id"
        ) from None


class AuthoringOperations:
    """Bundles, validates, saves, declares and imports scripts."""

    if TYPE_CHECKING:
        repository: repository.ScriptRepository
        runner: runner.DockerRunner

    def bundle(
        self,
        tenant_id: str,
        script: models.ScriptInput,
        *,
        seen: frozenset[tuple[str, int]] = frozenset(),
        budget: list[int] | None = None,
    ) -> dict[str, Any]:
        """Resolves a pinned library graph.

        Resolves a pinned library graph without executing source on the server.

        Args:
            tenant_id: Authenticated owner of every referenced library.
            script: Script source with alias-to-immutable-version dependencies.
            seen: Ancestor identities for depth/cycle checks, initially empty.
            budget: Optional shared graph node/byte counters, initially empty.

        Returns:
            Private recursively resolved source bundle for the runner only.

        Raises:
            errors.ValidationFailedError: For cycles, excessive depth or imports
                of an indicator/strategy instead of a library.
            errors.NotFoundError: If an owned dependency version is absent.
        """
        if budget is None:
            budget = [0, 0]
        budget[0] += 1
        budget[1] += len(script.source.encode()) + sum(
            len(text.encode()) for text in script.modules.values()
        )
        if budget[0] > 64 or budget[1] > 1_000_000:
            raise errors.ValidationFailedError(
                "resolved library graph exceeds its source budget"
            )
        if len(seen) >= 16:
            raise errors.ValidationFailedError(
                "library import depth exceeds sixteen"
            )
        libraries = {}
        for alias, reference in script.libraries.items():
            key = (reference.script_id, reference.version)
            if key in seen or reference.script_id == script.script_id:
                raise errors.ValidationFailedError(
                    "circular library dependency"
                )
            library = self.repository.get(
                tenant_id, reference.script_id, reference.version
            )
            if library.kind != "library":
                raise errors.ValidationFailedError(
                    "only library scripts can be imported"
                )
            libraries[alias] = self.bundle(
                tenant_id, library, seen=seen | {key}, budget=budget
            )
        data = script.model_dump(exclude={"expected_version"})
        data["libraries"] = libraries
        return data

    def validate(
        self, principal: identity.Principal, script: models.ScriptInput
    ) -> models.ScriptValidation:
        """Checks Python structure and owned pinned dependencies.

        Checks Python structure and owned pinned dependencies without execution.

        Args:
            principal: Authenticated tenant owner.
            script: Source and declaration to validate.

        Returns:
            Validity, declared kind and explicit non-execution status.

        Raises:
            errors.ValidationFailedError: If source or its dependency graph
                fails.
            errors.NotFoundError: If a pinned tenant-owned library is absent.
        """
        models.validate_source(script)
        if script.language == "pine":
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            declared = pine.apply_declaration(script, declaration)
            warnings = [
                models.ScriptDiagnostic.model_validate(item)
                for item in declaration["diagnostics"]
            ]
            return models.ScriptValidation(
                valid=True,
                kind=script.kind,
                executed=False,
                language="pine",
                declaration=declared.pine,
                inputs=declared.inputs,
                diagnostics=warnings or None,
            )
        self.bundle(principal.tenant_id, script)
        return models.ScriptValidation(
            valid=True, kind=script.kind, executed=False
        )

    def pine_libraries(
        self, tenant_id: str, script: models.ScriptInput
    ) -> dict[str, str]:
        """Resolves the libraries a Pine version imports, transitively.

        An import path resolves to the version a pin keyed by that path
        names, else to the tenant's Pine library whose id is the path's
        name as a slug at the path's version; the engine's bundled
        TradingView libraries need nothing. A path that resolves to no
        saved Pine library is left out, so the compiler reports it at its
        import line.

        Args:
            tenant_id: Owner of every library.
            script: The importing version.

        Returns:
            Library sources by import path.

        Raises:
            errors.ValidationFailedError: If the graph exceeds sixty-four
                versions, one MB or sixteen levels, or a path names a
                script that is not a Pine library.
        """
        sources: dict[str, str] = {}
        pending: list[tuple[models.ScriptInput, int]] = [(script, 0)]
        size = 0
        while pending:
            importer_script, depth = pending.pop()
            for path in pine.imports(importer_script.source):
                if path in sources:
                    continue
                pinned = importer_script.libraries.get(path)
                if pinned is not None:
                    script_id, version = pinned.script_id, pinned.version
                else:
                    slug = pine.library_script_id(path)
                    if slug is None:
                        continue
                    script_id, version = slug, pine.library_version(path)
                if depth + 1 > pine.GRAPH_DEPTH:
                    raise errors.ValidationFailedError(
                        "library import depth exceeds sixteen"
                    )
                try:
                    library = self.repository.get(tenant_id, script_id, version)
                except errors.NotFoundError:
                    continue
                if library.kind != "library" or library.language != "pine":
                    raise errors.ValidationFailedError(
                        f"{path} names {script_id} version {version}, which "
                        "is not a Pine library"
                    )
                size += len(library.source.encode())
                sources[path] = library.source
                if len(sources) >= pine.GRAPH_NODES or size > pine.GRAPH_BYTES:
                    raise errors.ValidationFailedError(
                        "resolved library graph exceeds its source budget"
                    )
                pending.append((library, depth + 1))
        return sources

    async def save(
        self,
        principal: identity.Principal,
        script: models.ScriptInput,
        *,
        create: bool,
    ) -> models.ScriptVersion:
        """Validates and atomically saves an immutable version.

        Validates and atomically saves an immutable version for an authorized
        user.

        Args:
            principal: Authenticated caller with authoring permission.
            script: Source, kind, dependency pins and optimistic edit version.
            create: True for a new script, False for an existing version update.

        Returns:
            Newly saved version with content provenance.

        Raises:
            errors.ForbiddenError: If authoring permission is absent.
            errors.ValidationFailedError: If source/dependencies/kind are
                invalid.
            errors.NotFoundError: If the script or a pinned library is absent.
            errors.ConflictError: If an edit is stale or the slug already
                exists.
        """
        require_write(principal)
        if script.language == "pine":
            models.validate_source(script)
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            script = pine.apply_declaration(script, declaration)
            return self.repository.save(
                principal.tenant_id, script, create=create
            )
        self.validate(principal, script)
        if script.declared:
            script = await self.declare(script)
        return self.repository.save(principal.tenant_id, script, create=create)

    async def describe(
        self,
        scripts: list[dict[str, Any]],
        modules: Mapping[str, str],
    ) -> list[dict[str, Any]]:
        """Reads class declarations of tenant source in the isolated runner.

        Args:
            scripts: ``script_id``, ``kind``, ``source`` and ``module`` of
                each script.
            modules: Helper modules shared by the scripts.

        Returns:
            Per script, ``declarations`` (untrusted JSON) or an ``error``.

        Raises:
            errors.UnsupportedError: If the isolated runtime is disabled.
            errors.ValidationFailedError: If the runner fails as a whole.
        """
        if not self.runner.enabled:
            raise errors.UnsupportedError(
                "reading script declarations needs the isolated runtime: "
                "enable JOSEPH_SCRIPT_RUNTIME=docker and build the runner "
                "image; see README"
            )
        result = await self.runner.run(
            {"describe": {"modules": dict(modules), "scripts": scripts}}
        )
        described = result.get("scripts")
        if not isinstance(described, list) or len(described) != len(scripts):
            raise errors.ValidationFailedError(
                "the runner returned malformed declarations"
            )
        return [item if isinstance(item, dict) else {} for item in described]

    async def declare(self, script: models.ScriptInput) -> models.ScriptInput:
        """Reads a declared script's settings from its class in the runner.

        Args:
            script: Declared script about to be saved.

        Returns:
            The script with its class declarations applied.

        Raises:
            errors.UnsupportedError: If the isolated runtime is disabled.
            errors.ValidationFailedError: If the class fails to load or its
                declarations are invalid.
        """
        (described,) = await self.describe(
            [
                {
                    "script_id": script.script_id,
                    "kind": script.kind,
                    "source": script.source,
                    "module": script.module,
                }
            ],
            script.modules,
        )
        if described.get("error"):
            raise errors.ValidationFailedError(
                f"the script failed to load: {described['error']}"
            )
        return apply_declarations(script, described.get("declarations"))

    async def import_files(
        self, principal: identity.Principal, body: models.ScriptImport
    ) -> models.ScriptImportResult:
        """Saves the scripts among selected files as the caller's own.

        Each script file becomes a declared script whose id is its class
        ``ID`` ("_" becomes "-"): a new script, or a new version of the
        caller's script with that id when its content changed. Its helper
        modules are bundled with it. Nothing runs on the host: the files
        are analyzed statically and the classes load only in the runner.

        Args:
            principal: Authenticated author with strategy:write permission.
            body: Selected files.

        Returns:
            One outcome per script file and the skipped files.

        Raises:
            errors.ForbiddenError: If authoring permission is absent.
            errors.ValidationFailedError: If the files exceed four MB.
            errors.UnsupportedError: If the isolated runtime is disabled.
        """
        require_write(principal)
        if sum(len(item.source.encode()) for item in body.files) > 4_000_000:
            raise errors.ValidationFailedError(
                "selected files exceed four MB; select the scripts' folder "
                "without tests or virtual environments"
            )
        analysis = importer.analyze(
            [(item.path, item.source) for item in body.files]
        )
        outcomes: dict[str, models.ImportedScript] = {}
        ready: list[tuple[importer.Candidate, models.ScriptInput]] = []
        for candidate in analysis.scripts:
            failed = models.ImportedScript(
                path=candidate.path,
                kind=candidate.kind,
                status="failed",
                name=candidate.class_name,
                modules=len(candidate.modules),
                error=candidate.error,
            )
            if candidate.error is not None:
                outcomes[candidate.path] = failed
                continue
            try:
                script = candidate_script(candidate)
                models.validate_source(script)
            except pydantic.ValidationError as exc:
                outcomes[candidate.path] = failed.model_copy(
                    update={"error": str(exc.errors()[0]["msg"])}
                )
                continue
            except errors.ValidationFailedError as exc:
                outcomes[candidate.path] = failed.model_copy(
                    update={"error": exc.message}
                )
                continue
            if script.language == "pine":
                outcomes[candidate.path] = self._save_pine_imported(
                    principal, failed, script
                )
                continue
            ready.append((candidate, script))
        if ready:
            shared: dict[str, str] = {}
            for _, script in ready:
                shared.update(script.modules)
            described = await self.describe(
                [
                    {
                        "script_id": "imported",
                        "kind": script.kind,
                        "source": script.source,
                        "module": script.module,
                    }
                    for _, script in ready
                ],
                shared,
            )
            for (candidate, script), item in zip(ready, described, strict=True):
                outcomes[candidate.path] = self._save_imported(
                    principal, candidate, script, item
                )
        return models.ScriptImportResult(
            scripts=[outcomes[path] for path in sorted(outcomes)],
            skipped=[
                {"path": path, "reason": reason}
                for path, reason in analysis.skipped
            ],
            files=len(body.files),
        )

    def _save_imported(
        self,
        principal: identity.Principal,
        candidate: importer.Candidate,
        script: models.ScriptInput,
        described: Mapping[str, Any],
    ) -> models.ImportedScript:
        """Saves one described script file of an import.

        Args:
            principal: Authenticated author.
            candidate: The analyzed file.
            script: Its declared script, before declarations apply.
            described: What the runner read from its class.

        Returns:
            Its outcome.
        """
        outcome = models.ImportedScript(
            path=candidate.path,
            kind=script.kind,
            status="failed",
            name=candidate.class_name,
            modules=len(script.modules),
        )
        try:
            declared = imported_script(script, described)
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return self._store_imported(principal, outcome, declared)

    def _save_pine_imported(
        self,
        principal: identity.Principal,
        outcome: models.ImportedScript,
        script: models.ScriptInput,
    ) -> models.ImportedScript:
        """Compiles and saves one imported ``.pine`` file.

        Args:
            principal: Authenticated author.
            outcome: Its failed outcome, to fill in.
            script: Its Pine script.

        Returns:
            Its outcome.
        """
        outcome = outcome.model_copy(
            update={"script_id": script.script_id, "error": None}
        )
        try:
            declaration = pine.declaration_of(
                script, self.pine_libraries(principal.tenant_id, script)
            )
            declared = pine.apply_declaration(script, declaration)
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return self._store_imported(principal, outcome, declared)

    def _store_imported(
        self,
        principal: identity.Principal,
        outcome: models.ImportedScript,
        declared: models.ScriptInput,
    ) -> models.ImportedScript:
        """Saves an imported script unless its latest version is the same.

        Args:
            principal: Authenticated author.
            outcome: Its failed outcome, to fill in.
            declared: The script with its declarations applied.

        Returns:
            Its outcome: created, updated, unchanged or failed.
        """
        outcome = outcome.model_copy(
            update={"script_id": declared.script_id, "name": declared.name}
        )
        try:
            try:
                prior = self.repository.get(
                    principal.tenant_id, declared.script_id
                )
            except errors.NotFoundError:
                saved = self.repository.save(
                    principal.tenant_id, declared, create=True
                )
                return outcome.model_copy(
                    update={"status": "created", "version": saved.version}
                )
            if prior.kind != declared.kind:
                return outcome.model_copy(
                    update={
                        "error": (
                            f"your {prior.kind} script {prior.script_id} "
                            "already uses this id"
                        )
                    }
                )
            if repository.content_hash(declared) == prior.source_hash:
                return outcome.model_copy(
                    update={"status": "unchanged", "version": prior.version}
                )
            saved = self.repository.save(
                principal.tenant_id,
                declared.model_copy(update={"expected_version": prior.version}),
                create=False,
            )
        except errors.JosephError as exc:
            return outcome.model_copy(update={"error": exc.message})
        return outcome.model_copy(
            update={"status": "updated", "version": saved.version}
        )
