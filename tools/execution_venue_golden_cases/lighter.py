# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Lighter golden cases and native signer vectors (fake keys only).

The cases run the Python adapter with the official ``lighter-sdk`` native
signer, so every transaction and auth token in the goldens is the real
signer's output. Two things about the signer shape the goldens:

* Schnorr signatures use a random nonce, and the signer stamps
  ``ExpiredAt`` (and the 28-day default ``OrderExpiry``) from its own wall
  clock, which no fake clock reaches. The Rust replay therefore verifies
  ``Sig`` and checks the time fields instead of comparing them, and the
  signer vectors (``lighter-signer-vectors.json``) prove byte-for-byte
  parity: the Rust tests recover each signature's nonce with the fake key
  and re-sign.
* ``check_client`` and auth tokens run inside the signer. ``check_client``
  fetches ``/api/v1/apikeys`` with Go's own HTTP client, so these cases
  point the signer at a local server that answers from the case's script
  and records the request in order. Auth tokens get the adapter's manual
  wall clock as ``timestamp``, which equals ``time.time()`` in production.

The signer caches registered public keys per ``(account, key index)`` for
the whole process, so every case that negotiates uses its own account
index. No real venue is called; every key is an obviously fake pattern.
"""

from __future__ import annotations

import asyncio
import hashlib
import http.server
import importlib
import json
import pathlib
import re
import threading
from typing import Any

import httpx

from joseph_execution.adapters.venues import lighter
from joseph_execution.adapters.venues import wire

VENUE = "lighter"
NOW_S = 1_795_000_000
"""Wall clock of every case in seconds (the generator's ``NOW_MS``)."""
CID = "j0123456789abcdef0123456789abcd"
INSTRUMENT = "lighter:perp:BTC"
KEY = "11" * 40
"""Obviously fake API private key (40 bytes of 0x11)."""
KEYS = {"api_private_key": KEY, "account_index": "21", "api_key_index": "4"}
VECTOR_KEYS = [
    KEY,
    "0x" + "ab" * 40,
    "ff" * 40,
    "0x0x" + "22" * 40,
    "01" + "00" * 39,
]
"""Fake keys of the signer vectors: plain, ``0x``-prefixed and above the
group order (reduced), doubly prefixed (both layers strip ``0x``) and the
scalar 1."""
BOOKS = {
    "code": 200,
    "order_books": [
        {
            "symbol": "ETH",
            "market_id": 0,
            "market_type": "perp",
            "supported_size_decimals": 4,
            "supported_price_decimals": 2,
        },
        {
            "symbol": "BTC",
            "market_id": 1,
            "market_type": "perp",
            "supported_size_decimals": 5,
            "supported_price_decimals": 1,
        },
        {
            "symbol": "ETH/USDC",
            "market_id": 2048,
            "market_type": "spot",
            "supported_size_decimals": 4,
            "supported_price_decimals": 2,
        },
    ],
}


class _LocalVenue:
    """A local HTTP server answering the native signer's own requests.

    Attributes:
        url: ``http://127.0.0.1:<port>``.
        venue: Golden venue (``Venue``) answering and recording requests;
            ``None`` uses ``static``.
        static: ``(status, body)`` answered when ``venue`` is ``None``.
    """

    def __init__(self) -> None:
        """Starts the server on a free port in a daemon thread."""
        self.venue: Any = None
        self.static: tuple[int, str] = (200, "{}")
        outer = self

        class Handler(http.server.BaseHTTPRequestHandler):
            """Delegates GET requests to the server's current answerer."""

            def do_GET(self) -> None:
                """Answers one GET."""
                status, headers, body = outer.answer(
                    self.path, dict(self.headers.items())
                )
                self.send_response(status)
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *args: Any) -> None:
                """Keeps the generator quiet.

                Args:
                    *args: Ignored.
                """
                del args

        self._server = http.server.ThreadingHTTPServer(
            ("127.0.0.1", 0), Handler
        )
        threading.Thread(target=self._server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self._server.server_address[1]}"

    def answer(
        self, path: str, headers: dict[str, str]
    ) -> tuple[int, dict[str, str], bytes]:
        """Answers ``GET path`` from the golden script or the static answer.

        Args:
            path: Path with query string.
            headers: Request headers.

        Returns:
            Status, headers and body.
        """
        if self.venue is None:
            status, text = self.static
            return status, {}, text.encode()
        request = httpx.Request(
            "GET", f"{lighter.REST_URL}{path}", headers=headers
        )
        try:
            reply = self.venue.handle(request)
        except AssertionError as err:
            return 599, {}, str(err).encode()
        return reply.status_code, dict(reply.headers), reply.content


_LOCAL: _LocalVenue | None = None


def local() -> _LocalVenue:
    """Returns the process-wide local server, starting it once.

    Returns:
        Server.
    """
    global _LOCAL  # noqa: PLW0603 - one server per generator process
    if _LOCAL is None:
        _LOCAL = _LocalVenue()
    return _LOCAL


