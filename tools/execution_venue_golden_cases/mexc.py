# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""MEXC futures golden cases (documented response shapes, fake keys)."""

from __future__ import annotations

from typing import Any

from joseph_execution.adapters.venues import mexc_protobuf

VENUE = "mexc"
CID = "j0123456789abcdef0123456789abcd"
SL = f"{CID}-sl"
INSTRUMENT = "mexc:perp:BTC_USDT"
KEYS = {"api_key": "fake-api-key", "api_secret": "fake-secret"}
DETAIL = {
    "symbol": "BTC_USDT",
    "contractSize": 0.0001,
    "priceUnit": 0.1,
    "volUnit": 1,
    "minVol": 1,
    "apiAllowed": True,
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
    """Scripts a MEXC success envelope.

    Args:
        method: Expected method.
        path: Expected path.
        data: ``data`` of the envelope.

    Returns:
        Script entry.
    """
    return answer(method, path, {"success": True, "code": 0, "data": data})


def fail(method: str, path: str, code: int, message: str) -> dict[str, Any]:
    """Scripts a MEXC error: HTTP 200 with ``success`` false.

    Args:
        method: Expected method.
        path: Expected path.
        code: Venue error code.
        message: Venue message.

    Returns:
        Script entry.
    """
    return answer(
        method, path, {"success": False, "code": code, "message": message}
    )


def detail(**over: Any) -> dict[str, Any]:
    """Scripts ``GET /api/v1/contract/detail``.

    Args:
        **over: Fields replacing ``DETAIL``'s.

    Returns:
        Script entry.
    """
    return ok("GET", "/api/v1/contract/detail", {**DETAIL, **over})


PING = ok("GET", "/api/v1/contract/ping", 1795000000000)
PROBE = ok(
    "POST",
    "/api/v1/private/order/cancel",
    [{"orderId": 0, "errorCode": 2040, "errorMsg": "order not exist"}],
)
CREATE = "/api/v1/private/order/create"
EXTERNAL = f"/api/v1/private/order/external/BTC_USDT/{CID}"
CANCEL = "/api/v1/private/order/cancel"
PLANS = "/api/v1/private/planorder/list/orders"
DEALS = "/api/v1/private/order/list/order_deals/v3"
OPEN = "/api/v1/private/order/list/open_orders"
POSITIONS = "/api/v1/private/position/open_positions"
ASSETS = "/api/v1/private/account/assets"


def mode(value: int) -> dict[str, Any]:
    """Scripts ``GET position_mode``.

    Args:
        value: 1 hedge, 2 one-way.

    Returns:
        Script entry.
    """
    return ok("GET", "/api/v1/private/position/position_mode", value)


def order_row(state: int = 2, deal_vol: Any = 0, **over: Any) -> dict:
    """Builds an order object.

    Args:
        state: MEXC order state.
        deal_vol: Filled contracts.
        **over: Extra or replaced fields.

    Returns:
        Order object.
    """
    return {
        "orderId": "7",
        "symbol": "BTC_USDT",
        "positionId": 0,
        "price": 150000,
        "vol": 5,
        "leverage": 2,
        "side": 3,
        "category": 1,
        "orderType": 2,
        "dealAvgPrice": 0,
        "dealVol": deal_vol,
        "orderMargin": 3.75,
        "takerFee": 0,
        "makerFee": 0,
        "profit": 0,
        "feeCurrency": "USDT",
        "openType": 1,
        "state": state,
        "externalOid": CID,
        "errorCode": 0,
        "usedMargin": 0,
        "createTime": 1794999990000,
        "updateTime": 1794999995000,
        **over,
    }


def request(**over: Any) -> dict[str, Any]:
    """Builds a submit request (post-only sell 0.0005 @ 150000, 2x isolated).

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
        "quantity_base": "0.0005",
        "time_in_force": "POST_ONLY",
        "reduce_only": False,
        "limit_price": "150000",
        "leverage": "2",
        "margin_mode": "isolated",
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


def known(
    cid: str = CID,
    order_type: str = "limit",
    oid: str | None = None,
    instrument: str = INSTRUMENT,
) -> dict[str, Any]:
    """Builds a directory entry.

    Args:
        cid: Client order id.
        order_type: Order type.
        oid: Venue order id.
        instrument: Instrument id.

    Returns:
        Known order.
    """
    return {
        "client_order_id": cid,
        "instrument_id": instrument,
        "order_type": order_type,
        "exchange_order_id": oid,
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


def pb(member: str, channel: str, **fields: Any) -> dict[str, str]:
    """Encodes a private push as the Protobuf endpoint would.

    Args:
        member: ``ContractWrapper`` payload member, such as ``orderChange``.
        channel: Wrapper ``channel`` text.
        **fields: Payload fields (decimals as strings, like MEXC).

    Returns:
        A ``{"binary_hex": ...}`` frame.
    """
    schema = mexc_protobuf.SCHEMA
    wrapper = schema.message_class("ContractWrapper")(  # type: ignore[call-arg]
        channel=channel, symbol="BTC_USDT", ts=1795000002000
    )
    payload = schema.message_class(member[0].upper() + member[1:])(**fields)
    getattr(wrapper, member).CopyFrom(payload)
    return {"binary_hex": wrapper.SerializeToString().hex()}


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
            ],
            options={"live_trading_enabled": False},
            http=[
                ok(
                    "GET",
                    ASSETS,
                    [
                        {
                            "currency": "USDT",
                            "positionMargin": 1.5,
                            "availableBalance": 31,
                            "cashBalance": 31,
                            "frozenBalance": 0,
                            "equity": 32.8,
                            "unrealized": 0.3,
                            "bonus": 0,
                            "availableOpen": 30.1,
                        }
                    ],
                )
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
            "testnet_accounts_fail_closed",
            [
                step("capabilities"),
                step("submit_order", **request()),
                step("account_snapshot"),
            ],
            credentials={**KEYS, "environment": "testnet"},
        ),
        case(
            "sandbox_default_fails_closed",
            [step("capabilities")],
            options={"sandbox": True},
        ),
        case(
            "mainnet_negotiation_and_caches",
            [step("capabilities"), step("health"), step("capabilities")],
            http=[PING, mode(2), PROBE],
        ),
        case(
            "hedge_mode_and_failed_probe_cache",
            [
                step("capabilities"),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
            ],
            http=[PING, mode(1), PING, mode(1)],
        ),
        case(
            "order_permission_refused",
            [step("capabilities")],
            http=[
                PING,
                mode(2),
                fail("POST", CANCEL, 702, "Please enable API Key write access"),
            ],
        ),
        case(
            "unauthenticated_key",
            [step("capabilities")],
            http=[
                PING,
                answer(
                    "GET",
                    "/api/v1/private/position/position_mode",
                    {
                        "success": False,
                        "code": 402,
                        "message": "API key expired",
                    },
                    401,
                ),
            ],
        ),
        case(
            "unhealthy_venue",
            [step("capabilities"), step("health")],
            http=[
                answer("GET", "/api/v1/contract/ping", "<html>busy</html>", 503)
            ],
        ),
    ]


def submit_cases() -> list[dict[str, Any]]:
    """Returns order placement cases.

    Returns:
        Cases.
    """
    rejections = [
        (2005, "Insufficient balance"),
        (200005, "KYC required"),
        (2015, "Volume below minimum"),
        (7008, "Order value too small"),
        (600, "Parameter error"),
        (2007, "Price precision error"),
        (510, "Requests are too frequent"),
        (9999, "System busy"),
    ]
    return [
        case(
            "limit_types_reuse_the_contract",
            [
                step("submit_order", **request()),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp1",
                        side="buy",
                        time_in_force="IOC",
                        margin_mode="cross",
                        leverage="3.7",
                        quantity_base="0.0010",
                        limit_price="94999.50",
                    ),
                ),
                step(
                    "submit_order",
                    **request(client_order_id="manual-1", time_in_force="FOK"),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp2",
                        time_in_force="GTC",
                        reduce_only=True,
                    ),
                ),
            ],
            http=[
                detail(),
                ok("POST", CREATE, {"orderId": "739113577038255616", "ts": 1}),
                ok("POST", CREATE, {"orderId": "739113577038255617"}),
                ok("POST", CREATE, {"orderId": 739113577038255618}),
                ok("POST", CREATE, "739113577038255619"),
            ],
        ),
        case(
            "market_orders_use_the_ticker",
            [
                step(
                    "submit_order",
                    **request(
                        order_type="market",
                        limit_price=None,
                        time_in_force="IOC",
                        reduce_only=True,
                        side="buy",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp1",
                        order_type="market",
                        limit_price=None,
                        time_in_force="GTC",
                        reduce_only=True,
                    ),
                ),
            ],
            http=[
                detail(),
                ok(
                    "GET",
                    "/api/v1/contract/ticker",
                    {"symbol": "BTC_USDT", "lastPrice": 95000.5},
                ),
                ok("POST", CREATE, {"orderId": "1"}),
                ok(
                    "GET",
                    "/api/v1/contract/ticker",
                    {"symbol": "BTC_USDT", "lastPrice": "95001.00"},
                ),
                ok("POST", CREATE, {"orderId": "2"}),
            ],
        ),
        case(
            "refused_before_sending",
            [
                step("submit_order", **request(time_in_force="DAY")),
                step(
                    "submit_order",
                    **request(order_type="market", limit_price=None),
                ),
                step("submit_order", **request(quantity_base="0.00015")),
                step("submit_order", **request(quantity_base="0")),
                step(
                    "submit_order",
                    **request(instrument_id="mexc:spot:BTC_USDT"),
                ),
            ],
            http=[detail()],
        ),
        case(
            "zero_contract_size_is_an_invalid_lot",
            [step("submit_order", **request())],
            http=[detail(contractSize=0)],
        ),
        case(
            "contract_disallows_api_trading",
            [step("submit_order", **request())],
            http=[
                ok(
                    "GET",
                    "/api/v1/contract/detail",
                    [{**DETAIL, "apiAllowed": False}],
                )
            ],
        ),
        case(
            "stops_are_plan_orders",
            [
                step(
                    "submit_order",
                    **request(
                        client_order_id=SL,
                        order_type="stop_market",
                        limit_price=None,
                        trigger_price="80000",
                        trigger_basis="mark",
                        reduce_only=True,
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp1",
                        side="buy",
                        order_type="stop_limit",
                        trigger_price="99000",
                        trigger_basis="last",
                        limit_price="99500",
                        time_in_force="GTC",
                        margin_mode="cross",
                        leverage="3",
                    ),
                ),
            ],
            http=[
                detail(),
                ok(
                    "POST",
                    "/api/v1/private/planorder/place/v2",
                    "739206374277809664",
                ),
                ok(
                    "POST",
                    "/api/v1/private/planorder/place/v2",
                    739206374277809665,
                ),
            ],
        ),
        case(
            "venue_errors_map_to_results_and_errors",
            [step("submit_order", **request()) for _ in rejections]
            + [step("submit_order", **request()) for _ in range(3)],
            http=[detail()]
            + [fail("POST", CREATE, code, msg) for code, msg in rejections]
            + [
                answer("POST", CREATE, "bad gateway", 502),
                answer("POST", CREATE, None, 429, {"Retry-After": "1"}),
                ok("POST", CREATE, {"orderId": "9"}),
            ],
        ),
        case(
            "duplicate_external_id_resolves",
            [step("submit_order", **request())],
            known=[known()],
            http=[
                detail(),
                fail("POST", CREATE, 2042, "Duplicate externalOid"),
                ok("GET", EXTERNAL, order_row(2, 1)),
            ],
        ),
    ]


def order_cases() -> list[dict[str, Any]]:
    """Returns cancel, query and amend cases.

    Returns:
        Cases.
    """
    canceled = ok(
        "POST", CANCEL, [{"orderId": 7, "errorCode": 0, "errorMsg": "success"}]
    )
    return [
        case(
            "cancel_open_order",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                ok("GET", EXTERNAL, order_row()),
                detail(),
                canceled,
                ok("GET", EXTERNAL, order_row(4, 1)),
            ],
        ),
        case(
            "cancel_accepted_is_pending",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                ok("GET", EXTERNAL, order_row()),
                detail(),
                ok(
                    "POST",
                    CANCEL,
                    [{"orderId": 7, "errorCode": 2041, "errorMsg": "done"}],
                ),
                ok("GET", EXTERNAL, order_row(2, 1)),
            ],
        ),
        case(
            "cancel_of_finished_order",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[ok("GET", EXTERNAL, order_row(3, 5)), detail()],
        ),
        case(
            "cancel_error_code_then_query",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                ok("GET", EXTERNAL, order_row()),
                detail(),
                ok("POST", CANCEL, [{"orderId": 7, "errorCode": 2040}]),
                ok("GET", EXTERNAL, order_row(4, 0, errorCode=0)),
            ],
        ),
        case(
            "cancel_error_code_rejected",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                ok("GET", EXTERNAL, order_row()),
                detail(),
                ok(
                    "POST",
                    CANCEL,
                    [{"orderId": 7, "errorCode": 600, "errorMsg": "bad"}],
                ),
            ],
        ),
        case(
            "cancel_of_unknown_order",
            [step("cancel_order", client_order_id=CID)],
            known=[known()],
            http=[
                fail("GET", EXTERNAL, 2040, "order not exist"),
                fail("GET", EXTERNAL, 2040, "order not exist"),
            ],
        ),
        case(
            "plan_orders_query_trigger_cancel_and_fill",
            [
                step("get_order_by_client_id", client_order_id=SL),
                step("get_order_by_client_id", client_order_id=SL),
                step("get_order_by_client_id", client_order_id=SL),
                step("cancel_order", client_order_id=SL),
                step("list_recent_fills", since_ms=0),
                step("get_order_by_client_id", client_order_id="j-unknown"),
            ],
            known=[known(SL, "stop_market", "plan:55")],
            http=[
                ok("GET", PLANS, [{"id": 55, "state": 1, "updateTime": 5}]),
                ok("GET", PLANS, [{"id": 55, "state": 3, "orderId": 901}]),
                ok(
                    "GET",
                    "/api/v1/private/order/get/901",
                    {
                        "orderId": "901",
                        "symbol": "BTC_USDT",
                        "state": 3,
                        "dealVol": 5,
                        "errorCode": 0,
                    },
                ),
                detail(),
                ok("GET", PLANS, {"resultList": []}),
                ok("POST", "/api/v1/private/planorder/cancel", None),
                ok(
                    "GET",
                    DEALS,
                    [
                        {
                            "id": "d1",
                            "symbol": "BTC_USDT",
                            "vol": 5,
                            "price": 1,
                            "orderId": "901",
                            "timestamp": 1_795_000_000_000,
                        }
                    ],
                ),
            ],
        ),
        case(
            "zero_order_ids_are_not_mapped",
            [
                step("list_open_orders"),
                step("list_recent_fills", since_ms=0),
            ],
            http=[
                ok(
                    "GET",
                    OPEN,
                    {
                        "resultList": [
                            order_row(orderId=0, externalOid="manual-0")
                        ]
                    },
                ),
                detail(),
                ok(
                    "GET",
                    DEALS,
                    [
                        {
                            "id": "d0",
                            "symbol": "BTC_USDT",
                            "vol": 1,
                            "price": 1,
                            "orderId": 0,
                            "timestamp": 1_795_000_000_000,
                        }
                    ],
                ),
            ],
        ),
        case(
            "plan_order_without_id",
            [step("cancel_order", client_order_id=SL)],
            known=[known(SL, "stop_market")],
        ),
        case(
            "amend_and_unknown_orders_refused",
            [
                step("amend_order", client_order_id=CID, limit_price="1"),
                step("get_order_by_client_id", client_order_id=CID),
            ],
        ),
    ]


def read_cases() -> list[dict[str, Any]]:
    """Returns snapshot, position, open order and fill cases.

    Returns:
        Cases.
    """
    return [
        case(
            "reads_convert_contracts",
            [
                step("account_snapshot"),
                step("list_positions"),
                step("list_open_orders"),
                step("list_recent_fills", since_ms=0),
            ],
            known=[
                known(oid="7"),
                known(SL, "stop_market", "plan:55", "mexc:perp:ETH_USDT"),
                known("j-other", instrument="binance:perp:BTCUSDT"),
            ],
            http=[
                ok(
                    "GET",
                    ASSETS,
                    [
                        {"currency": "BTC", "equity": 1},
                        {
                            "currency": "USDT",
                            "equity": 32.8,
                            "availableOpen": 0,
                            "availableBalance": 31,
                        },
                    ],
                ),
                ok(
                    "GET",
                    POSITIONS,
                    [
                        {"symbol": "ADA_USDT", "holdVol": 0, "positionType": 1},
                        {
                            "symbol": "BTC_USDT",
                            "positionType": 2,
                            "holdVol": 5,
                            "holdAvgPrice": 109777.5,
                        },
                    ],
                ),
                # The flat ADA_USDT row needs no contract detail.
                detail(),
                ok(
                    "GET",
                    OPEN,
                    {
                        "pageSize": 100,
                        "totalCount": 1,
                        "resultList": [order_row(2, 1, errorCode=3)],
                    },
                ),
                ok(
                    "GET",
                    DEALS,
                    [
                        {
                            "id": "9466823344",
                            "symbol": "BTC_USDT",
                            "vol": 1,
                            "price": 0.18695,
                            "fee": 0.01,
                            "feeCurrency": "USDT",
                            "orderId": "7",
                            "timestamp": 1795000000000,
                            "taker": True,
                        },
                        {
                            "id": "9466823345",
                            "symbol": "BTC_USDT",
                            "vol": 2,
                            "price": 1,
                            "fee": 0,
                            "orderId": "7",
                            "timestamp": 1794999999000,
                            "isTaker": False,
                        },
                        {
                            "id": "9466823346",
                            "symbol": "BTC_USDT",
                            "vol": 1,
                            "price": 1,
                            "fee": 0,
                            "orderId": "7",
                            "timestamp": 1794999999500,
                        },
                        {
                            "id": "old",
                            "symbol": "BTC_USDT",
                            "vol": 1,
                            "price": 1,
                            "orderId": "7",
                            "timestamp": 1,
                        },
                        {
                            "id": "1",
                            "symbol": "BTC_USDT",
                            "vol": 1,
                            "price": 1,
                            "fee": 0,
                            "orderId": "999",
                            "timestamp": 1795000000000,
                        },
                    ],
                ),
                detail(symbol="ETH_USDT", contractSize=0.01),
                ok("GET", DEALS, {"resultList": None}),
            ],
        ),
    ]


def stream_cases() -> list[dict[str, Any]]:
    """Returns private stream cases.

    Returns:
        Cases.
    """
    login = '{"channel":"rs.login","data":"success","ts":1795000000500}'
    order = {
        "channel": "push.personal.order",
        "data": {
            "orderId": 123456789,
            "symbol": "BTC_USDT",
            "positionId": 987654321,
            "price": 45000.5,
            "vol": 10,
            "leverage": 20,
            "side": 1,
            "category": 1,
            "orderType": 1,
            "dealAvgPrice": 45000.0,
            "dealVol": 5,
            "state": 2,
            "errorCode": 0,
            "externalOid": CID,
            "updateTime": 1795000001000,
        },
        "ts": 1795000001000,
    }
    deal = {
        "channel": "push.personal.order.deal",
        "data": {
            "id": 987654321,
            "symbol": "BTC_USDT",
            "side": 1,
            "vol": 10,
            "price": 45000.5,
            "feeCurrency": "USDT",
            "fee": 0.225,
            "timestamp": 1795000001500,
            "isTaker": True,
            "orderId": 123456789,
            "externalOid": CID,
        },
    }
    position = {
        "channel": "push.personal.position",
        "data": {
            "symbol": "BTC_USDT",
            "holdVol": 10,
            "positionType": 1,
            "state": 3,
            "holdAvgPrice": 45000,
        },
    }
    asset = {
        "channel": "push.personal.asset",
        "data": {
            "currency": "USDT",
            "positionMargin": 5000.0,
            "frozenBalance": 1000.0,
            "availableBalance": 9000.0,
        },
        "ts": 1795000003000,
    }
    plan = {
        "channel": "push.personal.plan.order",
        "data": {"id": 55, "state": 2, "orderId": 0},
        "ts": 1795000004000,
    }
    resync = [
        detail(),
        ok("GET", DEALS, []),
        ok("GET", OPEN, {"resultList": []}),
        ok("GET", POSITIONS, []),
        ok(
            "GET",
            ASSETS,
            [{"currency": "USDT", "equity": 1, "availableOpen": 1}],
        ),
    ]
    return [
        case(
            "private_stream_json_and_protobuf",
            [step("stream", count=100)],
            known=[known(SL, "stop_market", "plan:55")],
            http=resync + resync[1:],
            ws=[
                {
                    "frames": [
                        '{"channel":"pong","data":1795000000400}',
                        login,
                        order,
                        pb(
                            "orderChange",
                            "push.personal.order",
                            orderId="123456789",
                            symbol="BTC_USDT",
                            price="45000.5",
                            vol="10",
                            dealVol="10",
                            state=3,
                            externalOid=CID,
                            updateTime=1795000002000,
                        ),
                        deal,
                        pb(
                            "orderDealDetail",
                            "push.personal.order.deal",
                            id="987654322",
                            symbol="BTC_USDT",
                            vol="10",
                            price="45000.5",
                            feeCurrency="USDT",
                            fee="0.225",
                            timestamp=1795000002000,
                            orderId="123456789",
                        ),
                        position,
                        pb(
                            "positionChange",
                            "push.personal.position.v2",
                            symbol="BTC_USDT",
                            holdVol="10",
                            positionType=2,
                            state=1,
                            holdAvgPrice="45000",
                        ),
                        asset,
                        pb(
                            "assetChange",
                            "push.personal.asset",
                            currency="USDT",
                            positionMargin="5000",
                            frozenBalance="1000",
                            availableBalance="9000",
                        ),
                        pb("assetChange", "", currency="BTC"),
                        {
                            "channel": "push.personal.plan.order",
                            "data": {"id": 56, "state": 2},
                        },
                        {
                            "channel": "push.personal.plan.order",
                            "data": {"id": 55, "state": 1, "orderId": "0"},
                        },
                        plan,
                        pb(
                            "contractPlanOrder",
                            "push.personal.plan.order",
                            id="55",
                            state=4,
                            orderId="901",
                        ),
                        '{"channel":"rs.error","data":"x"}',
                        '{"channel":"pong","data":1}',
                        "not json",
                        {"binary_hex": "ffffff"},
                    ],
                    "error": True,
                },
                {"frames": [login, order]},
            ],
        ),
        case(
            "private_stream_login_refused",
            [step("stream", count=5)],
            ws=[
                {
                    "frames": [
                        '{"channel":"rs.error","data":"Invalid signature"}'
                    ]
                }
            ],
        ),
        case(
            "private_stream_login_never_acknowledged",
            [step("stream", count=5)],
            ws=[{"frames": ['{"channel":"pong","data":1}'] * 5}],
        ),
        case(
            "private_stream_login_times_out",
            [step("stream", count=1)],
            ws=[{"frames": []}],
        ),
    ]


def cases() -> list[dict[str, Any]]:
    """Returns every MEXC case.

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
