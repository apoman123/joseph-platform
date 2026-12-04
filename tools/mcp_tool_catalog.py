# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Writes the Python MCP tool list and API contracts for the Rust MCP server.

The script builds the market application in-process with demo settings and an
in-memory database, then connects the official MCP SDK client to the same
server object that ``/mcp`` serves. It writes three files under
``crates/market-mcp``:

* ``fixtures/python-tools.json``: every tool the Python server lists, with its
  input schema, output schema, annotations and description, plus the fixed
  upstream route and permission class that ``joseph://capabilities`` reports.
* ``contracts/market-openapi.json``: the market OpenAPI document the Python
  catalog derives its market tools from.
* ``contracts/execution-openapi.json``: the bundled execution OpenAPI document
  the Python catalog derives its execution tools from.

The Rust server derives its tools from the two contracts with its own port of
the catalog rules, and its ``tool_parity`` test compares the result with the
Python fixture. Rerun the script after changing a user API route::

    cd joseph-market-engine
    uv run python ../tools/mcp_tool_catalog.py

No network access, credentials or running services are needed.
"""

from __future__ import annotations

import argparse
import asyncio
import dataclasses
import importlib.resources
import json
import pathlib
import sys
from typing import Any

import mcp
from mcp import types

from joseph import bootstrap
from joseph.platform import config

_ROOT = pathlib.Path(__file__).resolve().parents[1]
_DEFAULT_OUT = _ROOT / "crates" / "market-mcp"


async def _export() -> dict[str, Any]:
    """Lists the tools and contracts of an in-process Python MCP server.

    Returns:
        Mapping from crate-relative output path to its JSON document.

    Raises:
        LookupError: If the listed tools and the capability resource disagree.
    """
    settings = dataclasses.replace(
        config.Settings(),
        demo_only=True,
        database_url="sqlite://",
        strategy_activations_enabled=False,
        dev_tokens=config.parse_dev_tokens("catalog-user:tenant-a:user-a"),
    )
    container = bootstrap.build_container(settings)
    try:
        app = bootstrap.create_application(container)
        async with mcp.Client(app.state.mcp_server) as client:
            listed = await client.list_tools()
            capabilities = await client.read_resource("joseph://capabilities")
            protocol_version = client.protocol_version
        contents = capabilities.contents[0]
        if not isinstance(contents, types.TextResourceContents):
            raise LookupError("joseph://capabilities is not a text resource")
        routes = {
            row["name"]: row for row in json.loads(contents.text)["operations"]
        }
        tools = []
        for tool in sorted(listed.tools, key=lambda row: row.name):
            route = routes.get(tool.name)
            if route is None:
                raise LookupError(f"{tool.name} is missing from capabilities")
            dumped = tool.model_dump(mode="json", by_alias=True)
            tools.append(
                {
                    "name": tool.name,
                    "description": tool.description,
                    "inputSchema": dumped["inputSchema"],
                    "outputSchema": dumped["outputSchema"],
                    "annotations": {
                        key: value
                        for key, value in dumped["annotations"].items()
                        if value is not None
                    },
                    "service": route["service"],
                    "method": route["method"],
                    "path": route["path"],
                    "read_only": route["read_only"],
                    "trading": route["trading"],
                }
            )
        if len(tools) != len(routes):
            raise LookupError("capabilities list tools that were not listed")
        execution = json.loads(
            importlib.resources.files("joseph.mcp")
            .joinpath("contracts/execution.json")
            .read_text(encoding="utf-8")
        )
        return {
            "fixtures/python-tools.json": {
                "generator": "tools/mcp_tool_catalog.py",
                "protocol_version": protocol_version,
                "tools": tools,
            },
            "contracts/market-openapi.json": app.openapi(),
            "contracts/execution-openapi.json": execution,
        }
    finally:
        await container.aclose()


def main() -> int:
    """Parses the output directory and writes the fixture and contracts.

    Returns:
        Zero after writing every file.
    """
    parser = argparse.ArgumentParser(
        description="Export the Python MCP tool list for crates/market-mcp."
    )
    parser.add_argument("--out", type=pathlib.Path, default=_DEFAULT_OUT)
    arguments = parser.parse_args()
    documents = asyncio.run(_export())
    for relative, document in documents.items():
        target = arguments.out / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(
            json.dumps(document, indent=1, ensure_ascii=False, sort_keys=True)
            + "\n",
            encoding="utf-8",
        )
    count = len(documents["fixtures/python-tools.json"]["tools"])
    sys.stderr.write(f"wrote {count} tools to {arguments.out}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
