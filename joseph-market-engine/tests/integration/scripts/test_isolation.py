# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Real-container tests for the user-code trust boundary and resource limits."""

from __future__ import annotations

import os
from typing import Any

import pytest

from joseph.domain import errors
from joseph.scripts import accounting
from joseph.scripts import runner

pytestmark = pytest.mark.skipif(
    os.environ.get("JOSEPH_SCRIPT_TESTS") != "1",
    reason="opt in after building joseph-python-runner:1",
)

IMAGE = os.environ.get("JOSEPH_SCRIPT_RUNNER_IMAGE", "joseph-python-runner:1")
"""Runner image under test; ``JOSEPH_SCRIPT_RUNNER_IMAGE`` picks another."""


@pytest.mark.asyncio
async def test_runner_has_no_host_credentials_files_or_network(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """Runs real source against Docker's filesystem and network boundaries.

    Args:
        monkeypatch: Adds a host-only credential that must not enter the runner.
    """
    monkeypatch.setenv("JOSEPH_TEST_HOST_SECRET", "host-only-test-value")
    source = """from joseph_script import Indicator
import os
import socket
from pathlib import Path
class Sandboxed(Indicator):
    def on_bar(self, ctx):
        assert os.environ.get("JOSEPH_TEST_HOST_SECRET") is None
        assert not Path("/home/apoman123/joseph-platform/README.md").exists()
        memory = Path("/sys/fs/cgroup/memory.max").read_text().strip()
        assert memory == "268435456"
        assert Path("/sys/fs/cgroup/pids.max").read_text().strip() == "32"
        try:
            Path("/forbidden-write").write_text("blocked")
        except OSError:
            pass
        else:
            raise RuntimeError("root filesystem was writable")
        sock = socket.socket()
        sock.settimeout(0.2)
        try:
            sock.connect(("1.1.1.1", 443))
        except OSError:
            pass
        else:
            raise RuntimeError("network was reachable")
        finally:
            sock.close()
        print("user stdout must not corrupt the result" * 1000)
        ctx.plot("Isolated", 1)
"""
    runtime = runner.DockerRunner(enabled=True, image=IMAGE)
    try:
        result = await runtime.run(
            {
                "script_id": "isolation",
                "source_hash": "test-isolation",
                "kind": "indicator",
                "source": source,
                "bars": [
                    {
                        "time_ms": 0,
                        "open": 1,
                        "close": 1,
                        "high": 1,
                        "low": 1,
                        "volume": 0,
                    }
                ],
            }
        )
    finally:
        await runtime.close()
    assert result["plots"][0]["points"] == [
        {"time_ms": 0, "value": 1.0, "color": "#5cb8e6"}
    ]


@pytest.mark.asyncio
async def test_strategies_trade_on_the_broker_in_the_sandbox() -> None:
    """A tenant strategy runs on joseph_backtest inside the runner image."""
    source = """from joseph_script import Strategy
class Cross(Strategy):
    ID = "cross"
    PROPERTIES = {"initial_capital": 1000, "pyramiding": 1}
    def __init__(self):
        self.previous = None
    def on_bar(self, ctx):
        fast = ctx.sma(length=2)
        slow = ctx.sma(length=4)
        if fast is None or slow is None:
            return
        above = fast > slow
        if self.previous is False and above:
            ctx.strategy.entry("L", "long", 1)
            ctx.strategy.exit("X", "L", limit=ctx.bar["close"] + 3)
        self.previous = above
"""
    closes = [10, 9, 8, 7, 8, 10, 12, 14, 13, 12, 11, 12, 14, 16]
    bars = [
        {
            "time_ms": index * 3_600_000,
            "open": close - 0.5,
            "high": close + 1,
            "low": close - 1,
            "close": close,
            "volume": 1,
        }
        for index, close in enumerate(closes)
    ]
    settings = {"mintick": 0.01, "min_qty": 0.0}
    runtime = runner.DockerRunner(enabled=True, image=IMAGE)
    try:
        result = await runtime.run(
            {
                "script_id": "cross",
                "source_hash": "test-cross",
                "kind": "strategy",
                "source": source,
                "bars": bars,
                "timeframe": "1h",
                "strategy_settings": settings,
            }
        )
    finally:
        await runtime.close()
    record = result["backtest"]
    assert record["declared"] == {"initial_capital": 1000, "pyramiding": 1}
    outcome = accounting.verify(
        record,
        settings=settings,
        bars=bars,
        timeframe="1h",
        symbol="test:spot:AAA",
        inputs={},
    )
    assert outcome["strategy"]["fills"] == record["fills"]
    assert outcome["summary"]["trades"], "the cross traded"
    assert outcome["strategy"]["report"]["initial_capital"] == 1000


@pytest.mark.asyncio
async def test_runner_terminates_infinite_user_code() -> None:
    """Bounds wall-clock time and removes a nonterminating user process."""
    source = (
        "from joseph_script import Indicator\nclass "
        "Infinite(Indicator):\n    def on_bar(self, ctx):"
        "\n        while True:\n            pass\n"
    )
    runtime = runner.DockerRunner(enabled=True, image=IMAGE, timeout_s=1)
    try:
        with pytest.raises(errors.ValidationFailedError, match="wall-clock"):
            await runtime.run(
                {
                    "script_id": "infinite",
                    "source_hash": "test-infinite",
                    "kind": "indicator",
                    "source": source,
                    "bars": [{"time_ms": 0, "open": 1, "close": 1}],
                }
            )
    finally:
        await runtime.close()


@pytest.mark.asyncio
async def test_pool_does_not_reuse_tmp_files_or_background_processes() -> None:
    """A replacement worker cannot see a previous script's private tmpfs."""
    source = """from joseph_script import Indicator
from pathlib import Path
import os
import time
class Isolated(Indicator):
    def on_bar(self, ctx):
        path = Path('/tmp/previous-lease')
        if ctx.input('write', False):
            path.write_text('private')
            if os.fork() == 0:
                os.setsid()
                time.sleep(60)
                os._exit(0)
        else:
            assert not path.exists()
        ctx.plot('Clean', 1)
"""
    runtime = runner.DockerRunner(enabled=True, image=IMAGE, workers=1)
    body: dict[str, Any] = {
        "script_id": "clean-lease",
        "source_hash": "clean-lease",
        "kind": "indicator",
        "source": source,
        "bars": [{"time_ms": 0, "open": 1, "close": 1}],
    }
    try:
        await runtime.run({**body, "inputs": {"write": True}})
        result = await runtime.run({**body, "inputs": {"write": False}})
        assert result["plots"][0]["points"][0]["value"] == 1
    finally:
        await runtime.close()


@pytest.mark.asyncio
async def test_incremental_snapshots_resume_in_new_sandboxes() -> None:
    """Opted-in indicators resume opaque state in fresh workers."""
    source = """from joseph_script import Indicator
class Total(Indicator):
    INCREMENTAL = True
    def on_bar(self, ctx):
        ctx.state['sum'] = ctx.state.get('sum', 0) + ctx.bar['close']
        ctx.plot('Total', ctx.state['sum'])
"""
    runtime = runner.DockerRunner(enabled=True, image=IMAGE, workers=2)
    body: dict[str, Any] = {
        "script_id": "incremental",
        "source_hash": "incremental",
        "kind": "indicator",
        "source": source,
        "_checkpoint_enabled": True,
        "bars": [
            {
                "time_ms": index * 60000,
                "end_ms": (index + 1) * 60000,
                "open": 1,
                "close": 1,
            }
            for index in range(100)
        ],
    }
    try:
        first = await runtime.run(body)
        assert first["_checkpoint"]
        body["bars"].append(
            {"time_ms": 6_000_000, "end_ms": 6_060_000, "open": 1, "close": 1}
        )
        second = await runtime.run(
            {**body, "_checkpoint": first["_checkpoint"]}
        )
        full = await runtime.run(body)
        assert second["_evaluated_bars"] == 2
        assert second["plots"] == full["plots"]
    finally:
        await runtime.close()
