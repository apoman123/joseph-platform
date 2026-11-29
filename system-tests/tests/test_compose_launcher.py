# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks Compose runtime selection without starting Docker services."""

from __future__ import annotations

import base64
import json
import os
import pathlib
import subprocess
import sys

import pytest

_ROOT = pathlib.Path(__file__).resolve().parents[2]


@pytest.mark.parametrize("existing", [False, True])
def test_readme_initialization_preserves_existing_configuration(
    tmp_path: pathlib.Path, existing: bool
) -> None:
    """README initialization creates keys or preserves existing settings."""
    deploy = tmp_path / "deploy"
    deploy.mkdir()
    (deploy / ".env.example").write_bytes(
        (_ROOT / "deploy" / ".env.example").read_bytes()
    )
    destination = deploy / ".env"
    original = b"JOSEPH_VAULT_MASTER_KEY=preserve-this-test-key\n"
    if existing:
        destination.write_bytes(original)
        destination.chmod(0o640)
    script = (
        (_ROOT / "README.md")
        .read_text()
        .split("python3 - <<'PY'\n", 1)[1]
        .split("\nPY", 1)[0]
    )
    result = subprocess.run(
        [sys.executable, "-c", script],
        cwd=tmp_path,
        capture_output=True,
        text=True,
        timeout=10,
        check=True,
    )
    assert not result.stderr
    if existing:
        assert "already exists" in result.stdout
        assert destination.read_bytes() == original
        assert destination.stat().st_mode & 0o777 == 0o640
        return
    values = dict(
        line.split("=", 1)
        for line in destination.read_text().splitlines()
        if line and not line.startswith("#")
    )
    assert len(base64.b64decode(values["JOSEPH_VAULT_MASTER_KEY"])) == 32
    assert (
        values["PUBLIC_DEV_TOKEN"] == values["JOSEPH_DEV_TOKENS"].split(":")[0]
    )
    assert values["JOSEPH_SCRIPT_RUNTIME"] == "docker"
    assert destination.stat().st_mode & 0o777 == 0o600


@pytest.mark.parametrize(
    ("runtime", "explicit_group", "config_error"),
    [
        ("disabled", False, False),
        ("docker", False, False),
        ("docker", True, False),
        ("invalid", False, False),
        ("docker", False, True),
    ],
)
def test_compose_selects_runner_and_socket_permissions(
    tmp_path: pathlib.Path,
    runtime: str,
    explicit_group: bool,
    config_error: bool,
) -> None:
    """Only enabled runtimes build a runner and mount its socket overlay."""
    executable = tmp_path / "docker"
    log = tmp_path / "docker.jsonl"
    socket_path = tmp_path / "docker.sock"
    socket_path.touch()
    executable.write_text(
        f"#!{sys.executable}\n"
        "import json, os, sys\n"
        "from pathlib import Path\n"
        "with Path(os.environ['PROBE_LOG']).open('a') as output:\n"
        "    output.write(json.dumps({\n"
        "        'args': sys.argv[1:],\n"
        "        'group': os.environ.get('DOCKER_GID'),\n"
        "    }) + '\\n')\n"
        "if '--environment' in sys.argv:\n"
        "    print(os.environ['PROBE_COMPOSE_ENV'])\n"
        "    sys.exit(int(os.environ['PROBE_CONFIG_ERROR']))\n"
    )
    executable.chmod(0o755)
    settings = [
        f"JOSEPH_SCRIPT_RUNTIME={runtime}",
        f"JOSEPH_DOCKER_SOCKET={socket_path}",
        "JOSEPH_SCRIPT_RUNNER_IMAGE=probe-runner:custom",
    ]
    if explicit_group:
        settings.append("DOCKER_GID=12345")
    env = {
        **os.environ,
        "PATH": os.pathsep.join((str(tmp_path), os.environ["PATH"])),
        "PROBE_LOG": str(log),
        "PROBE_COMPOSE_ENV": "\n".join(settings),
        "PROBE_CONFIG_ERROR": "1" if config_error else "0",
    }
    result = subprocess.run(
        ["make", "--no-print-directory", "compose-up"],
        cwd=_ROOT,
        env=env,
        capture_output=True,
        text=True,
        timeout=15,
        check=False,
    )
    calls = [json.loads(line) for line in log.read_text().splitlines()]
    if runtime == "invalid" or config_error:
        assert result.returncode != 0
        assert len(calls) == 1
        return
    assert result.returncode == 0, result.stderr
    assert calls[-1]["args"][-4:] == ["up", "-d", "--build", "--wait"]
    if runtime == "disabled":
        assert len(calls) == 2
        assert "deploy/docker-compose.scripts.yml" not in calls[-1]["args"]
    else:
        assert len(calls) == 3
        assert calls[1]["args"] == [
            "build",
            "-f",
            "joseph-market-engine/script-runner/Dockerfile",
            "-t",
            "probe-runner:custom",
            "joseph-market-engine",
        ]
        assert "deploy/docker-compose.scripts.yml" in calls[-1]["args"]
        expected_group = (
            "12345" if explicit_group else str(socket_path.stat().st_gid)
        )
        assert calls[-1]["group"] == expected_group