class ClockedSigner:
    """The native signer with the adapter's wall clock for auth tokens."""

    def __init__(self, native: Any, wall: Any) -> None:
        """Wraps ``native``.

        Args:
            native: ``lighter.SignerClient``.
            wall: Manual wall clock of the case.
        """
        self._native = native
        self._wall = wall

    def create_auth_token_with_expiry(
        self, deadline: int = 600, *, api_key_index: int = 255
    ) -> tuple[str | None, str | None]:
        """Creates a token at the case's wall clock.

        Args:
            deadline: Lifetime in seconds.
            api_key_index: Key index.

        Returns:
            ``(token, error)``.
        """
        result: tuple[str | None, str | None] = (
            self._native.create_auth_token_with_expiry(
                deadline,
                timestamp=self._wall.now_ms() // 1000,
                api_key_index=api_key_index,
            )
        )
        return result

    def __getattr__(self, name: str) -> Any:
        """Delegates everything else to the native signer.

        Args:
            name: Attribute.

        Returns:
            The native attribute.
        """
        return getattr(self._native, name)


def adapter_kwargs(venue: Any, wall: Any) -> dict[str, Any]:
    """Returns the adapter's native signer factory for one case.

    Args:
        venue: The case's scripted venue (answers ``/api/v1/apikeys``).
        wall: The case's manual wall clock.

    Returns:
        ``{"signer_factory": ...}``.
    """
    server = local()

    def factory(
        url: str, account: int, key_index: int, key: str, chain: int
    ) -> lighter.Signer:
        """Builds the native signer against the local server.

        Args:
            url: Ignored REST URL (the local server answers instead).
            account: Account index.
            key_index: API key index.
            key: Fake private key.
            chain: Chain id.

        Returns:
            Signer.
        """
        del url
        server.venue = venue
        native = lighter.sdk_signer(server.url, account, key_index, key, chain)
        return ClockedSigner(native, wall)

    return {"signer_factory": factory}


def public_key(key: str, account: int, key_index: int) -> str:
    """Returns the public key the native signer derives from ``key``.

    Args:
        key: Fake private key.
        account: Account index (not used by any case).
        key_index: API key index.

    Returns:
        80 lowercase hex digits.
    """
    return asyncio.run(_public_key(key, account, key_index))


async def _public_key(key: str, account: int, key_index: int) -> str:
    """Returns the public key the native signer derives from ``key``.

    The signer's ``check_client`` names its own key when the registered one
    differs, so a local answer with a wrong key reveals it.

    Args:
        key: Fake private key.
        account: Account index (not used by any case).
        key_index: API key index.

    Returns:
        80 lowercase hex digits.

    Raises:
        AssertionError: When the signer does not name its key.
    """
    server = local()
    server.venue = None
    server.static = (
        200,
        json.dumps(
            {
                "code": 200,
                "api_keys": [{"api_key_index": key_index, "public_key": "00"}],
            }
        ),
    )
    signer = _signer(key, account, key_index, 304)
    problem = signer.check_client()
    await signer.close()
    found = re.search(r"ownPubKey: ([0-9a-f]{80})", problem or "")
    if found is None:
        raise AssertionError(f"no public key in {problem!r}")
    return found.group(1)


def _signer(key: str, account: int, key_index: int, chain: int) -> Any:
    """Builds a native signer against the local server.

    Args:
        key: Fake private key.
        account: Account index.
        key_index: API key index.
        chain: Chain id.

    Returns:
        ``SignerClient``.
    """
    return lighter.sdk_signer(local().url, account, key_index, key, chain)


def answer(
    method: str, path: str, body: Any, status: int = 200
) -> dict[str, Any]:
    """Builds one scripted exchange.

    Args:
        method: Expected method.
        path: Expected path.
        body: Answer body (JSON value or raw text).
        status: Answer status.

    Returns:
        Script entry.
    """
    return {
        "method": method,
        "path": path,
        "status": status,
        "headers": {},
        "body": body,
    }


def get(path: str, body: Any, status: int = 200) -> dict[str, Any]:
    """Scripts a GET.

    Args:
        path: Path.
        body: Answer body.
        status: Answer status.

    Returns:
        Script entry.
    """
    return answer("GET", path, body, status)


ROOT = get("/", {"status": 200, "network_id": 1, "timestamp": NOW_S})
ORDER_BOOKS = get("/api/v1/orderBooks", BOOKS)


def nonce(value: int) -> dict[str, Any]:
    """Scripts ``GET /api/v1/nextNonce``.

    Args:
        value: Nonce.

    Returns:
        Script entry.
    """
    return get("/api/v1/nextNonce", {"code": 200, "nonce": value})


def send(body: Any = None, status: int = 200) -> dict[str, Any]:
    """Scripts ``POST /api/v1/sendTx``.

    Args:
        body: Answer; an acceptance with a fixed ``tx_hash`` by default.
        status: Answer status.

    Returns:
        Script entry.
    """
    if body is None:
        body = {"code": 200, "message": "{}", "tx_hash": "0xfeed"}
    return answer("POST", "/api/v1/sendTx", body, status)


