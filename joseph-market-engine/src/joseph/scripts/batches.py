# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""One-script-many-instruments batch execution.

``BatchOperations.run_batch`` evaluates a script per instrument
with bounded concurrency, ``batch_entries`` streams the
per-instrument results as they finish, and ``_delivery`` shapes a
batch patch for deliveries.
"""

from __future__ import annotations

import asyncio
import json
from collections.abc import AsyncIterator
from typing import TYPE_CHECKING

from joseph.domain import errors
from joseph.domain import identity
from joseph.market_data.app import service as market_service
from joseph.scripts import delta
from joseph.scripts import execution
from joseph.scripts import models


class BatchOperations(execution.ExecutionOperations):
    """Runs one script over many instruments as one batch."""

    if TYPE_CHECKING:
        delivered: delta.Delivered

    async def run_batch(
        self, principal: identity.Principal, request: models.ScriptBatchRun
    ) -> models.ScriptBatchResult:
        """Runs several studies over one fetch of the same chart candles.

        Args:
            principal: Authenticated tenant owner.
            request: Shared chart range plus one entry per study.

        Returns:
            One result or error per entry in request order. Studies execute in
            parallel within the global runner bound; failures are independent.

        Raises:
            errors.JosephError: If the shared candles cannot be fetched.
        """
        indexed = [
            item async for item in self.batch_entries(principal, request)
        ]
        indexed.sort(key=lambda item: item[0])
        return models.ScriptBatchResult(results=[entry for _, entry in indexed])

    async def _batch_entry(
        self,
        principal: identity.Principal,
        request: models.ScriptBatchRun,
        index: int,
        source: market_service.CandleBatchResult,
    ) -> tuple[int, models.ScriptBatchEntry]:
        """Runs one indexed study without allowing its failure to stop siblings.

        Args:
            principal: Authenticated tenant owner.
            request: Shared candle request and ordered script entries.
            index: Zero-based index of the script to execute.
            source: Candles fetched once for the entire batch.

        Returns:
            Original index and either a validated result or an error entry.
        """
        item = request.runs[index]
        shared = {
            name: getattr(request, name)
            for name in models.ScriptRun.model_fields
        }
        single = models.ScriptRun(
            **shared
            | {
                "version": item.version,
                "inputs": {**request.inputs, **item.inputs},
            }
        )
        try:
            result = await self.run(
                principal, item.script_id, single, source=source
            )
        except errors.JosephError as exc:
            return index, models.ScriptBatchEntry.model_validate(
                {
                    "script_id": item.script_id,
                    "error": str(exc)[:500],
                    "diagnostics": exc.diagnostics
                    if isinstance(exc, errors.ScriptError)
                    else None,
                }
            )
        return index, self._delivery(
            principal.tenant_id, item.script_id, item.base_etag, result
        )

    def _delivery(
        self,
        tenant_id: str,
        script_id: str,
        base_etag: str | None,
        result: models.ScriptResult,
    ) -> models.ScriptBatchEntry:
        """Sends a result whole, or as a patch against one the client holds.

        Args:
            tenant_id: Owner; patches use only results sent to this tenant.
            script_id: Requested script id.
            base_etag: Etag of the client's copy, if any.
            result: Validated new result.

        Returns:
            Entry with the etag and either the result or, when the client's
            copy is known and the patch is under half the result's size,
            the patch.
        """
        encoded = result.model_dump_json().encode()
        tag = delta.etag(encoded)
        held = (
            self.delivered.get(tenant_id, base_etag)
            if base_etag is not None
            else None
        )
        self.delivered.put(tenant_id, tag, encoded)
        if base_etag == tag:
            return models.ScriptBatchEntry(
                script_id=script_id, etag=tag, patch={}
            )
        if held is not None:
            patch = delta.diff(json.loads(held), json.loads(encoded))
            if len(json.dumps(patch, separators=(",", ":"))) * 2 < len(encoded):
                return models.ScriptBatchEntry(
                    script_id=script_id, etag=tag, patch=patch
                )
        return models.ScriptBatchEntry(
            script_id=script_id, result=result, etag=tag
        )

    async def batch_entries(
        self,
        principal: identity.Principal,
        request: models.ScriptBatchRun,
        source: market_service.CandleBatchResult | None = None,
    ) -> AsyncIterator[tuple[int, models.ScriptBatchEntry]]:
        """Yields parallel study results as each finishes, within runner limits.

        Args:
            principal: Authenticated tenant owner.
            request: Shared chart range and up to sixteen study entries.
            source: Optional already fetched source; None fetches once.

        Yields:
            Original request index and result/error entry, in completion order.

        Raises:
            errors.JosephError: If the shared candles cannot be fetched.
            asyncio.CancelledError: When disconnected, after per-entry cleanup.
        """
        source = source or await self.fetch(request)
        tasks = [
            asyncio.create_task(
                self._batch_entry(principal, request, index, source)
            )
            for index in range(len(request.runs))
        ]
        try:
            for completed in asyncio.as_completed(tasks):
                yield await completed
        finally:
            for task in tasks:
                if not task.done():
                    task.cancel()
            await asyncio.gather(*tasks, return_exceptions=True)
