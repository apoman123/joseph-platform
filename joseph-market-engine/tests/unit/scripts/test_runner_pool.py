# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks worker leases, prewarming, cancellation and Docker failure cleanup."""

from __future__ import annotations

import asyncio
import itertools
import json
import struct
import threading
from collections.abc import AsyncIterator
from typing import Any
from unittest import mock

import docker
import pytest
import requests

from joseph.domain import errors
from joseph.platform import config
from joseph.scripts import runner


@pytest.fixture
def sdk(monkeypatch: pytest.MonkeyPatch) -> list[mock.MagicMock]:
    """Replaces Docker with independent clients and restricted container mocks.

    Args:
        monkeypatch: Replaces Docker SDK construction for this test.

    Returns:
        Created clients, each owning one unique container and control socket.
    """
    clients: list[mock.MagicMock] = []
    identifiers = itertools.count(1)

    def create(**kwargs: Any) -> mock.MagicMock:
        """Creates one independent fake Docker connection.

        Args:
            **kwargs: SDK options, ignored by the fixture.

        Returns:
            Client owning a running worker with valid JSON output.
        """
        del kwargs
        client = mock.MagicMock()
        container = client.containers.create.return_value
        container.id = str(next(identifiers))
        container.attrs = {"State": {"Running": True}}
        container.wait.return_value = {"StatusCode": 0}
        container.logs.return_value = b'{"ok":true,"result":{"plots":[]}}'
        clients.append(client)
        return client

    monkeypatch.setattr(docker, "from_env", create)
    return clients


@pytest.fixture
async def pool(sdk: list[mock.MagicMock]) -> AsyncIterator[runner.DockerRunner]:
    """Creates and always closes a two-worker fixture pool.

    Args:
        sdk: Ensures Docker is replaced before prewarming.

    Yields:
        Enabled two-slot runner; every created container is removed afterward.
    """
    del sdk
    runtime = runner.DockerRunner(enabled=True, workers=2)
    try:
        yield runtime
    finally:
        await runtime.close()


@pytest.mark.asyncio
async def test_leases_are_framed_single_use_and_resource_bounded(
    pool: runner.DockerRunner, sdk: list[mock.MagicMock]
) -> None:
    """A framed input reaches one exclusive worker with all isolation flags."""
    assert await pool.run({"kind": "indicator"}) == {"plots": []}
    used = next(
        client
        for client in sdk
        if client.containers.create.return_value.attach_socket.called
    )
    container = used.containers.create.return_value
    frame = container.attach_socket.return_value._sock.sendall.call_args.args[0]
    assert struct.unpack("!I", frame[:4])[0] == len(frame[4:])
    assert json.loads(frame[4:]) == {"kind": "indicator"}
    options = used.containers.create.call_args.kwargs
    assert options["stdin_open"] is True
    assert options["network_mode"] == "none"
    assert options["read_only"] is True
    assert options["user"] == "65534:65534"
    assert options["mem_limit"] == "256m"
    assert options["pids_limit"] == 32
    assert "environment" not in options and "volumes" not in options
    container.remove.assert_called_once_with(force=True)
    used.close.assert_called_once()


@pytest.mark.asyncio
async def test_workers_execute_in_parallel_with_distinct_leases(
    pool: runner.DockerRunner, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Two jobs overlap and four jobs never reuse a used container."""
    barrier = threading.Barrier(2)
    seen: list[str] = []

    def exchange(
        worker: runner._Worker, serialized: bytes, timeout_s: float
    ) -> dict[str, Any]:
        """Synchronizes simultaneous jobs to prove they have independent leases.

        Args:
            worker: Exclusive fake container lease.
            serialized: Unused framed request bytes.
            timeout_s: Unused fixture timeout.

        Returns:
            Successful output after two worker threads arrive together.
        """
        del serialized, timeout_s
        seen.append(worker.container.id)
        barrier.wait(timeout=3)
        return {"plots": []}

    monkeypatch.setattr(runner, "_exchange", exchange)
    await asyncio.gather(*(pool.run({"job": index}) for index in range(4)))
    assert len(seen) == len(set(seen)) == 4


@pytest.mark.asyncio
@pytest.mark.parametrize("removed", [False, True])
async def test_expired_idle_workers_are_replaced_before_execution(
    pool: runner.DockerRunner,
    removed: bool,
) -> None:
    """An idle worker's self-expiration does not fail the next calculation."""
    pool.start()
    expired = pool._idle.queue[0].result(timeout=2)
    expired.container.attrs["State"]["Running"] = False
    if removed:
        expired.container.reload.side_effect = docker.errors.NotFound("expired")
    assert await pool.run({"kind": "indicator"}) == {"plots": []}
    expired.container.attach_socket.assert_not_called()
    expired.container.remove.assert_called_once_with(force=True)


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("output", "message"),
    [
        (b"", "stopped"),
        (b"[]", "invalid script"),
        (b"not-json", "malformed"),
        (b'{"ok":false,"error":"bad source"}', "bad source"),
        (b'{"ok":true,"result":[]}', "invalid result"),
        (b"x" * 16_000_001, "output/memory"),
    ],
)
async def test_worker_output_failures_release_the_lease(
    pool: runner.DockerRunner, output: bytes, message: str
) -> None:
    """Invalid, failed and oversized replies never retain a used worker."""
    pool.start()
    worker = pool._idle.queue[0].result(timeout=2)
    worker.container.logs.return_value = output
    with pytest.raises(errors.ValidationFailedError, match=message):
        await pool.run({"kind": "indicator"})
    worker.container.remove.assert_called_once_with(force=True)