def refused(code: int, message: str, status: int = 400) -> dict[str, Any]:
    """Scripts a refused ``sendTx``.

    Args:
        code: Lighter error code.
        message: Message.
        status: HTTP status.

    Returns:
        Script entry.
    """
    return send({"code": code, "message": message}, status)


def account(**over: Any) -> dict[str, Any]:
    """Scripts ``GET /api/v1/account``.

    Args:
        **over: Fields of the account object.

    Returns:
        Script entry.
    """
    row = {
        "account_index": 21,
        "total_asset_value": "78717.29",
        "available_balance": "77431.24",
        "positions": [
            {
                "market_id": 1,
                "symbol": "BTC",
                "sign": -1,
                "position": "0.5",
                "avg_entry_price": "1704.29",
            },
            {
                "market_id": 0,
                "symbol": "ETH",
                "sign": 1,
                "position": "0",
                "avg_entry_price": "0",
            },
        ],
        **over,
    }
    return get("/api/v1/account", {"code": 200, "accounts": [row]})


def api_keys(account_index: int, *keys: tuple[int, str]) -> dict[str, Any]:
    """Scripts ``GET /api/v1/apikeys`` (fetched by the native signer).

    Args:
        account_index: Account index.
        *keys: ``(api_key_index, public_key)`` pairs.

    Returns:
        Script entry.
    """
    return get(
        "/api/v1/apikeys",
        {
            "code": 200,
            "api_keys": [
                {
                    "account_index": account_index,
                    "api_key_index": index,
                    "nonce": 3,
                    "public_key": key,
                }
                for index, key in keys
            ],
        },
    )


def orders(
    *rows: dict[str, Any], path: str = "/api/v1/accountOrders"
) -> dict[str, Any]:
    """Scripts an order list answer.

    Args:
        *rows: Order objects.
        path: ``accountOrders`` or ``accountActiveOrders``.

    Returns:
        Script entry.
    """
    return get(path, {"code": 200, "orders": list(rows)})


def order_row(cid: str = CID, **over: Any) -> dict[str, Any]:
    """Builds an order object of ``cid``.

    Args:
        cid: Client order id.
        **over: Replaced fields.

    Returns:
        Order object.
    """
    return {
        "order_index": 281474976710656,
        "client_order_index": wire.index_of(cid, 48),
        "market_index": 1,
        "status": "open",
        "initial_base_amount": "0.001",
        "filled_base_amount": "0.0004",
        "remaining_base_amount": "0.0006",
        "price": "150000.5",
        "trigger_price": "0",
        "updated_at": NOW_S - 5,
        **over,
    }


def request(**over: Any) -> dict[str, Any]:
    """Builds a submit request (GTC limit sell of 0.001 BTC at 150000.5).

    Args:
        **over: Fields to replace.

    Returns:
        Request arguments.
    """
    fields: dict[str, Any] = {
        "instrument_id": INSTRUMENT,
        "client_order_id": CID,
        "side": "sell",
        "order_type": "limit",
        "quantity_base": "0.001",
        "time_in_force": "GTC",
        "reduce_only": False,
        "limit_price": "150000.5",
        "margin_mode": "cross",
    }
    fields.update(over)
    return fields


def step(op: str, **args: Any) -> dict[str, Any]:
    """Builds one step.

    Args:
        op: Port call.
        **args: Arguments.

    Returns:
        Step.
    """
    return {"op": op, "args": args}


def known(cid: str = CID, order_type: str = "limit") -> dict[str, Any]:
    """Builds a directory entry on BTC.

    Args:
        cid: Client order id.
        order_type: Order type.

    Returns:
        Known order.
    """
    return {
        "client_order_id": cid,
        "instrument_id": INSTRUMENT,
        "order_type": order_type,
        "exchange_order_id": None,
    }


def case(
    name: str, steps: list[dict[str, Any]], **fields: Any
) -> dict[str, Any]:
    """Builds a case with the fake keys unless overridden.

    Args:
        name: Case name.
        steps: Steps.
        **fields: ``http``, ``ws``, ``known``, ``options``, ``credentials``.

    Returns:
        Case (with the native signer factory).
    """
    return {
        "name": name,
        "venue": VENUE,
        "credentials": fields.pop("credentials", KEYS),
        "steps": steps,
        "adapter_kwargs": adapter_kwargs,
        **fields,
    }


def keys_of(index: int, **over: str) -> dict[str, str]:
    """Returns the fake credentials of account ``index``.

    Args:
        index: Account index.
        **over: Replaced fields.

    Returns:
        Credentials.
    """
    return {**KEYS, "account_index": str(index), **over}


