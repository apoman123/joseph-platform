# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for the Shioaji sidecar of the Rust SinoPac adapter."""

from __future__ import annotations

import io
import json
import sys
import types
from typing import Any

import pytest

from joseph_execution.adapters.brokers import shioaji_sidecar
from joseph_execution.testing import fake_shioaji


def _sdk(api: fake_shioaji.FakeShioaji) -> Any:
    """Builds a fake ``shioaji`` module around a fake client.

    Args:
        api: Fake client returned by ``Shioaji(...)``.

    Returns:
        Module stand-in.
    """
    factory = fake_shioaji.FakeSjFactory(api)
    return types.SimpleNamespace(
        Shioaji=factory.client,
        StockOrder=fake_shioaji.FakeStockOrder,
        Unit=types.SimpleNamespace(Share="Share"),
        __version__="1.7.11",
    )


def _run(
    api: fake_shioaji.FakeShioaji | None, *requests: tuple[str, object] | str
) -> list[Any]:
    """Serves requests and returns every protocol line.

    Args:
        api: Fake client, or ``None`` for a missing SDK.
        *requests: Requests (``(method, params)`` tuples, or raw text).

    Returns:
        Decoded protocol messages.
    """
    lines = []
    for index, item in enumerate(requests, start=1):
        if isinstance(item, str):
            lines.append(item)
        else:
            method, params = item
            lines.append(
                json.dumps({"id": index, "method": method, "params": params})
            )
    output = io.StringIO()
    sidecar = shioaji_sidecar.Sidecar(
        None if api is None else _sdk(api), output
    )
    shioaji_sidecar.serve(sidecar, io.StringIO("\n".join(lines) + "\n"))
    return [json.loads(line) for line in output.getvalue().splitlines()]


ACCOUNT = {"broker_id": "9A95", "account_id": "0000001"}


def test_hello_and_a_full_order_round_trip() -> None:
    """The sidecar logs in, places, cancels and reports callbacks."""
    api = fake_shioaji.FakeShioaji()
    out = _run(
        api,
        ("client", {"simulation": True}),
        ("login", {"api_key": "k", "secret_key": "s"}),
        (
            "activate_ca",
            {"ca_path": "/p", "ca_password": "x", "person_id": None},
        ),
        ("list_accounts", None),
        ("contract", {"code": "6488", "group": "OTC"}),
        ("contract", {"code": "6488", "group": "TSE"}),
        ("contract", {"code": "7777", "group": None}),
        (
            "place_order",
            {
                "contract": {"code": "2330", "group": "TSE"},
                "order": {
                    "action": "Buy",
                    "price": 600.0,
                    "quantity": 2,
                    "price_type": "LMT",
                    "time_in_force": "ROD",
                    "order_lot": "Common",
                    "order_cond": "Cash",
                    "custom_field": "ABC123",
                },
                "account": ACCOUNT,
                "timeout": 4000,
            },
        ),
        ("update_order", {"trade_id": "t0001", "price": 599.0}),
        ("cancel_order", {"trade_id": "t0001"}),
        ("update_status", {"account": ACCOUNT}),
        ("list_trades", None),
        ("logout", None),
    )
    assert out[0] == {
        "type": "hello",
        "protocol": 1,
        "sdk_available": True,
        "sdk_version": "1.7.11",
    }
    results = {m["id"]: m for m in out if m["type"] == "result"}
    assert all(m["ok"] for m in results.values())
    assert api.simulation and api.calls[:2] == ["login", "activate_ca"]
    assert results[3]["result"] is True
    assert results[4]["result"][0] == {
        "account_type": "S",
        "broker_id": "9A95",
        "account_id": "0000001",
        "signed": True,
    }
    assert results[5]["result"] == {
        "code": "6488",
        "exchange": "OTC",
        "unit": 1000.0,
    }
    assert results[6]["result"] is None
    assert results[7]["result"]["exchange"] == "OES"
    placed = results[8]["result"]
    assert placed["id"] == "t0001" and placed["status"] == "Submitted"
    assert placed["contract"] == {"code": "2330", "exchange": "TSE"}
    assert api.trades[0].order.price == 599.0
    assert results[10]["result"]["status"] == "Cancelled"
    assert [t["id"] for t in results[12]["result"]] == ["t0001"]
    events = [m for m in out if m["type"] == "order"]
    operations = [e["event"]["operation"]["op_type"] for e in events]
    assert operations == ["New", "UpdatePrice", "Cancel"]
    assert events[0]["state"] == "SORDER"
    # The New callback fires inside place_order, before the trade is known.
    assert events[0]["trade"] is None
    assert events[1]["trade"]["custom_field"] == "ABC123"
    assert "logout" in api.calls


def test_queries_report_rows() -> None:
    """Positions, balances, settlements and limits are serialized."""
    api = fake_shioaji.FakeShioaji()
    api.position_rows = [
        fake_shioaji.FakeStockPosition("2330", "Buy", 1500, 590.0, 600.0)
    ]
    out = _run(
        api,
        ("client", {"simulation": True}),
        ("list_positions", {"account": ACCOUNT}),
        ("account_balance", {"account": ACCOUNT}),
        ("settlements", {"account": ACCOUNT}),
        ("trading_limits", {"account": ACCOUNT}),
    )
    results = {m["id"]: m["result"] for m in out if m["type"] == "result"}
    assert results[2] == [
        {
            "code": "2330",
            "direction": "Buy",
            "quantity": 1500,
            "price": 590.0,
            "last_price": 600.0,
        }
    ]
    assert "list_positions:Share" in api.calls
    assert results[3] == {"acc_balance": 1_000_000.0}
    assert results[4] == [{"t1_money": -120_000.0, "t2_money": 30_000.0}]
    assert results[5] == {"trading_available": 5_000_000}


