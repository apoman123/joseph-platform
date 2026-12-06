# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shioaji sidecar of the Rust SinoPac adapter (JSON lines over stdio).

Shioaji is a Python-only SDK with native components, so the Rust Execution
service runs it in this small child process. The sidecar only hosts SDK
objects and serializes them: order mapping, validation, client-id tagging,
fees and order state live in the Rust adapter
(``crates/execution-brokers/src/sinopac``). It imports nothing from
``joseph_execution``, so it runs from a file path as well as with ``-m``.

Protocol version 1: one JSON object per line, UTF-8, in both directions.

* On start the sidecar sends ``{"type": "hello", "protocol": 1,
  "sdk_available": true, "sdk_version": "1.7.11"}``; ``sdk_available``
  is false when the ``shioaji`` package cannot be imported.
* Requests: ``{"id": 7, "method": "place_order", "params": {...}}``.
  Answers: ``{"type": "result", "id": 7, "ok": true, "result": ...}`` or
  ``{"type": "result", "id": 7, "ok": false, "error": {"type":
  "AccountNotSignError"}}``. Errors carry the exception's type name only,
  never its text (SDK messages can echo credentials or account numbers).
* Events: ``{"type": "order", "state": "SORDER", "event": {...},
  "trade": {...} | null}`` from the order callback and ``{"type":
  "session", "resp_code": 0, "event_code": 0, "info": "...", "event":
  "..."}`` from the session callback.

Methods: ``client`` (creates ``sj.Shioaji(simulation=...)`` and registers
the callbacks), ``login``, ``activate_ca``, ``logout``, ``list_accounts``,
``contract``, ``place_order``, ``cancel_order``, ``update_order``,
``update_status``, ``list_trades``, ``list_positions`` (in shares),
``account_balance``, ``settlements`` and ``trading_limits``. Accounts are
passed as ``{"broker_id", "account_id"}``, contracts as ``{"code",
"group"}`` (``group`` ``TSE`` or ``OTC`` selects the per-exchange
contract group; ``null`` searches every exchange) and orders by trade id.

