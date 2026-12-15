# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""The shared Shioaji login and the market-data source built on it."""

from __future__ import annotations

import asyncio
import contextlib
import datetime
import functools
import logging
from collections.abc import Callable
from collections.abc import Sequence
from typing import Any

from joseph.domain import clock as clock_lib
from joseph.domain import decimals
from joseph.domain import errors
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.market_data.adapters import http
from joseph.market_data.adapters.sinopac import constants
from joseph.market_data.adapters.sinopac import credentials
from joseph.market_data.adapters.sinopac import feeds
from joseph.market_data.adapters.sinopac import parsing
from joseph.market_data.adapters.sinopac import sdk
from joseph.market_data.adapters.sinopac import times

_LOG = logging.getLogger(__name__)


def _broadcast(feed: feeds.Feed, events: Sequence[feeds.Event]) -> None:
    """Hands events to a feed's listeners.

    Args:
        feed: Feed.
        events: Events.
    """
    for queue in feed.listeners:
        for event in events:
            queue.put_nowait(event)


def _until_text(until_ms: int | None) -> str:
    """Formats when a pause ends.

    Args:
        until_ms: End of the pause.

    Returns:
        `` until YYYY-MM-DD HH:MM Taipei`` or nothing.
    """
    if until_ms is None:
        return ""
    moment = datetime.datetime.fromtimestamp(until_ms / 1000, constants._TPE)
    return " until " + moment.strftime("%Y-%m-%d %H:%M Taipei")


