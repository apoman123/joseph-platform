# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Guards of the MCP gateway forwarding and protocol helpers."""

from __future__ import annotations

import base64
import json
from collections.abc import Callable
from typing import Any
from typing import cast

import httpx
import mcp
import pytest
from mcp import types
from mcp.shared import exceptions as mcp_exceptions

from joseph.mcp import catalog
from joseph.mcp import gateway
from joseph.mcp import protocol

PNG = b"\x89PNG\r\n\x1a\n" + b"\x00" * 64
"""A minimal PNG-shaped byte string."""


def _operation(
    name: str,
    path: str,
    *,
    method: str = "GET",
    service: str = "market",
    read_only: bool = True,
    trading: bool = False,
    schema: dict[str, Any] | None = None,
) -> catalog.Operation:
    """Builds one allowlisted operation definition.

    Args:
        name: Public MCP tool name.
        path: Fixed path template.
        method: Upstream HTTP method.
        service: market or execution.
        read_only: Whether the operation only reads.
        trading: Whether the operation can trade.
        schema: Tool input schema; an empty object by default.

    Returns:
        The operation definition.
    """
    return catalog.Operation(
        tool=types.Tool.model_validate(
            {
                "name": name,
                "description": "Test operation.",
                "inputSchema": schema or {"type": "object"},
            }
        ),
        service=service,
        method=method,
        path=path,
        read_only=read_only,
        trading=trading,
    )


def _client(
    handler: Callable[[httpx.Request], httpx.Response],
) -> httpx.AsyncClient:
    """Builds an async client answering from a mock handler.

    Args:
        handler: Produces the reply of every request.

    Returns:
        An httpx client with the mock transport.
    """
    return httpx.AsyncClient(
        base_url="http://backend", transport=httpx.MockTransport(handler)
    )


def _gateway(
    operations: list[catalog.Operation],
    handler: Callable[[httpx.Request], httpx.Response],
) -> gateway.Gateway:
    """Builds a gateway whose both clients share one mock handler.

    Args:
        operations: Allowlisted definitions.
        handler: Produces the reply of every request.

    Returns:
        The gateway under test.
    """
    return gateway.Gateway(operations, _client(handler), _client(handler))


async def test_unknown_tool_is_refused() -> None:
    """A tool outside the catalog never reaches a backend."""
    gw = _gateway([], lambda request: httpx.Response(200, json={}))
    with pytest.raises(gateway.GatewayError, match="Unknown tool"):
        await gw.call("nope", {}, token="tok", scopes=frozenset({"read"}))


async def test_oversized_arguments_are_refused() -> None:
    """Arguments beyond two MB are refused before validation."""
    gw = _gateway(
        [_operation("t", "/items")],
        lambda request: httpx.Response(200, json={}),
    )
    with pytest.raises(gateway.GatewayError, match="two MB"):
        await gw.call(
            "t",
            {"q": "x" * 2_000_001},
            token="tok",
            scopes=frozenset({"read"}),
        )


async def test_schema_violations_name_the_path() -> None:
    """An argument failing its schema names the failing path."""
    operation = _operation(
        "t",
        "/items",
        schema={
            "type": "object",
            "properties": {"q": {"type": "string"}},
            "required": ["q"],
        },
    )
    gw = _gateway([operation], lambda request: httpx.Response(200, json={}))
    with pytest.raises(gateway.GatewayError, match="Invalid arguments at q"):
        await gw.call("t", {"q": 5}, token="tok", scopes=frozenset())