def negotiation_cases() -> list[dict[str, Any]]:
    """Returns gate, credential and capability negotiation cases.

    Returns:
        Cases.
    """
    own = public_key(KEY, 9001, 4)
    other = public_key("ab" * 40, 9002, 4)
    return [
        case(
            "gate_off_refuses_trading_but_reads",
            [
                step("capabilities"),
                step("health"),
                step("submit_order", **request()),
                step("amend_order", client_order_id=CID, limit_price="1"),
                step("account_snapshot"),
            ],
            options={"live_trading_enabled": False},
            http=[account()],
        ),
        case(
            "no_credentials",
            [
                step("capabilities"),
                step("submit_order", **request()),
                step("cancel_order", client_order_id=CID),
            ],
            credentials=None,
        ),
        case(
            "incomplete_credentials",
            [step("capabilities"), step("cancel_order", client_order_id=CID)],
            credentials={"api_private_key": KEY, "account_index": "21"},
        ),
        case(
            "reserved_key_index",
            [step("capabilities"), step("submit_order", **request())],
            credentials=keys_of(21, api_key_index="2"),
        ),
        case(
            "non_integer_indexes",
            [step("capabilities")],
            credentials=keys_of(21, account_index=" x"),
        ),
        case(
            "negative_account_index",
            [step("capabilities")],
            credentials=keys_of(-1),
        ),
        case(
            "account_zero_refused",
            [step("capabilities"), step("account_snapshot")],
            credentials=keys_of(0),
        ),
        case(
            "malformed_key_refused_by_the_signer",
            [step("capabilities"), step("submit_order", **request())],
            credentials=keys_of(30, api_private_key="11" * 39),
            http=[ROOT, ORDER_BOOKS],
        ),
        case(
            "mainnet_negotiation_and_caches",
            [step("capabilities"), step("health"), step("capabilities")],
            credentials=keys_of(31, api_private_key="0x" + KEY),
            http=[ROOT, api_keys(31, (0, other), (4, own)), account()],
        ),
        case(
            "registered_key_differs",
            [
                step("capabilities"),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
            ],
            credentials=keys_of(32),
            http=[
                ROOT,
                api_keys(32, (4, other)),
                api_keys(32, (4, other)),
                ROOT,
                api_keys(32, (4, own)),
                account(),
            ],
        ),
        case(
            "key_index_not_registered",
            [step("capabilities")],
            credentials=keys_of(33),
            http=[ROOT, api_keys(33, (5, own))],
        ),
        case(
            "api_keys_error_code",
            [step("capabilities")],
            credentials=keys_of(34),
            http=[
                ROOT,
                get(
                    "/api/v1/apikeys", {"code": 21100, "message": "no account"}
                ),
                # The adapter asks again: the venue answered, so the key is
                # refused rather than unchecked.
                get(
                    "/api/v1/apikeys", {"code": 21100, "message": "no account"}
                ),
            ],
        ),
        case(
            "api_keys_http_error",
            [step("capabilities")],
            credentials=keys_of(35),
            http=[
                ROOT,
                get("/api/v1/apikeys", "upstream busy", 502),
                # The adapter asks again: a non-200 answer means the venue
                # is unavailable, not that the key is unregistered.
                get("/api/v1/apikeys", "upstream busy", 502),
            ],
        ),
        case(
            "account_not_found",
            [step("capabilities")],
            credentials=keys_of(36),
            http=[
                ROOT,
                api_keys(36, (4, own)),
                get("/api/v1/account", {"code": 200, "accounts": []}),
            ],
        ),
        case(
            "unhealthy_venue",
            [step("capabilities"), step("health")],
            http=[get("/", "<html>busy</html>", 503)],
        ),
        case(
            "testnet_negotiation",
            [step("capabilities")],
            credentials=keys_of(37, environment="testnet"),
            http=[ROOT, api_keys(37, (4, own)), account()],
        ),
    ]


