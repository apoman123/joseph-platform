# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Binance USDⓈ-M golden cases (documented response shapes, fake keys)."""

from __future__ import annotations

from typing import Any

VENUE = "binance"
CID = "j0123456789abcdef0123456789abcd"
SL = f"{CID}-sl"
INSTRUMENT = "binance:perp:BTCUSDT"
KEYS = {"api_key": "fake-api-key", "api_secret": "fake-secret"}
SERVER_MS = 1_795_000_000_100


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


def time(server_ms: int = SERVER_MS) -> dict[str, Any]:
    """Scripts ``GET /fapi/v1/time``.

    Args:
        server_ms: Server time.

    Returns:
        Script entry.
    """
    return answer("GET", "/fapi/v1/time", {"serverTime": server_ms})


def config(hedge: bool = False, can_trade: bool = True) -> dict[str, Any]:
    """Scripts ``GET /fapi/v1/accountConfig``.

    Args:
        hedge: Hedge position mode.
        can_trade: ``canTrade``.

    Returns:
        Script entry.
    """
    return answer(
        "GET",
        "/fapi/v1/accountConfig",
        {
            "feeTier": 0,
            "canTrade": can_trade,
            "canDeposit": True,
            "canWithdraw": True,
            "dualSidePosition": hedge,
            "updateTime": 0,
            "multiAssetsMargin": False,
            "tradeGroupId": -1,
        },
    )


def restrictions(
    futures: bool = True, withdraw: bool = False
) -> dict[str, Any]:
    """Scripts ``GET /sapi/v1/account/apiRestrictions``.

    Args:
        futures: ``enableFutures``.
        withdraw: ``enableWithdrawals``.

    Returns:
        Script entry.
    """
    return answer(
        "GET",
        "/sapi/v1/account/apiRestrictions",
        {
            "ipRestrict": False,
            "createTime": 1623840271000,
            "enableReading": True,
            "enableWithdrawals": withdraw,
            "enableFutures": futures,
        },
    )


def error(method: str, path: str, status: int, code: Any, msg: str) -> dict:
    """Scripts a Binance error answer.

    Args:
        method: Expected method.
        path: Expected path.
        status: HTTP status.
        code: Binance error code.
        msg: Message.

    Returns:
        Script entry.
    """
    return answer(method, path, {"code": code, "msg": msg}, status)


def order_row(
    status: str = "NEW",
    executed: str = "0",
    order_id: int = 22542179,
    cid: str = CID,
) -> dict[str, Any]:
    """Builds a ``/fapi/v1/order`` object.

    Args:
        status: Order status.
        executed: Executed quantity.
        order_id: Venue order id.
        cid: Client order id.

    Returns:
        Order object.
    """
    return {
        "clientOrderId": cid,
        "cumQty": "0",
        "cumQuote": "0",
        "executedQty": executed,
        "orderId": order_id,
        "avgPrice": "0.00000",
        "origQty": "0.002",
        "price": "50000",
        "reduceOnly": False,
        "side": "BUY",
        "positionSide": "BOTH",
        "status": status,
        "symbol": "BTCUSDT",
        "timeInForce": "GTC",
        "type": "LIMIT",
        "updateTime": 1566818724722,
    }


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
                time(),
                answer(
                    "GET",
                    "/fapi/v3/account",
                    {
                        "totalMarginBalance": "1000.50",
                        "availableBalance": "900.25",
                    },
                ),
                answer("DELETE", "/fapi/v1/order", order_row("CANCELED")),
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
            credentials={"api_key": "fake-api-key"},
        ),
        case(
            "bad_environment",
            [step("capabilities")],
            credentials={**KEYS, "environment": "moon"},
        ),
        case(
            "mainnet_negotiation_and_caches",
            [step("capabilities"), step("health"), step("capabilities")],
            http=[time(), config(), restrictions()],
        ),
        case(
            "testnet_negotiation",
            [step("capabilities")],
            credentials={**KEYS, "environment": "testnet"},
            http=[time(), config()],
        ),
        case(
            "hedge_mode_and_failed_probe_cache",
            [
                step("capabilities"),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
            ],
            http=[time(), config(hedge=True), time(), config(hedge=True)],
        ),
        case(
            "withdrawal_key_refused",
            [step("capabilities")],
            http=[time(), config(), restrictions(withdraw=True)],
        ),
        case(
            "futures_disabled",
            [step("capabilities")],
            http=[time(), config(), restrictions(futures=False)],
        ),
        case(
            "cannot_trade",
            [step("capabilities")],
            http=[time(), config(can_trade=False)],
        ),
        case(
            "invalid_key",
            [step("capabilities")],
            http=[
                time(),
                error(
                    "GET",
                    "/fapi/v1/accountConfig",
                    401,
                    -2015,
                    "Invalid API-key, IP, or permissions for action.",
                ),
            ],
        ),
        case(
            "unhealthy_venue",
            [step("capabilities"), step("health")],
            http=[answer("GET", "/fapi/v1/time", "<html>busy</html>", 503)],
        ),
    ]


