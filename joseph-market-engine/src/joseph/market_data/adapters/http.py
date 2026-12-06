# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared HTTP plumbing for venue adapters.

Maps transport failures to domain errors (timeouts and 5xx become
``VenueUnavailableError``; 429/418 become ``RateLimitedError``; other 4xx
become the non-retryable ``HttpStatusError``) and applies a per-venue
token-bucket rate limit plus a concurrency cap so screening scans stay
within public API budgets.
"""

from __future__ import annotations

import asyncio
import contextlib
import contextvars
import time
from collections.abc import Awaitable
from collections.abc import Callable
from collections.abc import Iterator
from typing import Any

import httpx

from joseph.domain import errors
from joseph.domain import instruments

USER_AGENT = "joseph-market-engine/0.5"
_BACKGROUND: contextvars.ContextVar[bool] = contextvars.ContextVar(
    "joseph_http_background", default=False
)
"""Whether venue requests of the current context are background work."""


@contextlib.contextmanager
def background() -> Iterator[None]:
    """Marks the venue requests made in this context as background work.

    A background request takes a rate-limit token only while no foreground
    request (a chart's own history) is waiting for one, so study and scan
    loads never delay the candles a user is waiting for. Tasks created in
    the context inherit the mark.

    Yields:
        Nothing; the mark is removed on exit.
    """
    token = _BACKGROUND.set(True)
    try:
        yield
    finally:
        _BACKGROUND.reset(token)


class HttpStatusError(errors.VenueUnavailableError):
    """A venue rejected a request with a 4xx status (not rate limiting).

    Attributes:
        status_code: HTTP status of the response.
        response_text: Body of the response, when known.
    """

    def __init__(
        self,
        message: str,
        status_code: int,
        response_text: str | None = None,
    ) -> None:
        """Initializes the error (never retryable).

        Args:
            message: Explanation.
            status_code: HTTP status.
            response_text: Body of the response, when known.
        """
        super().__init__(message, retryable=False)
        self.status_code = status_code
        self.response_text = response_text


class RateLimiter:
    """Async token bucket.

    Attributes:
        rate_per_s: Sustained requests per second.
        burst: Maximum bucket size, in requests.
    """

    def __init__(
        self,
        rate_per_s: float,
        burst: int,
        *,
        monotonic: Callable[[], float] = time.monotonic,
        sleep: Callable[[float], Awaitable[None]] = asyncio.sleep,
    ) -> None:
        """Initializes the bucket full.

        Args:
            rate_per_s: Sustained rate.
            burst: Bucket capacity.
            monotonic: Clock in seconds (injectable for tests).
            sleep: Sleep function awaited while the bucket refills
                (injectable for tests).
        """
        self.rate_per_s = rate_per_s
        self.burst = burst
        self._monotonic = monotonic
        self._sleep = sleep
        self._tokens = float(burst)
        self._updated = monotonic()
        self._foreground = 0
        self._calm = asyncio.Event()
        self._calm.set()

    async def acquire(self) -> None:
        """Waits until a token is available and consumes it.

        The token is reserved at once (the bucket may go negative, which
        queues later callers behind it in arrival order) and the wait for it
        happens without holding any lock, so concurrent callers sleep in
        parallel instead of one after another, and the sustained rate and
        burst are those of a plain token bucket. A caller cancelled while
        waiting returns its reservation. Inside ``background()`` a caller
        first waits until no foreground caller is waiting.
        """
        if _BACKGROUND.get():
            while self._foreground:
                await self._calm.wait()
            await self._reserve()
            return
        self._foreground += 1
        self._calm.clear()
        try:
            await self._reserve()
        finally:
            self._foreground -= 1
            if not self._foreground:
                self._calm.set()

    async def _reserve(self) -> None:
        """Reserves a token and waits until it is due.

        Raises:
            asyncio.CancelledError: If cancelled while waiting; the
                reserved token is returned to the bucket first.
        """
        now = self._monotonic()
        self._tokens = min(
            self.burst,
            self._tokens + (now - self._updated) * self.rate_per_s,
        )
        self._updated = now
        self._tokens -= 1
        if self._tokens >= 0:
            return
        try:
            await self._sleep(-self._tokens / self.rate_per_s)
        except asyncio.CancelledError:
            self._tokens += 1
            raise


class VenueHttp:
    """JSON HTTP client bound to one venue.

    Attributes:
        venue: Venue the client serves.
        name: Source name used in error messages.
        base_url: Base URL without a trailing slash.
    """

    def __init__(
        self,
        venue: instruments.Venue,
        base_url: str,
        *,
        client: httpx.AsyncClient | None = None,
        timeout_s: float = 10.0,
        rate_per_s: float = 10.0,
        burst: int = 10,
        max_concurrency: int = 5,
        name: str | None = None,
        limiter: RateLimiter | None = None,
    ) -> None:
        """Initializes the client.

        Args:
            venue: Venue for error messages.
            base_url: Base URL without trailing slash.
            client: Optional injected client (tests use respx); it keeps its
                own timeout and headers, and ``close`` leaves it open.
            timeout_s: Request timeout in seconds of the client created
                here (unused with ``client``).
            rate_per_s: Token-bucket rate in requests per second.
            burst: Token-bucket capacity in requests.
            max_concurrency: Concurrent request cap.
            name: Source name for error messages (defaults to the venue;
                e.g. ``alpaca`` serves two venues).
            limiter: Shared token bucket (a data source whose budget spans
                several clients); ``rate_per_s``/``burst`` are then unused.
        """
        self.venue = venue
        self.name = name or venue.value
        self.base_url = base_url.rstrip("/")
        self._owns_client = client is None
        self._client = client or httpx.AsyncClient(
            timeout=timeout_s, headers={"User-Agent": USER_AGENT}
        )
        self._limiter = limiter or RateLimiter(rate_per_s, burst)
        self._semaphore = asyncio.Semaphore(max_concurrency)

    async def get(
        self,
        path: str,
        params: dict[str, Any] | None = None,
        *,
        headers: dict[str, str] | None = None,
    ) -> Any:
        """Performs a GET and parses JSON.

        Args:
            path: Path appended to the base URL.
            params: Query parameters.
            headers: Extra request headers (e.g. API keys; never logged).

        Returns:
            Parsed JSON body.

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors,
                4xx/5xx responses (``HttpStatusError`` for 4xx) or invalid
                JSON.
        """
        response = await self._request(
            "GET", path, params=params, headers=headers
        )
        return self._json(response, path)

    async def get_text(
        self,
        path: str,
        params: dict[str, Any] | None = None,
        *,
        headers: dict[str, str] | None = None,
    ) -> str:
        """Performs a GET and returns the body as text (CSV, pipe files).

        Args:
            path: Path appended to the base URL.
            params: Query parameters.
            headers: Extra request headers.

        Returns:
            Decoded body.

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors or
                4xx/5xx responses (``HttpStatusError`` for 4xx).
        """
        response = await self._request(
            "GET", path, params=params, headers=headers
        )
        return response.text

    async def get_reply(
        self, path: str, params: dict[str, Any] | None = None
    ) -> tuple[int, str]:
        """Performs a GET and returns the status and body, 4xx included.

        Order-book parsers read venue error codes from 4xx bodies, as the
        Rust adapters do.

        Args:
            path: Path appended to the base URL.
            params: Query parameters.

        Returns:
            ``(status, body text)`` of a response below HTTP 500.

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors and
                5xx responses.
        """
        try:
            response = await self._request("GET", path, params=params)
        except HttpStatusError as err:
            if err.response_text is None:
                raise
            return err.status_code, err.response_text
        return response.status_code, response.text

    async def post_reply(
        self, path: str, body: dict[str, Any]
    ) -> tuple[int, str]:
        """Performs a JSON POST and returns the status and body, 4xx included.

        Args:
            path: Path appended to the base URL.
            body: JSON body.

        Returns:
            ``(status, body text)`` of a response below HTTP 500.

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors and
                5xx responses.
        """
        try:
            response = await self._request("POST", path, json_body=body)
        except HttpStatusError as err:
            if err.response_text is None:
                raise
            return err.status_code, err.response_text
        return response.status_code, response.text

    async def post(self, path: str, body: dict[str, Any]) -> Any:
        """Performs a JSON POST and parses JSON.

        Args:
            path: Path appended to the base URL.
            body: JSON body.

        Returns:
            Parsed JSON body.

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors,
                4xx/5xx responses (``HttpStatusError`` for 4xx) or invalid
                JSON.
        """
        response = await self._request("POST", path, json_body=body)
        return self._json(response, path)

    def _json(self, response: httpx.Response, path: str) -> Any:
        """Parses a JSON body.

        Args:
            response: Successful response.
            path: Request path for the error message.

        Returns:
            Parsed JSON body.

        Raises:
            errors.VenueUnavailableError: On invalid JSON.
        """
        try:
            return response.json()
        except ValueError as err:
            raise errors.VenueUnavailableError(
                f"{self.name} returned invalid JSON on {path}"
            ) from err

    async def _request(
        self,
        method: str,
        path: str,
        *,
        params: dict[str, Any] | None = None,
        json_body: dict[str, Any] | None = None,
        headers: dict[str, str] | None = None,
    ) -> httpx.Response:
        """Sends a request with rate limiting and error mapping.

        Args:
            method: HTTP method.
            path: Path appended to the base URL.
            params: Query parameters.
            json_body: JSON body.
            headers: Extra request headers.

        Returns:
            The response, when its status is below 400 (redirects are not
            followed).

        Raises:
            errors.RateLimitedError: On HTTP 418/429.
            errors.VenueUnavailableError: On timeouts, transport errors and
                5xx responses.
            HttpStatusError: On any other 4xx response.
        """
        await self._limiter.acquire()
        name = self.name
        try:
            async with self._semaphore:
                response = await self._client.request(
                    method,
                    f"{self.base_url}{path}",
                    params=params,
                    json=json_body,
                    headers=headers,
                )
        except httpx.TimeoutException as err:
            raise errors.VenueUnavailableError(
                f"{name} timed out on {path}"
            ) from err
        except httpx.HTTPError as err:
            raise errors.VenueUnavailableError(
                f"{name} unreachable: {type(err).__name__}"
            ) from err
        # Binance answers 418 once an IP is banned for ignoring its 429s.
        if response.status_code in (418, 429):
            raise errors.RateLimitedError(f"{name} rate limited {path}")
        if response.status_code >= 500:
            raise errors.VenueUnavailableError(
                f"{name} returned HTTP {response.status_code} on {path}"
            )
        if response.status_code >= 400:
            raise HttpStatusError(
                f"{name} rejected {path} with HTTP {response.status_code}",
                response.status_code,
                response.text,
            )
        return response

    async def close(self) -> None:
        """Closes the underlying client if owned."""
        if self._owns_client:
            await self._client.aclose()
