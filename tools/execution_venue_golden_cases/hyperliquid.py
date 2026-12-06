# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Hyperliquid golden cases and signing vectors (documented shapes, fake keys).

Every private key here is obviously fake: repeated bytes (``0x1111…``) or
the official SDK's published test key (``0x0123456789…``). The vectors
record the msgpack bytes, action hashes, EIP-712 digests and signatures
that ``hyperliquid.py`` produces with ``msgpack`` and ``eth-account``.
"""

from __future__ import annotations

import decimal
import importlib
from typing import Any

from joseph_execution.adapters.venues import hyperliquid
from joseph_execution.adapters.venues import wire
from joseph_execution.domain import errors

VENUE = "hyperliquid"
CID = "j0123456789abcdef0123456789abcd"
SL = f"{CID}-sl"
TP = f"{CID}-tp2"
INSTRUMENT = "hyperliquid:perp:BTC"
AGENT_KEY = "0x" + "11" * 32
"""Fake API wallet key (address 0x19e7…ff2a)."""
SDK_KEY = "0x" + "0123456789" * 6 + "0123"
"""The official SDK's published signing test key."""
MASTER = "0x" + "ab" * 20
"""Fake master account address."""
KEYS = {"agent_private_key": AGENT_KEY, "account_address": MASTER}
META = {
    "universe": [
        {"name": "BTC", "szDecimals": 5, "maxLeverage": 40},
        {"name": "ETH", "szDecimals": 4, "maxLeverage": 25},
        {"name": "kPEPE", "szDecimals": 0, "maxLeverage": 10},
    ]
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


def info(body: Any, status: int = 200) -> dict[str, Any]:
    """Scripts an ``/info`` answer.

    Args:
        body: Answer body.
        status: HTTP status.

    Returns:
        Script entry.
    """
    return answer("POST", "/info", body, status)


def exchange(
    data: Any = None, raw: Any = None, status: int = 200
) -> dict[str, Any]:
    """Scripts an ``/exchange`` answer.

    Args:
        data: ``response.data`` of an ``ok`` answer.
        raw: Full body sent instead (errors), when given.
        status: HTTP status.

    Returns:
        Script entry.
    """
    if raw is not None:
        return answer("POST", "/exchange", raw, status)
    response: dict[str, Any] = {"type": "order"}
    if data is not None:
        response["data"] = data
    return answer(
        "POST", "/exchange", {"status": "ok", "response": response}, status
    )


def meta() -> dict[str, Any]:
    """Scripts ``meta``.

    Returns:
        Script entry.
    """
    return info(META)


def mids(**coins: str) -> dict[str, Any]:
    """Scripts ``allMids``.

    Args:
        **coins: Mid per coin (BTC 95000 when empty).

    Returns:
        Script entry.
    """
    return info(coins or {"BTC": "95000"})


def role(kind: str = "agent", user: str = MASTER) -> dict[str, Any]:
    """Scripts ``userRole``.

    Args:
        kind: ``role``.
        user: ``data.user``.

    Returns:
        Script entry.
    """
    return info({"role": kind, "data": {"user": user}})


def state(value: str = "100", used: str = "10", **extra: Any) -> dict[str, Any]:
    """Scripts ``clearinghouseState``.

    Args:
        value: ``accountValue``.
        used: ``totalMarginUsed``.
        **extra: Other fields (``assetPositions``, ``time``).

    Returns:
        Script entry.
    """
    return info(
        {
            "marginSummary": {
                "accountValue": value,
                "totalMarginUsed": used,
                "totalNtlPos": "0",
                "totalRawUsd": value,
            },
            "withdrawable": value,
            **extra,
        }
    )


def resting(oid: int = 77738308) -> dict[str, Any]:
    """Scripts a resting ``order`` answer.

    Args:
        oid: Venue order id.

    Returns:
        Script entry.
    """
    return exchange({"statuses": [{"resting": {"oid": oid}}]})


def filled(total: str, oid: int = 5) -> dict[str, Any]:
    """Scripts a filled ``order`` answer.

    Args:
        total: ``totalSz``.
        oid: Venue order id.

    Returns:
        Script entry.
    """
    return exchange(
        {
            "statuses": [
                {"filled": {"totalSz": total, "avgPx": "95010", "oid": oid}}
            ]
        }
    )


def default() -> dict[str, Any]:
    """Scripts the ``default`` answer of ``updateLeverage``.

    Returns:
        Script entry.
    """
    return exchange(raw={"status": "ok", "response": {"type": "default"}})


def order_object(
    cid: str | None = CID, oid: int = 91, **over: Any
) -> dict[str, Any]:
    """Builds an ``orderStatus.order.order`` object.

    Args:
        cid: Client id encoded as ``cloid`` (``None``: no cloid).
        oid: Venue order id.
        **over: Fields to replace.

    Returns:
        Order object.
    """
    fields: dict[str, Any] = {
        "coin": "BTC",
        "side": "B",
        "limitPx": "50000",
        "sz": "0.0006",
        "oid": oid,
        "timestamp": 1795000000000,
        "triggerCondition": "N/A",
        "isTrigger": False,
        "triggerPx": "0.0",
        "children": [],
        "isPositionTpsl": False,
        "reduceOnly": False,
        "orderType": "Limit",
        "origSz": "0.001",
        "tif": "Gtc",
        "cloid": None if cid is None else wire.cloid_of(cid),
    }
    fields.update(over)
    return fields


def status(
    name: str = "open", ts: int = 1795000000500, **over: Any
) -> dict[str, Any]:
    """Scripts an ``orderStatus`` answer.

    Args:
        name: Order status.
        ts: ``statusTimestamp``.
        **over: Order object fields to replace.

    Returns:
        Script entry.
    """
    return info(
        {
            "status": "order",
            "order": {
                "order": order_object(**over),
                "status": name,
                "statusTimestamp": ts,
            },
        }
    )


def unknown() -> dict[str, Any]:
    """Scripts an ``unknownOid`` answer.

    Returns:
        Script entry.
    """
    return info({"status": "unknownOid"})


def request(**over: Any) -> dict[str, Any]:
    """Builds a submit request (GTC limit buy 0.001 BTC @ 50000, 5x cross).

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
        "quantity_base": "0.001",
        "time_in_force": "GTC",
        "reduce_only": False,
        "limit_price": "50000",
        "leverage": "5",
        "margin_mode": "cross",
    }
    fields.update(over)
    return fields


def market(**over: Any) -> dict[str, Any]:
    """Builds a reduce-only IOC market submit request.

    Args:
        **over: Fields to replace.

    Returns:
        Request arguments.
    """
    fields: dict[str, Any] = {
        "order_type": "market",
        "limit_price": None,
        "time_in_force": "IOC",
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


def known(
    cid: str = CID,
    order_type: str = "limit",
    instrument: str = INSTRUMENT,
) -> dict[str, Any]:
    """Builds a directory entry.

    Args:
        cid: Client order id.
        order_type: Order type.
        instrument: Instrument id.

    Returns:
        Known order.
    """
    return {
        "client_order_id": cid,
        "instrument_id": instrument,
        "order_type": order_type,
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
    agent = hyperliquid.address_of(AGENT_KEY)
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
                state(time=1795000000123),
                meta(),
                exchange({"statuses": ["success"]}),
                status("canceled"),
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
            credentials={
                "agent_private_key": AGENT_KEY,
                "account_address": " ",
            },
        ),
        case(
            "short_address_refused",
            [step("capabilities"), step("account_snapshot")],
            credentials={
                "agent_private_key": AGENT_KEY,
                "account_address": "0x12",
            },
        ),
        case(
            "non_hex_address_refused",
            [step("capabilities"), step("account_snapshot")],
            credentials={
                "agent_private_key": AGENT_KEY,
                "account_address": "0x" + "g" * 40,
            },
        ),
        case(
            "unreadable_key_refused",
            [step("capabilities"), step("account_snapshot")],
            credentials={"agent_private_key": "zz", "account_address": MASTER},
        ),
        case(
            "short_key_refused",
            [step("capabilities")],
            credentials={
                "agent_private_key": "0x" + "11" * 31,
                "account_address": MASTER,
            },
        ),
        case(
            "master_key_refused",
            [step("capabilities")],
            credentials={
                "agent_private_key": AGENT_KEY,
                "account_address": agent.upper().replace("0X", "0x"),
            },
        ),
        case(
            "negotiation_checks_the_agent_role",
            [
                step("capabilities"),
                step("health"),
                step("capabilities"),
                step("submit_order", **request()),
            ],
            http=[
                mids(BTC="95000.5", ETH="3000"),
                role(user=MASTER.upper().replace("0X", "0x")),
                state(),
                meta(),
                default(),
                resting(),
            ],
        ),
        case(
            "testnet_signs_with_source_b",
            [step("capabilities"), step("submit_order", **request())],
            credentials={**KEYS, "environment": "testnet"},
            http=[mids(), role(), state(), meta(), default(), resting()],
        ),
        case(
            "unapproved_agent_and_failed_probe_cache",
            [
                step("capabilities"),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
                step("advance", seconds=31.0),
                step("capabilities"),
            ],
            http=[
                mids(),
                info({"role": "missing"}),
                mids(),
                role(user="0x" + "cd" * 20),
                mids(),
                info(None),
            ],
        ),
        case(
            "unhealthy_venue",
            [
                step("capabilities"),
                step("health"),
                step("advance", seconds=16.0),
                step("capabilities"),
                step("advance", seconds=16.0),
                step("capabilities"),
            ],
            http=[
                info({}),
                info("<html>busy</html>", 502),
                info(["BTC"]),
            ],
        ),
        case(
            "role_probe_errors",
            [step("capabilities")],
            http=[
                mids(),
                info({"error": "Too many requests"}, 400),
            ],
        ),
    ]


def submit_cases() -> list[dict[str, Any]]:
    """Returns order placement cases.

    Returns:
        Cases.
    """
    rejections = [
        {"statuses": [{"error": "Insufficient margin to place order."}]},
        {"statuses": [{"error": "Order must have minimum value of $10."}]},
        {
            "statuses": [
                {
                    "error": "Post only order would have immediately "
                    "matched, bbo was 94999."
                }
            ]
        },
        {"statuses": [{"error": "Price must be divisible by tick size."}]},
    ]
    failures = [
        exchange(
            raw={
                "status": "err",
                "response": "L1 error: User or API Wallet 0x1 does not exist.",
            }
        ),
        exchange(raw={"status": "err", "response": "Invalid signature"}),
        exchange(raw={"status": "err"}),
        exchange(raw={"status": "err", "response": "Too many requests"}),
        exchange(raw="plain text", status=400),
        exchange(raw={"status": "err", "response": "busy"}, status=502),
        answer("POST", "/exchange", None, 429, {"Retry-After": "1"}),
    ]
    return [
        case(
            "limit_orders_set_leverage_once_with_rising_nonces",
            [
                step("submit_order", **request(time_in_force="POST_ONLY")),
                step(
                    "submit_order",
                    **request(client_order_id=f"{CID}-tp1"),
                ),
                step("advance", ms=5),
                step(
                    "submit_order",
                    **request(
                        client_order_id="manual-order_7",
                        margin_mode="isolated",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=TP,
                        instrument_id="hyperliquid:perp:ETH",
                        side="sell",
                        quantity_base="0.0100",
                        limit_price="3012.5",
                        leverage="3",
                    ),
                ),
            ],
            http=[
                meta(),
                default(),
                resting(),
                resting(77738309),
                default(),
                resting(77738310),
                default(),
                exchange({"statuses": [{"resting": {"oid": 77738311}}]}),
            ],
        ),
        case(
            "market_orders_use_the_slippage_band",
            [
                step("submit_order", **market()),
                step(
                    "submit_order",
                    **market(side="sell", quantity_base="0.002"),
                ),
                step(
                    "submit_order",
                    **market(
                        client_order_id="manual-pepe",
                        instrument_id="hyperliquid:perp:kPEPE",
                        quantity_base="1000",
                    ),
                ),
                step("submit_order", **market(quantity_base="0.0005")),
                step(
                    "submit_order",
                    **market(
                        instrument_id="hyperliquid:perp:ETH",
                        quantity_base="0.01",
                        side="sell",
                    ),
                ),
            ],
            http=[
                meta(),
                mids(),
                filled("0.0005"),
                mids(BTC="95000.37"),
                filled("0.002", 6),
                mids(kPEPE="0.0123456"),
                resting(7),
                mids(BTC="123456.7"),
                filled("0.0005", 8),
                mids(ETH="3012.345"),
                filled("0.004", 9),
            ],
        ),
        case(
            "stop_orders_are_sl_triggers",
            [
                step(
                    "submit_order",
                    **market(
                        client_order_id=SL,
                        side="sell",
                        order_type="stop_market",
                        trigger_price="90000",
                        time_in_force="GTC",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        client_order_id=f"{CID}-tp3",
                        order_type="stop_limit",
                        trigger_price="96000",
                        limit_price="96500",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        order_type="stop_limit",
                        trigger_price="95000.55",
                        limit_price="96500",
                    ),
                ),
                step(
                    "submit_order",
                    **request(
                        order_type="stop_limit",
                        trigger_price="96000",
                        limit_price="96500.5",
                        reduce_only=True,
                    ),
                ),
            ],
            http=[meta(), resting(10), default(), resting(11)],
        ),
        case(
            "refused_before_sending",
            [
                step(
                    "submit_order",
                    **request(limit_price="95123.45", reduce_only=True),
                ),
                step(
                    "submit_order",
                    **request(quantity_base="0.0000001", reduce_only=True),
                ),
                step("submit_order", **request(quantity_base="0")),
                step("submit_order", **request(time_in_force="FOK")),
                step("submit_order", **request(time_in_force="DAY")),
                step(
                    "submit_order",
                    **request(instrument_id="hyperliquid:perp:NOPE"),
                ),
                step(
                    "submit_order",
                    **request(instrument_id="hyperliquid:spot:BTC"),
                ),
                step("submit_order", **request(leverage="2.5")),
                step("submit_order", **request(leverage="0")),
                step("submit_order", **market(client_order_id="manual-2")),
                step("submit_order", **request(limit_price="123456")),
            ],
            http=[meta(), mids(ETH="1"), default(), resting(12)],
        ),
        case(
            "venue_rejections_and_errors",
            [step("submit_order", **request(reduce_only=True))]
            * (len(rejections) + len(failures) + 1),
            http=[meta()]
            + [exchange(r) for r in rejections]
            + failures
            + [exchange({"statuses": []})],
        ),
        case(
            "odd_order_answers",
            [step("submit_order", **request(reduce_only=True))] * 7,
            http=[
                meta(),
                exchange(),
                exchange({"statuses": [{"filled": {"oid": 3}}]}),
                exchange({"statuses": ["success"]}),
                exchange({"statuses": [{"waitingForFill": None}]}),
                exchange({"statuses": [{"resting": {}}]}),
                exchange({"statuses": [{"filled": {"totalSz": "0.001"}}]}),
                exchange({"statuses": [{"filled": {"totalSz": None}}]}),
            ],
        ),
    ]


def order_cases() -> list[dict[str, Any]]:
    """Returns query, cancel and amend cases.

    Returns:
        Cases.
    """
    rejected: dict[str, Any] = {"cid": None, "oid": 8, "sz": "0.001"}
    return [
        case(
            "queries",
            [
                step("get_order_by_client_id", client_order_id=CID),
                step("get_order_by_client_id", client_order_id="j" + "f" * 30),
                step("get_order_by_client_id", client_order_id=SL),
                step("get_order_by_client_id", client_order_id="manual-3"),
                step("get_order_by_client_id", client_order_id="manual-4"),
            ],
            http=[
                status(),
                unknown(),
                status("filled", cid=SL, sz="0.0", oid=92),
                status("perpMarginRejected", **rejected),
                status("triggered", 0, cid="manual-4", oid=93, sz="0.001"),
            ],
        ),
        case(
            "cancel_known_order",
            [
                step("cancel_order", client_order_id=CID),
                step("cancel_order", client_order_id=CID),
            ],
            known=[known()],
            http=[
                meta(),
                exchange({"statuses": ["success"]}),
                status("canceled", sz="0.0006"),
                exchange(),
                status("marginCanceled"),
            ],
        ),
        case(
            "cancel_unknown_to_the_oms_reads_the_coin",
            [step("cancel_order", client_order_id="manual-5")],
            http=[
                status(cid="manual-5", coin="ETH", oid=94),
                meta(),
                exchange({"statuses": ["success"]}),
                status("canceled", cid="manual-5", coin="ETH", oid=94),
            ],
        ),
        case(
            "cancel_missing_orders",
            [
                step("cancel_order", client_order_id="manual-6"),
                step("cancel_order", client_order_id=CID),
                step("cancel_order", client_order_id=CID),
                step("cancel_order", client_order_id=SL),
            ],
            known=[
                known(),
                known(SL, "stop_market", "binance:perp:BTCUSDT"),
            ],
            http=[
                unknown(),
                unknown(),
                meta(),
                exchange(
                    {
                        "statuses": [
                            {
                                "error": "Order was never placed, already "
                                "canceled, or filled. asset=0"
                            }
                        ]
                    }
                ),
                status("filled", sz="0.0"),
                exchange({"statuses": ["success"]}),
                unknown(),
                unknown(),
            ],
        ),
        case(
            "amend_in_place",
            [
                step("amend_order", client_order_id=CID, limit_price="49000"),
                step(
                    "amend_order",
                    client_order_id=CID,
                    quantity_base="0.002",
                    limit_price="0",
                ),
                step(
                    "amend_order",
                    client_order_id=SL,
                    trigger_price="91000",
                ),
                step(
                    "amend_order",
                    client_order_id="manual-7",
                    limit_price="2999.5",
                ),
            ],
            known=[known(), known(SL, "stop_market")],
            http=[
                status(),
                meta(),
                exchange({"statuses": ["success"]}),
                status(limitPx="49000"),
                status(tif="Alo"),
                exchange({"statuses": [{"resting": {"oid": 91}}]}),
                status(sz="0.002", origSz="0.002"),
                status(
                    cid=SL,
                    oid=95,
                    side="A",
                    tif=None,
                    triggerPx="90000",
                    reduceOnly=True,
                    origSz="0.001",
                    sz="0.001",
                ),
                exchange({"statuses": ["success"]}),
                status(cid=SL, oid=95, triggerPx="91000"),
                status(cid="manual-7", coin="ETH", oid=96, tif="Ioc"),
                exchange({"statuses": ["success"]}),
                status(cid="manual-7", coin="ETH", oid=96),
            ],
        ),
        case(
            "amend_zero_values_are_not_missing",
            [
                step("amend_order", client_order_id=CID, limit_price="0"),
                step("amend_order", client_order_id=CID, quantity_base="0"),
            ],
            http=[status(), meta(), status()],
        ),
        case(
            "amend_refusals",
            [
                step("amend_order", client_order_id=CID, limit_price="1"),
                step("amend_order", client_order_id=CID, limit_price="1"),
                step("amend_order", client_order_id=CID, limit_price="1.5"),
                step("amend_order", client_order_id=CID, limit_price="49000.5"),
                step("amend_order", client_order_id=CID, limit_price="48000"),
            ],
            http=[
                unknown(),
                status("filled"),
                status(),
                meta(),
                exchange(
                    {"statuses": [{"error": "Insufficient margin to modify."}]}
                ),
                status(),
                status(),
                exchange({"statuses": ["success"]}),
                unknown(),
            ],
        ),
    ]


def fill_row(oid: int, tid: int, time: int, **over: Any) -> dict[str, Any]:
    """Builds a ``userFills`` row.

    Args:
        oid: Venue order id.
        tid: Trade id.
        time: Fill time (ms).
        **over: Fields to replace.

    Returns:
        Fill object.
    """
    row: dict[str, Any] = {
        "coin": "BTC",
        "px": "50000",
        "sz": "0.0004",
        "side": "B",
        "time": time,
        "startPosition": "0",
        "dir": "Open Long",
        "closedPnl": "0.0",
        "hash": "0x" + "00" * 32,
        "oid": oid,
        "crossed": False,
        "fee": "-0.001",
        "tid": tid,
        "feeToken": "USDC",
    }
    row.update(over)
    return row


def read_cases() -> list[dict[str, Any]]:
    """Returns snapshot, position, open order and fill cases.

    Returns:
        Cases.
    """
    positions = {
        "assetPositions": [
            {
                "type": "oneWay",
                "position": {"coin": "BTC", "szi": "-0.5", "entryPx": "1"},
            },
            {"type": "oneWay", "position": {"coin": "ETH", "szi": "0.0"}},
            {"type": "oneWay", "position": {"coin": "kPEPE", "szi": "12"}},
        ],
        "time": 5,
    }
    return [
        case(
            "reads",
            [
                step("account_snapshot"),
                step("account_snapshot"),
                step("list_positions"),
                step("list_open_orders"),
                step("list_open_orders"),
                step("list_recent_fills", since_ms=0),
                step("list_recent_fills", since_ms=1795000000000),
            ],
            known=[
                known(),
                known(SL, "stop_market"),
                known("j" + "e" * 30, "limit", "binance:perp:BTCUSDT"),
            ],
            http=[
                state("10", "40"),
                info([]),
                info(positions),
                info(
                    [
                        order_object(oid=91, sz="0.001"),
                        order_object(None, 97, sz="0.0004"),
                        order_object("manual-8", 98, origSz=None),
                        order_object("manual-9", 99, timestamp=None),
                    ]
                ),
                info(None),
                info(
                    [
                        fill_row(91, 118906512037719, 1795000000300),
                        fill_row(99, 1, 1795000000100),
                        fill_row(
                            95,
                            2,
                            1795000000200,
                            crossed=True,
                            fee="0.02",
                            feeToken=None,
                        ),
                    ]
                ),
                status(cid=SL, oid=95),
                info([fill_row(91, 3, 1795000000400, px=95001)]),
            ],
        ),
    ]


def stream_cases() -> list[dict[str, Any]]:
    """Returns private stream cases.

    Returns:
        Cases.
    """
    updates = {
        "channel": "orderUpdates",
        "data": [
            {
                "order": {
                    "coin": "BTC",
                    "side": "B",
                    "limitPx": "50000",
                    "sz": "0.0",
                    "oid": 7,
                    "timestamp": 1,
                    "origSz": "0.001",
                    "cloid": wire.cloid_of(TP),
                },
                "status": "filled",
                "statusTimestamp": 9,
            },
            {
                "order": {
                    "coin": "BTC",
                    "sz": "0.001",
                    "oid": 8,
                    "origSz": "0.001",
                },
                "status": "perpMarginRejected",
                "statusTimestamp": 9,
            },
        ],
    }
    fills = {
        "channel": "userFills",
        "data": {
            "isSnapshot": False,
            "user": MASTER,
            "fills": [
                fill_row(7, 3, 9, crossed=True, fee="0.02", sz="0.001"),
                fill_row(99, 4, 9),
            ],
        },
    }
    clearing = {
        "channel": "clearinghouseState",
        "data": {
            "dex": "",
            "user": MASTER,
            "clearinghouseState": {
                "assetPositions": [
                    {
                        "position": {
                            "coin": "ETH",
                            "szi": "0.0335",
                            "entryPx": "2986.3",
                        }
                    }
                ],
                "marginSummary": {
                    "accountValue": "13109.48",
                    "totalMarginUsed": "4.96",
                },
            },
        },
    }
    resync = [
        info([fill_row(91, 5, 1794999000000)]),
        status(),
        info([order_object(oid=91, sz="0.001")]),
        state("1", "0"),
        state("1", "0", time=1795000000999),
    ]
    return [
        case(
            "user_stream_with_resync_and_reconnect",
            [step("stream", count=11)],
            known=[known()],
            http=[*resync, resync[0], *resync[2:]],
            ws=[
                {
                    "frames": [
                        "Websocket connection established.",
                        {"channel": "subscriptionResponse", "data": {}},
                    ],
                    "error": True,
                },
                {
                    "frames": [
                        {"channel": "subscriptionResponse", "data": {}},
                        updates,
                        fills,
                        "{not json",
                        {"channel": "pong"},
                        clearing,
                        # Never read by Python (the consumer stops after 11
                        # events); they keep the eager Rust producer
                        # blocked until the stream is dropped.
                        clearing,
                        clearing,
                    ]
                },
            ],
        ),
        case(
            "testnet_user_stream",
            [step("stream", count=2)],
            credentials={**KEYS, "environment": "testnet"},
            http=[info([]), info([]), state("2", "1"), state("2", "1")],
            ws=[
                {
                    "frames": [
                        {"channel": "orderUpdates", "data": []},
                        {
                            "channel": "orderUpdates",
                            "data": [
                                {
                                    "order": order_object(oid=91),
                                    "status": "open",
                                    "statusTimestamp": None,
                                }
                            ],
                        },
                        {"channel": "orderUpdates", "data": []},
                        # Kept for the eager Rust producer (see above).
                        {
                            "channel": "orderUpdates",
                            "data": [
                                {"order": order_object(), "status": "open"}
                            ],
                        },
                    ]
                }
            ],
        ),
    ]


def cases() -> list[dict[str, Any]]:
    """Returns every Hyperliquid case.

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


def tagged(value: Any) -> Any:
    """Tags containers so a reader without ordered maps keeps the order.

    Args:
        value: Action value.

    Returns:
        ``{"obj": [[key, value], ...]}`` for dicts, ``{"arr": [...]}`` for
        lists, ``{"rep": [char, count]}`` for long runs of one character,
        the value itself otherwise.
    """
    if isinstance(value, str) and len(value) > 300 and len(set(value)) == 1:
        return {"rep": [value[0], len(value)]}
    if isinstance(value, dict):
        return {"obj": [[k, tagged(v)] for k, v in value.items()]}
    if isinstance(value, list):
        return {"arr": [tagged(v) for v in value]}
    return value


def _actions() -> list[tuple[dict[str, Any], str | None, int, int | None]]:
    """Lists the actions signed by the vectors.

    Returns:
        ``(action, vault, nonce, expires_after)`` tuples.
    """
    order = {
        "a": 0,
        "b": True,
        "p": "95000",
        "s": "0.001",
        "r": False,
        "t": {"limit": {"tif": "Gtc"}},
        "c": wire.cloid_of(CID),
    }
    trigger = {
        **order,
        "b": False,
        "r": True,
        "t": {
            "trigger": {"isMarket": True, "triggerPx": "90000", "tpsl": "sl"}
        },
    }
    nonce = 1_795_000_000_000
    return [
        (
            {"type": "order", "orders": [order], "grouping": "na"},
            None,
            nonce,
            nonce + 60_000,
        ),
        (
            {"type": "order", "orders": [trigger, order], "grouping": "na"},
            None,
            nonce + 1,
            None,
        ),
        (
            {
                "type": "updateLeverage",
                "asset": 140,
                "isCross": False,
                "leverage": 50,
            },
            None,
            nonce,
            nonce + 60_000,
        ),
        (
            {
                "type": "cancelByCloid",
                "cancels": [{"asset": 65_535, "cloid": wire.cloid_of(SL)}],
            },
            "0x" + "ab" * 20,
            nonce,
            None,
        ),
        (
            {
                "type": "batchModify",
                "modifies": [{"oid": wire.cloid_of(TP), "order": order}],
            },
            None,
            2**40,
            2**63 - 1,
        ),
        (
            {
                "type": "dummy",
                "ints": [
                    0,
                    127,
                    128,
                    255,
                    256,
                    65_535,
                    65_536,
                    2**32 - 1,
                    2**32,
                    2**63 - 1,
                ],
                "negatives": [
                    -1,
                    -32,
                    -33,
                    -128,
                    -129,
                    -32_768,
                    -32_769,
                    -(2**31),
                    -(2**31) - 1,
                    -(2**63),
                ],
                "text": [
                    "",
                    "a" * 31,
                    "b" * 32,
                    "c" * 255,
                    "d" * 256,
                    "é" * 33000,
                    "Ⓢ😀",
                ],
                "flags": [True, False, None],
                "wide": list(range(16)),
                "map": {f"k{i}": i for i in range(16)},
                "nested": [[[]], {}, {"x": [{"y": None}]}],
            },
            None,
            0,
            0,
        ),
    ]


def vectors() -> dict[str, Any]:
    """Computes the signing vectors of ``hyperliquid.py``.

    Returns:
        Keys and addresses, actions with their msgpack bytes, hashes,
        EIP-712 digests and signatures, a signature sweep, price rule
        results and error mappings.
    """
    packer = importlib.import_module("msgpack")
    messages = importlib.import_module("eth_account.messages")
    utils = importlib.import_module("eth_utils")
    keys = [AGENT_KEY, SDK_KEY, "0x" + "22" * 32]
    actions = []
    for action, vault, nonce, expires in _actions():
        digest = hyperliquid.action_hash(action, vault, nonce, expires)
        packed: bytes = packer.packb(action)
        signed: dict[str, Any] = {}
        for mainnet in (True, False):
            typed = messages.encode_typed_data(
                full_message=hyperliquid.l1_payload(digest, mainnet)
            )
            signable = utils.keccak(
                b"\x19" + typed.version + typed.header + typed.body
            )
            signed["mainnet" if mainnet else "testnet"] = {
                "digest": signable.hex(),
                "signatures": [
                    hyperliquid.sign_l1_action(
                        k, action, vault, nonce, expires, mainnet
                    )
                    for k in keys
                ],
            }
        actions.append(
            {
                "action": tagged(action),
                "vault": vault,
                "nonce": nonce,
                "expires_after": expires,
                # Long encodings are covered by the hash and their length.
                "msgpack": packed.hex() if len(packed) <= 4096 else None,
                "msgpack_len": len(packed),
                "hash": digest.hex(),
                **signed,
            }
        )
    sweep_action = {"type": "scheduleCancel", "time": 1_795_000_000_000}
    sweep = [
        hyperliquid.sign_l1_action(
            AGENT_KEY, sweep_action, None, nonce, None, nonce % 2 == 0
        )
        for nonce in range(512)
    ]
    key_texts = [
        AGENT_KEY,
        AGENT_KEY.upper(),
        AGENT_KEY[2:],
        "0x" + "1" * 63,
        SDK_KEY,
        "0x" + "22" * 32,
        "zz",
        "",
        "0x",
        "0x" + "11" * 31,
        "0x" + "11" * 33,
        "0x" + "00" * 32,
        "0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364140",
        "0xfffffffffffffffffffffffffffffffebaaedce6af48a03bbfd25e8cd0364141",
    ]
    addresses = []
    for text in key_texts:
        try:
            addresses.append(
                {"key": text, "address": hyperliquid.address_of(text)}
            )
        except ValueError:
            addresses.append({"key": text, "address": None})
    return {
        "keys": addresses,
        "actions": actions,
        "sweep": {"action": tagged(sweep_action), "signatures": sweep},
        "prices": _prices(),
        "errors": _errors(),
    }


def _prices() -> list[dict[str, Any]]:
    """Computes ``price_wire`` and ``valid_price`` results.

    Returns:
        One entry per price, size decimals and rounding.
    """
    prices = [
        "95475.000",
        "94524.36815",
        "123456.7",
        "100000",
        "100000.5",
        "99999.95",
        "0.0123456",
        "0.012345",
        "1670.12",
        "3027.40688",
        "3.1",
        "0.00000123456",
        "12345678.9",
    ]
    out = []
    for text in prices:
        price = decimal.Decimal(text)
        for sz in (0, 1, 4, 5, 6):
            out.append(
                {
                    "price": text,
                    "sz_decimals": sz,
                    "up": wire.text(
                        hyperliquid.price_wire(price, sz, decimal.ROUND_UP)
                    ),
                    "down": wire.text(
                        hyperliquid.price_wire(price, sz, decimal.ROUND_DOWN)
                    ),
                    "even": wire.text(
                        hyperliquid.price_wire(
                            price, sz, decimal.ROUND_HALF_EVEN
                        )
                    ),
                    "valid": hyperliquid.valid_price(price, sz),
                }
            )
    return out


def _errors() -> list[dict[str, Any]]:
    """Maps documented error strings.

    Returns:
        Class, code and message per text.
    """
    texts = [
        "Insufficient margin to place order. asset=0",
        "Insufficient spot balance asset=10000",
        "L1 error: User or API Wallet 0x1 does not exist.",
        "Must deposit before performing actions. User: 0x1",
        "Invalid signature",
        "Order was never placed, already canceled, or filled. asset=0",
        "Unknown oid",
        "Price must be divisible by tick size. asset=0",
        "Order must have minimum value of $10. asset=0",
        "Too many cumulative requests sent",
        "Rate limit exceeded",
        "Order has invalid size.",
        "x" * 250,
        "ÉTAT INSUFFICIENT",
    ]
    out = []
    for text in texts:
        err: errors.ExecutionError = hyperliquid.map_error(text)
        out.append(
            {
                "text": text,
                "class": type(err).__name__,
                "code": err.code,
                "message": err.message,
            }
        )
    return out
