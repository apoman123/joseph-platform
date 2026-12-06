# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Interactive Brokers adapter (US stocks and ETFs: Nasdaq, NYSE, Cboe).

Talks to IB Gateway or TWS through ``ib_async`` (BSD-2-Clause, optional
extra ``ibkr``). IB Gateway ports: paper 4002 / live 4001 (TWS: 7497 /
7496); the ``gnzsnz/ib-gateway`` container relays them on 4004 / 4003.

* Contracts: ``Stock(symbol, "SMART", "USD", primaryExchange=...)`` with
  the primary exchange from the instrument's ``listing_exchange`` (NASDAQ,
  NYSE, ARCA, AMEX, and BATS for Cboe BZX), qualified with
  ``qualifyContractsAsync``.
* Orders: MKT, LMT, STP, STP LMT; TIF DAY/GTC/IOC; ``outsideRth``; the
  Joseph client order id travels in ``orderRef`` and is used to find the
  order again after a timeout or restart.
* Events: ``orderStatusEvent``, ``openOrderEvent`` (answers to
  modifications), ``execDetailsEvent``, ``commissionReportEvent`` (fills
  wait briefly for their commission), ``errorEvent`` (201 rejected, 202
  canceled, refused cancels and modifications, 1100/1101/1102
  connectivity, 100 pacing) and ``disconnectedEvent`` (jittered
  reconnect followed by a resync of open/completed orders and
  executions, which rebinds tracked orders to the new session's trades).
* Refusals: ``ib_async`` marks a trade ``Cancelled`` on any non-warning
  order error, including IBKR's refusal of a cancel or a modification,
  which leaves the order as it was. The adapter recognizes those errors,
  reports ``CONFLICT`` and puts the status back.
* Pacing: at most ``max_messages_per_s`` order-path requests per second
  (IBKR allows 50 messages/s; ``ib_async`` itself throttles at 45/s).

The adapter holds no credentials: IB Gateway or TWS performs the login.
``capabilities`` reports TRADING_UNAVAILABLE unless the Joseph account's
IBKR account number is one of the login's managed accounts and the API
connection is read-write.

Nothing connects while the deployment gates the adapter (LIVE off or IBKR
not enabled): every call is refused before the client is even created.
"""

from __future__ import annotations

import asyncio
import dataclasses
import decimal
import importlib
import logging
import random
import re
from collections.abc import AsyncIterator
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Iterable
from collections.abc import Sequence
from typing import Any
from typing import Protocol

from joseph_execution.adapters.brokers import base
from joseph_execution.adapters.brokers import capabilities as broker_caps
from joseph_execution.domain import accounts
from joseph_execution.domain import decimals
from joseph_execution.domain import enums
from joseph_execution.domain import equities
from joseph_execution.domain import errors
from joseph_execution.domain import market
from joseph_execution.ports import market as market_port
from joseph_execution.ports import services
from joseph_execution.ports import trading

_LOG = logging.getLogger(__name__)
_State = enums.OrderState
BROKER = enums.Broker.IBKR.value

_PRIMARY_BY_LISTING = {
    "nasdaq": "NASDAQ",
    "nyse": "NYSE",
    "nyse arca": "ARCA",
    "arca": "ARCA",
    "nyse american": "AMEX",
    "amex": "AMEX",
    "cboe bzx": "BATS",
    "bats": "BATS",
}
_PRIMARY_BY_VENUE = {
    "nasdaq": "NASDAQ",
    "nyse": "NYSE",
    "cboe": "BATS",
}
_VENUE_BY_PRIMARY = {
    "NASDAQ": "nasdaq",
    "ISLAND": "nasdaq",
    "NYSE": "nyse",
    "ARCA": "nyse",
    "AMEX": "nyse",
    "BATS": "cboe",
}
_ORDER_TYPES = {
    enums.OrderType.MARKET: "MKT",
    enums.OrderType.LIMIT: "LMT",
    enums.OrderType.STOP_MARKET: "STP",
    enums.OrderType.STOP_LIMIT: "STP LMT",
}
_TIFS = {
    enums.TimeInForce.DAY: "DAY",
    enums.TimeInForce.GTC: "GTC",
    enums.TimeInForce.IOC: "IOC",
}
# IBKR ``OrderStatus.status`` values, grouped by how the adapter reports
# them; transitional statuses are never reported as an order state.
_WORKING = frozenset(
    {"PendingSubmit", "ApiPending", "PreSubmitted", "Submitted"}
)
_DONE = frozenset({"Filled", "Cancelled", "ApiCancelled", "Inactive"})
_TRANSITIONAL = frozenset({"PendingCancel", "ValidationError", "ApiUpdate"})
# TWS API error codes. Cancel refusals: 135 order id not found, 161 not in a
# cancellable state, 10147/10148 order to cancel not found / not cancellable.
_CANCEL_ERRORS = frozenset({135, 161, 10147, 10148})
# Order refusals: 103 duplicate order id, 110 price off the tick grid, 200
# no security definition, 201 order rejected, 203 security not allowed for
# the account, 434 zero order size.
_ORDER_ERRORS = frozenset({103, 110, 200, 201, 203, 434})
# 202 "order canceled": a cancel, not a rejection.
_CANCELED_CODE = 202
# Trade log messages ib_async writes for itself (not reasons).
_BOOKKEEPING = frozenset({"Modify", "Modified"})
# Longest wait for an answer to a resync request, an account summary or a
# contract lookup.
_REQUEST_TIMEOUT_S = 30.0
# Maximum order age for which IBKR's open and completed-order lists (the
# completed list covers today) are trusted to prove an order's absence.
_COMPLETED_WINDOW_MS = 12 * 3_600_000
# After a cancel request, an order IBKR still shows as working is reported
# as "cancel pending" (outcome unknown) for this long.
_CANCEL_GRACE_MS = 30_000
# IBKR account numbers: a one- to three-letter prefix (U individual, DU
# paper, F and DF advisor, I and DI broker) followed by digits.
_ACCOUNT_NUMBER = re.compile(r"\b[A-Z]{1,3}\d{5,}\b")


# ---------------------------------------------------------------------------
# Structural views of the ib_async objects the adapter reads
# ---------------------------------------------------------------------------


class IbEvent(Protocol):
    """An ``eventkit`` event (``ib.orderStatusEvent`` etc.)."""

    def connect(self, handler: Callable[..., object]) -> object:
        """Subscribes a handler.

        Args:
            handler: Callback invoked with the event's arguments.

        Returns:
            The event.
        """
        ...


class IbClient(Protocol):
    """The ``ib_async.IB`` surface used by the adapter.

    Names mirror ``ib_async`` (camelCase), so a real ``IB`` satisfies it.
    The events are read-only properties: the adapter only reads them, and a
    read-only member lets a fake's own event type satisfy the protocol.
    """

    @property
    def orderStatusEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires with the trade on every order status change."""
        ...

    @property
    def openOrderEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires with the trade on an ``openOrder`` outside a request."""
        ...

    @property
    def execDetailsEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires with the trade and fill on each execution."""
        ...

    @property
    def commissionReportEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires with the trade, fill and fee report once IBKR reports it."""
        ...

    @property
    def errorEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires with request id, error code, message and contract."""
        ...

    @property
    def disconnectedEvent(self) -> IbEvent:  # noqa: N802 - mirrors ib_async's camelCase IB attribute
        """Fires when the API connection drops."""
        ...

    def isConnected(self) -> bool:  # noqa: N802 - ib_async method name.
        """Returns whether the API connection is ready."""
        ...

    async def connectAsync(  # noqa: N802, PLR0917 - mirrors ib_async's IB.connectAsync signature
        self,
        host: str,
        port: int,
        clientId: int,  # noqa: N803 - ib_async keyword argument name
        timeout: float,  # noqa: ASYNC109 - ib_async signature.
        readonly: bool,
        account: str,
    ) -> object:
        """Connects and synchronizes.

        Args:
            host: Gateway host.
            port: Gateway API port.
            clientId: API client id (unique per gateway connection).
            timeout: Connect and sync timeout in seconds.
            readonly: Connect read-only (the gateway refuses orders).
            account: Main account to synchronize (empty: the login's
                default).

        Returns:
            The client.
        """
        ...

    def disconnect(self) -> object:
        """Disconnects.

        Returns:
            Status text.
        """
        ...

    def managedAccounts(self) -> list[str]:  # noqa: N802 - ib_async method name
        """Lists the accounts of the login.

        Returns:
            Account numbers.
        """
        ...

    async def qualifyContractsAsync(  # noqa: N802 - ib_async method name
        self, *contracts: Any
    ) -> list[Any]:
        """Fills in contract details.

        Args:
            *contracts: Contracts to qualify.

        Returns:
            Qualified contracts (``None`` when ambiguous or unknown).
        """
        ...

    def placeOrder(self, contract: Any, order: Any) -> Any:  # noqa: N802 - ib_async method name
        """Places or modifies an order.

        Args:
            contract: Qualified contract.
            order: Order to place, or a placed order to modify (same
                ``orderId``).

        Returns:
            Live-updated trade.
        """
        ...

    def cancelOrder(self, order: Any) -> Any:  # noqa: N802 - ib_async method name
        """Requests cancellation.

        Args:
            order: Placed order to cancel.

        Returns:
            Trade or ``None``.
        """
        ...

    def trades(self) -> list[Any]:
        """Lists the session's trades.

        Returns:
            Trades.
        """
        ...

    def fills(self) -> list[Any]:
        """Lists the session's fills.

        Returns:
            Fills.
        """
        ...

    def positions(self, account: str = "") -> list[Any]:
        """Lists positions.

        Args:
            account: Account number filter (empty: all accounts).

        Returns:
            Positions.
        """
        ...

    async def accountSummaryAsync(  # noqa: N802 - ib_async method name
        self, account: str = ""
    ) -> list[Any]:
        """Reads the account summary.

        Args:
            account: Account number (empty: all accounts).

        Returns:
            Account values.
        """
        ...

    def reqAllOpenOrdersAsync(self) -> Awaitable[list[Any]]:  # noqa: N802 - ib_async method name
        """Requests open orders of every client.

        Returns:
            Awaitable trades.
        """
        ...

    def reqCompletedOrdersAsync(  # noqa: N802 - ib_async method name
        self,
        apiOnly: bool,  # noqa: N803 - ib_async argument name
    ) -> Awaitable[list[Any]]:
        """Requests today's completed orders.

        Args:
            apiOnly: Only orders placed through the API.

        Returns:
            Awaitable trades.
        """
        ...

    def reqExecutionsAsync(  # noqa: N802 - ib_async method name
        self,
        execFilter: Any = None,  # noqa: N803 - ib_async argument name
    ) -> Awaitable[list[Any]]:
        """Requests executions.

        Args:
            execFilter: ``ExecutionFilter``, or ``None`` for all of today's
                executions.

        Returns:
            Awaitable fills.
        """
        ...


class IbFactory(Protocol):
    """Creates ``ib_async`` objects (fakes implement it in tests)."""

    def client(self) -> IbClient:
        """Creates an ``IB`` client.

        Returns:
            Client.
        """
        ...

    def stock(self, symbol: str, primary_exchange: str) -> Any:
        """Creates a SMART-routed USD stock contract.

        Args:
            symbol: IBKR symbol.
            primary_exchange: Listing exchange (NASDAQ, NYSE, ARCA, AMEX,
                BATS).

        Returns:
            Contract.
        """
        ...

    def contract(self, con_id: int) -> Any:
        """Creates a contract known only by its IBKR contract id.

        Args:
            con_id: IBKR contract id.

        Returns:
            Contract to qualify.
        """
        ...

    def order(self, fields: dict[str, Any]) -> Any:
        """Creates an ``Order``.

        Args:
            fields: ``Order`` constructor fields (see ``order_fields``).

        Returns:
            Order.
        """
        ...

    def execution_filter(self, account: str) -> Any:
        """Creates an ``ExecutionFilter`` for an account.

        Args:
            account: Account number.

        Returns:
            Filter.
        """
        ...


class IbAsyncFactory:
    """``IbFactory`` backed by the real ``ib_async`` package."""

    def __init__(self) -> None:
        """Imports ``ib_async``.

        Raises:
            AdapterUnavailableError: When the ``ibkr`` extra is missing.
        """
        try:
            self._ib: Any = importlib.import_module("ib_async")
        except ImportError as err:
            raise errors.AdapterUnavailableError(
                "ib_async is not installed (install the 'ibkr' extra)"
            ) from err

    def client(self) -> IbClient:
        """Creates an ``ib_async.IB``.

        Returns:
            Client.
        """
        client: IbClient = self._ib.IB()
        return client

    def stock(self, symbol: str, primary_exchange: str) -> Any:
        """Creates ``ib_async.Stock``.

        Args:
            symbol: IBKR symbol.
            primary_exchange: Listing exchange code.

        Returns:
            Contract.
        """
        return self._ib.Stock(
            symbol, "SMART", "USD", primaryExchange=primary_exchange
        )

    def contract(self, con_id: int) -> Any:
        """Creates ``ib_async.Contract(conId=...)``.

        Args:
            con_id: IBKR contract id.

        Returns:
            Contract.
        """
        return self._ib.Contract(conId=con_id)

    def order(self, fields: dict[str, Any]) -> Any:
        """Creates ``ib_async.Order``.

        Args:
            fields: ``Order`` constructor fields.

        Returns:
            Order.
        """
        return self._ib.Order(**fields)

    def execution_filter(self, account: str) -> Any:
        """Creates ``ib_async.ExecutionFilter``.

        Args:
            account: IBKR account number.

        Returns:
            Filter.
        """
        return self._ib.ExecutionFilter(acctCode=account)


# ---------------------------------------------------------------------------
# Pure mappings
# ---------------------------------------------------------------------------


def primary_exchange(listing_exchange: str | None, venue: str) -> str:
    """Maps a listing exchange to the IBKR ``primaryExchange``.

    Args:
        listing_exchange: Instrument ``listing_exchange`` (e.g. ``NYSE
            Arca``), if known.
        venue: Joseph venue (``nasdaq``, ``nyse`` or ``cboe``).

    Returns:
        IBKR primary exchange code.

    Raises:
        AdapterUnavailableError: For venues IBKR is not used for here.
    """
    if listing_exchange:
        code = _PRIMARY_BY_LISTING.get(listing_exchange.strip().lower())
        if code is not None:
            return code
    code = _PRIMARY_BY_VENUE.get(venue)
    if code is None:
        raise errors.AdapterUnavailableError(
            f"Interactive Brokers is not configured for {venue} listings",
            code="UNSUPPORTED",
        )
    return code


def ib_symbol(symbol: str) -> str:
    """Converts a Joseph symbol to IBKR form (``.`` or ``/`` become a space).

    Args:
        symbol: Native symbol such as ``BRK.B``.

    Returns:
        IBKR symbol such as ``BRK B``.
    """
    return symbol.replace(".", " ").replace("/", " ")


def joseph_symbol(symbol: str) -> str:
    """Converts an IBKR symbol back to Joseph form.

    Args:
        symbol: IBKR symbol such as ``BRK B``.

    Returns:
        Joseph symbol such as ``BRK.B``.
    """
    return symbol.replace(" ", ".")


def plain(price: decimal.Decimal | None) -> decimal.Decimal | None:
    """Returns a price whose text form has no exponent.

    ``ib_async`` sends ``Decimal`` fields as ``str(value)``; ``6E+2`` would
    reach the gateway verbatim.

    Args:
        price: Price or ``None``.

    Returns:
        Equal price printed in plain notation.
    """
    return None if price is None else decimal.Decimal(decimals.fmt(price))


def order_fields(
    request: trading.VenueOrderRequest, account: str
) -> dict[str, Any]:
    """Maps a venue request to ``ib_async.Order`` fields.

    Args:
        request: Venue request.
        account: IBKR account number.

    Returns:
        Field mapping (prices stay ``Decimal``).

    Raises:
        AdapterUnavailableError: For combinations IBKR is not used with
            here (nothing is sent).
    """
    tif = _TIFS.get(request.time_in_force)
    if tif is None:
        raise errors.AdapterUnavailableError(
            f"time in force {request.time_in_force.value} is not used with "
            "Interactive Brokers (DAY, GTC or IOC)",
            code="UNSUPPORTED_ORDER_TYPE",
        )
    if not decimals.is_multiple(request.quantity_base, decimals.ONE):
        raise errors.AdapterUnavailableError(
            "IBKR stock orders are in whole shares", code="INVALID_LOT_SIZE"
        )
    fields: dict[str, Any] = {
        "action": "BUY" if request.side is enums.OrderSide.BUY else "SELL",
        "totalQuantity": int(request.quantity_base),
        "orderType": _ORDER_TYPES[request.order_type],
        "tif": tif,
        "outsideRth": request.outside_rth,
        "orderRef": request.client_order_id,
        "account": account,
        "transmit": True,
    }
    if request.order_type in (
        enums.OrderType.LIMIT,
        enums.OrderType.STOP_LIMIT,
    ):
        fields["lmtPrice"] = plain(request.limit_price)
    if request.order_type in (
        enums.OrderType.STOP_MARKET,
        enums.OrderType.STOP_LIMIT,
    ):
        fields["auxPrice"] = plain(request.trigger_price)
    return fields


def mask_accounts(text: str, known: Iterable[str] = ()) -> str:
    """Masks IBKR account numbers in free text, such as a TWS message.

    Args:
        text: Text that may name accounts.
        known: Account numbers to mask even when they do not look like an
            IBKR account number.

    Returns:
        ``text`` with every known number, and every word shaped like an
        IBKR account number, replaced by its ``base.mask`` form.
    """
    numbers = sorted({n for n in known if n}, key=len, reverse=True)
    if numbers:
        # One pass, longest first: a number that contains another one is
        # masked whole, and masked text is never masked again.
        pattern = re.compile("|".join(re.escape(n) for n in numbers))
        text = pattern.sub(lambda m: base.mask(m.group()), text)
    return _ACCOUNT_NUMBER.sub(lambda m: base.mask(m.group()), text)


def _code(entry: Any) -> int:
    """Returns the error code of a trade log entry.

    Args:
        entry: ``ib_async.TradeLogEntry``.

    Returns:
        Error code, 0 when none.
    """
    return int(getattr(entry, "errorCode", 0) or 0)


def _skipped(entry: Any) -> bool:
    """Tells whether a log entry says nothing about a cancel or modify.

    Args:
        entry: ``ib_async.TradeLogEntry``.

    Returns:
        True for fills (``Fill 10.0@190.01``) and warnings (``ib_async``
        logs them with status ``ValidationError``).
    """
    if str(getattr(entry, "message", "")).startswith("Fill "):
        return True
    return str(entry.status) == "ValidationError" and _code(entry) != 0


def _refusal_at(log: Sequence[Any], index: int) -> bool:
    """Tells whether a log entry is IBKR refusing a cancel or modification.

    ``ib_async`` marks a trade ``Cancelled`` on any non-warning order
    error, including a refused cancel (``_CANCEL_ERRORS``) and an error
    answering a modification (the entry before it, fills and warnings
    aside, is ``Modify``). Either leaves the order as it was.

    Args:
        log: ``Trade.log``.
        index: Entry to classify.

    Returns:
        True for such a refusal.
    """
    entry = log[index]
    code = _code(entry)
    if not code or str(entry.status) != "Cancelled":
        return False
    if code in _CANCEL_ERRORS:
        return True
    for earlier in reversed(log[:index]):
        if not _skipped(earlier):
            return str(getattr(earlier, "message", "")) == "Modify"
    return False


def refused(trade: Any) -> bool:
    """Tells whether a trade is ``Cancelled`` only by a refusal.

    Args:
        trade: ``ib_async.Trade``.

    Returns:
        True when the status is ``Cancelled`` and the latest log entry is
        a refused cancel or modification (see ``_refusal_at``).
    """
    log = list(trade.log)
    return (
        str(trade.orderStatus.status) == "Cancelled"
        and bool(log)
        and _refusal_at(log, len(log) - 1)
    )


def status_before_refusal(trade: Any) -> str:
    """Returns the status a refused cancel or modification left in place.

    Args:
        trade: ``ib_async.Trade`` whose latest log entry is a refusal.

    Returns:
        Status of the entry before the refusal, fills and warnings aside
        (``PendingCancel`` after a cancel request, the working status of
        the ``Modify`` entry after a modification); ``PendingCancel``
        when the log has none.
    """
    log = list(trade.log)
    for entry in reversed(log[:-1]):
        if not _skipped(entry):
            return str(entry.status)
    return "PendingCancel"


def _last_error(trade: Any) -> int:
    """Returns the error code of the trade's latest error entry.

    Refused cancels and modifications are skipped: they did not end the
    order.

    Args:
        trade: ``ib_async.Trade``.

    Returns:
        Error code, 0 when none.
    """
    log = list(trade.log)
    for index in range(len(log) - 1, -1, -1):
        code = _code(log[index])
        if code and not _refusal_at(log, index):
            return code
    return 0


def _last_message(trade: Any) -> str | None:
    """Returns the latest log message that can explain an order's end.

    ``ib_async``'s own bookkeeping (``Modify``, ``Modified``, fills) and
    refused cancels and modifications are skipped.

    Args:
        trade: ``ib_async.Trade``.

    Returns:
        Message or ``None``.
    """
    log = list(trade.log)
    for index in range(len(log) - 1, -1, -1):
        message = str(getattr(log[index], "message", "") or "")
        if (
            not message
            or message in _BOOKKEEPING
            or message.startswith("Fill ")
            or _refusal_at(log, index)
        ):
            continue
        return message
    return None


def _answered(trade: Any, marker: int) -> bool:
    """Tells whether IBKR answered a modification logged at ``marker``.

    Args:
        trade: ``ib_async.Trade``.
        marker: Index of the ``Modify`` entry in ``trade.log``.

    Returns:
        True once an entry after it reports a status (``Modified`` or a
        status change); fills, warnings and errors are not answers.
    """
    log = list(trade.log)
    return any(
        _code(entry) == 0 and not _skipped(entry) for entry in log[marker + 1 :]
    )


def map_status(trade: Any, error_code: int = 0) -> enums.OrderState | None:
    """Maps an IBKR order status to a venue state.

    ``ib_async`` marks an order whose placement failed as ``Cancelled``
    with the error code in the trade log, so a ``Cancelled`` order with a
    non-202 error is a rejection. It also marks a trade ``Cancelled`` when
    IBKR refuses a cancel or a modification (see ``refused``); such an
    order was not canceled, so its state is unknown.

    Args:
        trade: ``ib_async.Trade``.
        error_code: Error recorded by the adapter for the order, if any.

    Returns:
        State, or ``None`` for transitional or unknown statuses
        (PendingCancel, ValidationError, ApiUpdate, refusals) that must
        not be reported.
    """
    status = str(trade.orderStatus.status)
    filled = exact_filled(trade)
    if status in _WORKING:
        return _State.PARTIALLY_FILLED if filled > 0 else _State.ACKNOWLEDGED
    if status == "Filled":
        return _State.FILLED
    if status in ("Cancelled", "ApiCancelled"):
        return None if refused(trade) else _ended(trade, filled, error_code)
    if status == "Inactive":
        return _State.REJECTED
    return None


def _ended(
    trade: Any, filled: decimal.Decimal, error_code: int
) -> enums.OrderState:
    """Tells a rejected order from a canceled one.

    Args:
        trade: ``Cancelled`` ``ib_async.Trade`` (not a refusal).
        filled: Shares filled.
        error_code: Error recorded by the adapter for the order, if any.

    Returns:
        REJECTED for an unfilled order ended by an error other than 202,
        else CANCELED.
    """
    code = _last_error(trade) or error_code
    if filled == 0 and code and code != _CANCELED_CODE:
        return _State.REJECTED
    return _State.CANCELED


def exact_filled(trade: Any) -> decimal.Decimal:
    """Returns the filled quantity of a trade.

    Args:
        trade: ``ib_async.Trade``.

    Returns:
        Shares filled.
    """
    return base.exact_decimal(float(trade.orderStatus.filled or 0.0))


def venue_state(
    trade: Any,
    now_ms: int,
    error_code: int = 0,
    *,
    known_accounts: Iterable[str] = (),
) -> trading.VenueOrderState | None:
    """Builds the venue state of a trade.

    Args:
        trade: ``ib_async.Trade``.
        now_ms: Report time in epoch milliseconds.
        error_code: Error recorded by the adapter for the order, if any.
        known_accounts: Account numbers masked in the reason (see
            ``mask_accounts``), besides those shaped like IBKR numbers.

    Returns:
        State (the reason is the latest log message, with account numbers
        masked, for rejected and canceled orders), or ``None`` for
        transitional statuses.
    """
    status = map_status(trade, error_code)
    if status is None:
        return None
    order = trade.order
    exchange_id = order.permId or order.orderId
    message = _last_message(trade)
    reason = None
    if message is not None and status in (_State.REJECTED, _State.CANCELED):
        reason = mask_accounts(message, known_accounts)
    return trading.VenueOrderState(
        client_order_id=str(order.orderRef),
        exchange_order_id=str(exchange_id) if exchange_id else None,
        status=status,
        filled_base=exact_filled(trade),
        reason=reason,
        ts_ms=now_ms,
    )


def fill_id(exec_id: str) -> str:
    """Returns a stable fill id; execution corrections share it.

    IBKR corrects an execution by re-sending it with the last segment of
    the execution id incremented. Keying on the id without that segment
    ignores corrections instead of double counting them.

    Args:
        exec_id: IBKR execution id such as ``0000e0d5.65f1a2b3.01.01``.

    Returns:
        Joseph fill id.
    """
    head, dot, _ = exec_id.rpartition(".")
    return f"ibkr-{head if dot and head.count('.') >= 2 else exec_id}"


def venue_fill(fill: Any) -> trading.VenueFill:
    """Maps an ``ib_async.Fill`` to a venue fill.

    Args:
        fill: Fill (commission 0 until the report arrives).

    Returns:
        Venue fill.
    """
    execution = fill.execution
    report = fill.commissionReport
    has_report = bool(getattr(report, "execId", ""))
    commission = float(getattr(report, "commission", 0.0) or 0.0)
    moment = getattr(execution, "time", None) or fill.time
    return trading.VenueFill(
        exchange_fill_id=fill_id(str(execution.execId)),
        client_order_id=str(execution.orderRef),
        price=base.exact_decimal(float(execution.price)),
        quantity_base=base.exact_decimal(float(execution.shares)),
        fee=base.exact_decimal(commission) if has_report else decimals.ZERO,
        fee_asset=str(getattr(report, "currency", "") or "USD"),
        # IBKR lastLiquidity: 1 added liquidity, 2 removed, 3 routed out.
        liquidity="maker"
        if int(execution.lastLiquidity or 0) == 1
        else "taker",
        ts_ms=base.to_ms(moment.timestamp()),
    )


# ---------------------------------------------------------------------------
# Adapter
# ---------------------------------------------------------------------------


@dataclasses.dataclass(frozen=True, slots=True)
class IbkrConfig:
    """Connection and behaviour settings.

    Attributes:
        host: IB Gateway/TWS host.
        port: API port (gateway paper 4002 / live 4001).
        client_id: API client id (unique per connection).
        simulation: The login is the IBKR paper account.
        short_selling: The account may short (margin accounts only).
        readonly: Connect read-only (orders refused by the gateway).
        connect_timeout_s: Connection and sync timeout in seconds.
        ack_timeout_s: Seconds to wait for an order acknowledgement before
            reporting the outcome as unknown.
        max_messages_per_s: Order-path pacing (IBKR limit 50/s).
        reconnect_base_s: First reconnect delay in seconds (doubles,
            jittered).
        reconnect_max_s: Maximum reconnect delay in seconds.
        commission_wait_s: Seconds a fill waits for its commission report
            before it is emitted without a fee.
    """

    host: str = "127.0.0.1"
    port: int = 4002
    client_id: int = 17
    simulation: bool = True
    short_selling: bool = False
    readonly: bool = False
    connect_timeout_s: float = 10.0
    ack_timeout_s: float = 3.0
    max_messages_per_s: int = 40
    reconnect_base_s: float = 1.0
    reconnect_max_s: float = 60.0
    commission_wait_s: float = 2.0


@dataclasses.dataclass(slots=True)
class _Tracked:
    """An order this adapter placed or resolved.

    Attributes:
        account_id: Joseph account.
        trade: ``ib_async.Trade``.
        instrument_id: Joseph instrument id.
    """

    account_id: str
    trade: Any
    instrument_id: str


class IbkrAdapter:
    """``TradingAdapter`` for Interactive Brokers.

    Attributes:
        calls: Names of the methods invoked, recorded before the gate
            check (safety tests inspect it).
    """

    def __init__(  # noqa: PLR0917 - catalog.build passes these positionally
        self,
        config: IbkrConfig,
        factory: Callable[[], IbFactory],
        market_data: market_port.MarketDataGateway,
        clock: services.Clock,
        account_lookup: base.AccountLookup,
        gate_reason: str | None = None,
    ) -> None:
        """Initializes the adapter.

        Args:
            config: Connection and behaviour settings.
            factory: Creates the ``ib_async`` factory (called on first
                connect only).
            market_data: Market gateway (listing exchange of instruments).
            clock: Time source.
            account_lookup: Joseph account id -> IBKR account number.
            gate_reason: When set, the adapter is gated: nothing connects
                and every call is refused with this reason.
        """
        self._config = config
        self._factory_fn = factory
        self._factory: IbFactory | None = None
        self._market = market_data
        self._clock = clock
        self._lookup = account_lookup
        self._gate = gate_reason
        self._documented = broker_caps.ibkr(
            short_selling=config.short_selling, simulation=config.simulation
        )
        self._ib: IbClient | None = None
        self._health = enums.HealthState.UNAVAILABLE
        self._connect_lock = asyncio.Lock()
        self._pacer = base.Pacer(config.max_messages_per_s, 1.0)
        self._accounts: dict[str, str] = {}
        self._tracked: dict[str, _Tracked] = {}
        self._contracts: dict[str, Any] = {}
        self._instruments: dict[int, str] = {}
        self._order_errors: dict[int, tuple[int, str]] = {}
        self._cancel_errors: dict[int, str] = {}
        self._amend_errors: dict[int, str] = {}
        self._amending: dict[int, dict[str, float]] = {}
        self._amend_echoes: set[int] = set()
        self._unlisted: set[int] = set()
        self._cancel_requested: dict[str, int] = {}
        self._pending_fills: dict[str, Any] = {}
        self._events = base.EventBuffer()
        self._reconnect: asyncio.Task[None] | None = None
        self._tasks: set[asyncio.Task[Any]] = set()
        self._closed = False
        self.calls: list[str] = []

    @property
    def name(self) -> str:
        """The broker code, ``ibkr``."""
        return BROKER

    # -- connection ------------------------------------------------------

    def _require_open(self, method: str) -> None:
        """Records a call and refuses it while gated.

        This is the fail-closed check: it runs before any account lookup,
        connection or request.

        Args:
            method: Name of the calling method.

        Raises:
            AdapterUnavailableError: ``LIVE_TRADING_DISABLED`` when gated.
        """
        self.calls.append(method)
        if self._gate is not None:
            raise base.gated_error(BROKER, self._gate)

    def _broker_account(self, account_id: str) -> str:
        """Resolves (and remembers) the IBKR account of a Joseph account.

        Args:
            account_id: Joseph account.

        Returns:
            IBKR account number.

        Raises:
            AdapterUnavailableError: When no IBKR account number is
                connected to the Joseph account.
        """
        number = self._accounts.get(account_id)
        if number is None:
            number = self._lookup(account_id)
            if not number:
                raise errors.AdapterUnavailableError(
                    "no IBKR account number is connected to this account"
                )
            self._accounts[account_id] = number
        return number

    def bind(self, account_id: str) -> bool:
        """Binds a Joseph account so broker events can be routed to it.

        Args:
            account_id: Joseph account.

        Returns:
            True when an IBKR account number is known; always False while
            gated.
        """
        if self._gate is not None:
            return False
        try:
            self._broker_account(account_id)
        except errors.AdapterUnavailableError:
            return False
        return True

    async def _connected(self) -> IbClient:
        """Returns a connected client, connecting when needed.

        A new connection rebinds tracked orders to the session's trades
        and is followed by a resync of orders and executions.

        Returns:
            Client.

        Raises:
            AdapterUnavailableError: When the gateway cannot be reached.
        """
        async with self._connect_lock:
            ib = self._ib
            if ib is not None and ib.isConnected():
                return ib
            if self._factory is None:
                self._factory = self._factory_fn()
            if ib is None:
                ib = self._factory.client()
                self._attach(ib)
                self._ib = ib
            cfg = self._config
            try:
                await asyncio.wait_for(
                    ib.connectAsync(
                        cfg.host,
                        cfg.port,
                        clientId=cfg.client_id,
                        timeout=cfg.connect_timeout_s,
                        readonly=cfg.readonly,
                        account="",
                    ),
                    cfg.connect_timeout_s + 1,
                )
            except (OSError, TimeoutError, ConnectionError) as err:
                self._health = enums.HealthState.UNAVAILABLE
                raise errors.AdapterUnavailableError(
                    f"IB Gateway unreachable at {cfg.host}:{cfg.port} "
                    f"({type(err).__name__})"
                ) from err
            # The new session's trades (open and completed orders) replace
            # the old ones before any call can use them.
            self._rebind(ib)
            self._health = enums.HealthState.HEALTHY
        await self._resync(ib)
        return ib

    async def _session(
        self, method: str, account_id: str
    ) -> tuple[IbClient, str]:
        """Opens a gated, connected session for a Joseph account.

        Args:
            method: Calling method (recorded).
            account_id: Joseph account.

        Returns:
            ``(client, IBKR account)``.

        Raises:
            AdapterUnavailableError: When gated, when no IBKR account is
                bound, or when the gateway cannot be reached.
        """
        self._require_open(method)
        number = self._broker_account(account_id)
        return await self._connected(), number

    def _attach(self, ib: IbClient) -> None:
        """Subscribes the adapter to a client's events.

        Args:
            ib: Client to subscribe to.
        """
        ib.orderStatusEvent.connect(self._on_status)
        ib.openOrderEvent.connect(self._on_open_order)
        ib.execDetailsEvent.connect(self._on_exec)
        ib.commissionReportEvent.connect(self._on_commission)
        ib.errorEvent.connect(self._on_error)
        ib.disconnectedEvent.connect(self._on_disconnected)

    def _spawn(self, coro: Awaitable[Any]) -> None:
        """Runs a background task, keeping a reference until it ends.

        Args:
            coro: Coroutine to run.
        """
        task = asyncio.ensure_future(coro)
        self._tasks.add(task)
        task.add_done_callback(self._tasks.discard)

    def _on_disconnected(self) -> None:
        """Marks the adapter down and, unless closed or gated, reconnects."""
        self._health = enums.HealthState.UNAVAILABLE
        if self._closed or self._gate is not None:
            return
        if self._reconnect is None or self._reconnect.done():
            self._reconnect = asyncio.ensure_future(self._reconnect_loop())

    async def _reconnect_loop(self) -> None:
        """Reconnects with jittered exponential backoff."""
        delay = self._config.reconnect_base_s
        while not self._closed:
            jitter = 0.5 + random.random() / 2  # noqa: S311 - not crypto.
            await asyncio.sleep(delay * jitter)
            try:
                await self._connected()
            except errors.AdapterUnavailableError as err:
                _LOG.warning("IBKR reconnect failed: %s", err.message)
                delay = min(delay * 2, self._config.reconnect_max_s)
                continue
            _LOG.info("IBKR reconnected")
            return

    async def close(self) -> None:
        """Disconnects and stops reconnecting."""
        self._closed = True
        if self._reconnect is not None:
            self._reconnect.cancel()
        if self._ib is not None and self._ib.isConnected():
            self._ib.disconnect()

    # -- event handlers ----------------------------------------------------

    def _route(self, client_order_id: str, ib_account: str) -> str | None:
        """Finds the Joseph account an IBKR order belongs to.

        Args:
            client_order_id: ``orderRef``.
            ib_account: IBKR account number.

        Returns:
            Joseph account (for an untracked order, the first bound Joseph
            account with that IBKR account number), or ``None`` for foreign
            or unbound orders.
        """
        if not base.is_joseph_client_id(client_order_id):
            return None
        tracked = self._tracked.get(client_order_id)
        if tracked is not None:
            return tracked.account_id
        for joseph, number in self._accounts.items():
            if number == ib_account:
                return joseph
        return None

    def _state(
        self, trade: Any, now_ms: int, error_code: int = 0
    ) -> trading.VenueOrderState | None:
        """Builds a trade's venue state, masking the bound account numbers.

        Args:
            trade: ``ib_async.Trade``.
            now_ms: Report time in epoch milliseconds.
            error_code: Error recorded for the order, if any.

        Returns:
            ``venue_state`` of the trade.
        """
        return venue_state(
            trade, now_ms, error_code, known_accounts=self._accounts.values()
        )

    def _emit_state(self, trade: Any) -> None:
        """Buffers the state of a trade for its Joseph account.

        Args:
            trade: ``ib_async.Trade``.
        """
        cid = str(trade.order.orderRef)
        account = self._route(cid, str(trade.order.account))
        if account is None:
            return
        code = self._order_errors.get(int(trade.order.orderId), (0, ""))[0]
        state = self._state(trade, self._clock.now_ms(), code)
        if state is not None:
            self._events.order(account, state)

    def _on_status(self, trade: Any) -> None:
        """Handles ``orderStatusEvent``.

        Args:
            trade: ``ib_async.Trade``.
        """
        self._emit_state(trade)

    def _on_open_order(self, trade: Any) -> None:
        """Handles ``openOrderEvent``: IBKR's echo of a modified order.

        A modification is answered when the echo carries the requested
        values (``ib_async`` copies them into ``trade.order``). For an
        order whose status the modification leaves unchanged, such as a
        ``PreSubmitted`` stop, the echo is the only answer.

        Args:
            trade: ``ib_async.Trade``.
        """
        order_id = int(trade.order.orderId or 0)
        wanted = self._amending.get(order_id)
        if wanted is None:
            return
        echoed = all(
            float(getattr(trade.order, name) or 0.0) == value
            for name, value in wanted.items()
        )
        if echoed:
            self._amend_echoes.add(order_id)

    def _on_exec(self, trade: Any, fill: Any) -> None:
        """Handles ``execDetailsEvent``: waits briefly for the commission.

        Args:
            trade: ``ib_async.Trade``.
            fill: ``ib_async.Fill``.
        """
        del trade
        exec_id = str(fill.execution.execId)
        self._pending_fills[exec_id] = fill
        asyncio.get_running_loop().call_later(
            self._config.commission_wait_s, self._flush_fill, exec_id
        )

    def _on_commission(self, trade: Any, fill: Any, report: Any) -> None:
        """Handles ``commissionReportEvent``: emits the fill with its fee.

        Args:
            trade: ``ib_async.Trade``.
            fill: ``ib_async.Fill`` (its report is updated in place).
            report: ``ib_async.CommissionReport``.
        """
        del trade, report
        exec_id = str(fill.execution.execId)
        self._pending_fills[exec_id] = fill
        self._flush_fill(exec_id)

    def _flush_fill(self, exec_id: str) -> None:
        """Emits a pending fill (with whatever commission is known).

        Args:
            exec_id: Execution id.
        """
        fill = self._pending_fills.pop(exec_id, None)
        if fill is None:
            return
        execution = fill.execution
        account = self._route(
            str(execution.orderRef), str(execution.acctNumber)
        )
        if account is not None:
            self._events.fill(account, venue_fill(fill))

    def _on_error(
        self, req_id: int, code: int, message: str, contract: Any
    ) -> None:
        """Handles ``errorEvent`` (order errors and connectivity codes).

        Account numbers in the message are masked before it is stored
        (order and cancel errors reach API responses) or logged.

        Args:
            req_id: Request or order id (-1 when not order related).
            code: TWS API error code.
            message: Error text.
            contract: Related contract, if any.
        """
        del contract
        # TWS text can name the account (e.g. "account DU1234567 is not
        # permitted"); only the masked text is kept, logged or raised.
        message = mask_accounts(message, self._accounts.values())
        # 1100: connectivity between IBKR and the gateway lost.
        if code == 1100:
            self._health = enums.HealthState.UNAVAILABLE
        # 1101/1102: connectivity restored (data lost / kept); events may
        # have been missed, so resync.
        elif code in (1101, 1102):
            self._health = enums.HealthState.HEALTHY
            if self._ib is not None:
                self._spawn(self._resync(self._ib))
        # 100: message rate exceeded; 2110: gateway-server link broken,
        # restored automatically.
        elif code in (100, 2110):
            self._health = enums.HealthState.DEGRADED
        # 502: cannot connect, 504: not connected, 1300: socket port reset.
        elif code in (502, 504, 1300):
            self._health = enums.HealthState.UNAVAILABLE
        elif self._undo_refusal(req_id, code, message):
            pass
        elif code in _CANCEL_ERRORS:
            self._cancel_errors[req_id] = message
        elif code in _ORDER_ERRORS or code == _CANCELED_CODE:
            self._order_errors[req_id] = (code, message)
            trade = self._trade_by_order_id(req_id)
            if trade is not None:
                self._emit_state(trade)
        _LOG.info("IBKR message %s (req %s): %s", code, req_id, message)

    def _undo_refusal(self, order_id: int, code: int, message: str) -> bool:
        """Puts back the status of an order IBKR refused to cancel or modify.

        ``ib_async`` has just marked the trade ``Cancelled`` (see
        ``refused``), but IBKR left the order as it was; a later status
        from IBKR must register as a change.

        Args:
            order_id: IBKR order id.
            code: TWS error code.
            message: Masked error text.

        Returns:
            True when the error refused a cancel or modification of a
            tracked order (recorded for the waiting call).
        """
        trade = self._trade_by_order_id(order_id)
        if trade is None or not refused(trade):
            return False
        if _code(list(trade.log)[-1]) != code:
            return False
        trade.orderStatus.status = status_before_refusal(trade)
        if code in _CANCEL_ERRORS:
            self._cancel_errors[order_id] = message
        else:
            self._amend_errors[order_id] = message
        return True

    def _trade_by_order_id(self, order_id: int) -> Any | None:
        """Finds a tracked trade by IBKR order id.

        Args:
            order_id: IBKR order id.

        Returns:
            Trade, or ``None`` when the adapter does not track the order.
        """
        for tracked in self._tracked.values():
            if int(tracked.trade.order.orderId) == order_id:
                return tracked.trade
        return None

    # -- sync ----------------------------------------------------------------

    def _find(self, ib: IbClient, client_order_id: str) -> Any | None:
        """Finds a trade by ``orderRef``, tracked trades first.

        Args:
            ib: Client.
            client_order_id: Client order id.

        Returns:
            Trade, or ``None`` when neither the adapter nor the session
            knows it.
        """
        tracked = self._tracked.get(client_order_id)
        if tracked is not None:
            return tracked.trade
        for trade in ib.trades():
            if str(trade.order.orderRef) == client_order_id:
                return trade
        return None

    async def _resync(self, ib: IbClient) -> int:
        """Re-reads open/completed orders and executions; emits changes.

        Each request waits at most ``_REQUEST_TIMEOUT_S``. Tracked orders
        are rebound to the session's trades (see ``_rebind``).

        Args:
            ib: Client.

        Returns:
            Number of events buffered; 0 when the requests fail (logged).
        """
        try:
            await self._pacer.acquire()
            await asyncio.wait_for(
                ib.reqAllOpenOrdersAsync(), _REQUEST_TIMEOUT_S
            )
            await self._pacer.acquire()
            await asyncio.wait_for(
                ib.reqCompletedOrdersAsync(True), _REQUEST_TIMEOUT_S
            )
            await self._pacer.acquire()
            await asyncio.wait_for(
                ib.reqExecutionsAsync(None), _REQUEST_TIMEOUT_S
            )
        except (OSError, ConnectionError, TimeoutError) as err:
            _LOG.warning("IBKR resync failed: %s", type(err).__name__)
            self._rebind(ib)
            return 0
        self._rebind(ib)
        emitted = 0
        for trade in ib.trades():
            cid = str(trade.order.orderRef)
            account = self._route(cid, str(trade.order.account))
            if account is None:
                continue
            code = self._order_errors.get(int(trade.order.orderId), (0, ""))[0]
            state = self._state(trade, self._clock.now_ms(), code)
            if state is not None and self._events.order(account, state):
                emitted += 1
        for fill in ib.fills():
            execution = fill.execution
            account = self._route(
                str(execution.orderRef), str(execution.acctNumber)
            )
            if account is not None and self._events.fill(
                account, venue_fill(fill)
            ):
                emitted += 1
        return emitted

    def _rebind(self, ib: IbClient) -> None:
        """Points tracked orders at the session's trade objects.

        ``ib_async`` clears its trades on a disconnect and builds new ones
        from the open and completed orders after the reconnect; the old
        objects never change again, so cancels and waits on them would
        time out. An order the session does not know keeps its old trade.

        Args:
            ib: Client.
        """
        current: dict[str, Any] = {}
        for trade in ib.trades():
            current.setdefault(str(trade.order.orderRef), trade)
        for cid, tracked in self._tracked.items():
            fresh = current.get(cid)
            if fresh is not None and fresh is not tracked.trade:
                tracked.trade = fresh

    async def resync(self) -> int:
        """Resynchronizes when connected (periodic safety net).

        Returns:
            Number of events buffered; 0 while gated or disconnected.
        """
        if self._gate is not None or self._ib is None:
            return 0
        if not self._ib.isConnected():
            return 0
        return await self._resync(self._ib)

    def event_accounts(self) -> list[str]:
        """Lists Joseph accounts with buffered events.

        Returns:
            Account ids.
        """
        return self._events.account_ids()

    def drain_events(self, account_id: str) -> list[trading.VenueEvent]:
        """Returns and clears buffered events of an account.

        Args:
            account_id: Joseph account.

        Returns:
            Events.
        """
        return self._events.drain(account_id)

    # -- TradingAdapter --------------------------------------------------

    async def capabilities(
        self, account_id: str
    ) -> accounts.TradingCapabilities:
        """Negotiates capabilities (connects when allowed).

        Fails closed: the result is TRADING_UNAVAILABLE while gated, when
        no IBKR account is bound or the gateway is unreachable, when the
        login does not manage the bound account, and when the API is
        connected read-only.

        Args:
            account_id: Joseph account.

        Returns:
            AVAILABLE capabilities, or TRADING_UNAVAILABLE with the reason.
        """
        if self._gate is not None:
            return base.unavailable(self._documented, self._gate)
        try:
            ib, number = await self._session("capabilities", account_id)
        except errors.AdapterUnavailableError as err:
            return base.unavailable(self._documented, err.message)
        if number not in ib.managedAccounts():
            return base.unavailable(
                self._documented,
                f"IB Gateway does not manage account {base.mask(number)}.",
            )
        if self._config.readonly:
            return base.unavailable(
                self._documented, "IB Gateway API is connected read-only."
            )
        return self._documented

    async def health(self) -> enums.HealthState:
        """Returns connection health (UNAVAILABLE while gated)."""
        if self._gate is not None:
            return enums.HealthState.UNAVAILABLE
        return self._health

    async def account_snapshot(
        self, account_id: str
    ) -> trading.VenueAccountSnapshot:
        """Reads NetLiquidation, AvailableFunds and settled cash.

        Args:
            account_id: Joseph account.

        Returns:
            Snapshot: equity is NetLiquidation, available margin is
            AvailableFunds, settled cash is SettledCash and unsettled cash
            is TotalCashValue minus SettledCash, in the currency of
            NetLiquidation (USD when blank).

        Raises:
            AdapterUnavailableError: When the summary is not answered in
                time or the connection drops, when it lacks NetLiquidation
                or AvailableFunds, or reports either one blank.
        """
        ib, number = await self._session("account_snapshot", account_id)
        try:
            values = await asyncio.wait_for(
                ib.accountSummaryAsync(number), _REQUEST_TIMEOUT_S
            )
        except (OSError, ConnectionError, TimeoutError) as err:
            raise errors.AdapterUnavailableError(
                f"IBKR account summary failed ({type(err).__name__})"
            ) from err
        rows = {
            str(v.tag): (str(v.value), str(v.currency))
            for v in values
            if str(v.account) == number
        }
        if "NetLiquidation" not in rows or "AvailableFunds" not in rows:
            raise errors.AdapterUnavailableError(
                "IBKR account summary is incomplete"
            )
        currency = rows["NetLiquidation"][1] or "USD"

        def amount(tag: str) -> decimal.Decimal | None:
            """Parses one summary value.

            Args:
                tag: Summary tag.

            Returns:
                Decimal, or ``None`` when the tag is missing or blank.
            """
            row = rows.get(tag)
            return None if row is None else decimals.to_optional(row[0])

        equity = amount("NetLiquidation")
        available = amount("AvailableFunds")
        # TWS can list a tag with a blank value, e.g. while the account is
        # still loading; a balance cannot be read from it.
        if equity is None or available is None:
            raise errors.AdapterUnavailableError(
                "IBKR account summary has a blank NetLiquidation or "
                "AvailableFunds"
            )
        settled = amount("SettledCash")
        total = amount("TotalCashValue")
        unsettled = (
            None if settled is None or total is None else total - settled
        )
        return trading.VenueAccountSnapshot(
            equity=equity,
            available_margin=available,
            currency=currency,
            ts_ms=self._clock.now_ms(),
            settled_cash=settled,
            unsettled_cash=unsettled,
        )

    async def list_open_orders(
        self, account_id: str
    ) -> Sequence[trading.VenueOrderState]:
        """Lists working Joseph orders of the account.

        Args:
            account_id: Joseph account.

        Returns:
            States of the account's working orders; orders Joseph did not
            place are skipped.
        """
        ib, number = await self._session("list_open_orders", account_id)
        now = self._clock.now_ms()
        result = []
        for trade in ib.trades():
            if str(trade.order.account) != number or not (
                base.is_joseph_client_id(str(trade.order.orderRef))
            ):
                continue
            if str(trade.orderStatus.status) in _DONE:
                continue
            state = self._state(trade, now)
            if state is not None:
                result.append(state)
        return result

    def _instrument_for(self, contract: Any) -> str | None:
        """Maps an IBKR contract to a Joseph instrument id.

        Args:
            contract: ``ib_async.Contract``.

        Returns:
            Instrument id (a known contract keeps the id it was qualified
            for), or ``None`` for non-stock contracts and listings outside
            Nasdaq/NYSE/Cboe BZX.
        """
        known = self._instruments.get(int(contract.conId or 0))
        if known is not None:
            return known
        venue = _VENUE_BY_PRIMARY.get(str(contract.primaryExchange).upper())
        if venue is None or str(contract.secType) != "STK":
            return None
        return f"{venue}:stock:{joseph_symbol(str(contract.symbol))}"

    async def list_positions(
        self, account_id: str
    ) -> Sequence[trading.VenuePosition]:
        """Lists stock positions of the account (shares).

        Args:
            account_id: Joseph account.

        Returns:
            Positions on Nasdaq/NYSE/Cboe BZX (ETFs traded through Joseph
            keep their ``etf`` id; others default to ``stock``).

        Raises:
            AdapterUnavailableError: When the contract of a holding cannot
                be looked up (no answer in time, connection dropped).
        """
        ib, number = await self._session("list_positions", account_id)
        result = []
        for pos in ib.positions(number):
            instrument_id = await self._position_instrument(pos.contract)
            if instrument_id is None:
                continue
            result.append(
                trading.VenuePosition(
                    instrument_id=instrument_id,
                    signed_qty=base.exact_decimal(float(pos.position)),
                    entry_price=base.exact_decimal(float(pos.avgCost)),
                )
            )
        return result

    async def _position_instrument(self, contract: Any) -> str | None:
        """Maps the contract of a position, qualifying it when needed.

        TWS position messages carry no primary exchange, so a stock this
        process has not qualified yet is looked up by its contract id
        (paced like every request). Results are cached.

        Args:
            contract: ``ib_async.Contract`` of the position.

        Returns:
            Instrument id, or ``None`` for non-stock contracts, unknown
            contract ids and listings outside Nasdaq/NYSE/Cboe BZX.

        Raises:
            AssertionError: When called before the client exists.
        """
        con_id = int(contract.conId or 0)
        known = self._instruments.get(con_id)
        if known is not None:
            return known
        if str(contract.secType) != "STK" or con_id in self._unlisted:
            return None
        if con_id and not str(contract.primaryExchange or ""):
            if self._factory is None:
                raise AssertionError("connected before positions are read")
            qualified = await self._qualify(self._factory.contract(con_id))
            if qualified is None:
                return None
            contract = qualified
        found = self._instrument_for(contract)
        if con_id:
            if found is None:
                self._unlisted.add(con_id)
            else:
                self._instruments[con_id] = found
        return found

    async def _qualify(self, contract: Any) -> Any | None:
        """Qualifies one contract (paced, bounded by ``_REQUEST_TIMEOUT_S``).

        Args:
            contract: Contract to qualify.

        Returns:
            Qualified contract, or ``None`` when IBKR does not know it or
            the request is ambiguous.

        Raises:
            AdapterUnavailableError: When IBKR does not answer in time or
                the connection drops (nothing was decided).
            AssertionError: When called before the client exists.
        """
        if self._ib is None:
            raise AssertionError("connected before contracts are qualified")
        await self._pacer.acquire()
        try:
            qualified = await asyncio.wait_for(
                self._ib.qualifyContractsAsync(contract), _REQUEST_TIMEOUT_S
            )
        except (OSError, ConnectionError, TimeoutError) as err:
            raise errors.AdapterUnavailableError(
                f"IBKR contract lookup failed ({type(err).__name__})"
            ) from err
        result = qualified[0] if qualified else None
        if result is None or isinstance(result, list):
            return None
        return result

    async def list_recent_fills(
        self, account_id: str, since_ms: int = 0
    ) -> Sequence[trading.VenueFill]:
        """Lists Joseph fills of the account since a time.

        Args:
            account_id: Joseph account.
            since_ms: Earliest fill time in epoch milliseconds.

        Returns:
            Fills of the account's Joseph orders at or after ``since_ms``,
            from the session's fill list.
        """
        ib, number = await self._session("list_recent_fills", account_id)
        result = []
        for fill in ib.fills():
            execution = fill.execution
            if str(execution.acctNumber) != number or not (
                base.is_joseph_client_id(str(execution.orderRef))
            ):
                continue
            mapped = venue_fill(fill)
            if mapped.ts_ms >= since_ms:
                result.append(mapped)
        return result

    async def _contract(self, instrument_id: str) -> Any:
        """Builds and qualifies the SMART stock contract of an instrument.

        Args:
            instrument_id: Joseph instrument id.

        Returns:
            Qualified contract.

        Raises:
            AdapterUnavailableError: When IBKR cannot identify it, or the
                lookup fails.
        """
        cached = self._contracts.get(instrument_id)
        if cached is not None:
            return cached
        ref = equities.parse_instrument_id(instrument_id)
        if ref.market_type not in equities.SECURITY_TYPES:
            raise errors.AdapterUnavailableError(
                f"{instrument_id} is not a stock or ETF", code="UNSUPPORTED"
            )
        meta: market.InstrumentMeta | None
        try:
            meta = await self._market.instrument(instrument_id)
        except errors.ExecutionError:
            meta = None
        primary = primary_exchange(
            None if meta is None else meta.listing_exchange, ref.venue
        )
        if self._factory is None:
            raise AssertionError("connected before contracts are qualified")
        contract = self._factory.stock(ib_symbol(ref.symbol), primary)
        result = await self._qualify(contract)
        if result is None:
            raise errors.AdapterUnavailableError(
                f"IBKR could not identify {instrument_id} on {primary}",
                code="UNSUPPORTED",
            )
        self._contracts[instrument_id] = result
        self._instruments[int(result.conId or 0)] = instrument_id
        return result

    async def _await(
        self,
        trade: Any,
        done: Callable[[Any], bool],
        failed: Callable[[], str | None] = lambda: None,
    ) -> bool:
        """Waits for a trade condition until the acknowledgement timeout.

        Args:
            trade: ``ib_async.Trade``.
            done: Condition on the trade.
            failed: Returns an error text that stops the wait, or ``None``
                to keep waiting.

        Returns:
            True when the condition held; False on timeout.

        Raises:
            ExecutionError: ``CONFLICT`` when ``failed`` reports an error.
        """
        loop = asyncio.get_running_loop()
        deadline = loop.time() + self._config.ack_timeout_s
        while True:
            if done(trade):
                return True
            problem = failed()
            if problem is not None:
                raise errors.ExecutionError("CONFLICT", problem)
            if loop.time() >= deadline:
                return False
            await asyncio.sleep(0.02)

    async def submit_order(
        self, request: trading.VenueOrderRequest
    ) -> trading.VenueSubmitResult:
        """Places an order (idempotent by ``orderRef``).

        Args:
            request: Venue request.

        Returns:
            Result once IBKR acknowledges or rejects it.

        Raises:
            AdapterUnavailableError: Refused before sending (gated, unbound
                account, unreachable gateway, unsupported order or
                instrument).
            AdapterTimeoutError: Sent, but the outcome is unknown; also
                when an existing order with this ``orderRef`` is
                transitional.
        """
        ib, number = await self._session("submit_order", request.account_id)
        cid = request.client_order_id
        now = self._clock.now_ms()
        existing = self._find(ib, cid)
        if existing is not None:
            state = self._state(existing, now)
            if state is None:
                raise errors.AdapterTimeoutError("IBKR order is transitional")
            return trading.VenueSubmitResult(
                state.status is not _State.REJECTED, state
            )
        fields = order_fields(request, number)
        contract = await self._contract(request.instrument_id)
        if self._factory is None:
            raise AssertionError("connected before orders are built")
        order = self._factory.order(fields)
        await self._pacer.acquire()
        try:
            trade = ib.placeOrder(contract, order)
        except Exception as err:
            raise errors.AdapterTimeoutError(
                f"IBKR placeOrder raised {type(err).__name__}"
            ) from err
        self._tracked[cid] = _Tracked(
            request.account_id, trade, request.instrument_id
        )
        acknowledged = await self._await(
            trade, lambda t: str(t.orderStatus.status) != "PendingSubmit"
        )
        state = self._state(trade, self._clock.now_ms())
        if not acknowledged or state is None:
            raise errors.AdapterTimeoutError(
                "IBKR did not acknowledge the order in time"
            )
        self._events.order(request.account_id, state)
        return trading.VenueSubmitResult(
            state.status is not _State.REJECTED, state
        )

    async def cancel_order(
        self, account_id: str, client_order_id: str
    ) -> trading.VenueOrderState:
        """Cancels an order and waits for IBKR's answer.

        Args:
            account_id: Joseph account.
            client_order_id: Client order id.

        Returns:
            State after the cancel (FILLED on a race); the current state
            when the order was already done.

        Raises:
            ExecutionError: ``NOT_FOUND`` or ``CONFLICT`` (IBKR refused).
            AdapterTimeoutError: No answer in time.
        """
        ib, _ = await self._session("cancel_order", account_id)
        trade = self._find(ib, client_order_id)
        if trade is None:
            raise errors.ExecutionError("NOT_FOUND", "unknown IBKR order")
        order_id = int(trade.order.orderId)
        if str(trade.orderStatus.status) not in _DONE:
            self._cancel_requested[client_order_id] = self._clock.now_ms()
            self._cancel_errors.pop(order_id, None)
            await self._pacer.acquire()
            ib.cancelOrder(trade.order)
            settled = await self._await(
                trade,
                lambda t: str(t.orderStatus.status) in _DONE,
                lambda: self._cancel_errors.get(order_id),
            )
            if not settled:
                raise errors.AdapterTimeoutError("IBKR cancel outcome unknown")
        state = self._state(trade, self._clock.now_ms())
        if state is None:
            raise AssertionError("a done IBKR order has a reportable state")
        return state

    async def amend_order(
        self,
        account_id: str,
        client_order_id: str,
        limit_price: decimal.Decimal | None,
        trigger_price: decimal.Decimal | None,
        quantity_base: decimal.Decimal | None,
    ) -> trading.VenueOrderState:
        """Modifies a working order (re-place with the same order id).

        The tracked ``Order`` is changed in place before it is re-placed.

        Args:
            account_id: Joseph account.
            client_order_id: Client order id.
            limit_price: New limit price, or ``None`` to keep it.
            trigger_price: New stop price, or ``None`` to keep it.
            quantity_base: New total quantity in shares, or ``None`` to
                keep it.

        Returns:
            State once IBKR has answered the modification: a status change
            or ``Modified`` entry in the trade log, or an ``openOrder``
            echo carrying the requested values.

        Raises:
            ExecutionError: ``NOT_FOUND`` or ``CONFLICT`` (not working,
                refused by IBKR, or transitional).
            AdapterTimeoutError: IBKR did not answer within the
                acknowledgement timeout (outcome unknown).
        """
        ib, _ = await self._session("amend_order", account_id)
        trade = self._find(ib, client_order_id)
        if trade is None:
            raise errors.ExecutionError("NOT_FOUND", "unknown IBKR order")
        if str(trade.orderStatus.status) not in _WORKING:
            raise errors.ExecutionError("CONFLICT", "IBKR order is not working")
        order = trade.order
        wanted: dict[str, float] = {}
        if limit_price is not None:
            order.lmtPrice = plain(limit_price)
            wanted["lmtPrice"] = float(limit_price)
        if trigger_price is not None:
            order.auxPrice = plain(trigger_price)
            wanted["auxPrice"] = float(trigger_price)
        if quantity_base is not None:
            order.totalQuantity = int(quantity_base)
            wanted["totalQuantity"] = float(int(quantity_base))
        order_id = int(order.orderId)
        self._amend_errors.pop(order_id, None)
        self._amend_echoes.discard(order_id)
        await self._pacer.acquire()
        # ib_async logs "Modify" synchronously in placeOrder, at this index;
        # IBKR's answer is whatever follows it.
        marker = len(list(trade.log))
        self._amending[order_id] = wanted
        try:
            ib.placeOrder(trade.contract, order)
            answered = await self._await(
                trade,
                lambda t: (
                    order_id not in self._amend_errors
                    and (order_id in self._amend_echoes or _answered(t, marker))
                ),
                lambda: self._amend_errors.get(order_id),
            )
        finally:
            self._amending.pop(order_id, None)
            self._amend_echoes.discard(order_id)
        if not answered:
            raise errors.AdapterTimeoutError(
                "IBKR did not answer the modification in time"
            )
        state = self._state(trade, self._clock.now_ms())
        if state is None:
            raise errors.ExecutionError(
                "CONFLICT", "IBKR order is transitional"
            )
        return state

    async def get_order_by_client_id(
        self, account_id: str, client_order_id: str
    ) -> trading.VenueOrderState | None:
        """Finds an order by ``orderRef`` after refreshing from IBKR.

        Absence is reported only for orders young enough to be covered by
        IBKR's open and completed-order lists; otherwise the outcome stays
        unknown (the OMS retries, then flags manual intervention).

        Args:
            account_id: Joseph account.
            client_order_id: Client order id.

        Returns:
            State, or ``None`` when IBKR confirms it never had the order.

        Raises:
            AdapterTimeoutError: When IBKR cannot confirm either way.
        """
        ib, _ = await self._session("get_order_by_client_id", account_id)
        await self._resync(ib)
        trade = self._find(ib, client_order_id)
        now = self._clock.now_ms()
        if trade is None:
            created = base.client_order_ms(client_order_id)
            if created is None or now - created > _COMPLETED_WINDOW_MS:
                raise errors.AdapterTimeoutError(
                    "IBKR cannot confirm the absence of an older order"
                )
            return None
        self._tracked.setdefault(
            client_order_id,
            _Tracked(
                account_id, trade, self._instrument_for(trade.contract) or ""
            ),
        )
        requested = self._cancel_requested.get(client_order_id)
        status = str(trade.orderStatus.status)
        if status in _TRANSITIONAL or (
            requested is not None
            and status in _WORKING
            and now - requested < _CANCEL_GRACE_MS
        ):
            raise errors.AdapterTimeoutError("IBKR cancel still pending")
        state = self._state(trade, now)
        if state is None:
            raise errors.AdapterTimeoutError("IBKR order is transitional")
        return state

    async def stream_account_events(
        self, account_id: str
    ) -> AsyncIterator[trading.VenueEvent]:
        """Streams buffered events of an account.

        Args:
            account_id: Joseph account.

        Yields:
            Events in arrival order.

        Raises:
            AdapterUnavailableError: On the first iteration while gated.
        """
        self._require_open("stream_account_events")
        async for event in self._events.stream(account_id):
            yield event