def submit_cases() -> list[dict[str, Any]]:
    """Returns order placement cases.

    Returns:
        Cases.
    """
    details = get(
        "/api/v1/orderBookDetails",
        {
            "code": 200,
            "order_book_details": [
                {"symbol": "BTC", "market_id": 1, "last_trade_price": 95000}
            ],
        },
    )
    rejections = [
        (21702, "invalid price tick"),
        (21701, "invalid size"),
        (21600, "order not found"),
        (21120, "api key not found"),
        (21111, "not enough margin"),
        (23000, "too many requests"),
        (29999, "unknown failure"),
    ]
    return [
        case(
            "limit_orders_scale_to_integers",
            [
                step("submit_order", **request(time_in_force="POST_ONLY")),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp1",
                        side="buy",
                        time_in_force="IOC",
                        reduce_only=True,
                        quantity_base="0.00042",
                        limit_price="149000",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-x",
                        instrument_id="lighter:perp:ETH",
                        quantity_base="1.5",
                        limit_price="3000.25",
                    ),
                ),
            ],
            http=[ORDER_BOOKS, nonce(42), send(), send(), send()],
        ),
        case(
            "market_and_stop_orders_carry_worst_prices",
            [
                step(
                    "submit_order",
                    **request(
                        order_type="market", side="buy", limit_price=None
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-m",
                        order_type="market",
                        limit_price=None,
                        time_in_force="IOC",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-sl",
                        order_type="stop_market",
                        limit_price=None,
                        trigger_price="90000",
                        reduce_only=True,
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp2",
                        order_type="stop_limit",
                        side="buy",
                        limit_price="89000",
                        trigger_price="90000.3",
                    ),
                ),
            ],
            options={"market_slippage_bps": 100},
            http=[
                ORDER_BOOKS,
                details,
                nonce(1),
                send(),
                details,
                send(),
                send(),
                send(),
            ],
        ),
        case(
            "local_refusals_send_nothing",
            [
                step("submit_order", **request(time_in_force="FOK")),
                step("submit_order", **request(quantity_base="0.0000001")),
                step("submit_order", **request(quantity_base="0")),
                step("submit_order", **request(limit_price="1.25")),
                step(
                    "submit_order",
                    **request(
                        order_type="stop_market",
                        limit_price=None,
                        trigger_price="1.25",
                    ),
                ),
                step(
                    "submit_order", **request(instrument_id="lighter:perp:NOPE")
                ),
                step(
                    "submit_order", **request(instrument_id="binance:perp:BTC")
                ),
                step(
                    "submit_order",
                    **request(order_type="market", limit_price=None),
                ),
            ],
            http=[
                ORDER_BOOKS,
                get(
                    "/api/v1/orderBookDetails",
                    {"code": 200, "order_book_details": [{}]},
                ),
            ],
        ),
        case(
            "nonce_resync_rejections_and_unknown_outcomes",
            [
                step("submit_order", **request()),
                step("submit_order", **request(client_order_id=f"{CID}-a")),
                step("submit_order", **request(client_order_id=f"{CID}-b")),
                step("submit_order", **request(client_order_id=f"{CID}-c")),
                step("submit_order", **request(client_order_id=f"{CID}-d")),
            ],
            http=[
                ORDER_BOOKS,
                nonce(5),
                refused(21104, "invalid nonce"),
                nonce(9),
                send(),
                refused(21739, "not enough margin to create the order"),
                answer("POST", "/api/v1/sendTx", "bad gateway", 502),
                nonce(12),
                refused(21105, "nonce too high"),
                nonce(13),
                refused(21104, "invalid nonce"),
                # The rejected nonce 13 is never used again.
                nonce(14),
                send(),
            ],
        ),
        case(
            "venue_rejections_map_to_errors",
            [
                step(
                    "submit_order",
                    **request(client_order_id=f"{CID}-{code}"),
                )
                for code, _ in rejections
            ]
            + [
                step("submit_order", **request(client_order_id=f"{CID}-s")),
                step("submit_order", **request(client_order_id=f"{CID}-t")),
                step("advance", seconds=11.0),
                step("submit_order", **request(client_order_id=f"{CID}-u")),
            ],
            http=[ORDER_BOOKS, nonce(7)]
            + [refused(code, text) for code, text in rejections]
            + [
                answer("POST", "/api/v1/sendTx", {"code": "x"}, 400),
                answer("POST", "/api/v1/sendTx", "slow down", 429),
                send({"code": 200}),
            ],
        ),
        case(
            "signer_refuses_out_of_range_amounts",
            [
                step(
                    "submit_order",
                    **request(quantity_base="3000000000", limit_price="1"),
                ),
                step("submit_order", **request(client_order_id=f"{CID}-ok")),
            ],
            http=[ORDER_BOOKS, nonce(3), send()],
        ),
        case(
            "prices_beyond_c_int_are_off_the_grid",
            [
                step("submit_order", **request(limit_price="214748364.8")),
                step(
                    "submit_order",
                    **request(
                        order_type="stop_limit",
                        limit_price="100",
                        trigger_price="214748364.8",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-max",
                        limit_price="214748364.7",
                    ),
                ),
            ],
            http=[ORDER_BOOKS, nonce(3), send()],
        ),
        case(
            "testnet_orders_sign_for_chain_300",
            [step("submit_order", **request())],
            credentials=keys_of(21, environment="testnet"),
            http=[ORDER_BOOKS, nonce(2), send()],
        ),
    ]


