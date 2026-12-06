# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Records golden vectors of the Python broker adapters for the Rust port.

The Rust crate ``crates/execution-brokers`` ports
``joseph_execution.adapters.brokers``; ``tests/goldens.rs`` there replays
these vectors:

* capabilities, gate reasons and refusal messages of every broker;
* the pure IBKR and SinoPac mappings (order fields, statuses, venue states,
  fills, contracts, tags and identifier masking);
* the TWS API wire protocol as ``ib_async`` speaks it: the bytes of every
  request the adapter sends (placeOrder, cancelOrder, reqContractDetails,
  ...) and recorded server messages (openOrder, orderStatus, execDetails,
  ...) with what ``ib_async`` decodes from them, including the placeOrder
  bytes of a modification of a decoded order. The server messages double
  as templates of the Rust mock TWS server (named slots are field
  indexes).

Run it from the repository root with the ``ibkr`` extra::

    uv run --project joseph-execution-engine --extra ibkr python \
        tools/execution_broker_goldens.py \
        crates/execution-brokers/tests/fixtures/broker-goldens.json
"""

from __future__ import annotations

import asyncio
import dataclasses
import datetime
import decimal
import enum
import json
import pathlib
import sys
import types
from typing import Any

import ib_async
from ib_async import client as ib_client

from joseph_execution.adapters.brokers import base
from joseph_execution.adapters.brokers import capabilities
from joseph_execution.adapters.brokers import catalog
from joseph_execution.adapters.brokers import ibkr
from joseph_execution.adapters.brokers import sinopac
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.ports import trading

_Decimal = decimal.Decimal
SERVER_VERSIONS = (176, 178)
CLIENT_ID = 17
UNSET_DOUBLE = "1.7976931348623157E308"
UNSET_INTEGER = "2147483647"


def plain(value: object) -> object:  # noqa: PLR0911 - one return per value kind
    """Converts a Python value into JSON data.

    Args:
        value: Enum, decimal, tuple, dataclass or plain value.

    Returns:
        JSON-compatible data; decimals become ``{"decimal": text}``.
    """
    if isinstance(value, enum.Enum):
        return value.value
    if isinstance(value, decimal.Decimal):
        return {"decimal": str(value)}
    if isinstance(value, float):
        return {"float": repr(value)}
    if isinstance(value, (list, tuple)):
        return [plain(item) for item in value]
    if isinstance(value, dict):
        return {str(key): plain(item) for key, item in value.items()}
    if dataclasses.is_dataclass(value) and not isinstance(value, type):
        return {
            field.name: plain(getattr(value, field.name))
            for field in dataclasses.fields(value)
        }
    return value


def outcome(call: Any) -> dict[str, object]:
    """Runs a call and records its result or error.

    Args:
        call: Zero-argument callable.

    Returns:
        ``{"ok": result}`` or ``{"error": {"code", "message", "class"}}``.
    """
    try:
        return {"ok": plain(call())}
    except errors.ExecutionError as err:
        return {
            "error": {
                "code": err.code,
                "message": err.message,
                "class": type(err).__name__,
            }
        }


def request(**overrides: object) -> trading.VenueOrderRequest:
    """Builds a venue request.

    Args:
        **overrides: Fields replacing the defaults.

    Returns:
        By default a DAY limit buy of 10 AAPL at 190.01.
    """
    fields: dict[str, object] = {
        "account_id": "acct",
        "instrument_id": "nasdaq:stock:AAPL",
        "client_order_id": "j1",
        "side": enums.OrderSide.BUY,
        "order_type": enums.OrderType.LIMIT,
        "quantity_base": _Decimal(10),
        "time_in_force": enums.TimeInForce.DAY,
        "reduce_only": False,
        "limit_price": _Decimal("190.01"),
    }
    fields.update(overrides)
    return trading.VenueOrderRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


def request_json(req: trading.VenueOrderRequest) -> dict[str, object]:
    """Serializes a venue request for the Rust test.

    Args:
        req: Venue request.

    Returns:
        The fields the mappings read.
    """
    return {
        "client_order_id": req.client_order_id,
        "instrument_id": req.instrument_id,
        "side": req.side.value,
        "order_type": req.order_type.value,
        "quantity_base": str(req.quantity_base),
        "time_in_force": req.time_in_force.value,
        "limit_price": None
        if req.limit_price is None
        else str(req.limit_price),
        "trigger_price": None
        if req.trigger_price is None
        else str(req.trigger_price),
        "outside_rth": req.outside_rth,
    }


def capability_vectors() -> dict[str, object]:
    """Records documented capabilities, gates and refusals.

    Returns:
        Vectors.
    """
    gated = catalog.build(
        live_trading_enabled=False,
        ibkr_config=ibkr.IbkrConfig(),
        ibkr_enabled=True,
        sinopac_config=None,
        sinopac_enabled=True,
        market_data=None,  # type: ignore[arg-type]  # gated adapters never read market data
        clock=None,  # type: ignore[arg-type]  # gated adapters never read the clock
        account_lookup=lambda _: None,
    )
    unconfigured = sinopac.SinopacAdapter(
        None,
        sinopac.ShioajiFactory,
        None,
        lambda _: None,  # type: ignore[arg-type]  # never called while gated
    )
    refusals = {}
    for name, adapter in [
        *gated.items(),
        ("sinopac_unconfigured", unconfigured),
    ]:
        try:
            adapter.cancel_order("acct", "x").send(None)  # type: ignore[attr-defined]  # a coroutine driven by hand
        except errors.AdapterUnavailableError as err:
            refusals[name] = {"code": err.code, "message": err.message}
        except StopIteration:  # pragma: no cover - every adapter is gated
            refusals[name] = None
    notes = {}
    for name, adapter in [
        *gated.items(),
        ("sinopac_unconfigured", unconfigured),
    ]:
        coroutine = adapter.capabilities("acct")
        try:
            coroutine.send(None)
        except StopIteration as done:
            notes[name] = plain(done.value)
    return {
        "ibkr": [
            {
                "short_selling": short,
                "simulation": sim,
                "caps": plain(
                    capabilities.ibkr(short_selling=short, simulation=sim)
                ),
            }
            for short in (False, True)
            for sim in (True, False)
        ],
        "sinopac": [
            {
                "simulation": sim,
                "caps": plain(capabilities.sinopac(simulation=sim)),
            }
            for sim in (True, False)
        ],
        "cathay": plain(capabilities.cathay()),
        "cathay_awaiting_sdk": capabilities.CATHAY_AWAITING_SDK,
        "live_off": catalog.LIVE_OFF,
        "gate_reasons": [
            {
                "live": live,
                "enabled": enabled,
                "reason": catalog.gate_reason(
                    live, enabled, "JOSEPH_X_ENABLED"
                ),
            }
            for live in (False, True)
            for enabled in (False, True)
        ],
        "gated_capabilities": notes,
        "refusals": refusals,
    }


def client_id_vectors() -> list[dict[str, object]]:
    """Records client-id decoding and account masking.

    Returns:
        Vectors.
    """
    texts = [
        "j0193f0a0b1c2777777777777777777",
        "j0193f0a0b1c2777777777777777777-tp1",
        "j0193f0a0b1c2777777777777777777-",
        "j0193F0A0B1C2777777777777777777",
        "j0193f0a0b1c277777777777777777",
        "x0193f0a0b1c2777777777777777777",
        "manual",
        "",
    ]
    return [
        {
            "text": text,
            "joseph": base.is_joseph_client_id(text),
            "created_ms": base.client_order_ms(text),
            "mask": base.mask(text),
        }
        for text in texts
    ]


def ibkr_mapping_vectors() -> dict[str, object]:
    """Records the pure IBKR mappings.

    Returns:
        Vectors.
    """
    requests = [
        request(outside_rth=True),
        request(
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            side=enums.OrderSide.SELL,
            time_in_force=enums.TimeInForce.IOC,
        ),
        request(
            order_type=enums.OrderType.STOP_MARKET,
            limit_price=None,
            trigger_price=_Decimal(180),
            time_in_force=enums.TimeInForce.GTC,
        ),
        request(
            order_type=enums.OrderType.STOP_LIMIT,
            trigger_price=_Decimal("185.50"),
        ),
        request(limit_price=_Decimal("6E+2")),
        request(time_in_force=enums.TimeInForce.FOK),
        request(quantity_base=_Decimal("0.5")),
        request(quantity_base=_Decimal("12.000")),
    ]
    listings = [
        ("Nasdaq", "nasdaq"),
        ("NYSE Arca", "nyse"),
        ("NYSE American", "nyse"),
        (None, "nyse"),
        ("Cboe", "nasdaq"),
        ("Cboe BZX", "cboe"),
        (" bats ", "cboe"),
        (None, "cboe"),
        ("", "nasdaq"),
        (None, "twse"),
    ]
    masks = [
        ("account DU1234567 is not permitted", []),
        ("acct XY12 and XY123", ["XY123", "XY12"]),
        ("U7654321, F1234567 and abcU1234567", ["DU1234567"]),
        ("帳號DU1234567被拒絕 DU1234567", []),
        ("order for 12345 shares", []),
    ]
    return {
        "order_fields": [
            {
                "request": request_json(req),
                "result": outcome(
                    lambda req=req: ibkr.order_fields(req, "DU1234567")
                ),
            }
            for req in requests
        ],
        "primary_exchange": [
            {
                "listing": listing,
                "venue": venue,
                "result": outcome(
                    lambda listing=listing, venue=venue: ibkr.primary_exchange(
                        listing, venue
                    )
                ),
            }
            for listing, venue in listings
        ],
        "symbols": [
            {
                "joseph": symbol,
                "ib": ibkr.ib_symbol(symbol),
                "back": ibkr.joseph_symbol(ibkr.ib_symbol(symbol)),
            }
            for symbol in ("AAPL", "BRK.B", "BF/A")
        ],
        "fill_ids": [
            {"exec_id": exec_id, "fill_id": ibkr.fill_id(exec_id)}
            for exec_id in (
                "0000e0d5.65f1a2b3.01.01",
                "0000e0d5.65f1a2b3.01.02",
                "a.b",
                "abc",
                "1.2.3",
            )
        ],
        "masks": [
            {
                "text": text,
                "known": known,
                "masked": ibkr.mask_accounts(text, known),
            }
            for text, known in masks
        ],
        "venue_states": venue_state_vectors(),
        "venue_fills": venue_fill_vectors(),
    }


def venue_state_vectors() -> list[dict[str, object]]:
    """Records IBKR order statuses mapped to venue states.

    Returns:
        Vectors.
    """
    cases: list[dict[str, Any]] = [
        {"status": "PendingSubmit", "filled": 0.0},
        {"status": "Submitted", "filled": 0.0},
        {"status": "PreSubmitted", "filled": 4.0},
        {"status": "Filled", "filled": 10.0},
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [(201, "Error 201, reqId 5: rejected for DU1234567")],
        },
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [(202, "Error 202, reqId 5: Order Canceled")],
        },
        {"status": "Cancelled", "filled": 0.0, "error_code": 201},
        {"status": "Cancelled", "filled": 3.0, "log": [(201, "late")]},
        {"status": "ApiCancelled", "filled": 0.0},
        {"status": "Inactive", "filled": 0.0, "log": [(0, "inactive")]},
        {"status": "PendingCancel", "filled": 0.0},
        {"status": "ValidationError", "filled": 0.0},
        {"status": "Submitted", "filled": 0.0, "perm_id": 0, "order_id": 0},
        # A refused cancel: ib_async marks the trade Cancelled (10148).
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [
                (0, "", "Submitted"),
                (0, "", "PendingCancel"),
                (10148, "Error 10148, reqId 12: cannot cancel", "Cancelled"),
            ],
        },
        # A refused modification (fills and warnings in between).
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [
                (0, "", "Submitted"),
                (0, "Modify", "Submitted"),
                (0, "Fill 1.0@2.0", "Submitted"),
                (399, "Warning 399, reqId 12: note", "ValidationError"),
                (201, "Error 201, reqId 12: rejected", "Cancelled"),
            ],
        },
        # A real cancel after a refused modification and a refused cancel.
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [
                (0, "", "Submitted"),
                (0, "Modify", "Submitted"),
                (201, "Error 201, reqId 12: rejected", "Cancelled"),
                (0, "", "PendingCancel"),
                (161, "Error 161, reqId 12: not cancellable", "Cancelled"),
                (0, "", "Cancelled"),
            ],
        },
        # Bookkeeping messages are not reasons.
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [
                (0, "", "Submitted"),
                (0, "Modify", "Submitted"),
                (0, "Modified", "Submitted"),
                (0, "", "Cancelled"),
            ],
        },
        # A placement rejection after its PendingSubmit is not a refusal.
        {
            "status": "Cancelled",
            "filled": 0.0,
            "log": [
                (0, "", "PendingSubmit"),
                (201, "Error 201, reqId 12: rejected", "Cancelled"),
            ],
        },
    ]
    vectors = []
    for case in cases:
        order = ib_async.Order(
            orderId=case.get("order_id", 12),
            permId=case.get("perm_id", 900001),
            orderRef="j0193f0a0b1c2777777777777777777",
        )
        status = ib_async.OrderStatus(
            orderId=order.orderId, status=case["status"], filled=case["filled"]
        )
        log = [
            ib_async.TradeLogEntry(
                datetime.datetime(2026, 1, 5, tzinfo=datetime.UTC),
                entry[2] if len(entry) > 2 else case["status"],
                entry[1],
                entry[0],
            )
            for entry in case.get("log", [])
        ]
        trade = ib_async.Trade(ib_async.Stock("AAPL"), order, status, [], log)
        vectors.append(
            {
                "case": plain(case),
                "known": ["DU1234567"],
                "refused": ibkr.refused(trade),
                "status_before_refusal": ibkr.status_before_refusal(trade)
                if ibkr.refused(trade)
                else None,
                "state": plain(
                    ibkr.venue_state(
                        trade,
                        1795000000000,
                        case.get("error_code", 0),
                        known_accounts=["DU1234567"],
                    )
                ),
            }
        )
    return vectors


def venue_fill_vectors() -> list[dict[str, object]]:
    """Records IBKR fills mapped to venue fills.

    Returns:
        Vectors.
    """
    moment = datetime.datetime(2026, 1, 5, 19, 30, 1, tzinfo=datetime.UTC)
    cases = [
        (4.0, 190.01, 1.25, "USD", True, 1),
        (6.0, 190.0, 0.0, "", False, 2),
        (0.1 + 0.2, 0.30000000000000004, 0.35, "USD", True, 3),
        # IBKR's unset double is beyond the decimal range: zero.
        (5.0, 190.0, 1.7976931348623157e308, "USD", True, 2),
    ]
    vectors = []
    for shares, price, commission, currency, reported, liquidity in cases:
        execution = ib_async.Execution(
            execId="0000e0d5.65f1a2b3.01.01",
            time=moment,
            shares=shares,
            price=price,
            orderRef="j0193f0a0b1c2777777777777777777",
            lastLiquidity=liquidity,
        )
        report = ib_async.CommissionReport(
            execId=execution.execId if reported else "",
            commission=commission,
            currency=currency,
        )
        fill = ib_async.Fill(ib_async.Stock("AAPL"), execution, report, moment)
        vectors.append(
            {
                "shares": repr(shares),
                "price": repr(price),
                "commission": repr(commission),
                "currency": currency,
                "reported": reported,
                "last_liquidity": liquidity,
                "time_ms": round(moment.timestamp() * 1000),
                "fill": plain(ibkr.venue_fill(fill)),
            }
        )
    return vectors


class Capture:
    """A connection that records what the client sends.

    Attributes:
        sent: Framed messages.
        numBytesSent: Bytes sent (read by ``ib_async`` statistics).
        numMsgSent: Messages sent (read by ``ib_async`` statistics).
    """

    def __init__(self) -> None:
        """Initializes the recorder."""
        self.sent: list[bytes] = []
        self.numBytesSent = 0
        self.numMsgSent = 0

    def disconnect(self) -> None:
        """Does nothing (nothing is connected)."""

    def sendMsg(self, msg: bytes) -> None:  # noqa: N802 - mirrors ib_async's Connection.sendMsg
        """Records a message.

        Args:
            msg: Framed message.
        """
        self.sent.append(msg)

    def isConnected(self) -> bool:  # noqa: N802 - mirrors ib_async's Connection.isConnected
        """Reports a connection.

        Returns:
            True.
        """
        return True


def session(server_version: int) -> tuple[ib_async.IB, Capture]:
    """Builds an ``ib_async.IB`` that is ready and records its output.

    Args:
        server_version: Negotiated server version.

    Returns:
        ``(ib, capture)``.
    """
    ib = ib_async.IB()
    capture = Capture()
    ib.client.conn = capture  # type: ignore[assignment]  # records instead of sending
    ib.client.connState = ib_client.Client.CONNECTED
    ib.client._serverVersion = server_version
    ib.client.decoder.serverVersion = server_version
    ib.client._apiReady = True
    ib.client._reqIdSeq = 100
    ib.client.clientId = CLIENT_ID
    ib.wrapper.clientId = CLIENT_ID
    return ib, capture


def feed(ib: ib_async.IB, fields: list[str]) -> None:
    """Feeds one server message through ``ib_async``'s socket handler.

    Args:
        ib: Client.
        fields: Message fields.
    """
    payload = "".join(f"{field}\0" for field in fields).encode()
    ib.client._onSocketHasData(len(payload).to_bytes(4, "big") + payload)


def last_hex(capture: Capture) -> str:
    """Returns the last recorded message.

    Args:
        capture: Recorder.

    Returns:
        Hex of the framed bytes.
    """
    return capture.sent[-1].hex()


def contract_fields(c: ib_async.Contract) -> dict[str, object]:
    """Serializes the protocol fields of a contract.

    Args:
        c: Contract.

    Returns:
        Field values.
    """
    return {
        "secType": c.secType,
        "conId": c.conId,
        "symbol": c.symbol,
        "lastTradeDateOrContractMonth": c.lastTradeDateOrContractMonth,
        "strike": repr(float(c.strike)),
        "right": c.right,
        "multiplier": c.multiplier,
        "exchange": c.exchange,
        "primaryExchange": c.primaryExchange,
        "currency": c.currency,
        "localSymbol": c.localSymbol,
        "tradingClass": c.tradingClass,
    }


def stock_order(fields: dict[str, Any]) -> ib_async.Order:
    """Builds the ``ib_async.Order`` of adapter order fields.

    Args:
        fields: ``ibkr.order_fields`` result.

    Returns:
        Order.
    """
    return ib_async.Order(**fields)


def request_messages(server_version: int) -> dict[str, object]:
    """Records the bytes of the requests the adapter sends.

    Args:
        server_version: Negotiated server version.

    Returns:
        Hex of each framed message.
    """
    ib, capture = session(server_version)
    client = ib.client
    out: dict[str, object] = {}
    contract = ib_async.Stock("AAPL", "SMART", "USD", primaryExchange="NASDAQ")
    client.startApi()
    out["start_api"] = last_hex(capture)
    client.reqAutoOpenOrders(True)
    out["req_auto_open_orders"] = last_hex(capture)
    client.reqPositions()
    out["req_positions"] = last_hex(capture)
    client.reqOpenOrders()
    out["req_open_orders"] = last_hex(capture)
    client.reqAllOpenOrders()
    out["req_all_open_orders"] = last_hex(capture)
    client.reqCompletedOrders(True)
    out["req_completed_orders_api"] = last_hex(capture)
    client.reqCompletedOrders(False)
    out["req_completed_orders_all"] = last_hex(capture)
    client.reqExecutions(7, ib_async.ExecutionFilter())
    out["req_executions_7"] = last_hex(capture)
    ib.reqAccountSummaryAsync()
    out["req_account_summary_100"] = last_hex(capture)
    client.reqContractDetails(8, contract)
    out["req_contract_details_8"] = last_hex(capture)
    client.reqContractDetails(9, ib_async.Contract(conId=265598))
    out["req_contract_details_by_con_id_9"] = last_hex(capture)
    client.cancelOrder(12)
    out["cancel_order_12"] = last_hex(capture)
    orders = []
    for req in (
        request(outside_rth=True),
        request(
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            side=enums.OrderSide.SELL,
            time_in_force=enums.TimeInForce.IOC,
        ),
        request(
            order_type=enums.OrderType.STOP_LIMIT,
            trigger_price=_Decimal("185.5"),
            time_in_force=enums.TimeInForce.GTC,
        ),
    ):
        fields = ibkr.order_fields(req, "DU1234567")
        order = stock_order(fields)
        qualified = ib_async.Contract(
            secType="STK",
            conId=265598,
            symbol="AAPL",
            exchange="SMART",
            primaryExchange="NASDAQ",
            currency="USD",
            localSymbol="AAPL",
            tradingClass="NMS",
        )
        trade = ib.placeOrder(qualified, order)
        placed = last_hex(capture)
        trade.order.lmtPrice = ibkr.plain(_Decimal("189"))
        trade.order.totalQuantity = 20
        ib.placeOrder(trade.contract, trade.order)
        orders.append(
            {
                "request": request_json(req),
                "order_id": trade.order.orderId,
                "contract": contract_fields(qualified),
                "place": placed,
                "modify_189_20": last_hex(capture),
            }
        )
    out["place_orders"] = orders
    return out


def numbered(fields: list[tuple[str | None, str]]) -> dict[str, object]:
    """Builds a message template from named fields.

    Args:
        fields: ``(slot name or None, value)`` in message order.

    Returns:
        ``{"fields": [...], "slots": {name: index}}``.
    """
    return {
        "fields": [value for _, value in fields],
        "slots": {name: i for i, (name, _) in enumerate(fields) if name},
    }


def contract_part(
    c: dict[str, str], primary: bool = False
) -> list[tuple[str | None, str]]:
    """Returns the contract fields of a server message.

    Args:
        c: Contract values (symbol, secType, exchange, currency, conId).
        primary: Whether the message carries primaryExchange after exchange.

    Returns:
        Named fields.
    """
    part: list[tuple[str | None, str]] = [
        ("conId", c["conId"]),
        ("symbol", c["symbol"]),
        ("secType", c["secType"]),
        (None, ""),
        (None, "0"),
        (None, ""),
        (None, ""),
        ("exchange", c["exchange"]),
    ]
    if primary:
        part.append(("primaryExchange", c.get("primaryExchange", "")))
    part += [
        ("currency", c["currency"]),
        ("localSymbol", c["symbol"]),
        ("tradingClass", "NMS"),
    ]
    return part


def open_order(server_version: int, v: dict[str, str]) -> dict[str, object]:
    """Builds an ``openOrder`` message (TWS field order, version-aware).

    Args:
        server_version: Negotiated server version.
        v: Values of the named slots.

    Returns:
        Template.
    """
    f: list[tuple[str | None, str]] = [(None, "5"), ("orderId", v["orderId"])]
    f += contract_part(v)
    f += [
        ("action", v["action"]),
        ("totalQuantity", v["totalQuantity"]),
        ("orderType", v["orderType"]),
        ("lmtPrice", v["lmtPrice"]),
        ("auxPrice", v["auxPrice"]),
        ("tif", v["tif"]),
        (None, ""),
        ("account", v["account"]),
        (None, "O"),
        (None, "0"),
        ("orderRef", v["orderRef"]),
        ("clientId", v["clientId"]),
        ("permId", v["permId"]),
        ("outsideRth", v["outsideRth"]),
        (None, "0"),
        (None, "0"),
        (None, ""),
        (None, ""),
        (None, ""),
        (None, ""),
        (None, ""),
    ]
    if server_version < 177:
        f.append((None, ""))
    f += [
        (None, ""),
        (None, ""),
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, ""),
        (None, "0"),
        (None, ""),
        (None, "-1"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_INTEGER),
        (None, "3"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_INTEGER),
        (None, ""),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_INTEGER),
        (None, UNSET_INTEGER),
        (None, UNSET_DOUBLE),
        (None, ""),
        (None, "0"),
        (None, ""),
        (None, ""),
        (None, "0"),
        (None, "0"),
        (None, ""),
        (None, "0"),
        (None, "0"),
        ("status", v["status"]),
    ]
    f += [(None, UNSET_DOUBLE)] * 12
    f += [(None, ""), (None, ""), (None, "0"), (None, "0"), (None, "0")]
    f += [
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, ""),
        (None, ""),
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, "0"),
    ]
    if server_version >= 159:
        f.append((None, UNSET_INTEGER))
    if server_version >= 160:
        f.append((None, UNSET_INTEGER))
    if server_version >= 162:
        f.append((None, "0"))
    if server_version >= 170:
        f += [
            (None, UNSET_INTEGER),
            (None, UNSET_INTEGER),
            (None, UNSET_DOUBLE),
            (None, UNSET_DOUBLE),
            (None, UNSET_DOUBLE),
        ]
    return numbered(f)


def completed_order(
    server_version: int, v: dict[str, str]
) -> dict[str, object]:
    """Builds a ``completedOrder`` message (TWS field order).

    Args:
        server_version: Negotiated server version.
        v: Values of the named slots.

    Returns:
        Template.
    """
    f: list[tuple[str | None, str]] = [(None, "101")]
    f += contract_part(v)
    f += [
        ("action", v["action"]),
        ("totalQuantity", v["totalQuantity"]),
        ("orderType", v["orderType"]),
        ("lmtPrice", v["lmtPrice"]),
        ("auxPrice", v["auxPrice"]),
        ("tif", v["tif"]),
        (None, ""),
        ("account", v["account"]),
        (None, "O"),
        (None, "0"),
        ("orderRef", v["orderRef"]),
        ("permId", v["permId"]),
        ("outsideRth", v["outsideRth"]),
        (None, "0"),
        (None, "0"),
        (None, ""),
        (None, ""),
        (None, ""),
        (None, ""),
    ]
    if server_version < 177:
        f.append((None, ""))
    f += [
        (None, ""),
        (None, ""),
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, ""),
        (None, "0"),
        (None, ""),
        (None, "-1"),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_INTEGER),
        (None, "3"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, UNSET_INTEGER),
        (None, ""),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, UNSET_INTEGER),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, ""),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_INTEGER),
        (None, UNSET_INTEGER),
        (None, UNSET_DOUBLE),
        (None, ""),
        (None, ""),
        (None, ""),
        (None, "0"),
        (None, "0"),
        (None, ""),
        (None, "0"),
        ("status", v["status"]),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, UNSET_DOUBLE),
        (None, "0"),
        (None, "0"),
        (None, ""),
        ("filledQuantity", v["filledQuantity"]),
        (None, "0"),
        (None, "0"),
        (None, ""),
        (None, "0"),
        (None, "0"),
        (None, "0"),
        (None, "20260105 15:59:00 America/New_York"),
        (None, "Filled Size: 10"),
    ]
    if server_version >= 170:
        f += [
            (None, UNSET_INTEGER),
            (None, UNSET_INTEGER),
            (None, UNSET_DOUBLE),
            (None, UNSET_DOUBLE),
            (None, UNSET_DOUBLE),
        ]
    return numbered(f)


def exec_details(server_version: int, v: dict[str, str]) -> dict[str, object]:
    """Builds an ``execDetails`` message.

    Args:
        server_version: Negotiated server version.
        v: Values of the named slots.

    Returns:
        Template.
    """
    f: list[tuple[str | None, str]] = [
        (None, "11"),
        ("reqId", v["reqId"]),
        ("orderId", v["orderId"]),
    ]
    f += contract_part(v)
    f += [
        ("execId", v["execId"]),
        ("time", v["time"]),
        ("acctNumber", v["acctNumber"]),
        (None, "ISLAND"),
        ("side", v["side"]),
        ("shares", v["shares"]),
        ("price", v["price"]),
        ("permId", v["permId"]),
        ("clientId", v["clientId"]),
        (None, "0"),
        ("cumQty", v["cumQty"]),
        ("avgPrice", v["avgPrice"]),
        ("orderRef", v["orderRef"]),
        (None, ""),
        (None, ""),
        (None, ""),
        ("lastLiquidity", v["lastLiquidity"]),
    ]
    if server_version >= 178:
        f.append((None, "0"))
    return numbered(f)


def contract_data(server_version: int, v: dict[str, str]) -> dict[str, object]:
    """Builds a ``contractData`` message.

    Args:
        server_version: Negotiated server version.
        v: Values of the named slots.

    Returns:
        Template.
    """
    f: list[tuple[str | None, str]] = [(None, "10")]
    if server_version < 164:
        f.append((None, "8"))
    f += [
        ("reqId", v["reqId"]),
        ("symbol", v["symbol"]),
        ("secType", v["secType"]),
        (None, ""),
        (None, "0"),
        (None, ""),
        ("exchange", v["exchange"]),
        ("currency", v["currency"]),
        ("localSymbol", v["symbol"]),
        (None, "NMS"),
        (None, "NMS"),
        ("conId", v["conId"]),
        (None, "0.01"),
    ]
    if server_version < 164:
        f.append((None, "1"))
    f += [
        (None, ""),
        (None, "ACTIVETIM,LMT,MKT,STP,STP LMT"),
        (None, "SMART,ISLAND,ARCA"),
        (None, "1"),
        (None, "0"),
        (None, "Fake Listed Co"),
        ("primaryExchange", v["primaryExchange"]),
        (None, ""),
        (None, "Technology"),
        (None, "Computers"),
        (None, "Hardware"),
        (None, "US/Eastern"),
        (None, "20260105:0400-20260105:2000"),
        (None, "20260105:0930-20260105:1600"),
        (None, ""),
        (None, ""),
        (None, "1"),
        (None, "ISIN"),
        (None, "US0000000000"),
        (None, "1"),
        (None, ""),
        (None, ""),
        (None, "26,26"),
        (None, ""),
        (None, "COMMON"),
    ]
    if server_version == 163:
        f.append((None, "1"))
    if server_version >= 164:
        f += [(None, "0.0001"), (None, "0.0001"), (None, "100")]
    return numbered(f)


def simple_templates() -> dict[str, object]:
    """Builds the fixed-shape server messages.

    Returns:
        Templates by message name.
    """
    return {
        "order_status": numbered(
            [
                (None, "3"),
                ("orderId", "12"),
                ("status", "Submitted"),
                ("filled", "0"),
                ("remaining", "10"),
                ("avgFillPrice", "0"),
                ("permId", "900001"),
                (None, "0"),
                ("lastFillPrice", "0"),
                ("clientId", str(CLIENT_ID)),
                (None, ""),
                (None, "0"),
            ]
        ),
        "error": numbered(
            [
                (None, "4"),
                (None, "2"),
                ("reqId", "12"),
                ("code", "201"),
                ("message", "Order rejected - reason: no permissions"),
                (None, ""),
            ]
        ),
        "commission_report": numbered(
            [
                (None, "59"),
                (None, "1"),
                ("execId", "0000e0d5.65f1a2b3.01.01"),
                ("commission", "1.25"),
                ("currency", "USD"),
                (None, UNSET_DOUBLE),
                (None, UNSET_DOUBLE),
                (None, UNSET_INTEGER),
            ]
        ),
        "position": numbered(
            [
                (None, "61"),
                (None, "3"),
                ("account", "DU1234567"),
                ("conId", "265598"),
                ("symbol", "AAPL"),
                ("secType", "STK"),
                (None, ""),
                (None, "0"),
                (None, ""),
                (None, ""),
                ("exchange", "NASDAQ"),
                ("currency", "USD"),
                ("localSymbol", "AAPL"),
                (None, "NMS"),
                ("position", "5"),
                ("avgCost", "579.5"),
            ]
        ),
        "account_summary": numbered(
            [
                (None, "63"),
                (None, "1"),
                ("reqId", "100"),
                ("account", "DU1234567"),
                ("tag", "NetLiquidation"),
                ("value", "25000.5"),
                ("currency", "USD"),
            ]
        ),
        "next_valid_id": numbered(
            [(None, "9"), (None, "1"), ("orderId", "100")]
        ),
        "managed_accounts": numbered(
            [(None, "15"), (None, "1"), ("accounts", "DU1234567")]
        ),
        "position_end": numbered([(None, "62"), (None, "1")]),
        "open_order_end": numbered([(None, "53"), (None, "1")]),
        "completed_orders_end": numbered([(None, "102")]),
        "account_summary_end": numbered(
            [(None, "64"), (None, "1"), ("reqId", "100")]
        ),
        "exec_details_end": numbered(
            [(None, "55"), (None, "1"), ("reqId", "7")]
        ),
        "contract_data_end": numbered(
            [(None, "52"), (None, "1"), ("reqId", "8")]
        ),
    }


ORDER_VALUES = {
    "orderId": "12",
    "conId": "265598",
    "symbol": "AAPL",
    "secType": "STK",
    "exchange": "SMART",
    "currency": "USD",
    "action": "BUY",
    "totalQuantity": "10",
    "orderType": "LMT",
    "lmtPrice": "190.01",
    "auxPrice": "0",
    "tif": "DAY",
    "account": "DU1234567",
    "orderRef": "j0193f0a0b1c2777777777777777777",
    "clientId": str(CLIENT_ID),
    "permId": "900001",
    "outsideRth": "0",
    "status": "Submitted",
    "filledQuantity": "10",
}


def decode_vectors(server_version: int) -> dict[str, object]:
    """Records what ``ib_async`` decodes from the server templates.

    Args:
        server_version: Negotiated server version.

    Returns:
        Templates and decoded values.
    """
    templates: dict[str, Any] = simple_templates()
    templates["open_order"] = open_order(server_version, ORDER_VALUES)
    templates["completed_order"] = completed_order(
        server_version, {**ORDER_VALUES, "status": "Filled", "permId": "900002"}
    )
    templates["exec_details"] = exec_details(
        server_version,
        {
            "reqId": "-1",
            "orderId": "12",
            "conId": "265598",
            "symbol": "AAPL",
            "secType": "STK",
            "exchange": "ISLAND",
            "currency": "USD",
            "execId": "0000e0d5.65f1a2b3.01.01",
            "time": "20260105 14:30:01 US/Eastern",
            "acctNumber": "DU1234567",
            "side": "BOT",
            "shares": "4",
            "price": "190.01",
            "permId": "900001",
            "clientId": str(CLIENT_ID),
            "cumQty": "4",
            "avgPrice": "190.01",
            "orderRef": "j0193f0a0b1c2777777777777777777",
            "lastLiquidity": "1",
        },
    )
    templates["contract_data"] = contract_data(
        server_version,
        {
            "reqId": "8",
            "symbol": "AAPL",
            "secType": "STK",
            "exchange": "SMART",
            "currency": "USD",
            "conId": "265598",
            "primaryExchange": "NASDAQ",
        },
    )
    ib, capture = session(server_version)
    feed(ib, templates["open_order"]["fields"])
    feed(ib, templates["order_status"]["fields"])
    trade = ib.trades()[0]
    decoded_open = {
        "status": trade.orderStatus.status,
        "order_id": trade.order.orderId,
        "perm_id": trade.order.permId,
        "order_ref": trade.order.orderRef,
        "account": trade.order.account,
        "contract": contract_fields(trade.contract),
    }
    ib.placeOrder(trade.contract, trade.order)
    decoded_open["modify_unchanged"] = last_hex(capture)
    exec_fields = templates["exec_details"]["fields"]
    feed(ib, exec_fields)
    feed(ib, templates["commission_report"]["fields"])
    fill = ib.fills()[0]
    decoded_exec = {
        "exec_id": fill.execution.execId,
        "time_ms": round(fill.execution.time.timestamp() * 1000),
        "shares": repr(fill.execution.shares),
        "price": repr(fill.execution.price),
        "commission": repr(fill.commissionReport.commission),
        "venue_fill": plain(ibkr.venue_fill(fill)),
        "log": [entry.message for entry in trade.log],
    }
    future = ib.reqCompletedOrdersAsync(apiOnly=True)
    feed(ib, templates["completed_order"]["fields"])
    feed(ib, templates["completed_orders_end"]["fields"])
    completed = future.result()[0]  # type: ignore[attr-defined]  # a resolved future
    decoded_completed = {
        "status": completed.orderStatus.status,
        "order_id": completed.order.orderId,
        "perm_id": completed.order.permId,
        "order_ref": completed.order.orderRef,
        "filled_quantity": repr(completed.order.filledQuantity),
        "contract": contract_fields(completed.contract),
    }
    details = ib.reqContractDetailsAsync(
        ib_async.Stock("AAPL", "SMART", "USD", primaryExchange="NASDAQ")
    )
    req_id = ib.client._reqIdSeq - 1
    data = list(templates["contract_data"]["fields"])
    data[templates["contract_data"]["slots"]["reqId"]] = str(req_id)
    feed(ib, data)
    feed(ib, ["52", "1", str(req_id)])
    contract = details.result()[0].contract  # type: ignore[attr-defined]  # a resolved future
    return {
        "templates": templates,
        "open_order": decoded_open,
        "exec_details": decoded_exec,
        "completed_order": decoded_completed,
        "contract_data": contract_fields(contract),
    }


def sinopac_vectors() -> dict[str, object]:
    """Records the pure SinoPac mappings.

    Returns:
        Vectors.
    """
    twse = "twse:stock:2330"
    requests = [
        request(
            instrument_id=twse,
            quantity_base=_Decimal(2000),
            limit_price=_Decimal(600),
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(300),
            limit_price=_Decimal("600.5"),
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(1000),
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            time_in_force=enums.TimeInForce.IOC,
            side=enums.OrderSide.SELL,
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(1000),
            time_in_force=enums.TimeInForce.FOK,
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(1000),
            time_in_force=enums.TimeInForce.GTC,
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(1000),
            order_type=enums.OrderType.STOP_MARKET,
            limit_price=None,
            trigger_price=_Decimal(590),
        ),
        request(instrument_id=twse, quantity_base=_Decimal(1500)),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(300),
            time_in_force=enums.TimeInForce.IOC,
        ),
        request(
            instrument_id=twse,
            quantity_base=_Decimal(1000),
            limit_price=_Decimal("600.1234567890123456789"),
        ),
        request(instrument_id=twse, quantity_base=_Decimal("0.5")),
    ]
    order_fields = []
    for req in requests:
        result = outcome(
            lambda req=req: sinopac.order_fields(req, 1000, "acct")
        )
        if "ok" in result and isinstance(result["ok"], dict):
            result["ok"].pop("account", None)
        order_fields.append({"request": request_json(req), "result": result})
    trades = [
        ("Submitted", 0, "Common", None),
        ("PreSubmitted", 1, "Common", None),
        ("PartFilled", 1, "Common", None),
        ("Filled", 2, "Common", None),
        ("Filled", 300, "IntradayOdd", None),
        ("Cancelled", 1, "Common", "canceled by A123456789 for 9A95-0000001"),
        ("Failed", 0, "", "price outside limit"),
        ("Inactive", 0, "Common", None),
    ]
    states = []
    for status, deal, lot, message in trades:
        trade = types.SimpleNamespace(
            order=types.SimpleNamespace(id="t0001", order_lot=lot),
            status=types.SimpleNamespace(
                status=status, deal_quantity=deal, msg=message
            ),
        )
        state = sinopac.venue_state(
            "j1",
            trade,
            1000,
            1795000000000,
            mask=lambda text: sinopac.mask_identifiers(
                text, ["9A95-0000001"], ["A123456789"]
            ),
        )
        states.append(
            {
                "status": status,
                "deal_quantity": deal,
                "order_lot": lot,
                "msg": message,
                "state": plain(state),
            }
        )
    masks = [
        (
            "Login as A123456789 (spouse B287654321) for accounts "
            "9A95-0000001, 0000002 and odd-7 at host 203.66.91.161:80",
            ["9A95-0000001"],
            ["A123456789"],
        ),
        ("XY-12AB34 and 12AB34", ["XY-12AB34"], []),
        ("帳號0000001已登入 AB12345678", [], []),
        ("", ["9A95-0000001"], []),
    ]
    return {
        "order_fields": order_fields,
        "tags": [
            {"client_order_id": cid, "tag": sinopac.tag(cid)}
            for cid in (
                "j1",
                "a",
                "b",
                "j0193f0a0b1c2777777777777777777",
                "j0193f0a0b1c2777777777777777777-tp1",
            )
        ],
        "venue_states": states,
        "masks": [
            {
                "text": text,
                "accounts": accounts,
                "ids": ids,
                "masked": sinopac.mask_identifiers(text, accounts, ids),
            }
            for text, accounts, ids in masks
        ],
        "listings": [
            {
                "code": code,
                "exchange": exchange,
                "venue": sinopac.venue_of(exchange),
                "instrument_id": sinopac.instrument_id(code, exchange),
                "unmanaged": list(sinopac.unmanaged_holding(code, exchange)),
            }
            for code, exchange in (
                ("2330", "TSE"),
                ("2330", "TWSE"),
                ("6488", "OTC"),
                ("00679B", "OTC"),
                ("7777", "OES"),
                ("9999", ""),
                ("01234T", "XYZ"),
            )
        ],
        "fill_keys": [
            {
                "trade_id": "t0001",
                "seq": seq,
                "key": sinopac.fill_key("t0001", seq),
            }
            for seq in ("1001", 7, None)
        ],
    }


def main() -> None:
    """Writes the vectors to the path given on the command line."""
    target = pathlib.Path(sys.argv[1])
    asyncio.set_event_loop(asyncio.new_event_loop())
    vectors = {
        "ib_async_version": ib_async.__version__,
        "capabilities": capability_vectors(),
        "client_ids": client_id_vectors(),
        "ibkr": ibkr_mapping_vectors(),
        "wire": {
            str(version): {
                "requests": request_messages(version),
                "server": decode_vectors(version),
            }
            for version in SERVER_VERSIONS
        },
        "sinopac": sinopac_vectors(),
    }
    target.write_text(
        json.dumps(vectors, indent=1, ensure_ascii=False, sort_keys=True)
        + "\n",
        encoding="utf-8",
    )


if __name__ == "__main__":
    main()