Shioaji prints to standard output; the sidecar keeps a private copy of the
protocol stream and points file descriptor 1 at standard error, so SDK
output never mixes with protocol lines.
"""

from __future__ import annotations

import importlib
import json
import os
import sys
import threading
from collections.abc import Callable
from collections.abc import Mapping
from typing import IO
from typing import Any
from typing import TypeAlias

PROTOCOL = 1

Params: TypeAlias = Mapping[str, Any]
"""Parameters of one protocol request."""


class SidecarError(Exception):
    """A request the sidecar refuses before calling the SDK.

    Attributes:
        type_name: Error type reported to the adapter.
    """

    def __init__(self, type_name: str) -> None:
        """Initializes the error.

        Args:
            type_name: Error type reported to the adapter.
        """
        super().__init__(type_name)
        self.type_name = type_name


def text(value: object) -> str:
    """Returns an SDK enum's string value (or the value as text).

    Args:
        value: Enum, string or ``None``.

    Returns:
        Text such as ``Submitted``; empty for ``None``.
    """
    if value is None:
        return ""
    return str(getattr(value, "value", value))


def jsonable(value: object) -> object:
    """Converts an SDK value into JSON-compatible data.

    Args:
        value: Mapping, sequence, enum, number, string or other object.

    Returns:
        The value with enums as their values and unknown objects as text.
    """
    if value is None or isinstance(value, (bool, int, float, str)):
        return value
    if isinstance(value, Mapping):
        return {str(key): jsonable(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [jsonable(item) for item in value]
    inner = getattr(value, "value", None)
    if isinstance(inner, (bool, int, float, str)):
        return inner
    return str(value)


def exchange_of(contract: object) -> str:
    """Returns a Shioaji contract's exchange code (``TSE``, ``OTC``, ...).

    Args:
        contract: ``sj.Stock``/``StockInfo`` (1.7 info objects also carry
            it on ``base``) or ``None``.

    Returns:
        Exchange text, empty when unknown.
    """
    if contract is None:
        return ""
    found = text(getattr(contract, "exchange", None))
    if not found:
        found = text(getattr(getattr(contract, "base", None), "exchange", None))
    return found


def contract_view(contract: object) -> dict[str, object]:
    """Serializes a contract.

    Args:
        contract: Shioaji contract.

    Returns:
        ``code``, ``exchange`` and ``unit`` (shares per lot, as the SDK
        reports it).
    """
    return {
        "code": str(getattr(contract, "code", "")),
        "exchange": exchange_of(contract),
        "unit": jsonable(getattr(contract, "unit", None)),
    }


def trade_view(trade: Any) -> dict[str, object]:
    """Serializes a ``sj.Trade``.

    Args:
        trade: Shioaji trade.

    Returns:
        The order, status and contract fields the adapter reads.
    """
    order = trade.order
    status = trade.status
    message = getattr(status, "msg", None)
    return {
        "id": str(order.id),
        "action": text(getattr(order, "action", None)),
        "quantity": jsonable(getattr(order, "quantity", 0)),
        "order_lot": text(getattr(order, "order_lot", None)),
        "custom_field": str(getattr(order, "custom_field", "") or ""),
        "status": text(status.status),
        "deal_quantity": jsonable(getattr(status, "deal_quantity", 0)),
        "msg": None if message is None else str(message),
        "contract": {
            "code": str(getattr(trade.contract, "code", "")),
            "exchange": exchange_of(trade.contract),
        },
    }


class Sidecar:
    """Hosts one Shioaji client and answers protocol requests.

    Attributes:
        sdk: The imported ``shioaji`` module (``None`` when missing).
    """

    def __init__(self, sdk: Any, output: IO[str]) -> None:
        """Initializes the sidecar.

        Args:
            sdk: The ``shioaji`` module, or ``None`` when it is missing.
            output: Protocol stream.
        """
        self.sdk = sdk
        self._output = output
        self._lock = threading.Lock()
        self._api: Any = None
        self._trades: dict[str, Any] = {}
        self._handlers: dict[str, Callable[[Params], object]] = {
            "client": self._new_client,
            "login": self._login,
            "activate_ca": self._activate_ca,
            "logout": self._logout,
            "list_accounts": self._list_accounts,
            "contract": self._contract,
            "place_order": self._place,
            "cancel_order": self._cancel,
            "update_order": self._update,
            "update_status": self._update_status,
            "list_trades": self._list_trades,
            "list_positions": self._list_positions,
            "account_balance": self._account_balance,
            "settlements": self._settlements,
            "trading_limits": self._trading_limits,
        }

    def emit(self, message: Mapping[str, object]) -> None:
        """Writes one protocol line; SDK callbacks call it from SDK threads.

        Args:
            message: JSON object.
        """
        line = json.dumps(message, ensure_ascii=False, separators=(",", ":"))
        with self._lock:
            self._output.write(line + "\n")
            self._output.flush()

    def hello(self) -> None:
        """Announces the protocol version and the SDK."""
        version = getattr(self.sdk, "__version__", None)
        self.emit(
            {
                "type": "hello",
                "protocol": PROTOCOL,
                "sdk_available": self.sdk is not None,
                "sdk_version": None if version is None else str(version),
            }
        )

    def handle(self, request: Mapping[str, Any]) -> None:
        """Answers one request.

        Args:
            request: ``{"id", "method", "params"}``.
        """
        request_id = request.get("id")
        try:
            result = self._dispatch(
                str(request.get("method")), request.get("params") or {}
            )
        except SidecarError as err:
            self._error(request_id, err.type_name)
        except Exception as err:  # noqa: BLE001 - isolation point: SDK failures are reported by type name only, as their text may echo secrets
            self._error(request_id, type(err).__name__)
        else:
            self.emit(
                {
                    "type": "result",
                    "id": request_id,
                    "ok": True,
                    "result": result,
                }
            )

    def _error(self, request_id: object, type_name: str) -> None:
        """Reports a failed request.

        Args:
            request_id: Request id.
            type_name: Error type name.
        """
        self.emit(
            {
                "type": "result",
                "id": request_id,
                "ok": False,
                "error": {"type": type_name},
            }
        )

    def _dispatch(self, method: str, params: Params) -> object:
        """Runs one protocol method.

        Args:
            method: Method name.
            params: Parameters.

        Returns:
            JSON-compatible result.

        Raises:
            SidecarError: For unknown methods and a missing SDK.
        """
        if self.sdk is None:
            raise SidecarError("ImportError")
        handler = self._handlers.get(method)
        if handler is None:
            raise SidecarError("UnknownMethod")
        return handler(params)

    def _client(self) -> Any:
        """Returns the SDK client.

        Returns:
            ``sj.Shioaji`` created by ``client``.

        Raises:
            SidecarError: Before ``client`` was called.
        """
        if self._api is None:
            raise SidecarError("NoClient")
        return self._api

    def _account(self, params: Params) -> Any:
        """Finds the SDK account named in a request.

        Args:
            params: Request parameters with ``account``.

        Returns:
            ``sj.Account`` with the same broker and account id.

        Raises:
            SidecarError: When the login has no such account.
        """
        wanted = params.get("account") or {}
        broker_id = str(wanted.get("broker_id"))
        account_id = str(wanted.get("account_id"))
        for item in self._client().list_accounts():
            if (str(item.broker_id), str(item.account_id)) == (
                broker_id,
                account_id,
            ):
                return item
        raise SidecarError("UnknownAccount")

    def _lookup(self, code: str, group: str | None) -> Any:
        """Looks a stock contract up.

        Args:
            code: Security code.
            group: ``TSE``/``OTC`` contract group, or ``None`` for every
                exchange.

        Returns:
            Contract, or ``None`` when Shioaji does not list it.
        """
        stocks = self._client().contracts.stocks
        try:
            if group is None:
                return stocks[code]
            return getattr(stocks, group)[code]
        except (KeyError, IndexError, AttributeError):
            return None

    def _trade(self, trade_id: str) -> Any:
        """Finds a trade of this session by id.

        Args:
            trade_id: Trade id.

        Returns:
            Trade.

        Raises:
            SidecarError: When the session does not know it.
        """
        trade = self._trades.get(trade_id)
        if trade is None:
            for item in self._client().list_trades():
                self._trades[str(item.order.id)] = item
            trade = self._trades.get(trade_id)
        if trade is None:
            raise SidecarError("UnknownTrade")
        return trade

    def _view(self, trade: Any) -> dict[str, object] | None:
        """Remembers and serializes a trade.

        Args:
            trade: Trade or ``None``.

        Returns:
            ``trade_view`` of the trade, ``None`` for ``None``.
        """
        if trade is None:
            return None
        self._trades[str(trade.order.id)] = trade
        return trade_view(trade)

    def _new_client(self, params: Params) -> object:
        """Creates the SDK client and registers the callbacks.

        Args:
            params: ``simulation``.

        Returns:
            ``None``.
        """
        api = self.sdk.Shioaji(simulation=bool(params.get("simulation")))
        api.set_order_callback(self.on_order)
        api.set_event_callback(self.on_session)
        self._api = api
        self._trades = {}
        return None

    def _login(self, params: Params) -> object:
        """Logs in with order and deal callbacks subscribed.

        Args:
            params: ``api_key`` and ``secret_key``.

        Returns:
            ``None``.
        """
        self._client().login(
            api_key=params["api_key"],
            secret_key=params["secret_key"],
            subscribe_trade=True,
        )
        return None

    def _activate_ca(self, params: Params) -> object:
        """Activates the order-signing certificate.

        Args:
            params: ``ca_path``, ``ca_password`` and ``person_id``.

        Returns:
            The SDK's result as a boolean.
        """
        return bool(
            self._client().activate_ca(
                ca_path=params["ca_path"],
                ca_passwd=params["ca_password"],
                person_id=params.get("person_id"),
            )
        )

    def _logout(self, params: Params) -> object:
        """Logs out.

        Args:
            params: Unused.

        Returns:
            ``None``.
        """
        del params  # Unused.
        self._client().logout()
        return None

    def _list_accounts(self, params: Params) -> object:
        """Lists the login's accounts.

        Args:
            params: Unused.

        Returns:
            ``account_type``, ``broker_id``, ``account_id`` and ``signed``
            of each account.
        """
        del params  # Unused.
        return [
            {
                "account_type": text(getattr(item, "account_type", "")),
                "broker_id": str(getattr(item, "broker_id", "")),
                "account_id": str(getattr(item, "account_id", "")),
                "signed": bool(getattr(item, "signed", False)),
            }
            for item in self._client().list_accounts()
        ]

    def _contract(self, params: Params) -> object:
        """Looks a stock contract up.

        Args:
            params: ``code`` and ``group``.

        Returns:
            ``contract_view`` of the contract, ``None`` when not listed.
        """
        found = self._lookup(str(params["code"]), params.get("group"))
        return None if found is None else contract_view(found)

    def _place(self, params: Params) -> object:
        """Places a stock order.

        Args:
            params: ``contract``, ``order``, ``account`` and ``timeout``.

        Returns:
            ``trade_view`` of the new trade.

        Raises:
            SidecarError: When the contract is not listed.
        """
        spec = params["contract"]
        contract = self._lookup(str(spec["code"]), spec.get("group"))
        if contract is None:
            raise SidecarError("UnknownContract")
        fields = dict(params["order"])
        fields["price"] = float(fields["price"])
        fields["account"] = self._account(params)
        order = self.sdk.StockOrder(**fields)
        trade = self._client().place_order(
            contract, order, timeout=int(params["timeout"])
        )
        return self._view(trade)

    def _cancel(self, params: Params) -> object:
        """Cancels an order.

        Args:
            params: ``trade_id``.

        Returns:
            ``trade_view`` of the trade the SDK returns.
        """
        trade = self._trade(str(params["trade_id"]))
        return self._view(self._client().cancel_order(trade))

    def _update(self, params: Params) -> object:
        """Changes the price or reduces the quantity of an order.

        Args:
            params: ``trade_id`` and either ``price`` or ``qty``.

        Returns:
            ``trade_view`` of the trade the SDK returns.
        """
        trade = self._trade(str(params["trade_id"]))
        if params.get("price") is not None:
            updated = self._client().update_order(
                trade, price=float(params["price"])
            )
        else:
            updated = self._client().update_order(trade, qty=int(params["qty"]))
        return self._view(updated)

    def _update_status(self, params: Params) -> object:
        """Refreshes the trades of an account.

        Args:
            params: ``account``.

        Returns:
            ``None``.
        """
        self._client().update_status(self._account(params))
        return None

    def _list_trades(self, params: Params) -> object:
        """Lists the session's trades.

        Args:
            params: Unused.

        Returns:
            ``trade_view`` of each trade.
        """
        del params  # Unused.
        return [self._view(trade) for trade in self._client().list_trades()]

    def _list_positions(self, params: Params) -> object:
        """Lists an account's positions in shares.

        Args:
            params: ``account``.

        Returns:
            ``code``, ``direction``, ``quantity``, ``price`` and
            ``last_price`` of each position.
        """
        rows = self._client().list_positions(
            self._account(params), unit=self.sdk.Unit.Share
        )
        return [
            {
                "code": str(row.code),
                "direction": text(row.direction),
                "quantity": jsonable(row.quantity),
                "price": jsonable(row.price),
                "last_price": jsonable(getattr(row, "last_price", 0.0)),
            }
            for row in rows
        ]

    def _account_balance(self, params: Params) -> object:
        """Reads the bank balance of the settlement account.

        Args:
            params: ``account``.

        Returns:
            ``acc_balance``.
        """
        balance = self._client().account_balance(self._account(params))
        return {"acc_balance": jsonable(balance.acc_balance)}

    def _settlements(self, params: Params) -> object:
        """Reads pending settlements.

        Args:
            params: ``account``.

        Returns:
            ``t1_money`` and ``t2_money`` of each row.
        """
        rows = self._client().settlements(self._account(params))
        return [
            {
                "t1_money": jsonable(getattr(row, "t1_money", 0.0)),
                "t2_money": jsonable(getattr(row, "t2_money", 0.0)),
            }
            for row in rows
        ]

    def _trading_limits(self, params: Params) -> object:
        """Reads the account's trading limit.

        Args:
            params: ``account``.

        Returns:
            ``trading_available`` (``None`` when the SDK has none).
        """
        limits = self._client().trading_limits(self._account(params))
        available = getattr(limits, "trading_available", None)
        return {"trading_available": jsonable(available)}

    def on_order(self, state: object, event: object) -> None:
        """Forwards an order or deal callback (runs on an SDK thread).

        Args:
            state: ``sj.OrderState``.
            event: Event mapping.
        """
        data = jsonable(event)
        trade_id = ""
        if isinstance(data, dict):
            order = data.get("order")
            if isinstance(order, dict):
                trade_id = str(order.get("id") or "")
            trade_id = trade_id or str(data.get("trade_id") or "")
        trade = self._trades.get(trade_id) if trade_id else None
        self.emit(
            {
                "type": "order",
                "state": text(state),
                "event": data,
                "trade": None if trade is None else trade_view(trade),
            }
        )

    def on_session(
        self, resp_code: int, event_code: int, info: str, event: str
    ) -> None:
        """Forwards a session event (runs on an SDK thread).

        Args:
            resp_code: Response code.
            event_code: Session event code.
            info: Text (may name accounts; the adapter masks it).
            event: Event name.
        """
        self.emit(
            {
                "type": "session",
                "resp_code": jsonable(resp_code),
                "event_code": jsonable(event_code),
                "info": str(info),
                "event": str(event),
            }
        )


def serve(sidecar: Sidecar, requests: IO[str]) -> None:
    """Answers requests until the input ends.

    Args:
        sidecar: Sidecar.
        requests: Request stream (one JSON object per line).
    """
    sidecar.hello()
    for line in requests:
        if not line.strip():
            continue
        try:
            request = json.loads(line)
        except ValueError:
            request = None
        if isinstance(request, dict):
            sidecar.handle(request)
        else:
            sidecar.handle({"id": None, "method": "", "params": {}})


def load_sdk() -> Any:
    """Imports the Shioaji SDK.

    Returns:
        The ``shioaji`` module, or ``None`` when it is not installed.
    """
    try:
        return importlib.import_module("shioaji")
    except ImportError:
        return None


def main() -> None:
    """Runs the sidecar on standard input and output."""
    protocol_fd = os.dup(sys.stdout.fileno())
    os.dup2(sys.stderr.fileno(), sys.stdout.fileno())
    with os.fdopen(protocol_fd, "w", encoding="utf-8") as output:
        serve(Sidecar(load_sdk(), output), sys.stdin)


if __name__ == "__main__":
    main()