@pytest.mark.asyncio
async def test_timeout_removes_container_and_all_descendants(
    pool: runner.DockerRunner,
) -> None:
    """A timed-out Docker wait releases and destroys its exclusive lease."""
    pool.start()
    worker = pool._idle.queue[0].result(timeout=2)
    worker.container.wait.side_effect = requests.Timeout()
    with pytest.raises(errors.ValidationFailedError, match="wall-clock"):
        await pool.run({"kind": "indicator"})
    worker.container.remove.assert_called_once_with(force=True)


@pytest.mark.asyncio
async def test_cancellation_waits_for_lease_cleanup(
    pool: runner.DockerRunner,
) -> None:
    """Cancellation retains the slot until its user process is removed."""
    pool.start()
    worker = pool._idle.queue[0].result(timeout=2)
    started = threading.Event()
    release = threading.Event()

    def wait(**kwargs: Any) -> dict[str, int]:
        """Blocks a fake worker until the cancelled caller permits cleanup.

        Args:
            **kwargs: Unused Docker wait options.

        Returns:
            Successful container exit status.
        """
        del kwargs
        started.set()
        release.wait(timeout=3)
        return {"StatusCode": 0}

    worker.container.wait.side_effect = wait
    task = asyncio.create_task(pool.run({"kind": "indicator"}))
    assert await asyncio.to_thread(started.wait, 2)
    task.cancel()
    await asyncio.sleep(0)
    assert not task.done()
    release.set()
    with pytest.raises(asyncio.CancelledError):
        await task
    worker.container.remove.assert_called_once_with(force=True)


@pytest.mark.asyncio
@pytest.mark.parametrize(
    ("failure", "message"),
    [
        (docker.errors.ImageNotFound("missing"), "rebuild"),
        (docker.errors.DockerException("unavailable"), "unavailable"),
        (requests.ConnectionError("lost"), "connection failed"),
    ],
)
async def test_prewarm_failures_are_actionable(
    pool: runner.DockerRunner,
    monkeypatch: pytest.MonkeyPatch,
    failure: Exception,
    message: str,
) -> None:
    """Image and daemon failures become actionable domain errors."""

    def create() -> runner._Worker:
        """Raises the fixture's simulated Docker control failure.

        Returns:
            No worker because construction fails.

        Raises:
            Exception: The injected Docker or connection failure.
        """
        raise failure

    monkeypatch.setattr(pool, "_create", create)
    with pytest.raises(errors.UnsupportedError, match=message):
        await pool.run({"kind": "indicator"})


@pytest.mark.asyncio
async def test_disabled_closed_and_invalid_input_do_not_create_workers(
    sdk: list[mock.MagicMock],
) -> None:
    """Invalid inputs fail before allocating Docker work."""
    runtime = runner.DockerRunner()
    try:
        runtime.start()
        with pytest.raises(errors.UnsupportedError, match="enable"):
            await runtime.run({})
    finally:
        await runtime.close()
    enabled = runner.DockerRunner(enabled=True)
    try:
        with pytest.raises(errors.ValidationFailedError, match="finite"):
            await enabled.run({"close": float("nan")})
        with pytest.raises(errors.ValidationFailedError, match="eight MB"):
            await enabled.run({"source": "x" * 8_000_001})
    finally:
        await enabled.close()
    with pytest.raises(errors.UnsupportedError):
        await enabled.run({})
    assert not sdk