def order_cases() -> list[dict[str, Any]]:
    """Returns query, cancel and amend cases.

    Returns:
        Cases.
    """
    pending = f"{CID}-tp1"
    return [
        case(
            "amend_zero_values_are_refused",
            [
                step("amend_order", client_order_id=CID, limit_price="0"),
                step("amend_order", client_order_id=CID, quantity_base="0"),
                step("amend_order", client_order_id=CID, trigger_price="0"),
            ],
            known=[known()],
        ),
        case(
            "query_cancel_modify_by_client_index",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("cancel_order", client_order_id=CID),
                step("cancel_order", client_order_id=CID),
                step("amend_order", client_order_id=CID, limit_price="149000"),
                step(
                    "amend_order",
                    client_order_id=CID,
                    quantity_base="0.002",
                    trigger_price="90000.3",
                ),
                step("amend_order", client_order_id=CID, limit_price="1.25"),
                step("submit_order", **request(client_order_id=pending)),
                step("get_order_by_client_id", client_order_id=pending),
                step("get_order_by_client_id", client_order_id="j" + "e" * 30),
            ],
            known=[known(), known(pending)],
            http=[
                orders(order_row()),
                orders(order_row()),
                ORDER_BOOKS,
                nonce(1),
                send(),
                orders(order_row(status="filled")),
                orders(order_row()),
                send(),
                orders(order_row(trigger_price="0")),
                send(),
                orders(order_row()),
                send({"code": 200, "tx_hash": "0xpending"}),
                orders(),
                get("/api/v1/tx", {"code": 200, "status": 1}),
                orders(),
            ],
        ),
        case(
            "cancel_and_amend_unknown_orders",
            [
                step("cancel_order", client_order_id=CID),
                step("amend_order", client_order_id=CID, limit_price="149000"),
                step("cancel_order", client_order_id=f"{CID}-x"),
                step("get_order_by_client_id", client_order_id=f"{CID}-tp9"),
            ],
            known=[known()],
            http=[
                orders(),
                orders(),
                orders(),
                orders(order_row(f"{CID}-x")),
                orders(
                    order_row(
                        f"{CID}-tp9",
                        status="canceled-expired",
                        updated_at=None,
                        timestamp=NOW_S * 1000 - 9,
                    )
                ),
            ],
        ),
        case(
            "terminal_statuses_and_foreign_indexes",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("get_order_by_client_id", client_order_id=CID),
                step("get_order_by_client_id", client_order_id=CID),
                step("get_order_by_client_id", client_order_id=CID),
            ],
            known=[known()],
            http=[
                orders(order_row(status="canceled-post-only")),
                orders(order_row(status="canceled", filled_base_amount="0")),
                orders(order_row(status="in-progress", client_order_index=7)),
                orders(order_row(status="pending", client_order_index="x")),
            ],
        ),
    ]


def read_cases() -> list[dict[str, Any]]:
    """Returns balance, position, open order and fill cases.

    Returns:
        Cases.
    """
    index = wire.index_of(CID, 48)
    trades = {
        "code": 200,
        "trades": [
            {
                "trade_id": 77,
                "price": "100",
                "size": "0.5",
                "usd_amount": "50",
                "ask_account_id": 21,
                "bid_account_id": 9,
                "ask_client_id": index,
                "is_maker_ask": True,
                "maker_fee": 28,
                "taker_fee": 200,
                "timestamp": NOW_S * 1000 - 1000,
            },
            {
                "trade_id": 78,
                "price": "100",
                "size": "1",
                "ask_account_id": 5,
                "bid_account_id": 9,
            },
            {
                "trade_id": 79,
                "price": "100",
                "size": "1",
                "ask_account_id": 21,
                "ask_client_id": 12345,
                "timestamp": NOW_S * 1000,
            },
            {
                "trade_id": 80,
                "price": "101",
                "size": "2",
                "usd_amount": "0",
                "ask_account_id": 7,
                "bid_account_id": 21,
                "bid_client_id": index,
                "is_maker_ask": True,
                "maker_fee": 0,
                "taker_fee": 300,
                "timestamp": NOW_S - 5,
            },
            {
                "trade_id": 81,
                "price": "1",
                "size": "1",
                "ask_account_id": 21,
                "ask_client_id": index,
                "timestamp": 1,
            },
        ],
    }
    return [
        case(
            "reads_balances_positions_orders_and_fills",
            [
                step("account_snapshot"),
                step("list_positions"),
                step("list_open_orders"),
                step("list_recent_fills", since_ms=NOW_S * 1000 - 60_000),
                step("advance", ms=24_900_000),
                step("list_open_orders"),
            ],
            known=[known()],
            http=[
                account(),
                account(),
                orders(
                    {
                        "order_index": 9,
                        "client_order_index": index,
                        "status": "open",
                        "filled_base_amount": "0",
                        "timestamp": NOW_S,
                    },
                    {
                        "order_index": 10,
                        "client_order_index": 99,
                        "status": "open",
                    },
                    path="/api/v1/accountActiveOrders",
                ),
                get("/api/v1/trades", trades),
                orders(path="/api/v1/accountActiveOrders"),
            ],
        ),
        case(
            "unknown_account_and_errors",
            [
                step("account_snapshot"),
                step("list_open_orders"),
                step("list_positions"),
            ],
            http=[
                get("/api/v1/account", {"code": 200, "accounts": None}),
                get(
                    "/api/v1/accountActiveOrders",
                    {"code": 20013, "message": "invalid auth"},
                    401,
                ),
                get("/api/v1/account", {"code": 21100, "message": "x"}, 400),
            ],
        ),
    ]


