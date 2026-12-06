# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""In-memory stand-in for ``ib_async.IB`` used by tests (no network).

It mirrors the ``ib_async`` behaviours the adapter depends on: trades are
live-updated objects; any non-warning order error marks a trade that is
not done ``Cancelled`` with the error code in its log (a rejected
placement, but also a refused cancel or modification); a modification
logs ``Modify`` at once and IBKR answers later; cancels go through
``PendingCancel``; a disconnect clears the session's trades and the
reconnect learns them again as new objects; and events are
``eventkit``-style objects with ``connect``/``emit``. Attribute and method
names are ``ib_async``'s own camelCase names because the adapter calls
them. Deviations: contracts qualify with made-up ``conId`` values,
commissions are always in USD, and the test drivers (``execute`` and the
public attributes) script what a real gateway would decide.
"""

from __future__ import annotations

import asyncio
import dataclasses
import datetime
from collections.abc import Callable
from typing import Any

# Fixed execution time, so fills are reproducible.
_EPOCH = datetime.datetime(2026, 11, 23, tzinfo=datetime.UTC)
# Error codes ib_async treats as warnings (the order stays live).
_WARNING_CODES = frozenset({105, 110, 165, 321, 329, 399, 404, 434, 492, 10167})
# ``OrderStatus.DoneStates``.
_DONE = frozenset({"Filled", "Cancelled", "ApiCancelled", "Inactive"})


class FakeEvent:
    """Minimal ``eventkit.Event``.

    Attributes:
        handlers: Connected callbacks.
    """

    def __init__(self) -> None:
        """Initializes an event without handlers."""
        self.handlers: list[Callable[..., object]] = []

    def connect(self, handler: Callable[..., object]) -> FakeEvent:
        """Connects a handler.

        Args:
            handler: Callback.

        Returns:
            The event.
        """
        self.handlers.append(handler)
        return self

    def emit(self, *args: Any) -> None:
        """Calls every handler.

        Args:
            *args: Event arguments.
        """
        for handler in list(self.handlers):
            handler(*args)


@dataclasses.dataclass
class FakeContract:
    """``ib_async.Contract``.

    Attributes:
        symbol: Symbol.
        primaryExchange: Primary exchange.
        secType: Security type.
        exchange: Routing exchange.
        currency: Currency.
        conId: Contract id.
    """

    symbol: str
    primaryExchange: str = ""  # noqa: N815 - ib_async attribute name read by the adapter.
    secType: str = "STK"  # noqa: N815 - ib_async attribute name read by the adapter.
    exchange: str = "SMART"
    currency: str = "USD"
    conId: int = 0  # noqa: N815 - ib_async attribute name read by the adapter.


@dataclasses.dataclass
class FakeOrder:
    """``ib_async.Order``.

    Attributes:
        action: BUY or SELL.
        totalQuantity: Quantity.
        orderType: MKT, LMT, STP, STP LMT.
        tif: Time in force.
        outsideRth: Outside regular hours.
        orderRef: Client reference.
        account: Account.
        transmit: Transmit flag.
        lmtPrice: Limit price.
        auxPrice: Stop price.
        orderId: Order id.
        permId: Permanent id.
    """

    action: str = ""
    totalQuantity: float = 0.0  # noqa: N815 - ib_async attribute name read by the adapter.
    orderType: str = ""  # noqa: N815 - ib_async attribute name read by the adapter.
    tif: str = ""
    outsideRth: bool = False  # noqa: N815 - ib_async attribute name read by the adapter.
    orderRef: str = ""  # noqa: N815 - ib_async attribute name read by the adapter.
    account: str = ""
    transmit: bool = True
    lmtPrice: Any = None  # noqa: N815 - ib_async attribute name read by the adapter.
    auxPrice: Any = None  # noqa: N815 - ib_async attribute name read by the adapter.
    orderId: int = 0  # noqa: N815 - ib_async attribute name read by the adapter.
    permId: int = 0  # noqa: N815 - ib_async attribute name read by the adapter.


@dataclasses.dataclass
class FakeOrderStatus:
    """``ib_async.OrderStatus``.

    Attributes:
        status: Status text.
        filled: Filled quantity.
        remaining: Remaining quantity.
    """

    status: str = "PendingSubmit"
    filled: float = 0.0
    remaining: float = 0.0


@dataclasses.dataclass
class FakeLogEntry:
    """``ib_async.TradeLogEntry``.

    Attributes:
        status: Status.
        message: Message.
        errorCode: Error code.
    """

    status: str
    message: str = ""
    errorCode: int = 0  # noqa: N815 - ib_async attribute name read by the adapter.


@dataclasses.dataclass
class FakeTrade:
    """``ib_async.Trade``.

    Attributes:
        contract: Contract.
        order: Order.
        orderStatus: Status.
        log: Log entries.
    """

    contract: FakeContract
    order: FakeOrder
    orderStatus: FakeOrderStatus  # noqa: N815 - ib_async attribute name read by the adapter.
    log: list[FakeLogEntry] = dataclasses.field(default_factory=list)


@dataclasses.dataclass
class FakeExecution:
    """``ib_async.Execution``.

    Attributes:
        execId: Execution id.
        acctNumber: Account.
        shares: Shares.
        price: Price.
        orderRef: Client reference.
        orderId: Order id.
        lastLiquidity: 1 added, 2 removed.
        time: Execution time.
    """

    execId: str  # noqa: N815 - ib_async attribute name read by the adapter.
    acctNumber: str  # noqa: N815 - ib_async attribute name read by the adapter.
    shares: float
    price: float
    orderRef: str  # noqa: N815 - ib_async attribute name read by the adapter.
    orderId: int  # noqa: N815 - ib_async attribute name read by the adapter.
    lastLiquidity: int = 2  # noqa: N815 - ib_async attribute name read by the adapter.
    time: datetime.datetime = _EPOCH


@dataclasses.dataclass
class FakeCommission:
    """``ib_async.CommissionReport``.

    Attributes:
        execId: Execution id (empty until reported).
        commission: Commission.
        currency: Currency.
    """

    execId: str = ""  # noqa: N815 - ib_async attribute name read by the adapter.
    commission: float = 0.0
    currency: str = ""


@dataclasses.dataclass
class FakeFill:
    """``ib_async.Fill``.

    Attributes:
        contract: Contract.
        execution: Execution.
        commissionReport: Commission report.
        time: Time.
    """

    contract: FakeContract
    execution: FakeExecution
    commissionReport: FakeCommission  # noqa: N815 - ib_async attribute name read by the adapter.
    time: datetime.datetime = _EPOCH


@dataclasses.dataclass
class FakePosition:
    """``ib_async.Position``.

    Attributes:
        account: Account.
        contract: Contract.
        position: Signed shares.
        avgCost: Average cost.
    """

    account: str
    contract: FakeContract
    position: float
    avgCost: float  # noqa: N815 - ib_async attribute name read by the adapter.


@dataclasses.dataclass
class FakeAccountValue:
    """``ib_async.AccountValue``.

    Attributes:
        account: Account.
        tag: Tag.
        value: Value text.
        currency: Currency.
    """

    account: str
    tag: str
    value: str
    currency: str


class FakeIB:
    """Fake ``ib_async.IB`` (see the module docstring).

    Attributes:
        orderStatusEvent: Emitted with the trade on every status change.
        openOrderEvent: Emitted with the trade when IBKR echoes an order
            outside a request (the answer to a modification).
        execDetailsEvent: Emitted with ``(trade, fill)`` per execution.
        commissionReportEvent: Emitted with ``(trade, fill, report)``.
        errorEvent: Emitted with ``(order_id, code, message, contract)``.
        disconnectedEvent: Emitted by ``disconnect``.
        managed: Accounts of the login.
        connect_failures: Connection attempts that fail before success.
        ack: Status after placement (``None`` keeps PendingSubmit).
        reject_next: ``(code, message)`` rejecting the next placement.
        cancel_mode: ``ok`` (orderStatus Cancelled, then error 202),
            ``error`` (error 10148: the order cannot be cancelled) or
            ``hold`` (no answer). IBKR answers after ``cancelOrder``
            returns.
        modify_mode: ``ok`` (an ``openOrder`` echo and an orderStatus),
            ``error`` (error ``modify_error``) or ``hold`` (no answer).
            IBKR answers after ``placeOrder`` returns.
        modify_error: ``(code, message)`` of a refused modification.
        unknown_symbols: Symbols that cannot be qualified.
        listings: Contracts by ``conId``: what qualifying a contract known
            only by its id returns.
        hang: Requests that never get an answer (``open``, ``completed``,
            ``executions``, ``summary``, ``contract``).
        summary: Account summary values.
        position_rows: Positions.
        connects: Connection attempts.
        placed: Orders placed (including modifications).
        canceled: Cancel requests.
        requests: Sync requests issued.
        qualified: Contracts qualified (each one request).
    """

    def __init__(self, managed: tuple[str, ...] = ("DU1234567",)) -> None:
        """Initializes a disconnected fake.

        Args:
            managed: Managed accounts.
        """
        self.orderStatusEvent = FakeEvent()
        self.openOrderEvent = FakeEvent()
        self.execDetailsEvent = FakeEvent()
        self.commissionReportEvent = FakeEvent()
        self.errorEvent = FakeEvent()
        self.disconnectedEvent = FakeEvent()
        self.managed = list(managed)
        self.connect_failures = 0
        self.ack: str | None = "Submitted"
        self.reject_next: tuple[int, str] | None = None
        self.cancel_mode = "ok"
        self.modify_mode = "ok"
        self.modify_error = (201, "Order rejected - reason: price too far")
        self.unknown_symbols: set[str] = set()
        self.listings: dict[int, FakeContract] = {}
        self.hang: set[str] = set()
        self.summary: list[FakeAccountValue] = []
        self.position_rows: list[FakePosition] = []
        self.connects: list[dict[str, Any]] = []
        self.placed: list[FakeOrder] = []
        self.canceled: list[int] = []
        self.requests: list[str] = []
        self.qualified: list[FakeContract] = []
        self._connected = False
        self._trades: list[FakeTrade] = []
        self._book: list[FakeTrade] | None = None
        self._fills: list[FakeFill] = []
        self._next_id = 1
        self._exec = 0

    # -- connection ------------------------------------------------------

    def isConnected(self) -> bool:  # noqa: N802 - ib_async method name called by the adapter.
        """Whether connected.

        Returns:
            Flag.
        """
        return self._connected

    async def connectAsync(  # noqa: N802, PLR0917 - mirrors the ib_async connectAsync name and signature.
        self,
        host: str,
        port: int,
        clientId: int,  # noqa: N803 - ib_async parameter name.
        timeout: float,  # noqa: ASYNC109 - ib_async parameter, accepted and ignored.
        readonly: bool,
        account: str,
    ) -> FakeIB:
        """Connects (or fails ``connect_failures`` times).

        After a ``disconnect`` the session learns IBKR's orders again as
        new trade objects, as ``ib_async`` does from the open and
        completed orders: references to the old ones go stale.

        Args:
            host: Host.
            port: Port.
            clientId: Client id.
            timeout: Timeout.
            readonly: Read-only.
            account: Account.

        Returns:
            Self.

        Raises:
            ConnectionRefusedError: While failures remain.
        """
        del timeout, readonly, account  # Unused.
        self.connects.append(
            {"host": host, "port": port, "client_id": clientId}
        )
        if self.connect_failures:
            self.connect_failures -= 1
            raise ConnectionRefusedError("gateway down")
        self._connected = True
        if self._book is not None:
            self._trades = [
                FakeTrade(
                    t.contract,
                    dataclasses.replace(t.order),
                    dataclasses.replace(t.orderStatus),
                    [],
                )
                for t in self._book
            ]
            self._book = None
        return self

    def disconnect(self) -> str:
        """Disconnects, clears the session's trades and emits the event.

        ``ib_async`` resets its wrapper on a disconnect; the old trade
        objects stay IBKR's record here (``execute`` may still fill them
        while nobody is connected).

        Returns:
            Status text.
        """
        self._connected = False
        if self._book is None:
            self._book = self._trades
        self._trades = []
        self.disconnectedEvent.emit()
        return "disconnected"

    def managedAccounts(self) -> list[str]:  # noqa: N802 - ib_async method name called by the adapter.
        """Lists managed accounts.

        Returns:
            Accounts.
        """
        return list(self.managed)

    async def _answer(self, request: str) -> None:
        """Waits forever for a request listed in ``hang``.

        Args:
            request: Request name.
        """
        if request in self.hang:
            await asyncio.Event().wait()

    async def qualifyContractsAsync(  # noqa: N802 - ib_async method name called by the adapter.
        self, *contracts: FakeContract
    ) -> list[FakeContract | None]:
        """Qualifies contracts.

        Args:
            *contracts: Contracts.

        Returns:
            The same contracts, mutated with a ``conId`` (or, for a
            contract known only by its id, with its ``listings`` entry),
            in order; ``None`` for unknown symbols and ids.

        Raises:
            ConnectionError: While disconnected (``ib_async`` cannot send).
        """
        if not self._connected:
            raise ConnectionError("Not connected")
        await self._answer("contract")
        result: list[FakeContract | None] = []
        for contract in contracts:
            self.qualified.append(contract)
            if not contract.symbol:
                listing = self.listings.get(contract.conId)
                if listing is None:
                    result.append(None)
                    continue
                for field in dataclasses.fields(listing):
                    setattr(contract, field.name, getattr(listing, field.name))
                result.append(contract)
                continue
            if contract.symbol in self.unknown_symbols:
                result.append(None)
                continue
            contract.conId = 1000 + len(contract.symbol)
            result.append(contract)
        return result

    # -- ib_async wrapper behaviour ------------------------------------------

    def _trade(self, order_id: int) -> FakeTrade | None:
        """Finds a session trade by order id (``Wrapper.trades`` key).

        Args:
            order_id: Order id.

        Returns:
            Trade, or ``None``.
        """
        return next(
            (t for t in self._trades if t.order.orderId == order_id), None
        )

    def _status(self, trade: FakeTrade, status: str) -> None:
        """Applies an orderStatus message the way ``Wrapper.orderStatus`` does.

        A change is logged with an empty message; an unchanged
        ``Submitted`` right after a modification is logged as
        ``Modified``; anything else is not logged and fires nothing.

        Args:
            trade: Trade.
            status: Status IBKR reports.
        """
        current = trade.orderStatus
        remaining = float(trade.order.totalQuantity) - current.filled
        if (current.status, current.remaining) != (status, remaining):
            current.status = status
            current.remaining = remaining
            message = ""
        elif status == "Submitted" and trade.log[-1].message == "Modify":
            message = "Modified"
        else:
            return
        trade.log.append(FakeLogEntry(status, message))
        self.orderStatusEvent.emit(trade)

    def error(self, order_id: int, code: int, message: str) -> None:
        """Applies a TWS error the way ``Wrapper.error`` does.

        Warnings mark a live trade ``ValidationError``; any other error
        marks a trade that is not done ``Cancelled`` (a rejected placement,
        and equally a refused cancel or modification) with the error code
        in its log. ``errorEvent`` fires last.

        Args:
            order_id: Order id (-1 when not order related).
            code: TWS error code.
            message: Error text.
        """
        trade = self._trade(order_id) if order_id != -1 else None
        warning = code in _WARNING_CODES or 2100 <= code < 2200
        if (
            code == 110
            and trade
            and trade.orderStatus.status == "PendingSubmit"
        ):
            warning = False
        text = f"{'Warning' if warning else 'Error'} {code}, reqId {order_id}: "
        text += message
        if trade is not None and warning:
            trade.orderStatus.status = "ValidationError"
            trade.log.append(FakeLogEntry("ValidationError", text, code))
            self.orderStatusEvent.emit(trade)
        elif trade is not None and trade.orderStatus.status not in _DONE:
            trade.orderStatus.status = "Cancelled"
            trade.log.append(FakeLogEntry("Cancelled", text, code))
            self.orderStatusEvent.emit(trade)
        self.errorEvent.emit(order_id, code, message, None)

    def _later(self, callback: Callable[[], None]) -> None:
        """Runs IBKR's answer after the current call returns.

        Args:
            callback: The answer.
        """
        asyncio.get_running_loop().call_soon(callback)

    # -- orders ------------------------------------------------------------

    def placeOrder(  # noqa: N802 - ib_async method name called by the adapter.
        self, contract: FakeContract, order: FakeOrder
    ) -> FakeTrade:
        """Places or modifies an order.

        An order whose ``orderId`` matches a session trade modifies it: the
        ``Modify`` entry is logged at once (as ``ib_async`` does) and IBKR
        answers later (``modify_mode``). A new order gets ids and is
        rejected (``reject_next``), acknowledged with ``ack`` or left
        PendingSubmit without events (``ack`` is ``None``).

        Args:
            contract: Contract.
            order: Order.

        Returns:
            Trade.

        Raises:
            AssertionError: When modifying a finished order (``ib_async``
                asserts the same).
        """
        self.placed.append(order)
        existing = self._trade(order.orderId) if order.orderId else None
        if existing is not None:
            if existing.orderStatus.status in _DONE:
                raise AssertionError("ib_async modifies only live orders")
            existing.log.append(
                FakeLogEntry(existing.orderStatus.status, "Modify")
            )
            self._later(lambda: self._answer_modify(existing))
            return existing
        order.orderId = self._next_id
        order.permId = 900_000 + self._next_id
        self._next_id += 1
        trade = FakeTrade(
            contract,
            order,
            FakeOrderStatus(remaining=float(order.totalQuantity)),
            [FakeLogEntry("PendingSubmit")],
        )
        self._trades.append(trade)
        if self.reject_next is not None:
            code, message = self.reject_next
            self.reject_next = None
            self.error(order.orderId, code, message)
        elif self.ack is not None:
            self._status(trade, self.ack)
        return trade

    def _answer_modify(self, trade: FakeTrade) -> None:
        """Sends IBKR's answer to a modification (``modify_mode``).

        Args:
            trade: Modified trade.
        """
        if self.modify_mode == "ok":
            self.openOrderEvent.emit(trade)
            self._status(trade, trade.orderStatus.status)
        elif self.modify_mode == "error":
            code, message = self.modify_error
            self.error(trade.order.orderId, code, message)

    def cancelOrder(self, order: FakeOrder) -> FakeTrade | None:  # noqa: N802 - ib_async method name called by the adapter.
        """Requests cancellation of the order with this id.

        Like ``ib_async``, the session trade with the order's id (not the
        object passed in) turns ``PendingCancel``; IBKR answers after the
        call returns (``cancel_mode``).

        Args:
            order: Order.

        Returns:
            The session trade, or ``None`` when the session has none.
        """
        self.canceled.append(order.orderId)
        trade = self._trade(order.orderId)
        if trade is None:
            return None
        if trade.orderStatus.status not in _DONE:
            trade.orderStatus.status = "PendingCancel"
            trade.log.append(FakeLogEntry("PendingCancel"))
            self.orderStatusEvent.emit(trade)
        self._later(lambda: self._answer_cancel(trade))
        return trade

    def _answer_cancel(self, trade: FakeTrade) -> None:
        """Sends IBKR's answer to a cancel (``cancel_mode``).

        Args:
            trade: Trade to cancel.
        """
        if self.cancel_mode == "ok":
            self._status(trade, "Cancelled")
            self.error(trade.order.orderId, 202, "Order Canceled - reason:")
        elif self.cancel_mode == "error":
            self.error(
                trade.order.orderId,
                10148,
                f"OrderId {trade.order.orderId} that needs to be cancelled "
                "cannot be cancelled, state: Filled.",
            )

    def trades(self) -> list[FakeTrade]:
        """Lists trades.

        Returns:
            Trades.
        """
        return list(self._trades)

    def fills(self) -> list[FakeFill]:
        """Lists fills.

        Returns:
            Fills.
        """
        return list(self._fills)

    def positions(self, account: str = "") -> list[FakePosition]:
        """Lists positions.

        Args:
            account: Account filter.

        Returns:
            Positions.
        """
        return [p for p in self.position_rows if p.account in ("", account)]

    async def accountSummaryAsync(  # noqa: N802 - ib_async method name called by the adapter.
        self, account: str = ""
    ) -> list[FakeAccountValue]:
        """Returns the account summary.

        Args:
            account: Account.

        Returns:
            Values.
        """
        await self._answer("summary")
        return [v for v in self.summary if v.account == account]

    async def reqAllOpenOrdersAsync(self) -> list[FakeTrade]:  # noqa: N802 - ib_async method name called by the adapter.
        """Returns open trades.

        Returns:
            Every trade that is not Filled, cancelled ones included.
        """
        self.requests.append("open")
        await self._answer("open")
        return [t for t in self._trades if t.orderStatus.status != "Filled"]

    async def reqCompletedOrdersAsync(  # noqa: N802 - ib_async method name called by the adapter.
        self,
        apiOnly: bool,  # noqa: N803 - ib_async parameter name.
    ) -> list[FakeTrade]:
        """Returns completed trades.

        Args:
            apiOnly: API orders only.

        Returns:
            Trades.
        """
        del apiOnly
        self.requests.append("completed")
        await self._answer("completed")
        return [t for t in self._trades if t.orderStatus.status == "Filled"]

    async def reqExecutionsAsync(  # noqa: N802 - ib_async method name called by the adapter.
        self,
        execFilter: Any = None,  # noqa: N803 - ib_async parameter name.
    ) -> list[FakeFill]:
        """Returns executions.

        Args:
            execFilter: Filter.

        Returns:
            Fills.
        """
        del execFilter
        self.requests.append("executions")
        await self._answer("executions")
        return list(self._fills)

    # -- test drivers ------------------------------------------------------

    def execute(  # noqa: PLR0917 - tests pass trade, shares and price positionally.
        self,
        trade: FakeTrade,
        shares: float,
        price: float,
        commission: float | None = 1.0,
        emit: bool = True,
        exec_id: str | None = None,
    ) -> FakeFill:
        """Fills (part of) an order and emits the events.

        Args:
            trade: Trade.
            shares: Shares.
            price: Price.
            commission: Commission (``None``: no report yet).
            emit: Emit events (False simulates events lost in an outage).
            exec_id: Execution id override.

        Returns:
            The fill.
        """
        self._exec += 1
        execution = FakeExecution(
            exec_id or f"0000e0d5.65f1a2b3.{self._exec:02d}.01",
            trade.order.account,
            shares,
            price,
            trade.order.orderRef,
            trade.order.orderId,
        )
        report = FakeCommission()
        fill = FakeFill(trade.contract, execution, report)
        self._fills.append(fill)
        status = trade.orderStatus
        status.filled += shares
        status.remaining = float(trade.order.totalQuantity) - status.filled
        status.status = "Filled" if status.remaining <= 0 else "Submitted"
        if emit:
            self.execDetailsEvent.emit(trade, fill)
            self.orderStatusEvent.emit(trade)
        if commission is not None:
            report.execId = execution.execId
            report.commission = commission
            report.currency = "USD"
            if emit:
                self.commissionReportEvent.emit(trade, fill, report)
        return fill


class FakeIbFactory:
    """``IbFactory`` returning one ``FakeIB``.

    Attributes:
        ib: The fake client.
        created: Clients handed out.
    """

    def __init__(self, ib: FakeIB) -> None:
        """Initializes the factory.

        Args:
            ib: Fake client.
        """
        self.ib = ib
        self.created = 0

    def client(self) -> FakeIB:
        """Returns the fake client.

        Returns:
            Client.
        """
        self.created += 1
        return self.ib

    def stock(self, symbol: str, primary_exchange: str) -> FakeContract:
        """Builds a stock contract.

        Args:
            symbol: Symbol.
            primary_exchange: Primary exchange.

        Returns:
            Contract.
        """
        return FakeContract(symbol, primary_exchange)

    def contract(self, con_id: int) -> FakeContract:
        """Builds a contract known only by its id.

        Args:
            con_id: Contract id.

        Returns:
            Contract without symbol or security type.
        """
        return FakeContract(
            "", secType="", exchange="", currency="", conId=con_id
        )

    def order(self, fields: dict[str, Any]) -> FakeOrder:
        """Builds an order.

        Args:
            fields: Fields.

        Returns:
            Order.
        """
        return FakeOrder(**fields)

    def execution_filter(self, account: str) -> dict[str, str]:
        """Builds an execution filter.

        Args:
            account: Account.

        Returns:
            Filter.
        """
        return {"acctCode": account}