def submit_cases() -> list[dict[str, Any]]:
    """Returns order placement cases.

    Returns:
        Cases.
    """
    rejections = [
        (400, -2019, "Margin is insufficient."),
        (400, -4164, "Order's notional must be no smaller than 100"),
        (400, -4014, "Price not increased by tick size."),
        (400, -4003, "Quantity less than zero."),
        (400, -5022, "Post Only order will be rejected."),
        (400, "bad", "odd code"),
        (403, -2015, "Invalid API-key"),
    ]
    return [
        case(
            "limit_submit_configures_once",
            [
                step("submit_order", **request(time_in_force="POST_ONLY")),
                step("submit_order", **request(client_order_id=f"{CID}-x")),
            ],
            http=[
                time(),
                error(
                    "POST",
                    "/fapi/v1/marginType",
                    400,
                    -4046,
                    "No need to change margin type.",
                ),
                answer(
                    "POST",
                    "/fapi/v1/leverage",
                    {"leverage": 3, "symbol": "BTCUSDT"},
                ),
                answer("POST", "/fapi/v1/order", order_row()),
                answer(
                    "POST",
                    "/fapi/v1/order",
                    order_row(order_id=22542180, cid=f"{CID}-x"),
                    headers={"X-MBX-USED-WEIGHT-1M": "17"},
                ),
            ],
        ),
        case(
            "isolated_ioc_limit",
            [
                step(
                    "submit_order",
                    **request(
                        time_in_force="IOC",
                        margin_mode="isolated",
                        leverage="5",
                        side="sell",
                        quantity_base="0.0100",
                        limit_price="95000.50",
                    ),
                )
            ],
            http=[
                time(),
                answer(
                    "POST",
                    "/fapi/v1/marginType",
                    {"code": 200, "msg": "success"},
                ),
                answer(
                    "POST",
                    "/fapi/v1/leverage",
                    {"leverage": 5, "symbol": "BTCUSDT"},
                ),
                answer(
                    "POST",
                    "/fapi/v1/order",
                    order_row("EXPIRED", "0.004"),
                ),
            ],
        ),
        case(
            "market_reduce_only_fills",
            [step("submit_order", **market(side="sell"))],
            http=[
                time(),
                answer("POST", "/fapi/v1/order", order_row("FILLED", "0.002")),
            ],
        ),
        case(
            "stop_market_uses_algo_orders",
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
                time(),
                answer(
                    "POST",
                    "/fapi/v1/algoOrder",
                    {
                        "algoId": 2146760,
                        "clientAlgoId": SL,
                        "algoType": "CONDITIONAL",
                        "orderType": "STOP_MARKET",
                        "algoStatus": "NEW",
                        "createTime": 1750485492076,
                    },
                ),
            ],
        ),
        case(
            "stop_limit_on_last_price_configures",
            [
                step(
                    "submit_order",
                    **request(
                        order_type="stop_limit",
                        trigger_price="51000",
                        trigger_basis="last",
                        limit_price="51500",
                        time_in_force="FOK",
                        margin_mode="isolated",
                        leverage="2",
                    ),
                )
            ],
            http=[
                time(),
                answer("POST", "/fapi/v1/marginType", {"code": 200}),
                answer("POST", "/fapi/v1/leverage", {"leverage": 2}),
                answer(
                    "POST",
                    "/fapi/v1/algoOrder",
                    {
                        "algoId": 2146761,
                        "clientAlgoId": CID,
                        "algoStatus": "REJECTED",
                        "rm": "trigger price invalid",
                        "updateTime": 1750485492999,
                    },
                ),
            ],
        ),
        case(
            "venue_rejections_become_rejected_results",
            [step("submit_order", **market()) for _ in rejections]
            + [step("submit_order", **market())],
            http=[time()]
            + [
                error("POST", "/fapi/v1/order", status, code, msg)
                for status, code, msg in rejections
            ]
            + [answer("POST", "/fapi/v1/order", order_row())],
        ),
        case(
            "refused_before_sending",
            [
                step("submit_order", **request(time_in_force="DAY")),
                step(
                    "submit_order",
                    **request(order_type="market", time_in_force="POST_ONLY"),
                ),
                step(
                    "submit_order",
                    **request(instrument_id="binance:spot:BTCUSDT"),
                ),
                step("submit_order", **request(leverage="2.5")),
            ],
        ),
        case(
            "clock_resync_on_1021",
            [step("submit_order", **market())],
            http=[
                time(),
                error(
                    "POST",
                    "/fapi/v1/order",
                    400,
                    -1021,
                    "Timestamp for this request is outside of the recvWindow.",
                ),
                time(1_795_000_000_250),
                answer("POST", "/fapi/v1/order", order_row()),
            ],
        ),
        case(
            "duplicate_client_id_resolves",
            [step("submit_order", **market())],
            known=[known()],
            http=[
                time(),
                error(
                    "POST",
                    "/fapi/v1/order",
                    400,
                    -4116,
                    "ClientOrderId is duplicated.",
                ),
                answer(
                    "GET",
                    "/fapi/v1/order",
                    order_row("PARTIALLY_FILLED", "0.001", 7),
                ),
            ],
        ),
        case(
            "unknown_outcomes",
            [step("submit_order", **market()) for _ in range(3)],
            http=[
                time(),
                error("POST", "/fapi/v1/order", 503, -1007, "Unknown error"),
                answer(
                    "POST",
                    "/fapi/v1/order",
                    None,
                    429,
                    {"Retry-After": "1"},
                ),
                answer("POST", "/fapi/v1/order", None, 418),
            ],
        ),
    ]


