# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks that make dev stops complete service trees on exit or interruption."""

from __future__ import annotations

import contextlib
import os
import pathlib
import signal
import subprocess
import time
from collections.abc import Iterator

import pytest

_ROOT = pathlib.Path(__file__).resolve().parents[2]


@pytest.mark.parametrize("shell_activation", [False, True])
@pytest.mark.parametrize(
    "project",
    ["joseph-market-engine", "joseph-execution-engine", "system-tests"],
)
def test_make_uses_each_project_environment(
    tmp_path: pathlib.Path, project: str, shell_activation: bool
) -> None:
    """An activated sibling environment neither warns nor selects Python."""
    makefile = tmp_path / "Makefile"
    makefile.write_text(
        f"include {_ROOT / 'Makefile'}\n"
        "environment-probe:\n"
        f"\t@$(MAKE) --no-print-directory -f {makefile} environment-child\n"
        "environment-child:\n"
        f"\t@cd {_ROOT / project} && $(UV) run --frozen python "
        "-c 'import sys; print(sys.prefix)'\n"
    )
    env = dict(os.environ)
    env.pop("UV_PROJECT_ENVIRONMENT", None)
    env["VIRTUAL_ENV"] = str(_ROOT / "joseph-execution-engine" / ".venv")
    if shell_activation:
        startup = tmp_path / "bash_env.sh"
        startup.write_text(f"export VIRTUAL_ENV={env['VIRTUAL_ENV']}\n")
        env["BASH_ENV"] = str(startup)
    result = subprocess.run(
        [
            "make",
            "--no-print-directory",
            "-f",
            str(makefile),
            "environment-probe",
        ],
        cwd=_ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=30,
        check=True,
    )
    assert "VIRTUAL_ENV" not in result.stderr
    assert pathlib.Path(result.stdout.strip()) == _ROOT / project / ".venv"


def _wait_for_file(path: pathlib.Path) -> None:
    """Waits up to ten seconds for a service probe to report its processes.

    Args:
        path: Required pathlib.Path of the probe file.

    Returns:
        None; the file exists and contains two process IDs.

    Raises:
        AssertionError: The probe did not start within ten seconds.
    """
    deadline = time.monotonic() + 10
    while time.monotonic() < deadline:
        if path.exists() and len(path.read_text().split()) == 2:
            return
        time.sleep(0.05)
    raise AssertionError(f"probe did not start: {path}")


def _running(pid: int) -> bool:
    """Checks whether a Linux probe process is still running.

    Args:
        pid: Required integer process ID, greater than zero.

    Returns:
        True if the process exists and is not a reaped-or-pending zombie.
    """
    try:
        return pathlib.Path(f"/proc/{pid}/stat").read_text().split()[2] != "Z"
    except FileNotFoundError:
        return False


@contextlib.contextmanager
def _dev_probe(
    directory: pathlib.Path,
) -> Iterator[subprocess.Popen[str]]:
    """Runs the real dev recipe with isolated fake services and descendants.

    Args:
        directory: Required pathlib.Path of an existing temporary directory.

    Yields:
        A subprocess.Popen[str] for make; all service trees are stopped
        when the context exits, including after a failed test.
    """
    probe = directory / "probe.sh"
    probe.write_text(
        "sleep 300 &\n"
        "child=$!\n"
        'echo "$$ $child" > "$1.pids"\n'
        'while [ ! -f "$1.fail" ]; do sleep 0.05; done\n'
        "exit 7\n"
    )
    makefile = directory / "Makefile"
    makefile.write_text(
        f"include {_ROOT / 'Makefile'}\n"
        "dev-market dev-execution dev-web:\n"
        f"\t@bash {probe} {directory}/$@\n"
    )
    process = subprocess.Popen(
        ["make", "-f", str(makefile), f"MAKE=make -f {makefile}", "dev"],
        cwd=_ROOT,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        start_new_session=True,
    )
    try:
        for target in ("dev-market", "dev-execution", "dev-web"):
            _wait_for_file(directory / f"{target}.pids")
        yield process
    finally:
        if process.poll() is None:
            os.killpg(process.pid, signal.SIGTERM)
        # Clean up probes even when the launcher under test leaks a process.
        for path in directory.glob("*.pids"):
            for value in path.read_text().split():
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(os.getpgid(int(value)), signal.SIGKILL)
        try:
            process.communicate(timeout=10)
        except subprocess.TimeoutExpired:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            process.communicate(timeout=10)


@pytest.mark.skipif(not pathlib.Path("/proc").exists(), reason="Linux probes")
@pytest.mark.parametrize("target", ["dev-market", "dev-execution", "dev-web"])
def test_service_failure_stops_every_process(
    tmp_path: pathlib.Path, target: str
) -> None:
    """A service failure returns an error and stops siblings and descendants."""
    with _dev_probe(tmp_path) as process:
        (tmp_path / f"{target}.fail").touch()
        output, _ = process.communicate(timeout=10)
        assert process.returncode != 0, output
        for path in tmp_path.glob("*.pids"):
            assert not any(
                _running(int(pid)) for pid in path.read_text().split()
            )


@pytest.mark.skipif(not pathlib.Path("/proc").exists(), reason="Linux probes")
@pytest.mark.parametrize("stop_signal", [signal.SIGINT, signal.SIGTERM])
def test_interrupt_stops_every_process(
    tmp_path: pathlib.Path, stop_signal: signal.Signals
) -> None:
    """Interrupting make stops every service, including grandchildren."""
    with _dev_probe(tmp_path) as process:
        os.killpg(process.pid, stop_signal)
        output, _ = process.communicate(timeout=10)
        assert process.returncode != 0, output
        for path in tmp_path.glob("*.pids"):
            assert not any(
                _running(int(pid)) for pid in path.read_text().split()
            )