async def test_write_and_trading_scopes_gate_the_call() -> None:
    """Writes need the write scope; trading needs the trade scope."""
    write_op = _operation("w", "/run", read_only=False)
    trade_op = _operation("t", "/buy", read_only=False, trading=True)
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the forwarded path and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        seen.append(request.url.path)
        return httpx.Response(200, json={"ok": True})

    gw = _gateway([write_op, trade_op], handler)
    with pytest.raises(gateway.GatewayError, match="read-only"):
        await gw.call("w", {}, token="tok", scopes=frozenset({"read"}))
    with pytest.raises(gateway.GatewayError, match="Trading permission"):
        await gw.call("t", {}, token="tok", scopes=frozenset({"read", "write"}))
    result = await gw.call(
        "t", {}, token="tok", scopes=frozenset({"read", "write", "trade"})
    )
    assert result == {"status": 200, "data": {"ok": True}}
    assert seen == ["/buy"]


async def test_terminal_commands_need_trade_scope_for_risky_ids() -> None:
    """Terminal commands classify by id; trading ids need the trade scope."""
    operation = _operation("term", "/terminal/run")
    seen: list[dict[str, Any]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the command body and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        seen.append(json.loads(request.content))
        return httpx.Response(200, json={"ok": True})

    gw = _gateway([operation], handler)
    scopes = frozenset({"read"})
    with pytest.raises(gateway.GatewayError, match="unclassified"):
        await gw.call(
            "term",
            {"body": {"operation": "command", "command_id": "mystery:x"}},
            token="tok",
            scopes=scopes,
        )
    with pytest.raises(gateway.GatewayError, match="terminal command"):
        await gw.call(
            "term",
            {"body": {"operation": "command", "command_id": "trade.buy"}},
            token="tok",
            scopes=scopes,
        )
    await gw.call(
        "term",
        {"body": {"operation": "command", "command_id": "layout.reset"}},
        token="tok",
        scopes=scopes,
    )
    await gw.call(
        "term",
        {"body": {"operation": "command", "command_id": "mystery:x"}},
        token="tok",
        scopes=frozenset({"read", "trade"}),
    )
    assert [body["command_id"] for body in seen] == [
        "layout.reset",
        "mystery:x",
    ]


async def test_terminal_replay_trade_needs_trade_scope() -> None:
    """A replay trade needs the trade scope; a viewport move does not."""
    operation = _operation(
        "term", "/terminal/run", method="post", read_only=False
    )
    seen: list[dict[str, Any]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the forwarded body and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        seen.append(json.loads(request.content))
        return httpx.Response(200, json={"ok": True})

    gw = _gateway([operation], handler)
    scopes = frozenset({"read", "write"})
    with pytest.raises(gateway.GatewayError, match="replay trades"):
        await gw.call(
            "term",
            {"body": {"operation": "replay_trade", "arguments": {}}},
            token="tok",
            scopes=scopes,
        )
    await gw.call(
        "term",
        {"body": {"operation": "replay_trade", "arguments": {}}},
        token="tok",
        scopes=frozenset({"read", "write", "trade"}),
    )
    # A viewport move is not a trading operation: write scope suffices.
    await gw.call(
        "term",
        {"body": {"operation": "viewport", "arguments": {}}},
        token="tok",
        scopes=scopes,
    )
    assert [body["operation"] for body in seen] == [
        "replay_trade",
        "viewport",
    ]


async def test_path_parameters_validate_and_encode() -> None:
    """Path values must be canonical and arrive percent-encoded."""
    operation = _operation("get", "/items/{id}")
    paths: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the encoded path and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        paths.append(request.url.raw_path.decode())
        return httpx.Response(200, json={})

    gw = _gateway([operation], handler)
    for bad in ("../etc", "a/b", "a%20b", "a\r\nb"):
        with pytest.raises(gateway.GatewayError, match="canonical identifiers"):
            await gw.call(
                "get",
                {"path": {"id": bad}},
                token="tok",
                scopes=frozenset(),
            )
    with pytest.raises(gateway.GatewayError, match="Required path"):
        await gw.call("get", {}, token="tok", scopes=frozenset())
    await gw.call(
        "get", {"path": {"id": "a b"}}, token="tok", scopes=frozenset()
    )
    assert paths == ["/items/a%20b"]


async def test_auth_headers_cannot_be_overridden() -> None:
    """Authentication headers stay server-owned; other headers forward."""
    operation = _operation("get", "/items")
    seen: list[dict[str, str]] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the headers and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        seen.append(dict(request.headers))
        return httpx.Response(200, json={})

    gw = _gateway([operation], handler)
    for header in ("Authorization", "Cookie", "Host", "X-Service-Token"):
        with pytest.raises(gateway.GatewayError, match="cannot be overridden"):
            await gw.call(
                "get",
                {"header": {header: "evil"}},
                token="tok",
                scopes=frozenset(),
            )
    await gw.call(
        "get",
        {"header": {"X-Trace": "1"}},
        token="tok",
        scopes=frozenset(),
    )
    assert seen[0]["x-trace"] == "1"
    assert seen[0]["authorization"] == "Bearer tok"


async def test_query_values_encode_lists_bools_and_skip_none() -> None:
    """The query encoding expands lists, lower-cases booleans, drops None."""
    operation = _operation("get", "/items")
    seen: list[str] = []

    def handler(request: httpx.Request) -> httpx.Response:
        """Records the query string and answers success.

        Args:
            request: The forwarded request.

        Returns:
            A successful reply.
        """
        seen.append(request.url.query.decode())
        return httpx.Response(200, json={})

    gw = _gateway([operation], handler)
    await gw.call(
        "get",
        {"query": {"tags": ["a", None], "flag": True, "skip": None}},
        token="tok",
        scopes=frozenset(),
    )
    assert seen == ["tags=a&flag=true"]


def _broken(request: httpx.Request) -> httpx.Response:
    """Raises a transport error for every request.

    Args:
        request: The request that would be forwarded.

    Returns:
        Never returns.

    Raises:
        httpx.ConnectError: Always.
    """
    raise httpx.ConnectError("down", request=request)


def _redirect(request: httpx.Request) -> httpx.Response:
    """Answers every request with a redirect.

    Args:
        request: The request that would be forwarded.

    Returns:
        A 302 reply pointing elsewhere.
    """
    return httpx.Response(302, headers={"Location": "http://elsewhere/x"})


def _huge(request: httpx.Request) -> httpx.Response:
    """Answers every request with an oversized body.

    Args:
        request: The request that would be forwarded.

    Returns:
        A reply above the sixteen MB cap.
    """
    return httpx.Response(200, content=b"x" * 16_000_001)


async def test_http_failures_redirects_and_oversized_replies() -> None:
    """Transport errors, redirects and huge replies are bounded failures."""
    gw = _gateway([_operation("get", "/items")], _broken)
    with pytest.raises(gateway.GatewayError, match="Backend unavailable"):
        await gw.call("get", {}, token="tok", scopes=frozenset())

    gw = _gateway([_operation("get", "/items")], _redirect)
    with pytest.raises(gateway.GatewayError, match="redirects are refused"):
        await gw.call("get", {}, token="tok", scopes=frozenset())

    gw = _gateway([_operation("get", "/items")], _huge)
    with pytest.raises(gateway.GatewayError, match="sixteen MB"):
        await gw.call("get", {}, token="tok", scopes=frozenset())


async def test_status_204_yields_no_data() -> None:
    """A no-content reply carries None data."""
    gw = _gateway(
        [_operation("get", "/items")],
        lambda request: httpx.Response(204),
    )
    result = await gw.call("get", {}, token="tok", scopes=frozenset())
    assert result == {"status": 204, "data": None}


async def test_non_json_bodies_are_refused() -> None:
    """A success reply that is not JSON fails with a bounded error."""
    gw = _gateway(
        [_operation("get", "/items")],
        lambda request: httpx.Response(200, content=b"not json"),
    )
    with pytest.raises(gateway.GatewayError, match="non-JSON"):
        await gw.call("get", {}, token="tok", scopes=frozenset())


async def test_error_replies_mask_the_token() -> None:
    """Backend error codes forward with the token masked out."""
    gw = _gateway(
        [_operation("get", "/items")],
        lambda request: httpx.Response(
            422, json={"code": "BAD", "message": "secret tok refused"}
        ),
    )
    with pytest.raises(gateway.GatewayError) as caught:
        await gw.call("get", {}, token="tok", scopes=frozenset())
    assert str(caught.value) == "BAD: secret *** refused"


async def test_terminal_actions_report_failures() -> None:
    """A failed terminal action surfaces its masked error message."""
    gw = _gateway(
        [_operation("act", "/terminal/x/actions", read_only=False)],
        lambda request: httpx.Response(
            200, json={"ok": False, "error": "boom tok"}
        ),
    )
    with pytest.raises(gateway.GatewayError, match="boom \\*\\*\\*"):
        await gw.call(
            "act", {}, token="tok", scopes=frozenset({"read", "write"})
        )


def test_sdk_documentation_lists_the_public_context_api() -> None:
    """The SDK reference describes Context's public methods only."""
    text = protocol._sdk_documentation()
    assert "## Context API reference" in text
    assert "def plot(" in text
    assert "def advance(" not in text
    assert "def _track_levels(" not in text


def test_screenshot_result_converts_or_refuses_png_artifacts() -> None:
    """PNG artifacts become image results; malformed ones are refused."""
    encoded = base64.b64encode(PNG).decode()
    artifact: dict[str, object] = {
        "mime_type": "image/png",
        "data_url": f"data:image/png;base64,{encoded}",
        "caption": "shot",
    }
    result: dict[str, object] = {"data": {"result": artifact}}
    converted = protocol._screenshot_result(result)
    assert converted is not None
    assert converted.structured_content == result
    text = cast(types.TextContent, converted.content[0])
    image = cast(types.ImageContent, converted.content[1])
    assert text.text == "shot"
    assert image.mime_type == "image/png"
    assert protocol._screenshot_result({"data": {}}) is None
    bad_base64: dict[str, object] = {
        "data": {
            "result": {
                "mime_type": "image/png",
                "data_url": "data:image/png;base64,not!base64!!",
            }
        }
    }
    with pytest.raises(gateway.GatewayError, match="not valid base64"):
        protocol._screenshot_result(bad_base64)
    not_png: dict[str, object] = {
        "data": {
            "result": {
                "mime_type": "image/png",
                "data_url": (
                    "data:image/png;base64,"
                    + base64.b64encode(b"NOT A PNG AT ALL").decode()
                ),
            }
        }
    }
    with pytest.raises(gateway.GatewayError, match="bounded PNG"):
        protocol._screenshot_result(not_png)


async def test_server_reads_its_resources_and_prompts() -> None:
    """The stdio server serves its catalog, SDK docs and prompts."""
    server = protocol.build_server(
        gateway.Gateway([], httpx.AsyncClient(), httpx.AsyncClient()),
        token="unit",
    )
    async with mcp.Client(server) as client:
        caps = await client.read_resource("joseph://capabilities")
        caps_text = cast(types.TextResourceContents, caps.contents[0]).text
        payload = json.loads(caps_text)
        assert payload["protocol_revision"] == "2026-07-28"
        assert payload["operations"] == []
        sdk = await client.read_resource("joseph://scripts/sdk")
        sdk_text = cast(types.TextResourceContents, sdk.contents[0]).text
        assert "five independent abstract base classes" in sdk_text
        with pytest.raises(mcp_exceptions.MCPError):
            await client.read_resource("joseph://nope")
        prompts = await client.list_prompts()
        names = {prompt.name for prompt in prompts.prompts}
        assert {"analyze_market", "review_script"} <= names
        expanded = await client.get_prompt(
            "analyze_market",
            arguments={"instrument_id": "binance:perp:BTCUSDT"},
        )
        message = expanded.messages[0]
        content = cast(types.TextContent, message.content)
        assert "binance:perp:BTCUSDT" in content.text
        with pytest.raises(mcp_exceptions.MCPError):
            await client.get_prompt("nope")