def order_cases() -> list[dict[str, Any]]:
    """Returns cancel, query and amend cases.

    Returns:
        Cases.
    """
    algo = {
        "algoId": 2146760,
        "clientAlgoId": SL,
        "algoType": "CONDITIONAL",
        "orderType": "STOP_MARKET",
        "symbol": "BTCUSDT",
        "side": "SELL",
        "quantity": "0.002",
        "algoStatus": "CANCELED",
        "triggerPrice": "45000",
        "createTime": 1750485492076,
        "updateTime": 1750485493000,
    }
    return [
        case(
            "cancel_limit",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                time(),
                answer("DELETE", "/fapi/v1/order", order_row("CANCELED")),
            ],
        ),
        case(
            "cancel_lost_race_reports_fill",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                time(),
                error("DELETE", "/fapi/v1/order", 400, -2011, "Unknown order"),
                answer("GET", "/fapi/v1/order", order_row("FILLED", "0.002")),
            ],
        ),
        case(
            "cancel_of_unknown_order",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                time(),
                error("DELETE", "/fapi/v1/order", 400, -2011, "Unknown order"),
                error("GET", "/fapi/v1/order", 400, -2013, "Order not exist"),
            ],
        ),
        case(
            "cancel_conditional",
            [step("cancel_order", client_order_id=SL)],
            known=[known(SL, "stop_market")],
            http=[
                time(),
                answer(
                    "DELETE",
                    "/fapi/v1/algoOrder",
                    {"algoId": 2146760, "code": "200", "msg": "success"},
                ),
                answer("GET", "/fapi/v1/algoOrder", algo),
            ],
        ),
        case(
            "query_triggered_conditional",
            [step("get_order_by_client_id", client_order_id=SL)],
            known=[known(SL, "stop_market")],
            http=[
                time(),
                answer(
                    "GET",
                    "/fapi/v1/algoOrder",
                    {
                        **algo,
                        "algoStatus": "FINISHED",
                        "actualOrderId": 9001,
                    },
                ),
                answer(
                    "GET",
                    "/fapi/v1/order",
                    order_row("FILLED", "0.002", 9001, "x-real"),
                ),
            ],
        ),
        case(
            "query_conditional_not_found",
            [step("get_order_by_client_id", client_order_id=SL)],
            known=[known(SL, "stop_market")],
            http=[
                time(),
                error(
                    "GET", "/fapi/v1/algoOrder", 400, -2013, "Order not exist"
                ),
            ],
        ),
        case(
            "query_without_record",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("cancel_order", client_order_id=SL),
            ],
        ),
        case(
            "amend_limit",
            [
                step(
                    "amend_order",
                    client_order_id=CID,
                    limit_price="49000.5",
                ),
                step(
                    "amend_order",
                    client_order_id=CID,
                    quantity_base="0.003",
                ),
            ],
            known=[known()],
            http=[
                time(),
                answer("GET", "/fapi/v1/order", order_row()),
                answer("PUT", "/fapi/v1/order", order_row()),
                answer("GET", "/fapi/v1/order", order_row()),
                answer("PUT", "/fapi/v1/order", order_row()),
            ],
        ),
        case(
            "amend_conditional_refused",
            [
                step("amend_order", client_order_id=CID, trigger_price="1"),
                step("amend_order", client_order_id=SL, limit_price="1"),
            ],
            known=[known(), known(SL, "stop_market")],
        ),
    ]