class SinopacSource:
    """One Shioaji login shared by the TWSE and TPEx adapters.

    Attributes:
        config: Settings.
        calls: SDK operations made (for tests and diagnostics).
    """

    def __init__(
        self,
        config: credentials.SinopacConfig,
        clock: clock_lib.Clock,
        *,
        factory: Callable[[], sdk.SjDataFactory] = sdk.ShioajiDataFactory,
        runner: sdk.Runner = sdk._thread_runner,
        limiter: http.RateLimiter | None = None,
    ) -> None:
        """Initializes a source that logs in on first use.

        Args:
            config: Settings (credentials, budgets).
            clock: Time source.
            factory: Creates the SDK factory (imports ``shioaji``).
            runner: Runs blocking SDK calls.
            limiter: Query pacing (defaults below 50 per 10 s).
        """
        self.config = config
        self._clock = clock
        self._factory_fn = factory
        self._factory: sdk.SjDataFactory | None = None
        self._runner = runner
        self._limiter = limiter or http.RateLimiter(
            constants._RATE_PER_S, constants._BURST
        )
        self._api: sdk.SjDataClient | None = None
        self._login_lock = asyncio.Lock()
        self._sdk_lock = asyncio.Lock()
        self._permanent: str | None = None
        if not config.configured:
            self._permanent = (
                "JOSEPH_SINOPAC_API_KEY and JOSEPH_SINOPAC_SECRET_KEY are "
                "not set"
            )
        self._down_until_ms: int | None = None
        self._down_reason: str | None = None
        self._quota_until_ms: int | None = None
        self._quota_reason: str | None = None
        self._budget_day: datetime.date | None = None
        self._spent = {"ticks": 0, "kbars": 0}
        self._feeds: dict[str, feeds.Feed] = {}
        self._contracts: dict[tuple[str, str], Any] = {}
        self._loop: asyncio.AbstractEventLoop | None = None
        self._users = 0
        self.calls: list[str] = []

    # Lifecycle -----------------------------------------------------------

    def acquire(self) -> None:
        """Registers one adapter using the source."""
        self._users += 1

    async def close(self) -> None:
        """Releases one user; logs out after the last."""
        self._users -= 1
        if self._users > 0:
            return
        for feed in list(self._feeds.values()):
            for queue in feed.listeners:
                queue.put_nowait(feeds.Event("down", reason="source closed"))
        self._feeds.clear()
        api, self._api = self._api, None
        if api is not None:
            # Shutting down: a failed logout changes nothing for the caller.
            with contextlib.suppress(Exception):
                await self._run(api.logout)

    @property
    def enabled(self) -> bool:
        """Whether Shioaji can be used at all (False without keys or SDK)."""
        return self._permanent is None

    def check_sdk(self) -> bool:
        """Imports the SDK now, so capabilities are right from the start.

        Returns:
            True when the source is usable (credentials and SDK present).
        """
        if self._permanent is None and self._factory is None:
            try:
                self._factory = self._factory_fn()
            except errors.VenueUnavailableError as err:
                self._permanent = err.message
                _LOG.warning("sinopac market data disabled: %s", err.message)
        return self._permanent is None

    def unavailable(self) -> str | None:
        """Returns why Shioaji cannot be used now.

        Returns:
            Reason, or ``None`` when calls may be made.
        """
        if self._permanent is not None:
            return self._permanent
        now = self._clock.now_ms()
        if self._down_until_ms is not None and now < self._down_until_ms:
            return self._down_reason
        return None

    def history_unavailable(self) -> str | None:
        """Returns why Shioaji history queries cannot be made now.

        A used-up daily data allowance pauses ``ticks`` and ``kbars``
        (they come back empty) but not the subscribed streams.

        Returns:
            Reason, or ``None`` when queries may be made.
        """
        reason = self.unavailable()
        if reason is not None:
            return reason
        now = self._clock.now_ms()
        if self._quota_until_ms is not None and now < self._quota_until_ms:
            return self._quota_reason
        return None

    def status_note(self) -> str:
        """Describes the current state for capability notes.

        Returns:
            One sentence.
        """
        reason = self.unavailable()
        if reason is not None:
            when = (
                ""
                if self._permanent is not None
                else _until_text(self._down_until_ms)
            )
            return (
                f"Shioaji status: unavailable ({reason}){when}; TWSE/TPEx "
                "official data is served instead."
            )
        history = self.history_unavailable()
        if history is not None:
            return (
                f"Shioaji status: streams available, history paused "
                f"({history}){_until_text(self._quota_until_ms)}; official "
                "data serves what the streams do not."
            )
        return (
            "Shioaji status: available (logged in)."
            if self._api is not None
            else "Shioaji status: available (logs in on first use)."
        )

    def _mark_down(self, kind: str, what: str) -> errors.VenueUnavailableError:
        """Records a failure and returns the error to raise.

        Args:
            kind: ``quota``, ``auth`` or ``outage``.
            what: Short description (never secrets).

        Returns:
            Error naming the fallback.
        """
        now = self._clock.now_ms()
        if kind == "quota":
            reason = f"daily data allowance used up ({what})"
            if self._quota_reason != reason or self._quota_until_ms is None:
                _LOG.warning(
                    "sinopac history paused: %s; serving official TWSE/TPEx "
                    "data",
                    reason,
                )
            self._quota_until_ms = times.quota_reset_ms(now)
            self._quota_reason = reason
            return errors.VenueUnavailableError(
                f"sinopac history unavailable: {reason}"
            )
        if kind == "auth":
            until = now + constants._LOGIN_RETRY_MS
            reason = f"login failed ({what})"
        else:
            until = now + constants._OUTAGE_RETRY_MS
            reason = f"outage ({what})"
        if self._down_reason != reason or self._down_until_ms is None:
            _LOG.warning(
                "sinopac market data unavailable: %s; serving official "
                "TWSE/TPEx data",
                reason,
            )
        self._down_until_ms = until
        self._down_reason = reason
        for feed in self._feeds.values():
            for queue in feed.listeners:
                queue.put_nowait(feeds.Event("down", reason=reason))
        return errors.VenueUnavailableError(f"sinopac unavailable: {reason}")

    def _require(self) -> None:
        """Refuses calls while Shioaji is unavailable.

        Raises:
            errors.VenueUnavailableError: When unavailable.
        """
        reason = self.unavailable()
        if reason is not None:
            raise errors.VenueUnavailableError(f"sinopac unavailable: {reason}")

    async def _run(self, fn: Callable[[], Any]) -> Any:
        """Runs one blocking SDK call at a time.

        Args:
            fn: Blocking zero-argument SDK call.

        Returns:
            Its result.
        """
        async with self._sdk_lock:
            return await self._runner(fn)

    async def _client(self) -> sdk.SjDataClient:
        """Logs in once.

        Returns:
            Logged-in client.

        Raises:
            errors.VenueUnavailableError: When Shioaji is unavailable, the
                SDK is missing or the login fails.
        """
        self._require()
        async with self._login_lock:
            if self._api is not None:
                return self._api
            self._require()
            if self._factory is None:
                try:
                    self._factory = self._factory_fn()
                except errors.VenueUnavailableError as err:
                    self._permanent = err.message
                    _LOG.warning(
                        "sinopac market data disabled: %s", err.message
                    )
                    raise
            api = self._factory.client()
            self._loop = asyncio.get_running_loop()
            api.set_on_tick_stk_v1_callback(self._on_tick)
            api.set_on_bidask_stk_v1_callback(self._on_bidask)
            api.set_event_callback(self._on_event)
            config = self.config
            if config.api_key is None or config.secret_key is None:
                raise AssertionError("_require() refuses a source without keys")
            key, secret = config.api_key, config.secret_key
            self.calls.append("login")
            try:
                await self._run(
                    lambda: api.login(
                        api_key=key, secret_key=secret, subscribe_trade=False
                    )
                )
            except Exception as err:
                kind = sdk.error_kind(err)
                # An unclassified login failure counts as an auth failure,
                # which waits the longer login retry before trying again.
                raise self._mark_down(
                    "auth" if kind == "outage" else kind, type(err).__name__
                ) from err
            self._api = api
            self._down_until_ms = self._down_reason = None
            return api

    def _budget(self, kind: str) -> None:
        """Spends one trading-hours query of a kind.

        Args:
            kind: ``ticks`` or ``kbars``.

        Raises:
            errors.RateLimitedError: When today's budget is spent.
        """
        now = self._clock.now_ms()
        if not times.in_trading_hours(now):
            return
        day = times.taipei_day(now)
        if self._budget_day != day:
            self._budget_day = day
            self._spent = {"ticks": 0, "kbars": 0}
        limit = (
            self.config.intraday_ticks_calls
            if kind == "ticks"
            else self.config.intraday_kbars_calls
        )
        if self._spent[kind] >= limit:
            raise errors.RateLimitedError(
                f"sinopac {kind} budget for trading hours is spent "
                f"({limit} queries today)"
            )
        self._spent[kind] += 1

    def budget_left(self, kind: str) -> int:
        """Returns the trading-hours queries of a kind left today.

        Args:
            kind: ``ticks`` or ``kbars``.

        Returns:
            Queries left; the whole configured budget outside trading hours
            and before today's first query.
        """
        now = self._clock.now_ms()
        limit = (
            self.config.intraday_ticks_calls
            if kind == "ticks"
            else self.config.intraday_kbars_calls
        )
        if not times.in_trading_hours(now):
            return limit
        if self._budget_day != times.taipei_day(now):
            return limit
        return max(0, limit - self._spent[kind])

    async def _contract(
        self, api: sdk.SjDataClient, code: str, exchange: str
    ) -> Any:
        """Looks up a stock contract.

        Args:
            api: Client.
            code: Security code.
            exchange: ``TSE`` or ``OTC``.

        Returns:
            Contract.

        Raises:
            errors.MissingDataError: When Shioaji has no such contract.
        """
        key = (exchange, code)
        found = self._contracts.get(key)
        if found is not None:
            return found
        try:
            found = await self._run(
                lambda: getattr(api.contracts.stocks, exchange)[code]
            )
        except (KeyError, AttributeError, IndexError) as err:
            raise errors.MissingDataError(
                f"Shioaji has no {exchange} contract {code}"
            ) from err
        if found is None:
            raise errors.MissingDataError(
                f"Shioaji has no {exchange} contract {code}"
            )
        self._contracts[key] = found
        return found

    def _require_history(self) -> None:
        """Refuses history queries while they are paused.

        Raises:
            errors.VenueUnavailableError: When paused or unavailable.
        """
        reason = self.history_unavailable()
        if reason is not None:
            raise errors.VenueUnavailableError(
                f"sinopac history unavailable: {reason}"
            )

    async def _query(
        self, kind: str, code: str, exchange: str, call: Callable[[Any], Any]
    ) -> Any:
        """Makes one budgeted, paced market-data query.

        Args:
            kind: ``ticks`` or ``kbars``.
            code: Security code.
            exchange: ``TSE`` or ``OTC``.
            call: ``call(contract)`` on the client.

        Returns:
            SDK result.

        Raises:
            errors.VenueUnavailableError: When history is paused or Shioaji
                is unavailable, on SDK failures (the source is marked down)
                and, as ``errors.RateLimitedError``, for a spent budget.
            errors.MissingDataError: When Shioaji has no such contract.
        """
        self._require_history()
        api = await self._client()
        contract = await self._contract(api, code, exchange)
        self._budget(kind)
        await self._limiter.acquire()
        self.calls.append(f"{kind} {exchange} {code}")
        try:
            return await self._run(lambda: call(contract))
        except Exception as err:
            raise self._mark_down(
                sdk.error_kind(err), f"{kind}: {type(err).__name__}"
            ) from err

    async def _check_allowance(self, what: str) -> None:
        """Distinguishes an empty answer from a used-up data allowance.

        Args:
            what: Query that came back empty.

        Raises:
            errors.VenueUnavailableError: When no bytes are left today.
        """
        api = await self._client()
        try:
            usage = await self._run(api.usage)
        except Exception as err:
            raise self._mark_down(
                sdk.error_kind(err), f"usage: {type(err).__name__}"
            ) from err
        remaining = getattr(usage, "remaining_bytes", None)
        if remaining is not None and int(remaining) <= 0:
            raise self._mark_down("quota", f"{what} came back empty")

    async def kbars(
        self,
        code: str,
        exchange: str,
        first: datetime.date,
        last: datetime.date,
    ) -> Any:
        """Reads one-minute kbars of up to 30 days.

        Args:
            code: Security code.
            exchange: ``TSE`` or ``OTC``.
            first: First date.
            last: Last date (at most 29 days after ``first``).

        Returns:
            ``KBars`` columns.

        Raises:
            ValueError: For a range longer than 30 days.
            errors.VenueUnavailableError: As for ``_query``, or when the
                answer is empty because the data allowance is used up.
            errors.MissingDataError: When Shioaji has no such contract.
        """
        if (last - first).days >= constants.KBARS_MAX_DAYS:
            raise ValueError("Shioaji kbars span at most 30 days")
        start, end = first.isoformat(), last.isoformat()
        rows = await self._query(
            "kbars",
            code,
            exchange,
            lambda contract: self._kbars_call(contract, start, end),
        )
        if not parsing._column(rows, "ts"):
            await self._check_allowance("kbars")
        return rows

    def _kbars_call(self, contract: Any, start: str, end: str) -> Any:
        """Calls ``api.kbars`` (worker thread).

        Args:
            contract: Contract.
            start: First date.
            end: Last date.

        Returns:
            ``KBars``.
        """
        if self._api is None:
            raise AssertionError("_query() logs in before calling kbars")
        return self._api.kbars(contract=contract, start=start, end=end)

    async def ticks(self, code: str, exchange: str, day: datetime.date) -> Any:
        """Reads one day's ticks (``AllDay``).

        Args:
            code: Security code.
            exchange: ``TSE`` or ``OTC``.
            day: Trading date.

        Returns:
            ``Ticks`` columns.

        Raises:
            errors.VenueUnavailableError: As for ``_query``, or when the
                answer is empty because the data allowance is used up.
            errors.MissingDataError: When Shioaji has no such contract.
        """
        text = day.isoformat()
        rows = await self._query(
            "ticks",
            code,
            exchange,
            lambda contract: self._ticks_call(contract, text),
        )
        if not parsing._column(rows, "ts"):
            await self._check_allowance("ticks")
        return rows

    def _ticks_call(self, contract: Any, day: str) -> Any:
        """Calls ``api.ticks`` (worker thread).

        Args:
            contract: Contract.
            day: Date.

        Returns:
            ``Ticks``.
        """
        if self._api is None:
            raise AssertionError("_query() logs in before calling ticks")
        return self._api.ticks(contract=contract, date=day)

    # Streams -------------------------------------------------------------

    def feed(self, code: str) -> feeds.Feed | None:
        """Returns the live feed of a code, if streamed.

        Args:
            code: Security code.

        Returns:
            Feed or ``None``.
        """
        return self._feeds.get(code)

    async def watch(
        self, code: str, exchange: str, instrument_id: instruments.InstrumentId
    ) -> feeds.Feed:
        """Streams a code's ticks and bid/ask (subscribing on first use).

        Before a new subscription, idle feeds (no listener, unused for
        ``WATCH_TTL_MS``) are dropped, and so is the least recently used idle
        feed when the symbol budget is still full.

        Args:
            code: Security code.
            exchange: ``TSE`` or ``OTC``.
            instrument_id: Instrument.

        Returns:
            Feed.

        Raises:
            errors.VenueUnavailableError: When Shioaji is unavailable, the
                subscription fails or every streamed code is in use.
            errors.MissingDataError: When Shioaji has no such contract.
        """
        now = self._clock.now_ms()
        found = self._feeds.get(code)
        if found is not None:
            self._require()
            found.used_ms = now
            return found
        api = await self._client()
        await self._expire(api, now)
        if len(self._feeds) >= self.config.max_symbols:
            raise errors.VenueUnavailableError(
                f"sinopac streams {self.config.max_symbols} codes already "
                "(JOSEPH_SINOPAC_MAX_SYMBOLS)"
            )
        contract = await self._contract(api, code, exchange)
        self.calls.append(f"subscribe {exchange} {code}")
        try:
            await self._run(
                lambda: self._quote_streams(api, contract, subscribe=True)
            )
        except Exception as err:
            raise self._mark_down(
                sdk.error_kind(err), f"subscribe: {type(err).__name__}"
            ) from err
        feed = feeds.Feed(code, exchange, instrument_id)
        feed.used_ms = now
        self._feeds[code] = feed
        return feed

    async def _expire(self, api: sdk.SjDataClient, now_ms: int) -> None:
        """Unsubscribes idle feeds (and the LRU one when full).

        Args:
            api: Client.
            now_ms: Current time.
        """
        idle = sorted(
            (feed for feed in self._feeds.values() if not feed.listeners),
            key=lambda feed: feed.used_ms,
        )
        drop = [
            feed
            for feed in idle
            if now_ms - feed.used_ms > constants.WATCH_TTL_MS
        ]
        if len(self._feeds) - len(drop) >= self.config.max_symbols:
            rest = [feed for feed in idle if feed not in drop]
            drop.extend(rest[:1])
        for feed in drop:
            del self._feeds[feed.code]
            contract = self._contracts.get((feed.exchange, feed.code))
            self.calls.append(f"unsubscribe {feed.exchange} {feed.code}")
            # The feed is gone either way; a failed unsubscribe only leaves
            # a stream the callbacks ignore.
            with contextlib.suppress(Exception):
                await self._run(
                    functools.partial(
                        self._quote_streams, api, contract, subscribe=False
                    )
                )

    def _quote_streams(
        self, api: sdk.SjDataClient, contract: Any, *, subscribe: bool
    ) -> None:
        """Subscribes or drops a contract's tick and bid/ask (worker thread).

        Args:
            api: Client.
            contract: Contract.
            subscribe: True to subscribe, False to unsubscribe.
        """
        if self._factory is None:
            raise AssertionError("_client() creates the factory first")
        version = self._factory.quote_version()
        method = api.subscribe if subscribe else api.unsubscribe
        for quote_type in ("tick", "bid_ask"):
            method(
                contract,
                quote_type=quote_type,
                intraday_odd=False,
                version=version,
            )

    def listen(self, feed: feeds.Feed) -> asyncio.Queue[feeds.Event]:
        """Registers a stream reading a feed.

        Args:
            feed: Feed.

        Returns:
            Queue receiving the feed's events.
        """
        queue: asyncio.Queue[feeds.Event] = asyncio.Queue()
        feed.listeners.append(queue)
        return queue

    def unlisten(
        self, feed: feeds.Feed, queue: asyncio.Queue[feeds.Event]
    ) -> None:
        """Unregisters a stream.

        Args:
            feed: Feed.
            queue: Its queue.
        """
        with contextlib.suppress(ValueError):
            feed.listeners.remove(queue)
        feed.used_ms = self._clock.now_ms()

    def _hop(self, fn: Callable[..., None], *args: Any) -> None:
        """Schedules a callback's work on the event loop thread.

        The work is dropped when there is no open loop (before the login or
        after shutdown).

        Args:
            fn: Loop-side handler.
            *args: Its arguments.
        """
        loop = self._loop
        if loop is None or loop.is_closed():
            return
        loop.call_soon_threadsafe(fn, *args)

    def _on_tick(self, *args: Any) -> None:
        """Receives ``TickSTKv1`` on an SDK thread.

        Args:
            *args: ``(tick)`` or ``(exchange, tick)``.
        """
        if args:
            self._hop(self.deliver_tick, args[-1])

    def _on_bidask(self, *args: Any) -> None:
        """Receives ``BidAskSTKv1`` on an SDK thread.

        Args:
            *args: ``(bidask)`` or ``(exchange, bidask)``.
        """
        if args:
            self._hop(self.deliver_bidask, args[-1])

    def _on_event(
        self, resp_code: int, event_code: int, info: str, event: str
    ) -> None:
        """Receives session events on an SDK thread.

        Args:
            resp_code: Response code.
            event_code: Event code (0 up, 1 down, 2 connect failed, 12
                reconnecting, 13 reconnected).
            info: Text.
            event: Event name.
        """
        del resp_code, event
        self._hop(self.deliver_event, int(event_code), str(info))

    def deliver_tick(self, tick: Any) -> None:
        """Applies a tick on the loop thread.

        Args:
            tick: ``TickSTKv1``.
        """
        feed = self._feeds.get(str(getattr(tick, "code", "")))
        if feed is not None:
            _broadcast(feed, feed.apply_tick(tick, self._clock.now_ms()))

    def deliver_bidask(self, bidask: Any) -> None:
        """Applies a bid/ask update on the loop thread.

        Args:
            bidask: ``BidAskSTKv1``.
        """
        feed = self._feeds.get(str(getattr(bidask, "code", "")))
        if feed is not None:
            _broadcast(feed, feed.apply_book(bidask, self._clock.now_ms()))

    def deliver_event(self, event_code: int, info: str) -> None:
        """Applies a session event on the loop thread.

        Args:
            event_code: Event code.
            info: Text.
        """
        if event_code in constants._DOWN_EVENTS:
            for feed in self._feeds.values():
                feed.suspect = True
            self._mark_down("outage", f"session event {event_code}")
        elif event_code == constants._RECONNECTING:
            for feed in self._feeds.values():
                feed.suspect = True
        elif (
            event_code in constants._UP_EVENTS
            and self._down_reason is not None
            and self._down_reason.startswith("outage (session event")
        ):
            self._down_until_ms = self._down_reason = None
        _LOG.info("shioaji session event %s: %s", event_code, info)

    def live_snapshot(self, feed: feeds.Feed) -> market.MarketSnapshot | None:
        """Builds a snapshot from a feed's latest tick and book.

        Args:
            feed: Feed.

        Returns:
            Snapshot, or ``None`` before today's first tick.
        """
        quote = feed.quote
        if quote is None:
            return None
        book = feed.book
        # ``price_chg`` is the change from the reference price.
        previous = None if quote.change is None else quote.close - quote.change
        change = (
            None
            if previous is None or previous <= 0 or quote.change is None
            else quote.change / previous * decimals.HUNDRED
        )
        return market.MarketSnapshot(
            instrument_id=feed.instrument_id,
            feed_state=quality.FeedState.LIVE,
            source=constants.BOOK_SOURCE,
            as_of_ms=max(
                quote.ts_ms, book.snapshot_ts_ms if book is not None else 0
            ),
            last=quote.close,
            best_bid=None if book is None else book.best_bid,
            best_ask=None if book is None else book.best_ask,
            volume_24h_base=quote.total_volume,
            change_24h_pct=change,
        )