def stream_cases() -> list[dict[str, Any]]:
    """Returns private stream cases.

    Returns:
        Cases.
    """
    index = wire.index_of(CID, 48)
    resync = [
        get("/api/v1/trades", {"code": 200, "trades": []}),
        orders(path="/api/v1/accountActiveOrders"),
        account(positions=[]),
        account(positions=[]),
    ]
    order_update = {
        "channel": "account_all_orders:21",
        "type": "update/account_all_orders",
        "orders": {
            "1": [
                {
                    "order_index": 3,
                    "client_order_index": index,
                    "status": "canceled-post-only",
                    "filled_base_amount": "0",
                    "timestamp": NOW_S + 1,
                }
            ]
        },
    }
    trade_map = {
        "type": "update/account_all_trades",
        "trades": {
            "1": [
                {
                    "trade_id": 1,
                    "price": "100",
                    "size": "0.1",
                    "ask_account_id": 21,
                    "ask_client_id": index,
                    "is_maker_ask": False,
                    "taker_fee": 200,
                    "timestamp": NOW_S * 1000 + 2000,
                }
            ]
        },
    }
    trade_list = {
        "type": "subscribed/account_all_trades",
        "trades": [
            {
                "trade_id": 2,
                "price": "100",
                "size": "0.1",
                "bid_account_id": 21,
                "bid_client_id": index,
                "is_maker_ask": True,
                "maker_fee": 20,
                "timestamp": NOW_S * 1000 + 3000,
            },
            {"trade_id": 3, "ask_account_id": 8, "bid_account_id": 9},
        ],
    }
    positions_map = {
        "type": "update/account_all_positions",
        "positions": {
            "1": {
                "market_id": 1,
                "sign": 1,
                "position": "0.2",
                "avg_entry_price": "95000",
            },
            "0": {
                "market_id": 0,
                "symbol": "ETH",
                "sign": -1,
                "position": "3",
                "avg_entry_price": "",
            },
        },
    }
    positions_list = {
        "type": "update/account_all_positions",
        "positions": [
            {
                "market_id": 77,
                "sign": 1,
                "position": "0",
                "avg_entry_price": "0",
            }
        ],
    }
    return [
        case(
            "private_stream_subscribes_with_auth",
            [step("stream", count=100)],
            known=[known()],
            # The login loads the markets; the parser does no I/O.
            http=[ORDER_BOOKS, *resync, *resync],
            ws=[
                {
                    "frames": [
                        '{"type":"connected","session_id":"s"}',
                        order_update,
                        trade_map,
                        trade_list,
                        positions_map,
                        positions_list,
                        {"error": {"code": 30009, "message": "slow down"}},
                        '{"type":"pong"}',
                        "not json",
                        "[1, 2]",
                    ],
                    "error": True,
                },
                {"frames": [order_update]},
            ],
        ),
        case(
            "private_stream_auth_refused",
            [step("stream", count=10)],
            http=[ORDER_BOOKS, *resync],
            ws=[
                {
                    "frames": [
                        '{"type":"connected"}',
                        {"error": {"code": 20013, "message": "invalid auth"}},
                    ]
                }
            ],
        ),
        case(
            "private_stream_testnet_url",
            [step("stream", count=4)],
            credentials=keys_of(21, environment="testnet"),
            http=[ORDER_BOOKS, *resync],
            ws=[{"frames": []}],
        ),
    ]


def cases() -> list[dict[str, Any]]:
    """Returns every Lighter case.

    Returns:
        Cases.
    """
    return (
        negotiation_cases()
        + submit_cases()
        + order_cases()
        + read_cases()
        + stream_cases()
    )


async def _sign(key: str, chain: int, call: dict[str, Any]) -> dict[str, Any]:
    """Runs one native signing call and records it.

    Args:
        key: Fake private key.
        chain: Chain id.
        call: ``method``, ``args``, ``nonce`` and ``account``/``key_index``.

    Returns:
        The call with ``tx_type``, ``tx_info``, ``tx_hash`` and ``error``.
    """
    signer = _signer(key, call["account"], call["key_index"], chain)
    method = getattr(signer, f"sign_{call['method']}_order")
    tx_type, tx_info, tx_hash, error = method(
        *call["args"], nonce=call["nonce"], api_key_index=call["key_index"]
    )
    await signer.close()
    return {
        **call,
        "chain_id": chain,
        "tx_type": tx_type,
        "tx_info": tx_info,
        "tx_hash": tx_hash,
        "error": error,
    }


def signer_vectors() -> dict[str, Any]:
    """Records the native signer's keys, tokens and transactions.

    Returns:
        Vectors (fake keys; signatures are randomized, see the module doc).
    """
    return asyncio.run(_signer_vectors())


