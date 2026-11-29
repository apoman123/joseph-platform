# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Candles from the Joseph market engine as NumPy arrays.

A thin client of the engine's public HTTP API (``GET /v1/candles``) for
machine-learning code. It does not import the platform: install it on its
own (``pip install ./joseph-candles``) wherever a model is trained or
served::

    import joseph_candles

    client = joseph_candles.Client("http://127.0.0.1:8000", token="...")
    bars = client.candles("binance:perp:BTCUSDT", "1h", 1000)
    bars.time_ms        # int64, bar open time in UTC epoch milliseconds
    bars.ohlcv          # float64, shape (n, 5): open, high, low, close, volume
    bars.array()        # float64, shape (n, 6): time_ms first, then OHLCV

Bars are oldest first and, by default, only closed (final) bars, so the last
row never changes after it is returned. Counts above the engine's per-request
limit (5,000) are fetched in several requests.
"""

from __future__ import annotations

import dataclasses
import json
import math
import urllib.error
import urllib.parse
import urllib.request
from typing import Any

import numpy as np
import numpy.typing as npt

__all__ = ["COLUMNS", "Candles", "CandlesError", "Client", "candles"]

COLUMNS = ("open", "high", "low", "close", "volume")
"""Columns of ``Candles.ohlcv``; volume is in base units."""

PAGE_LIMIT = 5000
"""Most bars the engine returns per request."""


class CandlesError(RuntimeError):
    """The engine refused the request or could not be reached.

    Attributes:
        status: HTTP status, or None when the engine was unreachable.
        code: Engine error code such as ``VALIDATION_FAILED``, if any.
    """

    def __init__(
        self, message: str, status: int | None = None, code: str | None = None
    ) -> None:
        """Records the failure.

        Args:
            message: What went wrong.
            status: HTTP status, if a response arrived.
            code: Engine error code, if the body had one.
        """
        super().__init__(message)
        self.status = status
        self.code = code


@dataclasses.dataclass(frozen=True)
class Candles:
    """Bars of one instrument and timeframe, oldest first.

    Attributes:
        instrument_id: Canonical instrument id, such as
            ``binance:perp:BTCUSDT``.
        timeframe: Bar resolution, such as ``1h``.
        time_ms: Bar open times, UTC epoch milliseconds (int64, shape (n,)).
        ohlcv: Open, high, low, close and base volume (float64, shape (n, 5)).
        is_final: Whether each bar has closed (bool, shape (n,)).
        source: Data source the engine reported, such as ``binance.rest``.
        gaps: Missing ``(from_ms, to_ms)`` spans the engine reported.
    """

    instrument_id: str
    timeframe: str
    time_ms: npt.NDArray[np.int64]
    ohlcv: npt.NDArray[np.float64]
    is_final: npt.NDArray[np.bool_]
    source: str = ""
    gaps: tuple[tuple[int, int], ...] = ()

    def __len__(self) -> int:
        """Counts the bars.

        Returns:
            Number of bars.
        """
        return int(self.time_ms.shape[0])

    def array(self) -> npt.NDArray[np.float64]:
        """Joins time and OHLCV into one matrix.

        Returns:
            float64 array of shape (n, 6): ``time_ms`` then ``COLUMNS``
            (milliseconds are exact in float64).
        """
        return np.column_stack([self.time_ms.astype(np.float64), self.ohlcv])

    def datetimes(self) -> npt.NDArray[np.datetime64]:
        """Converts the bar open times to NumPy datetimes.

        Returns:
            ``datetime64[ms]`` array in UTC.
        """
        return self.time_ms.astype("datetime64[ms]")

    def column(self, name: str) -> npt.NDArray[np.float64]:
        """Selects one OHLCV column.

        Args:
            name: One of ``COLUMNS``.

        Returns:
            float64 array of shape (n,).

        Raises:
            KeyError: For an unknown column.
        """
        if name not in COLUMNS:
            raise KeyError(f"unknown column {name!r}; use one of {COLUMNS}")
        return self.ohlcv[:, COLUMNS.index(name)]


class Client:
    """Reads candles from one Joseph market engine.

    Attributes:
        base_url: Engine origin, such as ``http://127.0.0.1:8000``.
        timeout_s: Seconds to wait for each request.
    """

    def __init__(
        self,
        base_url: str = "http://127.0.0.1:8000",
        *,
        token: str | None = None,
        timeout_s: float = 30.0,
    ) -> None:
        """Configures the engine connection.

        Args:
            base_url: Engine origin.
            token: Optional bearer token sent as ``Authorization``.
            timeout_s: Seconds to wait for each request.
        """
        self.base_url = base_url.rstrip("/")
        self.timeout_s = timeout_s
        self._token = token

    def candles(
        self,
        instrument_id: str,
        timeframe: str,
        count: int,
        *,
        end_ms: int | None = None,
        include_open: bool = False,
    ) -> Candles:
        """Fetches the latest ``count`` bars (or those before ``end_ms``).

        Args:
            instrument_id: Canonical instrument id, such as
                ``binance:perp:BTCUSDT`` or ``nasdaq:stock:AAPL``.
            timeframe: Bar resolution, such as ``1m``, ``1h`` or ``1d``.
            count: Number of bars, at least 1.
            end_ms: Optional exclusive end, UTC epoch milliseconds: only bars
                opening before it. The latest bars when None.
            include_open: Keep the still-forming last bar (``is_final``
                False). Off by default so rows never change afterwards.

        Returns:
            Up to ``count`` bars, oldest first; fewer when the venue has no
            older history.

        Raises:
            ValueError: If ``count`` is below 1.
            CandlesError: If the engine refuses the request or is unreachable.
        """
        if count < 1:
            raise ValueError("count must be at least 1")
        rows: dict[int, dict[str, Any]] = {}
        gaps: list[tuple[int, int]] = []
        source = ""
        before = end_ms
        while len(rows) < count:
            wanted = min(PAGE_LIMIT, count - len(rows) + 1)
            batch = self._get(instrument_id, timeframe, wanted, before)
            source = source or str(batch.get("source") or "")
            gaps.extend(
                (int(gap["from_ms"]), int(gap["to_ms"]))
                for gap in batch.get("gaps") or []
            )
            page = [
                bar
                for bar in batch.get("candles") or []
                if include_open or bar.get("is_final", True)
            ]
            fresh = [bar for bar in page if int(bar["start_ms"]) not in rows]
            for bar in fresh:
                rows[int(bar["start_ms"])] = bar
            raw = batch.get("candles") or []
            if not fresh or len(raw) < wanted:
                break
            before = min(int(bar["start_ms"]) for bar in raw)
        ordered = [rows[key] for key in sorted(rows)][-count:]
        return _to_candles(instrument_id, timeframe, ordered, source, gaps)

    def _get(
        self,
        instrument_id: str,
        timeframe: str,
        limit: int,
        to_ms: int | None,
    ) -> dict[str, Any]:
        """Requests one page of candles.

        Args:
            instrument_id: Canonical instrument id.
            timeframe: Bar resolution.
            limit: Most bars.
            to_ms: Exclusive end, or None for the latest bars.

        Returns:
            The engine's ``CandleBatch`` JSON.

        Raises:
            CandlesError: If the engine refuses the request or is unreachable.
        """
        query: dict[str, str | int] = {
            "instrument_id": instrument_id,
            "tf": timeframe,
            "limit": limit,
        }
        if to_ms is not None:
            query["to_ms"] = to_ms
        url = f"{self.base_url}/v1/candles?{urllib.parse.urlencode(query)}"
        request = urllib.request.Request(url)
        request.add_header("Accept", "application/json")
        if self._token:
            request.add_header("Authorization", f"Bearer {self._token}")
        try:
            with urllib.request.urlopen(
                request, timeout=self.timeout_s
            ) as response:
                body: dict[str, Any] = json.loads(response.read())
                return body
        except urllib.error.HTTPError as exc:
            detail: dict[str, Any] = {}
            try:
                detail = json.loads(exc.read())
            except ValueError:
                pass
            raise CandlesError(
                str(detail.get("message") or exc.reason),
                status=exc.code,
                code=detail.get("code"),
            ) from None
        except (urllib.error.URLError, TimeoutError) as exc:
            raise CandlesError(
                f"cannot reach the engine at {self.base_url}: {exc}"
            ) from None


def _number(value: str | float | None) -> float:
    """Reads a decimal string (or number) as a float.

    Args:
        value: Engine decimal text, a number, or None.

    Returns:
        The value; NaN when absent.
    """
    if value is None:
        return math.nan
    return float(value)


def _to_candles(
    instrument_id: str,
    timeframe: str,
    rows: list[dict[str, Any]],
    source: str,
    gaps: list[tuple[int, int]],
) -> Candles:
    """Builds arrays from engine candle objects.

    Args:
        instrument_id: Canonical instrument id.
        timeframe: Bar resolution.
        rows: Engine candles, oldest first.
        source: Reported data source.
        gaps: Reported gaps.

    Returns:
        The candles.
    """
    time_ms = np.array([int(row["start_ms"]) for row in rows], dtype=np.int64)
    ohlcv = np.array(
        [
            [
                _number(row["open"]),
                _number(row["high"]),
                _number(row["low"]),
                _number(row["close"]),
                _number(row.get("base_volume")),
            ]
            for row in rows
        ],
        dtype=np.float64,
    ).reshape(len(rows), len(COLUMNS))
    is_final = np.array(
        [bool(row.get("is_final", True)) for row in rows], dtype=np.bool_
    )
    return Candles(
        instrument_id=instrument_id,
        timeframe=timeframe,
        time_ms=time_ms,
        ohlcv=ohlcv,
        is_final=is_final,
        source=source,
        gaps=tuple(sorted(set(gaps))),
    )


def candles(
    instrument_id: str,
    timeframe: str,
    count: int,
    *,
    base_url: str = "http://127.0.0.1:8000",
    token: str | None = None,
    include_open: bool = False,
) -> Candles:
    """Fetches the latest bars with a one-off client.

    Args:
        instrument_id: Canonical instrument id.
        timeframe: Bar resolution.
        count: Number of bars.
        base_url: Engine origin.
        token: Optional bearer token.
        include_open: Keep the still-forming last bar.

    Returns:
        Up to ``count`` bars, oldest first.
    """
    return Client(base_url, token=token).candles(
        instrument_id, timeframe, count, include_open=include_open
    )