def test_errors_carry_type_names_only() -> None:
    """SDK errors, unknown requests and a missing SDK fail by type name."""
    api = fake_shioaji.FakeShioaji()
    api.place_error = type("AccountNotSignError", (Exception,), {})(
        "secret text for 9A95-0000001"
    )
    out = _run(
        api,
        ("login", {"api_key": "k", "secret_key": "s"}),
        ("client", {"simulation": False}),
        (
            "place_order",
            {
                "contract": {"code": "2330", "group": "TSE"},
                "order": {
                    "action": "Buy",
                    "price": 600,
                    "quantity": 2,
                    "price_type": "LMT",
                    "time_in_force": "ROD",
                    "order_lot": "Common",
                    "order_cond": "Cash",
                    "custom_field": "ABC123",
                },
                "account": ACCOUNT,
                "timeout": 4000,
            },
        ),
        ("place_order", {"contract": {"code": "9999", "group": "TSE"}}),
        ("list_positions", {"account": {"broker_id": "x", "account_id": "y"}}),
        ("cancel_order", {"trade_id": "nope"}),
        ("teleport", {}),
        "not json",
    )
    errors = [m["error"]["type"] for m in out if m.get("ok") is False]
    assert errors == [
        "NoClient",
        "AccountNotSignError",
        "UnknownContract",
        "UnknownAccount",
        "UnknownTrade",
        "UnknownMethod",
        "UnknownMethod",
    ]
    assert "secret text" not in json.dumps(out)
    missing = _run(None, ("client", {"simulation": True}))
    assert missing[0]["sdk_available"] is False
    assert missing[1]["error"] == {"type": "ImportError"}


def test_session_events_and_values(monkeypatch: pytest.MonkeyPatch) -> None:
    """Session events pass through; SDK values become JSON.

    Args:
        monkeypatch: Hides an installed ``shioaji`` from ``load_sdk``.
    """
    api = fake_shioaji.FakeShioaji()
    output = io.StringIO()
    sidecar = shioaji_sidecar.Sidecar(_sdk(api), output)
    sidecar.handle({"id": 1, "method": "client", "params": {}})
    api.session_event(13)
    sidecar.on_order(types.SimpleNamespace(value="SDEAL"), {"trade_id": "t9"})
    lines = [json.loads(line) for line in output.getvalue().splitlines()]
    assert lines[1] == {
        "type": "session",
        "resp_code": 0,
        "event_code": 13,
        "info": "info",
        "event": "event",
    }
    assert lines[2] == {
        "type": "order",
        "state": "SDEAL",
        "event": {"trade_id": "t9"},
        "trade": None,
    }
    assert shioaji_sidecar.text(None) == ""
    assert shioaji_sidecar.jsonable(
        {"a": (1, types.SimpleNamespace(value="X"), object)}
    ) == {"a": [1, "X", str(object)]}
    info = types.SimpleNamespace(base=types.SimpleNamespace(exchange="OTC"))
    assert shioaji_sidecar.exchange_of(info) == "OTC"
    assert shioaji_sidecar.exchange_of(None) == ""
    # The sinopac extra may install the real SDK; load_sdk must still
    # report a missing one as None.
    monkeypatch.setitem(sys.modules, "shioaji", None)
    assert shioaji_sidecar.load_sdk() is None


def test_callbacks_inside_place_order_precede_its_result() -> None:
    """Callbacks fired inside place_order are forwarded, none dropped.

    They precede the call's result and carry no trade view (the trade is
    not known yet); the Rust adapter applies them after it registers the
    order from the result. Successful update callbacks pass unchanged.
    """
    api = fake_shioaji.FakeShioaji()
    api.deal_on_place = 600.0
    out = _run(
        api,
        ("client", {"simulation": True}),
        (
            "place_order",
            {
                "contract": {"code": "2330", "group": "TSE"},
                "order": {
                    "action": "Buy",
                    "price": 600.0,
                    "quantity": 2,
                    "price_type": "LMT",
                    "time_in_force": "ROD",
                    "order_lot": "Common",
                    "order_cond": "Cash",
                    "custom_field": "ABC123",
                },
                "account": ACCOUNT,
                "timeout": 4000,
            },
        ),
        ("update_order", {"trade_id": "t0001", "qty": 1}),
    )
    kinds = [(m["type"], m.get("state"), m.get("id")) for m in out[1:]]
    assert kinds == [
        ("result", None, 1),
        ("order", "SORDER", None),
        ("order", "SDEAL", None),
        ("result", None, 2),
        ("order", "SORDER", None),
        ("result", None, 3),
    ]
    placed = [m for m in out if m["type"] == "order"]
    assert placed[0]["trade"] is None and placed[1]["trade"] is None
    assert placed[1]["event"]["quantity"] == 2
    update = placed[2]["event"]["operation"]
    assert (update["op_type"], update["op_code"]) == ("UpdateQty", "00")
    assert placed[2]["trade"]["quantity"] == 1
