# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Bitget UTA golden cases (documented response shapes, fake keys)."""

from __future__ import annotations

from typing import Any

VENUE = "bitget"
CID = "j0123456789abcdef0123456789abcd"
SL = f"{CID}-sl"
SL_VENUE = "s0123456789abcdef0123456789abcd"
TP_VENUE = "t10123456789abcdef0123456789abcd"
INSTRUMENT = "bitget:perp:BTCUSDT"
KEYS = {
    "api_key": "fake-api-key",
    "api_secret": "fake-secret",
    "passphrase": "fake-passphrase",
}


def answer(
    method: str,
    path: str,
    body: Any,
    status: int = 200,
    headers: dict[str, str] | None = None,
) -> dict[str, Any]:
    """Builds one scripted exchange.

    Args:
        method: Expected method.
        path: Expected path.
        body: Answer body (JSON value, raw text or ``None``).
        status: Answer status.
        headers: Answer headers.

    Returns:
        Script entry.
    """
    return {
        "method": method,
        "path": path,
        "status": status,
        "headers": headers or {},
        "body": body,
    }


def ok(method: str, path: str, data: Any) -> dict[str, Any]:
    """Scripts a successful (``00000``) answer.

    Args:
        method: Expected method.
        path: Expected path.
        data: Value of ``data``.

    Returns:
        Script entry.
    """
    return answer(
        method,
        path,
        {"code": "00000", "msg": "success", "requestTime": 1, "data": data},
    )


def fail(
    method: str, path: str, code: str, msg: str, status: int = 400
) -> dict[str, Any]:
    """Scripts a Bitget error answer.

    Args:
        method: Expected method.
        path: Expected path.
        code: Venue error code.
        msg: Message.
        status: HTTP status.

    Returns:
        Script entry.
    """
    return answer(
        method,
        path,
        {"code": code, "msg": msg, "requestTime": 1, "data": None},
        status,
    )


def time() -> dict[str, Any]:
    """Scripts ``GET /api/v3/market/time``.

    Returns:
        Script entry.
    """
    return ok("GET", "/api/v3/market/time", {"serverTime": "1795000000000"})


def settings(hold: str = "one_way_mode", mode: str = "unified") -> dict:
    """Scripts ``GET /api/v3/account/settings`` (BTCUSDT 3x cross).

    Args:
        hold: ``holdMode``.
        mode: ``accountMode``.

    Returns:
        Script entry.
    """
    return ok(
        "GET",
        "/api/v3/account/settings",
        {
            "accountMode": mode,
            "holdMode": hold,
            "symbolConfigList": [
                {
                    "category": "USDT-FUTURES",
                    "symbol": "BTCUSDT",
                    "marginMode": "crossed",
                    "leverage": "3",
                },
                {
                    "category": "SPOT",
                    "symbol": "ETHUSDT",
                    "marginMode": "isolated",
                    "leverage": "2",
                },
            ],
        },
    )


def order_row(
    status: str = "live",
    filled: str = "0",
    order_id: str = "1288888888888888888",
    venue_id: str = CID,
) -> dict[str, Any]:
    """Builds an ``order-info`` object.

    Args:
        status: ``orderStatus``.
        filled: ``cumExecQty``.
        order_id: Venue order id.
        venue_id: ``clientOid``.

    Returns:
        Order object.
    """
    return {
        "category": "USDT-FUTURES",
        "symbol": "BTCUSDT",
        "orderId": order_id,
        "clientOid": venue_id,
        "price": "50000",
        "qty": "0.002",
        "orderStatus": status,
        "side": "buy",
        "cumExecQty": filled,
        "avgPrice": "0",
        "cancelReason": "",
        "createdTime": "1795000000000",
        "updatedTime": "1795000000500",
    }


