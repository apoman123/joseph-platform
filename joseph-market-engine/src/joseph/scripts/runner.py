# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Executes user source using bounded prestarted disposable containers."""

from __future__ import annotations

import asyncio
import concurrent.futures
import contextlib
import dataclasses
import json
import queue
import struct
import threading
from collections.abc import Mapping
from typing import Any
from typing import NoReturn

import docker
import requests

from joseph.domain import errors
from joseph.scripts import models

_DOCKER_CONTROL_TIMEOUT_S = 30.0
"""Deadline for Docker control calls (image lookup, create, start, logs).

Separate from a job's wall-clock limit, which ``_exchange`` enforces: a
busy daemon can take several seconds to create and start a container.
"""


@dataclasses.dataclass(slots=True)
class _Worker:
    """An exclusively leased container waiting for one framed stdin request.

    Attributes:
        client: Docker SDK client owned by this worker and closed on removal.
        container: Non-root read-only SDK container, without network or mounts.
        disposed: Whether container removal and client closure already ran.
    """

    client: Any
    container: Any
    disposed: bool = False


def _discard(worker: _Worker) -> None:
    """Removes a worker and every descendant, then closes its Docker client.

    Args:
        worker: Exclusive container lease to dispose; already removed is valid.

    Returns:
        None; Docker resources are released best-effort after daemon failures.
    """
    if worker.disposed:
        return
    worker.disposed = True
    try:
        with contextlib.suppress(
            docker.errors.DockerException, requests.RequestException
        ):
            worker.container.remove(force=True)
    finally:
        worker.client.close()


def _exchange(
    worker: _Worker, serialized: bytes, timeout_s: float
) -> dict[str, Any]:
    """Sends one framed request and validates the worker's bounded JSON output.

    Args:
        worker: Exclusive warm container lease.
        serialized: Finite UTF-8 JSON input, at most eight MB.
        timeout_s: Positive socket and job deadline in seconds.

    Returns:
        Worker result mapping, including optional opaque checkpoint fields.

    Raises:
        errors.ValidationFailedError: For failed, empty or malformed output.
        requests.RequestException: If Docker wait/control communication fails.
        docker.errors.DockerException: If the leased container is unavailable.
        TimeoutError: If the socket write exceeds its deadline.
        ValueError: If the output cannot be parsed as JSON.
    """
    # The worker reads a length-prefixed frame: no environment-size
    # limit, shell interpolation or stdin EOF handshake is involved.
    connection = worker.container.attach_socket(
        params={"stdin": 1, "stream": 1}
    )
    try:
        connection._sock.settimeout(timeout_s)
        connection._sock.sendall(
            struct.pack("!I", len(serialized)) + serialized
        )
    finally:
        connection.close()
    try:
        status = worker.container.wait(timeout=timeout_s)
    except (requests.Timeout, requests.ConnectionError):
        raise errors.ValidationFailedError(
            "script exceeded its wall-clock limit or Docker "
            "interrupted the wait"
        ) from None
    output = worker.container.logs(stdout=True, stderr=False)
    return read_reply(output, status.get("StatusCode"))


def _reject_constant(name: str) -> NoReturn:
    """Refuses the non-standard JSON constants ``NaN`` and ``Infinity``.

    Args:
        name: The constant's text.

    Raises:
        ValueError: Always.
    """
    raise ValueError(f"non-standard JSON constant {name}")


def read_reply(output: bytes, status_code: object) -> dict[str, Any]:
    """Checks a worker's bounded JSON reply and returns its result.

    The reply is untrusted and must be strict JSON. A failed tenant run's
    reply (one carrying a ``diagnostics`` list) becomes a ``ScriptError``
    with only its valid diagnostics and a valid console; other failures
    stay plain validation errors, and a non-text ``error`` reads as "script
    execution failed". The Rust service's ``docker::read_reply`` follows the
    same rules (parity goldens).

    Args:
        output: The worker's standard output.
        status_code: The container's exit status.

    Returns:
        The worker's result mapping, including its console and optional
        opaque checkpoint fields.

    Raises:
        errors.ScriptError: For a failed tenant run; its message is the
            reply's error.
        errors.ValidationFailedError: For other failures and for empty,
            oversized or malformed output.
    """
    if not output or len(output) > 16_000_000:
        raise errors.ValidationFailedError(
            "script stopped or exceeded its output/memory limit"
        )
    try:
        reply = json.loads(output, parse_constant=_reject_constant)
        # Lone surrogates parse here but not in strict JSON parsers.
        json.dumps(reply, ensure_ascii=False).encode()
    except (ValueError, RecursionError):
        raise errors.ValidationFailedError(
            "script produced malformed output"
        ) from None
    if not isinstance(reply, dict):
        raise errors.ValidationFailedError("invalid script output")
    if reply.get("ok") is not True or status_code != 0:
        error = reply.get("error")
        message = (
            error[:400] if isinstance(error, str) else "script execution failed"
        )
        if isinstance(reply.get("diagnostics"), list):
            raise errors.ScriptError(
                message,
                diagnostics=models.diagnostics_of(reply["diagnostics"]),
                console=models.console_of(reply.get("console")),
            )
        raise errors.ValidationFailedError(message)
    result = reply.get("result")
    if not isinstance(result, dict):
        raise errors.ValidationFailedError("script returned an invalid result")
    return result


