# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Runs complete catalog evaluations in parallel worker processes.

Catalog scripts are trusted platform and plugin classes that the host runs
in process. Their bar loops are pure Python, so threads serialize on the
interpreter lock; a pool of spawned processes evaluates several studies of
a cold chart at once. Each process imports the class by module and name,
so only importable classes run there; others report themselves unavailable
and the caller keeps running them on a thread.
"""

from __future__ import annotations

import asyncio
import concurrent.futures
import importlib
import multiprocessing
import threading
from concurrent.futures import process
from typing import Any

from joseph.scripts import worker

UNAVAILABLE = "__joseph_unavailable__"
"""Result key of a process that could not import the requested class."""


def evaluate(module: str, name: str, bundle: dict[str, Any]) -> dict[str, Any]:
    """Imports a catalog class in the worker process and runs one bundle.

    Args:
        module: Importable module that defines the class.
        name: Qualified class name inside that module.
        bundle: Kind, bars, inputs, settings and private checkpoint fields.

    Returns:
        The worker result, or a mapping with UNAVAILABLE when the class
        cannot be imported by name in a fresh interpreter.
    """
    try:
        found: Any = importlib.import_module(module)
        for part in name.split("."):
            found = getattr(found, part)
    except (ImportError, AttributeError):
        return {UNAVAILABLE: True}
    return worker.run_class(found, bundle)


def warm(modules: tuple[str, ...]) -> int:
    """Imports catalog modules so a worker's first run skips the import.

    Args:
        modules: Modules defining catalog classes; missing ones are skipped.

    Returns:
        How many of them were imported.
    """
    imported = 0
    for module in modules:
        try:
            importlib.import_module(module)
        except ImportError:
            continue
        imported += 1
    return imported


class CatalogProcesses:
    """A lazily started pool of spawned processes for catalog runs.

    Attributes:
        size: Worker process count; zero disables the pool.
    """

    def __init__(self, size: int) -> None:
        """Configures the pool without starting a process.

        Args:
            size: Worker processes, from zero (disabled) through thirty-two.

        Raises:
            ValueError: If size is outside zero through thirty-two.
        """
        if not 0 <= size <= 32:
            raise ValueError("script processes must be between 0 and 32")
        self.size = size
        self._pool: concurrent.futures.ProcessPoolExecutor | None = None
        self._lock = threading.Lock()
        self._unavailable: set[tuple[str, str]] = set()
        self._closed = False

    def accepts(self, cls: type) -> bool:
        """Tells whether a class may run in a worker process.

        Args:
            cls: Catalog script class.

        Returns:
            False when the pool is disabled or closed, the class lives in
            ``__main__`` or a local scope, or a process failed to import it.
        """
        return (
            self.size > 0
            and not self._closed
            and cls.__module__ != "__main__"
            and "<locals>" not in cls.__qualname__
            and (cls.__module__, cls.__qualname__) not in self._unavailable
        )

    def _executor(self) -> concurrent.futures.ProcessPoolExecutor:
        """Returns the pool, creating it on first use.

        Returns:
            Spawn-context pool; spawning avoids forking a threaded server.
        """
        with self._lock:
            if self._pool is None:
                self._pool = concurrent.futures.ProcessPoolExecutor(
                    max_workers=self.size,
                    mp_context=multiprocessing.get_context("spawn"),
                )
            return self._pool

    def start(self, classes: tuple[type, ...]) -> None:
        """Starts every worker in the background and preloads the classes.

        Args:
            classes: Catalog classes whose modules each worker imports.

        Returns:
            None at once; workers spawn while the server starts serving.
        """
        if self.size == 0 or self._closed:
            return
        modules = tuple(
            sorted({cls.__module__ for cls in classes if self.accepts(cls)})
        )
        pool = self._executor()
        for _ in range(self.size):
            pool.submit(warm, modules)

    async def run(
        self, cls: type, bundle: dict[str, Any]
    ) -> dict[str, Any] | None:
        """Runs one bundle in a worker process.

        Args:
            cls: Catalog class accepted by ``accepts``.
            bundle: Picklable run input.

        Returns:
            The worker result, or None when the class must run in process
            instead (it could not be imported by name, or the pool broke).

        Raises:
            Exception: Whatever the script raised, as in a thread run.
        """
        key = (cls.__module__, cls.__qualname__)
        pool = self._executor()
        loop = asyncio.get_running_loop()
        try:
            result = await loop.run_in_executor(
                pool, evaluate, key[0], key[1], bundle
            )
        except process.BrokenProcessPool:
            # A worker died (for example out of memory); start a new pool
            # for later runs and evaluate this one in process.
            with self._lock:
                if self._pool is pool:
                    self._pool = None
            pool.shutdown(wait=False, cancel_futures=True)
            return None
        if UNAVAILABLE in result:
            self._unavailable.add(key)
            return None
        return result

    def close(self) -> None:
        """Stops the worker processes; later runs stay in process.

        Returns:
            None after queued work is cancelled and the workers exit.
        """
        with self._lock:
            self._closed = True
            pool, self._pool = self._pool, None
        if pool is not None:
            pool.shutdown(wait=True, cancel_futures=True)