def placed(order_id: str = "1288888888888888888", venue_id: str = CID) -> dict:
    """Scripts a ``place-order`` answer.

    Args:
        order_id: Venue order id.
        venue_id: ``clientOid``.

    Returns:
        Script entry.
    """
    return ok(
        "POST",
        "/api/v3/trade/place-order",
        {"orderId": order_id, "clientOid": venue_id},
    )


def request(**over: Any) -> dict[str, Any]:
    """Builds a submit request (GTC limit buy 0.002 @ 50000, 3x cross).

    Args:
        **over: Fields to replace.

    Returns:
        Request arguments.
    """
    fields: dict[str, Any] = {
        "instrument_id": INSTRUMENT,
        "client_order_id": CID,
        "side": "buy",
        "order_type": "limit",
        "quantity_base": "0.002",
        "time_in_force": "GTC",
        "reduce_only": False,
        "limit_price": "50000",
        "leverage": "3",
        "margin_mode": "cross",
    }
    fields.update(over)
    return fields


def market(**over: Any) -> dict[str, Any]:
    """Builds a reduce-only market submit request.

    Args:
        **over: Fields to replace.

    Returns:
        Request arguments.
    """
    fields: dict[str, Any] = {
        "order_type": "market",
        "limit_price": None,
        "reduce_only": True,
    }
    fields.update(over)
    return request(**fields)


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
    """Builds a directory entry on BTCUSDT.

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
    }


def case(name: str, steps: list[dict], **fields: Any) -> dict[str, Any]:
    """Builds a case with the fake keys unless overridden.

    Args:
        name: Case name.
        steps: Steps.
        **fields: ``http``, ``ws``, ``known``, ``options``, ``credentials``.

    Returns:
        Case.
    """
    return {
        "name": name,
        "venue": VENUE,
        "credentials": fields.pop("credentials", KEYS),
        "steps": steps,
        **fields,
    }


def assets() -> dict[str, Any]:
    """Scripts ``GET /api/v3/account/assets``.

    Returns:
        Script entry.
    """
    return ok(
        "GET",
        "/api/v3/account/assets",
        {
            "accountEquity": "11.13919278",
            "usdtEquity": "11.13921165",
            "effEquity": "10.5",
            "imr": "2.25",
            "assets": [],
        },
    )


def negotiation_cases() -> list[dict[str, Any]]:
    """Returns gate, credential and capability negotiation cases.

    Returns:
        Cases.
    """
    return [
        case(
            "gate_off_refuses_trading_but_reads",
            [
                step("capabilities"),
                step("health"),
                step("submit_order", **request()),
                step("amend_order", client_order_id=CID, limit_price="1"),
                step("account_snapshot"),
                step("cancel_order", client_order_id=CID),
            ],
            options={"live_trading_enabled": False},
            known=[known()],
            http=[
                assets(),
                ok("POST", "/api/v3/trade/cancel-order", {"orderId": "1"}),
                ok(
                    "GET",
                    "/api/v3/trade/order-info",
                    order_row("cancelled"),
                ),
            ],
        ),
        case(
            "no_credentials",
            [
                step("capabilities"),
                step("submit_order", **request()),
                step("cancel_order", client_order_id=CID),
                step("health"),
            ],
            credentials=None,
        ),
        case(
            "incomplete_credentials",
            [step("capabilities"), step("cancel_order", client_order_id=CID)],
            credentials={"api_key": "fake-api-key", "api_secret": " "},
        ),
        case(
            "negotiation_uses_configured_leverage",
            [
                step("capabilities"),
                step("health"),
                step("capabilities"),
                step("submit_order", **request()),
            ],
            http=[time(), settings(), placed()],
        ),
        case(
            "demo_trading_sends_paptrading",
            [step("capabilities"), step("account_snapshot")],
            credentials={**KEYS, "environment": "demo"},
            http=[time(), settings(), assets()],
        ),
        case(
            "hedge_mode_and_failed_probe_cache",
            [
                step("capabilities"),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
            ],
            http=[
                time(),
                settings(hold="hedge_mode"),
                time(),
                settings(hold="hedge_mode"),
            ],
        ),
        case(
            "classic_account_refused",
            [step("capabilities")],
            http=[
                time(),
                fail(
                    "GET",
                    "/api/v3/account/settings",
                    "25245",
                    "UTA only",
                ),
            ],
        ),
        case(
            "account_upgrading",
            [step("capabilities")],
            http=[time(), settings(mode="upgrading")],
        ),
        case(
            "invalid_key",
            [step("capabilities")],
            http=[
                time(),
                fail(
                    "GET",
                    "/api/v3/account/settings",
                    "40037",
                    "Apikey does not exist",
                    401,
                ),
            ],
        ),
        case(
            "null_data_is_unreadable",
            [step("capabilities"), step("account_snapshot")],
            http=[
                time(),
                ok("GET", "/api/v3/account/settings", None),
                ok("GET", "/api/v3/account/assets", None),
            ],
        ),
        case(
            "unhealthy_venue",
            [step("capabilities"), step("health")],
            http=[
                answer("GET", "/api/v3/market/time", "<html>busy</html>", 502)
            ],
        ),
    ]


def submit_cases() -> list[dict[str, Any]]:
    """Returns order placement cases.

    Returns:
        Cases.
    """
    strategy = "/api/v3/trade/place-strategy-order"
    leverage = "/api/v3/account/set-leverage"
    rejections = [
        ("43012", "Insufficient balance", 400),
        ("40037", "Apikey does not exist", 401),
        ("25245", "UTA only", 400),
        ("40808", "Parameter verification exception", 400),
        ("43001", "The order does not exist", 400),
    ]
    errors = [
        ("429", "Too many requests", 400),
        ("40008", "Request timestamp expired", 400),
        ("40010", "Request timed out", 400),
        ("50001", "Internal error", 500),
    ]
    return [
        case(
            "limit_submit_configures_once",
            [
                step(
                    "submit_order",
                    **request(time_in_force="POST_ONLY", leverage="10"),
                ),
                step(
                    "submit_order",
                    **request(client_order_id=f"{CID}-tp1", leverage="10"),
                ),
            ],
            http=[
                ok(
                    "POST",
                    leverage,
                    {"category": "USDT-FUTURES", "symbol": "BTCUSDT"},
                ),
                placed(),
                placed("1288888888888888889", TP_VENUE),
            ],
        ),
        case(
            "isolated_sell_sets_pos_side",
            [
                step(
                    "submit_order",
                    **request(
                        side="sell",
                        margin_mode="isolated",
                        leverage="5",
                        time_in_force="IOC",
                        quantity_base="0.0100",
                        limit_price="95000.50",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id="manual-1",
                        margin_mode="isolated",
                        leverage="5",
                        time_in_force="FOK",
                    ),
                ),
            ],
            http=[
                ok("POST", leverage, {}),
                placed(),
                # The long side keeps its own isolated leverage.
                ok("POST", leverage, {}),
                ok("POST", "/api/v3/trade/place-order", None),
            ],
        ),
        case(
            "market_reduce_only",
            [step("submit_order", **market(side="sell"))],
            http=[placed()],
        ),
        case(
            "stop_market_on_mark_is_a_trigger_order",
            [
                step(
                    "submit_order",
                    **market(
                        client_order_id=SL,
                        side="sell",
                        order_type="stop_market",
                        trigger_price="45000",
                        trigger_basis="mark",
                    ),
                )
            ],
            http=[
                ok("POST", strategy, {"orderId": "77", "clientOid": SL_VENUE})
            ],
        ),
        case(
            "stop_limit_on_last_configures",
            [
                step(
                    "submit_order",
                    **request(
                        order_type="stop_limit",
                        trigger_price="51000",
                        trigger_basis="last",
                        limit_price="51500",
                        time_in_force="GTC",
                        leverage="2",
                    ),
                )
            ],
            http=[
                ok("POST", leverage, {}),
                ok("POST", strategy, {"orderId": "78"}),
            ],
        ),
        case(
            "refused_before_sending",
            [
                step(
                    "submit_order",
                    **request(order_type="market", time_in_force="POST_ONLY"),
                ),
                step("submit_order", **request(time_in_force="DAY")),
                step(
                    "submit_order",
                    **request(instrument_id="bitget:spot:BTCUSDT"),
                ),
            ],
        ),
        case(
            "venue_rejections_and_errors",
            [step("submit_order", **market()) for _ in rejections + errors]
            + [step("submit_order", **market())],
            http=[
                fail("POST", "/api/v3/trade/place-order", c, m, s)
                for c, m, s in rejections + errors
            ]
            + [
                answer(
                    "POST",
                    "/api/v3/trade/place-order",
                    None,
                    429,
                    {"Retry-After": "1"},
                )
            ],
        ),
        case(
            "duplicate_client_id_resolves",
            [step("submit_order", **market())],
            http=[
                fail(
                    "POST",
                    "/api/v3/trade/place-order",
                    "25212",
                    "Duplicate clientOid",
                ),
                ok(
                    "GET",
                    "/api/v3/trade/order-info",
                    order_row("partially_filled", "0.001"),
                ),
            ],
        ),
        case(
            "duplicate_of_unknown_order",
            [step("submit_order", **market())],
            http=[
                fail(
                    "POST",
                    "/api/v3/trade/place-order",
                    "45034",
                    "Duplicate clientOid",
                ),
                fail(
                    "GET",
                    "/api/v3/trade/order-info",
                    "43001",
                    "The order does not exist",
                ),
            ],
        ),
    ]


def order_cases() -> list[dict[str, Any]]:
    """Returns cancel, query and amend cases.

    Returns:
        Cases.
    """
    info = "/api/v3/trade/order-info"
    trigger = {
        "orderId": "77",
        "clientOid": SL_VENUE,
        "symbol": "BTCUSDT",
        "status": "cancelled",
        "createdTime": "1795000000000",
        "updatedTime": "1795000000900",
    }
    return [
        case(
            "cancel_pending_while_working",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                ok("POST", "/api/v3/trade/cancel-order", {"orderId": "1"}),
                ok("GET", info, order_row("live")),
            ],
        ),
        case(
            "cancel_lost_race_reports_fill",
            [step("cancel_order", client_order_id=CID)],
            http=[
                fail(
                    "POST",
                    "/api/v3/trade/cancel-order",
                    "25204",
                    "Order does not exist",
                ),
                ok("GET", info, order_row("filled", "0.002")),
            ],
        ),
        case(
            "cancel_without_readback",
            [step("cancel_order", client_order_id=CID)],
            http=[
                ok("POST", "/api/v3/trade/cancel-order", {"orderId": "1"}),
                ok("GET", info, None),
            ],
        ),
        case(
            "cancel_trigger_order",
            [step("cancel_order", client_order_id=SL)],
            http=[
                ok(
                    "POST",
                    "/api/v3/trade/cancel-strategy-order",
                    {"orderId": "77"},
                ),
                ok(
                    "GET",
                    "/api/v3/trade/unfilled-strategy-orders",
                    {"list": [{**trigger, "clientOid": "other"}]},
                ),
                ok(
                    "GET",
                    "/api/v3/trade/history-strategy-orders",
                    {"list": [trigger]},
                ),
            ],
        ),
        case(
            "queries",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("get_order_by_client_id", client_order_id="manual-2"),
                step("get_order_by_client_id", client_order_id=SL),
            ],
            known=[known(SL, "stop_limit")],
            http=[
                ok(
                    "GET",
                    info,
                    order_row("cancelled", "0.001") | {"cancelReason": "user"},
                ),
                fail("GET", info, "43001", "The order does not exist"),
                ok(
                    "GET",
                    "/api/v3/trade/unfilled-strategy-orders",
                    [{**trigger, "status": "pending"}],
                ),
            ],
        ),
        case(
            "query_without_order_id_maps_nothing",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("list_recent_fills", since_ms=0),
            ],
            http=[
                ok(
                    "GET",
                    info,
                    {
                        k: v
                        for k, v in order_row("live").items()
                        if k != "orderId"
                    },
                ),
                ok(
                    "GET",
                    "/api/v3/trade/fills",
                    {
                        "list": [
                            {
                                k: v
                                for k, v in fill_row(0, "").items()
                                if k != "orderId"
                            }
                        ],
                        "cursor": "",
                    },
                ),
            ],
        ),
        case(
            "amend_limit",
            [
                step(
                    "amend_order",
                    client_order_id=CID,
                    limit_price="49000.5",
                    quantity_base="0.003",
                ),
                step(
                    "amend_order", client_order_id="manual-3", limit_price="1"
                ),
                step("amend_order", client_order_id=CID, trigger_price="1"),
                step("amend_order", client_order_id=SL, limit_price="1"),
            ],
            known=[known()],
            http=[
                ok("POST", "/api/v3/trade/modify-order", {"orderId": "1"}),
                ok("GET", info, order_row("live")),
                ok("POST", "/api/v3/trade/modify-order", {"orderId": "2"}),
                ok("GET", info, None),
            ],
        ),
    ]


def fill_row(index: int, venue_id: str = CID) -> dict[str, Any]:
    """Builds a ``fills`` row.

    Args:
        index: Row number (ids and times).
        venue_id: ``clientOid``.

    Returns:
        Fill object.
    """
    return {
        "execId": f"12{index:04d}",
        "orderId": "1288888888888888888",
        "clientOid": venue_id,
        "category": "USDT-FUTURES",
        "symbol": "BTCUSDT",
        "side": "buy",
        "execPrice": "94993.5",
        "execQty": "0.001",
        "execValue": "94.99",
        "tradeScope": "maker" if index % 2 else "taker",
        "feeDetail": [{"feeCoin": "USDT", "fee": "-0.6417006"}],
        "execTime": str(1794990000000 + index * 7 % 100 * 1000),
        "createdTime": "1794990000000",
    }


def read_cases() -> list[dict[str, Any]]:
    """Returns snapshot, position, open order and fill cases.

    Returns:
        Cases.
    """
    fills = "/api/v3/trade/fills"
    return [
        case(
            "reads",
            [
                step("account_snapshot"),
                step("list_positions"),
                step("list_open_orders"),
                step("list_open_orders"),
                step("list_recent_fills", since_ms=0),
            ],
            http=[
                ok(
                    "GET",
                    "/api/v3/account/assets",
                    {"accountEquity": "5", "effEquity": "", "imr": "7"},
                ),
                ok(
                    "GET",
                    "/api/v3/position/current-position",
                    {
                        "list": [
                            {
                                "symbol": "ETHUSDT",
                                "posSide": "long",
                                "total": "0",
                                "avgPrice": "0",
                            },
                            {
                                "symbol": "BTCUSDT",
                                "posSide": "short",
                                "total": "0.2",
                                "avgPrice": "95000.1",
                            },
                        ]
                    },
                ),
                ok(
                    "GET",
                    "/api/v3/trade/unfilled-orders",
                    {"list": [order_row("partially_filled", "0.001")]},
                ),
                ok(
                    "GET",
                    "/api/v3/trade/unfilled-strategy-orders",
                    {
                        "list": [
                            {
                                "orderId": "77",
                                "clientOid": SL_VENUE,
                                "status": "pending",
                                "createdTime": "1795000000000",
                            }
                        ]
                    },
                ),
                ok("GET", "/api/v3/trade/unfilled-orders", {"list": []}),
                ok(
                    "GET",
                    "/api/v3/trade/unfilled-strategy-orders",
                    [{"orderId": "78", "clientOid": "", "status": "failed"}],
                ),
                ok(
                    "GET",
                    fills,
                    {
                        "list": [
                            fill_row(i, TP_VENUE if i == 3 else CID)
                            for i in range(100)
                        ],
                        "cursor": "1200099",
                    },
                ),
                ok(
                    "GET",
                    fills,
                    {
                        "list": [
                            fill_row(100)
                            | {"feeDetail": [], "tradeScope": "maker"}
                        ],
                        "cursor": "",
                    },
                ),
            ],
        ),
    ]


def stream_cases() -> list[dict[str, Any]]:
    """Returns private stream cases.

    Returns:
        Cases.
    """
    login = {"event": "login", "code": "0", "msg": ""}
    order = {
        "arg": {"instType": "UTA", "topic": "order"},
        "action": "snapshot",
        "data": [
            {
                "category": "usdt-futures",
                "symbol": "BTCUSDT",
                "orderId": "1",
                "clientOid": CID,
                "orderStatus": "new",
                "cumExecQty": "0",
                "updatedTime": "1795000001000",
            }
        ],
        "ts": 1795000001001,
    }
    fill = {
        "data": [
            {
                "symbol": "BTCUSDT",
                "orderType": "market",
                "updatedTime": "1736378720623",
                "side": "buy",
                "orderId": "1",
                "execPnl": "0",
                "feeDetail": [{"feeCoin": "USDT", "fee": "0.569958"}],
                "execTime": "1736378720623",
                "tradeScope": "taker",
                "tradeSide": "open",
                "execId": "1288888888888888888",
                "execPrice": "94993",
                "holdSide": "long",
                "execValue": "949.93",
                "category": "usdt-futures",
                "execQty": "0.01",
                "clientOid": CID,
            },
            {"category": "spot", "execId": "9"},
        ],
        "arg": {"instType": "UTA", "topic": "fill"},
        "action": "snapshot",
        "ts": 1733904123981,
    }
    spot = {"arg": {"topic": "order"}, "data": [{"category": "spot"}]}
    position = {
        "arg": {"topic": "position"},
        "data": [
            {
                "symbol": "BTCUSDT",
                "posSide": "short",
                "total": "0.2",
                "avgPrice": "1",
            }
        ],
    }
    account = {
        "arg": {"topic": "account"},
        "ts": 5,
        "data": [{"accountEquity": "10", "effEquity": "9", "imr": "2"}],
    }
    resync = [
        ok("GET", "/api/v3/trade/fills", {"list": []}),
        ok("GET", "/api/v3/trade/unfilled-orders", {"list": []}),
        ok("GET", "/api/v3/trade/unfilled-strategy-orders", []),
        ok("GET", "/api/v3/position/current-position", {"list": []}),
        ok(
            "GET",
            "/api/v3/account/assets",
            {"accountEquity": "1", "effEquity": "1", "imr": "0"},
        ),
    ]
    return [
        case(
            "private_stream_with_resync_and_reconnect",
            [step("stream", count=6)],
            http=resync + resync,
            ws=[
                {"frames": [login, order], "error": True},
                {
                    "frames": [
                        "pong",
                        login,
                        fill,
                        spot,
                        "not json",
                        position,
                        {"event": "error", "code": "30005", "msg": "x"},
                        account,
                        # Never read by Python (the consumer stops after 6
                        # events); they keep the eager Rust producer
                        # blocked until the stream is dropped.
                        account,
                        account,
                    ]
                },
            ],
        ),
        case(
            "private_stream_login_refused",
            [step("stream", count=1)],
            ws=[
                {"frames": [{"event": "error", "code": "30005", "msg": "bad"}]}
            ],
        ),
        case(
            "private_stream_gives_up_without_login",
            [step("stream", count=1)],
            ws=[{"frames": [{"event": "subscribe"}] * 5}],
        ),
        case(
            "private_stream_login_times_out",
            [step("stream", count=1)],
            ws=[{"frames": []}],
        ),
    ]


def cases() -> list[dict[str, Any]]:
    """Returns every Bitget case.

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