@pytest.mark.parametrize("workers", [0, 17])
def test_invalid_pool_sizes_are_rejected(workers: int) -> None:
    """Invalid pool bounds fail before allocating resources."""
    with pytest.raises(ValueError, match="between 1 and 16"):
        runner.DockerRunner(workers=workers)


@pytest.mark.asyncio
async def test_image_lookup_failure_closes_every_created_client(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Failed image checks do not retain Docker SDK connections."""
    client = mock.MagicMock()
    client.images.get.side_effect = docker.errors.ImageNotFound("missing")
    monkeypatch.setattr(docker, "from_env", mock.Mock(return_value=client))
    runtime = runner.DockerRunner(enabled=True)
    try:
        with pytest.raises(errors.UnsupportedError, match="rebuild"):
            await runtime.run({})
    finally:
        await runtime.close()
    assert client.close.called


@pytest.mark.asyncio
async def test_closed_pool_rejects_direct_lease_execution() -> None:
    """A close/run race cannot create another worker after shutdown."""
    runtime = runner.DockerRunner(enabled=True)
    await runtime.close()
    with pytest.raises(errors.UnsupportedError, match="closed"):
        runtime._execute({})


@pytest.mark.asyncio
async def test_close_drains_active_jobs_before_destroying_idle_workers(
    pool: runner.DockerRunner,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Shutdown retains active leases until their work and cleanup finish."""
    started = threading.Event()
    release = threading.Event()

    def exchange(
        worker: runner._Worker, serialized: bytes, timeout_s: float
    ) -> dict[str, Any]:
        """Blocks an exclusive job while shutdown begins.

        Args:
            worker: Unused fixture lease.
            serialized: Unused request bytes.
            timeout_s: Unused job deadline.

        Returns:
            Empty plots after the test releases the worker.
        """
        del worker, serialized, timeout_s
        started.set()
        release.wait(timeout=3)
        return {"plots": []}

    monkeypatch.setattr(runner, "_exchange", exchange)
    job = asyncio.create_task(pool.run({}))
    assert await asyncio.to_thread(started.wait, 2)
    closing = asyncio.create_task(pool.close())
    await asyncio.sleep(0)
    assert not closing.done()
    release.set()
    assert await job == {"plots": []}
    await closing
    assert not pool._containers


@pytest.mark.asyncio
async def test_prewarm_deadline_is_reported_as_a_runtime_limit(
    pool: runner.DockerRunner,
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Worker creation deadlines release their slots and return errors."""
    monkeypatch.setattr(pool, "_create", mock.Mock(side_effect=TimeoutError()))
    with pytest.raises(errors.ValidationFailedError, match="wall-clock"):
        await pool.run({})


@pytest.mark.asyncio
async def test_start_failure_removes_the_created_container(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A failed Docker start does not leak a created-but-untracked container."""
    client = mock.MagicMock()
    container = client.containers.create.return_value
    container.start.side_effect = docker.errors.DockerException("start failed")
    monkeypatch.setattr(docker, "from_env", mock.Mock(return_value=client))
    runtime = runner.DockerRunner(enabled=True, workers=1)
    try:
        with pytest.raises(errors.UnsupportedError, match="unavailable"):
            await runtime.run({})
    finally:
        await runtime.close()
    assert container.remove.called
    assert client.close.called


def test_discarding_a_worker_twice_is_safe() -> None:
    """Stale-lease error cleanup cannot close a worker client twice."""
    client = mock.MagicMock()
    container = mock.MagicMock()
    worker = runner._Worker(client, container)
    runner._discard(worker)
    runner._discard(worker)
    container.remove.assert_called_once_with(force=True)
    client.close.assert_called_once()


@pytest.mark.parametrize("value", ["0", "17", "invalid"])
def test_worker_environment_rejects_invalid_sizes(value: str) -> None:
    """Invalid operator pool sizes cannot reach Docker startup."""
    with pytest.raises(ValueError):
        config.Settings.from_env({"JOSEPH_SCRIPT_WORKERS": value})


@pytest.mark.parametrize("value", ["1", "2", "16"])
def test_worker_environment_accepts_documented_sizes(value: str) -> None:
    """Documented worker counts survive environment parsing unchanged."""
    assert config.Settings.from_env(
        {"JOSEPH_SCRIPT_WORKERS": value}
    ).script_workers == int(value)
