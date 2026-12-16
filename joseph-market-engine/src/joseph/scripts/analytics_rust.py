# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT
"""Rust-backed metrics provider (Phase Q6 wiring).

Computes the analytics contract with the native ``joseph_backtest_analytics``
extension (``crates/backtest-analytics-py``): the run's equity curve becomes
simple returns, the Rust crate — golden-parity validated at 1e-8 against the
recorded reference fixtures — computes every metric and chart series, and
this module validates the reply against the frozen Python contract models.

The extension is optional at runtime: :func:`default_provider` degrades to
``None`` (analytics omitted from responses, the pre-Q6 behavior) when the
wheel is not installed, so bare test environments and source checkouts keep
working without a Rust toolchain.
"""

from __future__ import annotations

import calendar
import datetime
import json
import logging
from collections.abc import Callable
from typing import Any

from joseph.scripts.analytics import SECONDS_PER_YEAR
from joseph.scripts.analytics import AnalyticsInput
from joseph.scripts.analytics import AnalyticsMeta
from joseph.scripts.analytics import MetricsBundle
from joseph.scripts.analytics import MetricsProvider
from joseph.scripts.analytics import Point

LOGGER = logging.getLogger(__name__)

_TIMESTAMP_FORMAT = "%Y-%m-%d %H:%M:%S"
"""The crate's timestamp grammar accepts ``YYYY-MM-DD[ |T]HH:MM:SS``."""

_DEFAULT_BAR_SECONDS = 24 * 60 * 60
"""Fallback bar length when a request carries none and none is derivable."""


class RustMetricsProvider:
    """Metrics provider backed by the native Rust crate.

    The binding is a thin JSON-text seam: this module converts the run's
    equity curve into the simple-returns request the crate expects, calls
    ``metrics_bundle``, and validates the contract reply. ``meta`` is owned
    by Python (the request's headline fields), mirroring the fixture
    provider's override pattern.
    """

    def __init__(
        self, metrics_bundle: Callable[[str], str] | None = None
    ) -> None:
        """Binds the extension function.

        Args:
            metrics_bundle: The binding's ``metrics_bundle`` callable; the
                real ``joseph_backtest_analytics`` extension when omitted.
                Tests inject a fake to exercise the seam without a wheel.

        Raises:
            ImportError: If the extension is not installed and no callable
                was injected.
        """
        if metrics_bundle is None:
            try:
                # Deferred: the wheel is optional at runtime.
                from joseph_backtest_analytics import metrics_bundle as binding  # noqa: PLC0415
            except ImportError as exc:
                raise ImportError(
                    "the joseph_backtest_analytics wheel is not installed; "
                    "build it from crates/backtest-analytics-py"
                ) from exc
            metrics_bundle = binding
        self._metrics_bundle = metrics_bundle

    def bundle(self, request: AnalyticsInput) -> MetricsBundle:
        """Computes the contract bundle for one finished run.

        The crate computes everything from the returns it is given; the
        ``fixture`` hint on the request is ignored (real values win).
        The reply's echoed timestamp strings are converted to epoch
        milliseconds, and the crate's additive ``drawdown_details``
        field is dropped: the frozen contract omits it by design.

        Args:
            request: The run's equity curve, benchmark and metadata.

        Returns:
            The bundle the Rust crate computed, with ``meta`` from the
            request, validated against the frozen contract models.

        Raises:
            ValueError: If the run carries no equity curve, or the crate
                rejects the request (the binding's message is surfaced).
        """
        payload = _request_payload(request)
        raw = self._metrics_bundle(json.dumps(payload))
        parsed: Any = json.loads(raw)
        if (
            isinstance(parsed, dict)
            and "error" in parsed
            and "schema_version" not in parsed
        ):
            raise ValueError(
                f"rust analytics rejected the request: {parsed['error']}"
            )
        if not isinstance(parsed, dict):
            raise ValueError(
                f"rust analytics returned unexpected JSON: {type(parsed)}"
            )
        _convert_series(parsed)
        # The crate appends an additive per-episode table the frozen
        # Python contract omits on purpose (bundle.rs: consumers that
        # ignore it are unaffected); re-adding it is a contract change.
        parsed.pop("drawdown_details", None)
        parsed["meta"] = _meta_from_request(request).model_dump()
        return MetricsBundle.model_validate(parsed)


def default_provider() -> MetricsProvider | None:
    """Builds the runtime provider, degrading gracefully when absent.

    Returns:
        A :class:`RustMetricsProvider` when the wheel is importable, else
        ``None`` — responses then omit analytics, the pre-Q6 behavior.
    """
    try:
        return RustMetricsProvider()
    except ImportError as exc:
        LOGGER.warning("backtest analytics disabled: %s", exc)
        return None


def _request_payload(request: AnalyticsInput) -> dict[str, Any]:
    """Converts an analytics request into the binding's JSON payload.

    Args:
        request: The provider input; the equity curve becomes simple
            returns and the aligned benchmark the same way.

    Returns:
        The JSON-ready request payload (the crate's snake_case keys).

    Raises:
        ValueError: If the equity curve yields no returns.
    """
    returns, timestamps = _returns_and_timestamps(request.equity)
    if not returns:
        raise ValueError(
            "analytics request carries no equity curve to compute returns from"
        )
    payload: dict[str, Any] = {
        "returns": returns,
        "timestamps": timestamps,
        "periods_per_year": request.periods_per_year or 252,
        "rf": request.rf,
    }
    if request.benchmark_equity:
        bench_returns, bench_timestamps = _returns_and_timestamps(
            request.benchmark_equity
        )
        if bench_returns:
            payload["benchmark"] = bench_returns
            payload["benchmark_timestamps"] = bench_timestamps
    return payload