async def _signer_vectors() -> dict[str, Any]:
    """Records the native signer's keys, tokens and transactions.

    The SDK client opens an aiohttp session, which needs a running loop.

    Returns:
        Vectors.
    """
    sdk = importlib.import_module("lighter.signer_client")
    folder = pathlib.Path(str(sdk.__file__)).parent / "signers"
    library = folder / "lighter-signer-linux-amd64.so"
    keys: list[dict[str, Any]] = []
    for number, key in enumerate(VECTOR_KEYS):
        keys.append(
            {
                "private_key": key,
                "account_index": 7 + number,
                "api_key_index": 5,
                "public_key": await _public_key(key, 8000 + number, 5),
            }
        )
    tokens = []
    for entry in keys:
        signer = _signer(entry["private_key"], entry["account_index"], 5, 304)
        for deadline, now in ((25_200, NOW_S), (600, 1), (0, NOW_S)):
            token, error = signer.create_auth_token_with_expiry(
                deadline, timestamp=now, api_key_index=5
            )
            tokens.append(
                {
                    "private_key": entry["private_key"],
                    "account_index": entry["account_index"],
                    "api_key_index": 5,
                    "deadline": deadline + now,
                    "token": token,
                    "error": error,
                }
            )
        await signer.close()
    idx = wire.index_of(CID, 48)
    calls = [
        ("create", [1, idx, 100, 1500005, True, 0, 2, False, 0, -1]),
        ("create", [1, idx, 42, 1490000, False, 0, 0, True, 0, 0]),
        (
            "create",
            [0, idx, 15000, 300025, False, 0, 1, False, 0, NOW_S * 1000],
        ),
        ("create", [1, idx, 100, 959500, False, 1, 0, False, 0, 0]),
        ("create", [1, idx, 100, 891000, True, 2, 0, True, 900000, -1]),
        ("create", [1, idx, 100, 890000, False, 3, 1, False, 900003, -1]),
        ("create", [1, idx, 100, 2**31 + 7, True, 0, 1, False, 0, -1]),
        (
            "create",
            [4096, (1 << 48) - 1, (1 << 48) - 1, 1, True, 0, 1, False, 0, -1],
        ),
        ("cancel", [1, idx]),
        ("cancel", [1, 281474976710656]),
        ("modify", [1, idx, 60, 1490000, 0]),
        ("modify", [1, idx, 200, 1490000, 900000]),
        ("modify", [1, idx, 0, 12, 0]),
    ]
    errors = [
        ("create", [1, idx, 0, 1500005, True, 0, 1, False, 0, -1]),
        ("create", [1, idx, 100, 0, True, 0, 1, False, 0, -1]),
        ("create", [255, idx, 100, 1, True, 0, 1, False, 0, -1]),
        ("create", [1, 1 << 48, 100, 1, True, 0, 1, False, 0, -1]),
        ("create", [1, idx, 1 << 48, 1, True, 0, 1, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 1, 0, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 1, 1, False, 0, 0]),
        ("create", [1, idx, 100, 1, True, 2, 0, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 3, 1, False, 9, 0]),
        ("create", [1, idx, 100, 1, True, 0, 0, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 0, 1, False, 0, 0]),
        ("create", [1, idx, 100, 1, True, 9, 1, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 0, 3, False, 0, -1]),
        ("create", [1, idx, 100, 1, True, 0, 1, False, 5, -1]),
        ("cancel", [1, 0]),
        ("cancel", [-1, 5]),
        ("cancel", [1, 1 << 60]),
        ("modify", [1, idx, 100, 0, 0]),
        ("modify", [1, 0, 100, 1, 0]),
        ("modify", [1, idx, 1 << 48, 1, 0]),
        ("modify", [255, idx, 100, 1, 0]),
    ]
    transactions = []
    for number, (method, args) in enumerate(calls + errors):
        entry = keys[number % len(keys)]
        chain = 300 if number % 3 == 2 else 304
        transactions.append(
            await _sign(
                entry["private_key"],
                chain,
                {
                    "method": method,
                    "args": args,
                    "nonce": number * 7,
                    "account": entry["account_index"],
                    "key_index": 5,
                },
            )
        )
    creation = []
    for key, account_index in (
        ("11" * 39, 7),
        ("0x", 7),
        ("zz" * 40, 7),
        (KEY, 0),
        (KEY, -3),
    ):
        try:
            await _signer(key, account_index, 5, 304).close()
            outcome = None
        except Exception as err:  # noqa: BLE001 - recorded as the vector
            outcome = f"{type(err).__name__}: {err}"
        creation.append(
            {
                "private_key": key,
                "account_index": account_index,
                "error": outcome,
            }
        )
    return {
        "sdk": "lighter-sdk 1.1.9",
        "signer_library": library.name,
        "signer_sha256": hashlib.sha256(library.read_bytes()).hexdigest(),
        "lighter_go_commit": "e8687faa091ae78de3da78fc338a11c48b4de87e",
        "keys": keys,
        "auth_tokens": tokens,
        "transactions": transactions,
        "signer_creation": creation,
    }


def fixtures() -> dict[str, Any]:
    """Returns extra fixtures written next to the goldens.

    Returns:
        ``{file name: JSON value}``.
    """
    return {"lighter-signer-vectors.json": signer_vectors()}
