# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Records request and signing goldens of the Python live venue adapters.

The Rust venue adapters (``crates/execution-venues``) must send the same
bytes as the Python adapters (``joseph_execution.adapters.venues``). This
script runs the Python adapters offline with fixed credentials, a manual
wall clock (1795000000000 ms), a manual monotonic clock and scripted venue
answers, and records for every case:

* each HTTP request the adapter sent (method, path, raw query, headers
  other than transport defaults, body) with the scripted answer;
* each WebSocket URL opened and every frame the adapter sent (logins carry
  signatures), with the scripted frames it received;
* each port call's result or error (class, code, message).

It also records unit vectors of the signing and wire helpers. The Rust
tests ``tests/goldens.rs`` and ``tests/vectors.rs`` replay the cases
against local mock servers and compare byte for byte. Case definitions
live in ``tools/execution_venue_golden_cases/<venue>.py``; scripted answers
follow the venues' documented response shapes. A case module may also
define ``vectors()``, whose venue-specific vectors (Hyperliquid's msgpack
bytes, action hashes and signatures) go under ``vectors`` in the venue's
goldens. No real venue is called and every credential is fake.

Run it from the repository root::

    uv run --project joseph-execution-engine python \
        tools/execution_venue_goldens.py crates/execution-venues/tests/fixtures
"""

from __future__ import annotations

import asyncio
import decimal
import importlib
import json
import pathlib
import sys
from collections.abc import Callable
from typing import Any

import httpx

from joseph_execution.adapters.venues import binance
from joseph_execution.adapters.venues import bitget
from joseph_execution.adapters.venues import catalog
from joseph_execution.adapters.venues import credentials
from joseph_execution.adapters.venues import directory
from joseph_execution.adapters.venues import hyperliquid
from joseph_execution.adapters.venues import lighter
from joseph_execution.adapters.venues import live
from joseph_execution.adapters.venues import mexc
from joseph_execution.adapters.venues import signing
from joseph_execution.adapters.venues import wire
from joseph_execution.adapters.venues import ws
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.platform import clock as clock_lib
from joseph_execution.ports import trading
from joseph_execution.testing import venue_fakes

NOW_MS = 1_795_000_000_000
"""Wall clock of every case, UTC epoch milliseconds."""
ACCOUNT = "acct"
"""Account every case trades for."""
DROPPED_HEADERS = frozenset(
    {"host", "accept", "accept-encoding", "connection", "content-length"}
)
"""Transport headers whose values differ between HTTP stacks."""
VENUES = ("binance", "bitget", "hyperliquid", "mexc", "lighter")
JITTER = 0.5
"""Backoff jitter of every stream (the Rust replay uses the same value).