def read_cases() -> list[dict[str, Any]]:
    """Returns snapshot, position, open order and fill cases.

    Returns:
        Cases.
    """
    return [
        case(
            "reads_learn_symbols_and_order_ids",
            [
                step("account_snapshot"),
                step("list_positions"),
                step("list_open_orders"),
                step("list_recent_fills", since_ms=0),
            ],
            http=[
                time(),
                answer(
                    "GET",
                    "/fapi/v3/account",
                    {
                        "totalMarginBalance": "25.48",
                        "availableBalance": "22.7",
                        "totalWalletBalance": "23.7",
                    },
                ),
                answer(
                    "GET",
                    "/fapi/v3/positionRisk",
                    [
                        {
                            "symbol": "ADAUSDT",
                            "positionSide": "BOTH",
                            "positionAmt": "0",
                            "entryPrice": "0.0",
                        },
                        {
                            "symbol": "BTCUSDT",
                            "positionSide": "BOTH",
                            "positionAmt": "-0.010",
                            "entryPrice": "95000.10",
                        },
                    ],
                ),
                answer("GET", "/fapi/v1/openOrders", [order_row()]),
                answer(
                    "GET",
                    "/fapi/v1/openAlgoOrders",
                    [
                        {
                            "algoId": 31,
                            "clientAlgoId": "manual-algo",
                            "symbol": "ETHUSDT",
                            "algoStatus": "NEW",
                            "createTime": 1795000000000,
                        }
                    ],
                ),
                answer(
                    "GET",
                    "/fapi/v1/userTrades",
                    [
                        {
                            "id": 698759,
                            "orderId": 22542179,
                            "price": "50000",
                            "qty": "0.001",
                            "commission": "0.02",
                            "commissionAsset": "USDT",
                            "maker": True,
                            "time": 1794999999000,
                        },
                        {
                            "id": 698760,
                            "orderId": 555,
                            "price": "50001",
                            "qty": "0.001",
                            "commission": "0.03",
                            "maker": False,
                            "time": 1794999998000,
                        },
                        {
                            "id": 698761,
                            "orderId": 556,
                            "price": "50002",
                            "qty": "0.001",
                            "commission": "0.03",
                            "maker": False,
                            "time": 1794999997000,
                        },
                    ],
                ),
                answer(
                    "GET",
                    "/fapi/v1/allOrders",
                    [{"clientOrderId": f"{CID}-tp1", "orderId": 555}],
                ),
                answer(
                    "GET",
                    "/fapi/v1/allAlgoOrders",
                    [{"clientAlgoId": SL, "actualOrderId": 0}],
                ),
                answer("GET", "/fapi/v1/userTrades", []),
            ],
        ),
    ]