class DockerRunner:
    """Runs parallel isolated jobs using prestarted, single-use workers.

    Every lease is destroyed after one request, including descendants and
    tmpfs. Replacement workers start in the background; user processes and
    writable files are never reused across requests or tenants.

    Attributes:
        enabled: Whether user-code execution is explicitly enabled.
        image: Operator-owned image; requests cannot override it.
        timeout_s: Per-job wall-clock seconds, clamped to one through thirty.
        workers: Maximum parallel containers, from one through sixteen.
    """

    def __init__(
        self,
        *,
        enabled: bool = False,
        image: str = "joseph-python-runner:1",
        timeout_s: float = 10,
        workers: int = 2,
    ) -> None:
        """Configures lazy prewarming without contacting Docker.

        Args:
            enabled: Optional execution opt-in, default False.
            image: Optional trusted image tag, default joseph-python-runner:1.
            timeout_s: Optional job limit in seconds, clamped to [1, 30].
            workers: Optional pool size, default two; integer in [1, 16].

        Raises:
            ValueError: If workers is outside one through sixteen.
        """
        if not 1 <= workers <= 16:
            raise ValueError("script workers must be between 1 and 16")
        self.enabled = enabled
        self.image = image
        self.timeout_s = min(30.0, max(1.0, timeout_s))
        self.workers = workers
        self._slots = asyncio.Semaphore(workers)
        self._idle: queue.Queue[concurrent.futures.Future[_Worker]] = (
            queue.Queue()
        )
        self._executor = concurrent.futures.ThreadPoolExecutor(
            max_workers=workers, thread_name_prefix="script-prewarm"
        )
        self._lock = threading.Lock()
        self._containers: dict[str, _Worker] = {}
        self._started = False
        self._closed = False
        self._active: set[asyncio.Task[dict[str, Any]]] = set()

    def start(self) -> None:
        """Schedules prewarming once; unavailable Docker is reported by run.

        Returns:
            None; enabled pools create workers on background threads.
        """
        with self._lock:
            if self._started or self._closed or not self.enabled:
                return
            self._started = True
            for _ in range(self.workers):
                self._idle.put(self._executor.submit(self._create))

    def _create(self) -> _Worker:
        """Creates one restricted container blocked on its first stdin frame.

        Returns:
            Worker lease with its own Docker SDK connection.

        Raises:
            docker.errors.DockerException: If Docker or the image is absent.
            requests.RequestException: If the daemon connection fails.
        """
        client = docker.from_env(timeout=_DOCKER_CONTROL_TIMEOUT_S)
        container = None
        try:
            client.images.get(self.image)
            container = client.containers.create(
                self.image,
                command=["--stdin"],
                stdin_open=True,
                network_mode="none",
                read_only=True,
                user="65534:65534",
                cap_drop=["ALL"],
                security_opt=["no-new-privileges:true"],
                mem_limit="256m",
                memswap_limit="256m",
                nano_cpus=1_000_000_000,
                pids_limit=32,
                tmpfs={"/tmp": "rw,noexec,nosuid,size=16m"},  # noqa: S108 - Container-private memory filesystem, never shared between leases.
                labels={"joseph.script-worker": "single-use"},
                log_config=docker.types.LogConfig(
                    type="json-file",
                    config={"max-size": "16m", "max-file": "1"},
                ),
            )
            container.start()
        except (docker.errors.DockerException, requests.RequestException):
            if container is not None:
                with contextlib.suppress(
                    docker.errors.DockerException, requests.RequestException
                ):
                    container.remove(force=True)
            client.close()
            raise
        worker = _Worker(client, container)
        with self._lock:
            self._containers[container.id] = worker
        return worker

    def _ready(self, worker: _Worker) -> _Worker:
        """Replaces an expired or externally removed idle lease transparently.

        Args:
            worker: Prewarmed exclusive lease whose process may have expired.

        Returns:
            A running lease, replacing the old one when necessary.

        Raises:
            docker.errors.DockerException: If Docker or the image is absent.
            requests.RequestException: If the daemon connection fails.
        """
        try:
            worker.container.reload()
            if worker.container.attrs["State"]["Running"]:
                return worker
        except docker.errors.NotFound:
            pass
        _discard(worker)
        with self._lock:
            self._containers.pop(worker.container.id, None)
        return self._create()

    def _execute(self, bundle: Mapping[str, object]) -> dict[str, Any]:
        """Leases a warm worker for one bounded request and replaces it.

        Args:
            bundle: JSON source, market inputs and optional opaque checkpoint.

        Returns:
            Parsed worker result; checkpoint bytes are never decoded on host.

        Raises:
            errors.UnsupportedError: If closed, Docker or the image is absent.
            errors.ValidationFailedError: For invalid input, timeout or output.
        """
        try:
            serialized = json.dumps(
                dict(bundle), allow_nan=False, separators=(",", ":")
            ).encode()
        except (ValueError, TypeError, RecursionError):
            raise errors.ValidationFailedError(
                "script input is not finite JSON"
            ) from None
        if len(serialized) > 8_000_000:
            raise errors.ValidationFailedError("script input exceeds eight MB")
        self.start()
        worker = None
        leased = False
        try:
            with self._lock:
                if self._closed:
                    raise errors.UnsupportedError(
                        "Python worker pool is closed"
                    )
            future = self._idle.get(timeout=30)
            leased = True
            worker = future.result(timeout=30)
            worker = self._ready(worker)
            return _exchange(worker, serialized, self.timeout_s)
        except (requests.Timeout, TimeoutError, queue.Empty):
            raise errors.ValidationFailedError(
                "script exceeded its wall-clock limit"
            ) from None
        except docker.errors.ImageNotFound:
            raise errors.UnsupportedError(
                "rebuild the trusted Python runner image; "
                "see README script setup"
            ) from None
        except docker.errors.DockerException:
            raise errors.UnsupportedError(
                "Python runner is unavailable; check Docker setup "
                "and permissions"
            ) from None
        except requests.RequestException:
            raise errors.UnsupportedError(
                "Docker control connection failed"
            ) from None
        except (ValueError, TypeError):
            raise errors.ValidationFailedError(
                "script produced malformed output"
            ) from None
        finally:
            if worker is not None:
                _discard(worker)
                with self._lock:
                    self._containers.pop(worker.container.id, None)
            if leased:
                with self._lock:
                    if not self._closed:
                        self._idle.put(self._executor.submit(self._create))

    async def run(self, bundle: Mapping[str, object]) -> dict[str, Any]:
        """Runs a job in an exclusive worker slot, retaining cleanup on cancel.

        Args:
            bundle: JSON source, closed-bar inputs and optional checkpoint.

        Returns:
            Worker output mapping after bounded isolated evaluation.

        Raises:
            errors.UnsupportedError: If disabled, closed or Docker is absent.
            errors.ValidationFailedError: On input, runtime or resource errors.
            asyncio.CancelledError: After a cancelled lease has been cleaned up.
        """
        if not self.enabled or self._closed:
            raise errors.UnsupportedError(
                "enable JOSEPH_SCRIPT_RUNTIME=docker and rebuild "
                "the runner image"
            )
        async with self._slots:
            task = asyncio.create_task(asyncio.to_thread(self._execute, bundle))
            self._active.add(task)
            try:
                return await asyncio.shield(task)
            except asyncio.CancelledError:
                with contextlib.suppress(errors.JosephError):
                    await task
                raise
            finally:
                self._active.discard(task)

    async def close(self) -> None:
        """Drains active leases and removes every idle or newly created worker.

        Returns:
            None; background creation threads, containers and clients stop.
        """
        with self._lock:
            self._closed = True
        if self._active:
            await asyncio.gather(*tuple(self._active), return_exceptions=True)
        await asyncio.to_thread(
            self._executor.shutdown, wait=True, cancel_futures=True
        )
        with self._lock:
            workers = tuple(self._containers.values())
            self._containers.clear()
        await asyncio.gather(
            *(asyncio.to_thread(_discard, worker) for worker in workers)
        )