Reconnect delays move the manual monotonic clock, which rate limits and
ping schedules read, so a random jitter would make the goldens vary."""
"""Venues with goldens."""
_ADAPTERS: dict[str, Callable[..., live.LiveVenueAdapter[Any]]] = {
    "binance": binance.BinanceFuturesAdapter,
    "bitget": bitget.BitgetFuturesAdapter,
    "hyperliquid": hyperliquid.HyperliquidAdapter,
    "mexc": mexc.MexcFuturesAdapter,
    "lighter": lighter.LighterAdapter,
}


class Directory:
    """In-memory order directory keyed by client order id."""

    def __init__(self, known: list[directory.KnownOrder]) -> None:
        """Initializes the directory.

        Args:
            known: Orders the directory knows.
        """
        self._known = {k.client_order_id: k for k in known}

    def find(
        self, account_id: str, client_order_id: str
    ) -> directory.KnownOrder | None:
        """Finds a known order by client id, whatever the account.

        Args:
            account_id: Ignored.
            client_order_id: Client order id.

        Returns:
            The order, or ``None``.
        """
        del account_id
        return self._known.get(client_order_id)

    def recent(
        self, account_id: str, since_ms: int
    ) -> list[directory.KnownOrder]:
        """Lists every known order, whatever the account and time.

        Args:
            account_id: Ignored.
            since_ms: Ignored.

        Returns:
            The known orders.
        """
        del account_id, since_ms
        return list(self._known.values())


def body_text(body: Any) -> str:
    """Returns the bytes of a scripted answer body as text.

    Args:
        body: ``None`` (empty), raw text, or a JSON value.

    Returns:
        Text sent by the mock venue.
    """
    if body is None:
        return ""
    if isinstance(body, str):
        return body
    return json.dumps(body)


class Venue:
    """A scripted venue: answers HTTP requests in order and records them.

    Attributes:
        exchanges: Requests received, each with its scripted answer.
    """

    def __init__(self, script: list[dict[str, Any]]) -> None:
        """Initializes the venue.

        Args:
            script: Expected requests (``method``, ``path``) with their
                answers (``status``, ``headers``, ``body``).
        """
        self._script = list(script)
        self.exchanges: list[dict[str, Any]] = []

    def handle(self, request: httpx.Request) -> httpx.Response:
        """Records ``request`` and returns the next scripted answer.

        Args:
            request: Request sent by the adapter.

        Returns:
            The scripted answer.

        Raises:
            AssertionError: When the request is not the next one scripted.
        """
        if not self._script:
            raise AssertionError(
                f"unscripted {request.method} {request.url.path}"
            )
        entry = self._script.pop(0)
        if (request.method, request.url.path) != (
            entry["method"],
            entry["path"],
        ):
            raise AssertionError(
                f"expected {entry['method']} {entry['path']}, got "
                f"{request.method} {request.url.path}"
            )
        content = request.content.decode()
        text = body_text(entry.get("body"))
        headers = dict(entry.get("headers", {}))
        self.exchanges.append(
            {
                "method": request.method,
                "path": request.url.path,
                "query": request.url.query.decode(),
                "headers": {
                    k.lower(): v
                    for k, v in request.headers.items()
                    if k.lower() not in DROPPED_HEADERS
                },
                "body": content or None,
                "response": {
                    "status": entry.get("status", 200),
                    "headers": headers,
                    "body": text,
                },
            }
        )
        return httpx.Response(
            entry.get("status", 200), headers=headers, content=text.encode()
        )

    def leftover(self) -> list[dict[str, Any]]:
        """Returns scripted requests that were never sent.

        Returns:
            Unused script entries.
        """
        return self._script


def dec(value: Any) -> decimal.Decimal | None:
    """Parses an optional decimal argument.

    Args:
        value: Text or ``None``.

    Returns:
        Decimal or ``None``.
    """
    return None if value is None else decimal.Decimal(str(value))


def order_request(args: dict[str, Any]) -> trading.VenueOrderRequest:
    """Builds an order request from case arguments.

    Args:
        args: Request fields in contract form (enum values, decimal text).

    Returns:
        The request for account ``acct``.
    """
    basis = args.get("trigger_basis")
    return trading.VenueOrderRequest(
        account_id=ACCOUNT,
        instrument_id=args["instrument_id"],
        client_order_id=args["client_order_id"],
        side=enums.OrderSide(args["side"]),
        order_type=enums.OrderType(args["order_type"]),
        quantity_base=decimal.Decimal(args["quantity_base"]),
        time_in_force=enums.TimeInForce(args.get("time_in_force", "GTC")),
        reduce_only=args.get("reduce_only", False),
        limit_price=dec(args.get("limit_price")),
        trigger_price=dec(args.get("trigger_price")),
        trigger_basis=None if basis is None else enums.PriceBasis(basis),
        leverage=decimal.Decimal(args.get("leverage", "1")),
        margin_mode=enums.MarginMode(args.get("margin_mode", "isolated")),
    )


def fmt(value: decimal.Decimal | None) -> str | None:
    """Formats an optional decimal like the contract.

    Args:
        value: Decimal or ``None``.

    Returns:
        Text or ``None``.
    """
    return decimals.fmt_optional(value)


def state_json(state: trading.VenueOrderState) -> dict[str, Any]:
    """Serializes an order state.

    Args:
        state: State.

    Returns:
        JSON object.
    """
    return {
        "client_order_id": state.client_order_id,
        "exchange_order_id": state.exchange_order_id,
        "status": state.status.value,
        "filled_base": fmt(state.filled_base),
        "reason": state.reason,
        "ts_ms": state.ts_ms,
    }


def fill_json(fill: trading.VenueFill) -> dict[str, Any]:
    """Serializes a fill.

    Args:
        fill: Fill.

    Returns:
        JSON object.
    """
    return {
        "exchange_fill_id": fill.exchange_fill_id,
        "client_order_id": fill.client_order_id,
        "price": fmt(fill.price),
        "quantity_base": fmt(fill.quantity_base),
        "fee": fmt(fill.fee),
        "fee_asset": fill.fee_asset,
        "liquidity": fill.liquidity,
        "ts_ms": fill.ts_ms,
    }


def position_json(position: trading.VenuePosition) -> dict[str, Any]:
    """Serializes a position.

    Args:
        position: Position.

    Returns:
        JSON object.
    """
    return {
        "instrument_id": position.instrument_id,
        "signed_qty": fmt(position.signed_qty),
        "entry_price": fmt(position.entry_price),
        "unmanaged_note": position.unmanaged_note,
    }


def snapshot_json(snapshot: trading.VenueAccountSnapshot) -> dict[str, Any]:
    """Serializes an account snapshot.

    Args:
        snapshot: Snapshot.

    Returns:
        JSON object.
    """
    return {
        "equity": fmt(snapshot.equity),
        "available_margin": fmt(snapshot.available_margin),
        "currency": snapshot.currency,
        "ts_ms": snapshot.ts_ms,
        "settled_cash": fmt(snapshot.settled_cash),
        "unsettled_cash": fmt(snapshot.unsettled_cash),
    }


def event_json(event: trading.VenueEvent) -> dict[str, Any]:
    """Serializes a stream event.

    Args:
        event: Event.

    Returns:
        JSON object.
    """
    return {
        "account_id": event.account_id,
        "sequence": event.sequence,
        "order": None if event.order is None else state_json(event.order),
        "fill": None if event.fill is None else fill_json(event.fill),
        "position": None
        if event.position is None
        else position_json(event.position),
        "balance": None
        if event.balance is None
        else snapshot_json(event.balance),
        "resync": event.resync,
    }


def error_json(err: errors.ExecutionError) -> dict[str, Any]:
    """Serializes an error.

    Args:
        err: Error.

    Returns:
        Class name, code, message, retryable flag and details.
    """
    return {
        "class": type(err).__name__,
        "code": err.code,
        "message": err.message,
        "retryable": err.retryable,
        "details": err.details,
    }


async def run_step(  # noqa: PLR0911, PLR0912 - one branch per port call.
    adapter: live.LiveVenueAdapter[Any],
    step: dict[str, Any],
    mono: venue_fakes.ManualMonotonic,
    wall: clock_lib.ManualClock,
) -> dict[str, Any]:
    """Runs one step of a case.

    Args:
        adapter: Adapter under test.
        step: ``op`` and ``args``.
        mono: Monotonic clock (``advance`` steps move it).
        wall: Wall clock (``advance`` steps with ``ms`` move it).

    Returns:
        ``{"result": ...}`` or ``{"error": ...}``.
    """
    op = step["op"]
    args = step.get("args", {})
    try:
        if op == "advance":
            mono.now += args.get("seconds", 0.0)
            wall.current_ms += args.get("ms", 0)
            return {"result": None}
        if op == "capabilities":
            caps = await adapter.capabilities(ACCOUNT)
            return {"result": caps.to_contract()}
        if op == "health":
            return {"result": (await adapter.health()).value}
        if op == "account_snapshot":
            snap = await adapter.account_snapshot(ACCOUNT)
            return {"result": snapshot_json(snap)}
        if op == "list_open_orders":
            orders = await adapter.list_open_orders(ACCOUNT)
            return {"result": [state_json(o) for o in orders]}
        if op == "list_positions":
            rows = await adapter.list_positions(ACCOUNT)
            return {"result": [position_json(p) for p in rows]}
        if op == "list_recent_fills":
            fills = await adapter.list_recent_fills(
                ACCOUNT, args.get("since_ms", 0)
            )
            return {"result": [fill_json(f) for f in fills]}
        if op == "submit_order":
            result = await adapter.submit_order(order_request(args))
            return {
                "result": {
                    "accepted": result.accepted,
                    "state": state_json(result.state),
                    "fills": [fill_json(f) for f in result.fills],
                }
            }
        if op == "cancel_order":
            state = await adapter.cancel_order(ACCOUNT, args["client_order_id"])
            return {"result": state_json(state)}
        if op == "amend_order":
            state = await adapter.amend_order(
                ACCOUNT,
                args["client_order_id"],
                dec(args.get("limit_price")),
                dec(args.get("trigger_price")),
                dec(args.get("quantity_base")),
            )
            return {"result": state_json(state)}
        if op == "get_order_by_client_id":
            found = await adapter.get_order_by_client_id(
                ACCOUNT, args["client_order_id"]
            )
            return {"result": None if found is None else state_json(found)}
        if op == "stream":
            return await run_stream(adapter, args["count"])
    except errors.ExecutionError as err:
        return {"error": error_json(err)}
    raise AssertionError(f"unknown op {op}")


async def run_stream(
    adapter: live.LiveVenueAdapter[Any], count: int
) -> dict[str, Any]:
    """Takes up to ``count`` stream events, keeping an ending error.

    Args:
        adapter: Adapter under test.
        count: Events wanted.

    Returns:
        ``{"result": events}`` plus ``error`` when the stream failed.
    """
    stream = adapter.stream_account_events(ACCOUNT)
    events: list[dict[str, Any]] = []
    outcome: dict[str, Any] = {}
    try:
        async for event in stream:
            events.append(event_json(event))
            if len(events) >= count:
                break
    except errors.ExecutionError as err:
        outcome["error"] = error_json(err)
    finally:
        await stream.aclose()  # type: ignore[attr-defined]
    outcome["result"] = events
    return outcome


def frame_of(frame: Any) -> str | bytes:
    """Converts a scripted frame to what the connection delivers.

    Args:
        frame: Text, a JSON value, or ``{"binary_hex": ...}``.

    Returns:
        Frame payload.
    """
    if isinstance(frame, dict) and set(frame) == {"binary_hex"}:
        return bytes.fromhex(frame["binary_hex"])
    return frame if isinstance(frame, str) else json.dumps(frame)


async def run_case(case: dict[str, Any]) -> dict[str, Any]:
    """Runs one case on a fresh adapter and records everything.

    Args:
        case: Case definition.

    Returns:
        The case with its recorded exchanges, frames and outcomes.

    Raises:
        AssertionError: When scripted requests were left unused.
    """
    venue = case["venue"]
    mono = venue_fakes.ManualMonotonic()
    wall = clock_lib.ManualClock(NOW_MS)
    scripted = Venue(case.get("http", []))
    ws_scripts = [
        venue_fakes.Script(
            [frame_of(f) for f in s.get("frames", [])],
            None
            if not s.get("error")
            else errors.AdapterUnavailableError("scripted drop"),
            None if not s.get("refuse") else OSError("scripted refusal"),
        )
        for s in case.get("ws", [])
    ]
    connector = venue_fakes.FakeConnector(ws_scripts, mono)
    fields = case.get("credentials")
    known = [
        directory.KnownOrder(
            k["client_order_id"],
            k["instrument_id"],
            enums.OrderMode.LIVE,
            1,
            False,
            enums.OrderType(k.get("order_type", "limit")),
            k.get("exchange_order_id"),
        )
        for k in case.get("known", [])
    ]
    options = {"live_trading_enabled": True, **case.get("options", {})}
    # A case may add constructor arguments (Lighter's native signer factory).
    hook = case.get("adapter_kwargs")
    extra = {} if hook is None else hook(scripted, wall)
    adapter = _ADAPTERS[venue](
        catalog.DOCUMENTED[venue],
        credentials.StaticCredentials(
            {} if fields is None else {ACCOUNT: fields}
        ),
        wall,
        live.VenueOptions(**options),
        directory=Directory(known),
        transport=httpx.MockTransport(scripted.handle),
        connect=connector,
        monotonic=mono,
        sleep=mono.sleep,
        **extra,
    )
    steps = []
    for step in case["steps"]:
        steps.append({**step, **await run_step(adapter, step, mono, wall)})
    if scripted.leftover():
        raise AssertionError(f"{case['name']}: unused {scripted.leftover()}")
    await adapter.aclose()  # type: ignore[attr-defined]
    recorded = {
        "name": case["name"],
        "venue": venue,
        "credentials": fields,
        "options": options,
        "known": case.get("known", []),
        "steps": steps,
        "http": scripted.exchanges,
    }
    if ws_scripts or case.get("ws"):
        recorded["ws"] = {
            "scripts": [
                {
                    **s,
                    "frames": [
                        f
                        if isinstance(f, dict) and set(f) == {"binary_hex"}
                        else frame_of(f)
                        for f in s.get("frames", [])
                    ],
                }
                for s in case.get("ws", [])
            ],
            "urls": connector.urls,
            "sent": [c.sent for c in connector.connections],
        }
    return recorded


def vectors() -> dict[str, Any]:
    """Computes unit vectors of the signing and wire helpers.

    Returns:
        Vectors by helper.
    """
    secret = "fake-secret"  # noqa: S105 - fake test key, never a real secret
    payloads = [
        "",
        "symbol=BTCUSDT&side=BUY&timestamp=1795000000000",
        'fake-key1795000000000{"symbol":"BTC_USDT","vol":"1"}',
        "1795000000000GET/api/v3/account/settings",
        "unicode é Ⓢ",
    ]
    queries = [
        [["symbol", "BTCUSDT"], ["side", "BUY"]],
        [["a b", "x/y~"], ["é", "1&2=3"], ["empty", ""]],
        [["clientAlgoId", "j0123456789abcdef0123456789abcd-sl"]],
    ]
    plain = [
        [["a", "B-1._~"], ["b", ""]],
        [["symbol", "BTC USDT"]],
        [["x&y", "1"]],
    ]
    ids = [
        "j0123456789abcdef0123456789abcd",
        "j0123456789abcdef0123456789abcd-sl",
        "j0123456789abcdef0123456789abcd-tp1",
        "j0123456789abcdef0123456789abcd-tp35",
        "j0123456789abcdef0123456789abcd-tp36",
        "j0123456789abcdef0123456789abcd-tp238",
        "j0123456789abcdef0123456789abcd-tp239",
        "manual-order_7",
        "has space",
        "s0123456789abcdef0123456789abcd",
        "x" * 40,
    ]
    plain_out: list[dict[str, Any]] = []
    for params in plain:
        try:
            plain_out.append(
                {
                    "params": params,
                    "query": signing.plain_query(
                        "mexc", [(k, v) for k, v in params]
                    ),
                }
            )
        except errors.ExecutionError as err:
            plain_out.append({"params": params, "error": error_json(err)})
    return {
        "hmac": [
            {
                "secret": secret,
                "payload": p,
                "hex": signing.hmac_sha256_hex(secret, p),
                "b64": signing.hmac_sha256_b64(secret, p),
            }
            for p in payloads
        ],
        "encode_query": [
            {
                "params": q,
                "query": signing.encode_query([(k, v) for k, v in q]),
            }
            for q in queries
        ],
        "plain_query": plain_out,
        "bitget_sign": [
            {
                "timestamp": t,
                "method": m,
                "path": p,
                "body": b,
                "sign": bitget.sign(secret, t, m, p, b),
            }
            for t, m, p, b in (
                ("1795000000000", "GET", "/api/v3/account/settings", ""),
                (
                    "1795000000000",
                    "POST",
                    "/api/v3/trade/place-order",
                    '{"category":"USDT-FUTURES","symbol":"BTCUSDT"}',
                ),
                ("1795000000", "GET", "/user/verify", ""),
            )
        ],
        "ids": [
            {
                "client_order_id": cid,
                "cloid": wire.cloid_of(cid),
                "from_cloid": wire.client_id_of_cloid(wire.cloid_of(cid)),
                "compact": wire.compact_id_of(cid),
                "from_compact": wire.client_id_of_compact(
                    wire.compact_id_of(cid)
                ),
                "index48": wire.index_of(cid, 48),
            }
            for cid in ids
        ],
        "decimals": [
            {"text": t, "wire": wire.text(wire.dec(t))}
            for t in ("0.0010", "95000", "1E+2", "-0.5", "0", "123.4500")
        ],
    }


def main(argv: list[str]) -> int:
    """Writes ``<venue>-goldens.json`` and ``venue-vectors.json``.

    Args:
        argv: ``[fixtures_dir]`` or ``[fixtures_dir, venue...]``.

    Returns:
        Exit status.
    """
    if not argv:
        sys.stderr.write(f"{__doc__}\n")
        return 2
    defaults = ws.run_private_stream.__kwdefaults__ or {}
    defaults["jitter"] = lambda: JITTER
    ws.run_private_stream.__kwdefaults__ = defaults
    out = pathlib.Path(argv[0])
    out.mkdir(parents=True, exist_ok=True)
    tools = pathlib.Path(__file__).resolve().parent
    if str(tools) not in sys.path:
        sys.path.insert(0, str(tools))
    for venue in argv[1:] or VENUES:
        module = importlib.import_module(
            f"execution_venue_golden_cases.{venue}"
        )
        cases = [asyncio.run(run_case(c)) for c in module.cases()]
        recorded = {"now_ms": NOW_MS, "account_id": ACCOUNT, "cases": cases}
        if hasattr(module, "vectors"):
            recorded["vectors"] = module.vectors()
        target = out / f"{venue}-goldens.json"
        target.write_text(
            json.dumps(
                recorded,
                indent=1,
                ensure_ascii=False,
            )
            + "\n"
        )
        # A case module may add fixtures (Lighter's signer vectors).
        for name, data in getattr(module, "fixtures", dict)().items():
            (out / name).write_text(
                json.dumps(data, indent=1, ensure_ascii=False) + "\n"
            )
    (out / "venue-vectors.json").write_text(
        json.dumps(vectors(), indent=1, ensure_ascii=False) + "\n"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