def _returns_and_timestamps(
    points: list[Point],
) -> tuple[list[float], list[str]]:
    """Converts ``(time_ms, value)`` points to simple returns + times.

    The first point seeds the curve; every later point contributes
    ``value / previous - 1`` labeled with its own bar time — the pandas
    ``pct_change`` convention the golden fixtures were recorded with.

    Args:
        points: The equity (or benchmark) curve.

    Returns:
        Simple returns and their bar timestamps, aligned index by index.
    """
    returns: list[float] = []
    timestamps: list[str] = []
    previous: float | None = None
    for time_ms, value in points:
        if previous is not None:
            returns.append(value / previous - 1.0)
            timestamps.append(_format_timestamp(time_ms))
        previous = value
    return returns, timestamps


def _format_timestamp(time_ms: int) -> str:
    """Formats UTC epoch milliseconds as the crate's timestamp string.

    Args:
        time_ms: UTC epoch milliseconds.

    Returns:
        A ``YYYY-MM-DD HH:MM:SS`` UTC string.
    """
    moment = datetime.datetime.fromtimestamp(time_ms / 1000, tz=datetime.UTC)
    return moment.strftime(_TIMESTAMP_FORMAT)


def _convert_series(parsed: dict[str, Any]) -> None:
    """Adapts the binding's series to the Python contract's shape.

    The crate echoes the request's timestamp strings inside its series
    pairs; the Python contract carries ``(time_ms, value)`` points with
    finite floats, so every string stamp becomes epoch milliseconds in
    place, and points whose value is ``null`` — the contract's
    "undefined" representation, e.g. the rolling Sharpe warm-up — are
    dropped so each chart line starts at its first defined point.
    ``monthly_returns`` loses its null-valued months the same way.

    Args:
        parsed: The parsed binding reply, mutated in place.
    """
    series = parsed.get("series")
    if not isinstance(series, dict):
        return
    for key in ("equity", "benchmark_equity", "drawdown", "rolling_sharpe"):
        points = series.get(key)
        if not isinstance(points, list):
            continue
        converted: list[Any] = []
        for point in points:
            if isinstance(point, (list, tuple)) and len(point) == 2:
                stamp, value = point
                if value is None:
                    continue
                if isinstance(stamp, str):
                    stamp = _epoch_ms(stamp)
                converted.append([stamp, value])
                continue
            converted.append(point)
        series[key] = converted
    monthly = series.get("monthly_returns")
    if isinstance(monthly, dict):
        series["monthly_returns"] = {
            month: value
            for month, value in monthly.items()
            if value is not None
        }


def _epoch_ms(stamp: str) -> int:
    """Parses a crate timestamp string into UTC epoch milliseconds.

    Args:
        stamp: ``YYYY-MM-DD`` or ``YYYY-MM-DD HH:MM:SS`` (the ``T``
            separator is also accepted).

    Returns:
        UTC epoch milliseconds for the stamp.

    Raises:
        ValueError: If the stamp matches none of the accepted formats.
    """
    text = stamp.strip()
    for fmt in ("%Y-%m-%d %H:%M:%S", "%Y-%m-%dT%H:%M:%S", "%Y-%m-%d"):
        try:
            moment = datetime.datetime.strptime(text, fmt).replace(
                tzinfo=datetime.UTC
            )
        except ValueError:
            continue
        return calendar.timegm(moment.timetuple()) * 1000
    raise ValueError(f"unparseable analytics timestamp: {stamp!r}")


def _meta_from_request(request: AnalyticsInput) -> AnalyticsMeta:
    """Builds the bundle meta block from the provider request.

    Args:
        request: The run's metadata; zero-valued headline fields fall back
            to values derived from the equity curve.

    Returns:
        The contract meta for the bundle.
    """
    bars = request.bars or len(request.equity)
    bar_seconds = request.bar_seconds or _derive_bar_seconds(request.equity)
    periods_per_year = request.periods_per_year or _derive_periods_per_year(
        bar_seconds
    )
    return AnalyticsMeta(
        symbol=request.symbol,
        strategy_id=request.strategy_id,
        bars=bars,
        bar_seconds=bar_seconds,
        periods_per_year=periods_per_year,
        benchmark_symbol=request.benchmark_symbol,
        start=request.start,
        end=request.end,
        currency=request.currency,
    )


def _derive_bar_seconds(points: list[Point]) -> int:
    """Derives the bar length from the curve's first timestamp gap.

    Args:
        points: The equity curve (at least two points when gaps exist).

    Returns:
        The bar length in seconds, or the daily fallback when undeterminable.
    """
    if len(points) >= 2:
        gap_ms = points[1][0] - points[0][0]
        if gap_ms > 0:
            return max(1, round(gap_ms / 1000))
    return _DEFAULT_BAR_SECONDS


def _derive_periods_per_year(bar_seconds: int) -> int:
    """Annualizes a bar length on the engine's 24/7 calendar.

    Args:
        bar_seconds: One bar's length in seconds.

    Returns:
        Bars per year, at least one.
    """
    return max(1, round(SECONDS_PER_YEAR / bar_seconds))