def stream_cases() -> list[dict[str, Any]]:
    """Returns private stream cases.

    Returns:
        Cases.
    """
    order = {
        "e": "ORDER_TRADE_UPDATE",
        "E": 1795000001000,
        "T": 1795000001000,
        "o": {
            "s": "BTCUSDT",
            "c": CID,
            "S": "BUY",
            "o": "LIMIT",
            "q": "0.002",
            "p": "50000",
            "x": "NEW",
            "X": "NEW",
            "i": 22542179,
            "l": "0",
            "z": "0",
            "L": "0",
            "T": 1795000001000,
            "t": 0,
            "m": False,
        },
    }
    trade = {
        **order,
        "o": {
            **order["o"],
            "x": "TRADE",
            "X": "PARTIALLY_FILLED",
            "l": "0.001",
            "z": "0.001",
            "L": "50000",
            "n": "0.01",
            "N": "USDT",
            "t": 4242,
            "m": True,
            "T": 1795000002000,
        },
    }
    expired = {
        **order,
        "o": {**order["o"], "x": "EXPIRED", "X": "EXPIRED", "er": "6"},
    }
    algo = {
        "e": "ALGO_UPDATE",
        "T": 1795000003000,
        "E": 1795000003000,
        "o": {
            "caid": SL,
            "aid": 2146760,
            "at": "CONDITIONAL",
            "o": "STOP_MARKET",
            "s": "BTCUSDT",
            "S": "SELL",
            "q": "0.002",
            "X": "TRIGGERED",
            "ai": 9001,
            "aq": "0",
            "tt": 1795000003000,
        },
    }
    finished = {
        **algo,
        "o": {**algo["o"], "X": "FINISHED", "aq": "0.002", "rm": ""},
    }
    account = {
        "e": "ACCOUNT_UPDATE",
        "E": 1795000004000,
        "T": 1795000004000,
        "a": {
            "m": "ORDER",
            "B": [
                {"a": "USDT", "wb": "122624.12", "cw": "100.12", "bc": "50"},
                {"a": "BUSD", "wb": "1.0", "cw": "1.0", "bc": "0"},
            ],
            "P": [
                {
                    "s": "BTCUSDT",
                    "pa": "0.002",
                    "ep": "50000.0",
                    "ps": "BOTH",
                },
                {"s": "ETHUSDT", "pa": "1", "ep": "3000", "ps": "LONG"},
            ],
        },
    }
    snapshot = answer(
        "GET",
        "/fapi/v3/account",
        {"totalMarginBalance": "100", "availableBalance": "90"},
    )
    positions = answer(
        "GET",
        "/fapi/v3/positionRisk",
        [{"symbol": "BTCUSDT", "positionAmt": "0.002", "entryPrice": "50000"}],
    )
    return [
        case(
            "user_stream_with_resync_and_reconnect",
            [step("stream", count=12)],
            http=[
                answer(
                    "POST", "/fapi/v1/listenKey", {"listenKey": "fake-lk-1"}
                ),
                time(),
                answer("GET", "/fapi/v1/openOrders", []),
                answer("GET", "/fapi/v1/openAlgoOrders", []),
                positions,
                snapshot,
                answer(
                    "POST", "/fapi/v1/listenKey", {"listenKey": "fake-lk-2"}
                ),
                answer(
                    "GET",
                    "/fapi/v1/userTrades",
                    [
                        {
                            "id": 4242,
                            "orderId": 22542179,
                            "price": "50000",
                            "qty": "0.001",
                            "commission": "0.01",
                            "commissionAsset": "USDT",
                            "maker": True,
                            "time": 1795000002000,
                        }
                    ],
                ),
                answer("GET", "/fapi/v1/openOrders", []),
                answer("GET", "/fapi/v1/openAlgoOrders", []),
                positions,
                snapshot,
            ],
            ws=[
                {
                    "frames": [
                        order,
                        trade,
                        "not json",
                        algo,
                        finished,
                        account,
                        {"e": "listenKeyExpired", "E": 1795000005000},
                    ]
                },
                {"frames": [expired]},
            ],
        ),
        case(
            "user_stream_refused_key",
            [step("stream", count=1)],
            http=[
                error(
                    "POST",
                    "/fapi/v1/listenKey",
                    401,
                    -2015,
                    "Invalid API-key, IP, or permissions for action.",
                )
            ],
        ),
    ]


def cases() -> list[dict[str, Any]]:
    """Returns every Binance case.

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
