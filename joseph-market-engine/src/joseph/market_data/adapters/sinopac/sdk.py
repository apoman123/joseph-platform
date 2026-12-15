# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The Shioaji SDK surface: protocols, client factory and call runner."""

from __future__ import annotations

import asyncio
import importlib
from collections.abc import Awaitable
from collections.abc import Callable
from typing import Any
from typing import Protocol
from typing import TypeAlias

from joseph.domain import errors

Runner: TypeAlias = Callable[[Callable[[], Any]], Awaitable[Any]]
"""Runs one blocking SDK call (default: a worker thread)."""


async def _thread_runner(fn: Callable[[], Any]) -> Any:
    """Runs a blocking SDK call in a worker thread.

    Args:
        fn: Blocking zero-argument SDK call.

    Returns:
        Its result.
    """
    return await asyncio.to_thread(fn)


class SjDataClient(Protocol):
    """The ``sj.Shioaji`` surface used for market data."""

    def login(
        self, api_key: str, secret_key: str, subscribe_trade: bool = True
    ) -> list[Any]:
        """Logs in.

        Args:
            api_key: API key.
            secret_key: Secret key.
            subscribe_trade: Whether to subscribe order/deal callbacks.

        Returns:
            Accounts.
        """
        ...

    def logout(self) -> object:
        """Logs out.

        Returns:
            SDK result.
        """
        ...

    def usage(self) -> Any:
        """Returns ``UsageOut`` (bytes used and left today)."""
        ...

    @property
    def contracts(self) -> Any:
        """The contract tree (``contracts.stocks.TSE[code]``)."""
        ...

    def ticks(self, contract: Any, date: str) -> Any:
        """Reads a day's ticks (``AllDay``).

        Args:
            contract: Contract.
            date: ``YYYY-MM-DD``.

        Returns:
            ``Ticks`` columns.
        """
        ...

    def kbars(self, contract: Any, start: str, end: str) -> Any:
        """Reads one-minute kbars of a date range.

        Args:
            contract: Contract.
            start: First date ``YYYY-MM-DD``.
            end: Last date ``YYYY-MM-DD``.

        Returns:
            ``KBars`` columns.
        """
        ...

    def subscribe(
        self,
        contract: Any,
        quote_type: str,
        intraday_odd: bool = False,
        version: Any = None,
    ) -> None:
        """Subscribes a quote stream.

        Args:
            contract: Contract.
            quote_type: ``tick`` or ``bid_ask``.
            intraday_odd: Odd-lot stream instead of board lots.
            version: ``sj.QuoteVersion.v1``.
        """
        ...

    def unsubscribe(
        self,
        contract: Any,
        quote_type: str,
        intraday_odd: bool = False,
        version: Any = None,
    ) -> None:
        """Unsubscribes a quote stream.

        Args:
            contract: Contract.
            quote_type: ``tick`` or ``bid_ask``.
            intraday_odd: Odd-lot stream instead of board lots.
            version: ``sj.QuoteVersion.v1``.
        """
        ...

    def set_on_tick_stk_v1_callback(
        self, callback: Callable[..., None]
    ) -> None:
        """Sets the stock tick callback.

        Args:
            callback: Receives the tick as its last argument.
        """
        ...

    def set_on_bidask_stk_v1_callback(
        self, callback: Callable[..., None]
    ) -> None:
        """Sets the stock bid/ask callback.

        Args:
            callback: Receives the bid/ask as its last argument.
        """
        ...

    def set_event_callback(
        self, callback: Callable[[int, int, str, str], None]
    ) -> None:
        """Sets the session event callback.

        Args:
            callback: ``cb(resp_code, event_code, info, event)``.
        """
        ...


class SjDataFactory(Protocol):
    """Creates Shioaji clients (fakes implement it in tests)."""

    def client(self) -> SjDataClient:
        """Creates a production ``sj.Shioaji`` client.

        Returns:
            Client.
        """
        ...

    def quote_version(self) -> Any:
        """Returns ``sj.QuoteVersion.v1``."""
        ...


class ShioajiDataFactory:
    """``SjDataFactory`` backed by the real ``shioaji`` package."""

    def __init__(self) -> None:
        """Imports ``shioaji``.

        Raises:
            errors.VenueUnavailableError: When the ``sinopac`` extra is not
                installed.
        """
        try:
            self._sj: Any = importlib.import_module("shioaji")
        except ImportError as err:
            raise errors.VenueUnavailableError(
                "shioaji is not installed (build with the 'sinopac' extra)"
            ) from err

    def client(self) -> SjDataClient:
        """Creates ``sj.Shioaji(simulation=False)``.

        Returns:
            Client.
        """
        client: SjDataClient = self._sj.Shioaji(simulation=False)
        return client

    def quote_version(self) -> Any:
        """Returns ``sj.QuoteVersion.v1``."""
        return self._sj.QuoteVersion.v1


def error_kind(err: BaseException) -> str:
    """Classifies a Shioaji failure by its exception class names.

    Args:
        err: Exception raised by the SDK (or a fake).

    Returns:
        ``quota`` (daily data allowance used up), ``auth`` (login or
        permission) or ``outage`` (anything else).
    """
    names = {cls.__name__ for cls in type(err).__mro__}
    if "MarketDataQueryUsageLimitError" in names:
        return "quota"
    if names & {
        "AuthError",
        "TokenError",
        "AccountNotSignError",
        "ShioajiPermissionError",
    }:
        return "auth"
    return "outage"
