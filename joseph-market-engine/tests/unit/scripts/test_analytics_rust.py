# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT
"""Unit tests for the Rust-backed metrics provider seam.

The tests inject a fake binding callable, so they run without the
``joseph_backtest_analytics`` wheel; the committed contract fixture stands
in for the crate's reply.
"""

from __future__ import annotations

import json
from pathlib import Path
from typing import Any

import pytest

from joseph.scripts.analytics import AnalyticsInput
from joseph.scripts.analytics import MetricsBundle
from joseph.scripts.analytics_rust import RustMetricsProvider
from joseph.scripts.analytics_rust import _format_timestamp
from joseph.scripts.analytics_rust import _meta_from_request
from joseph.scripts.analytics_rust import _request_payload
from joseph.scripts.analytics_rust import _returns_and_timestamps
from joseph.scripts.analytics_rust import default_provider

_FIXTURE_PATH = (
    Path(__file__).resolve().parents[2]
    / "fixtures"
    / "analytics"
    / "daily_2y.json"
)

_EQUITY: list[tuple[int, float]] = [
    (0, 100.0),
    (86_400_000, 110.0),
    (172_800_000, 99.0),
]


def _bundle_fixture() -> dict[str, Any]:
    """Loads the committed contract fixture as a fake binding reply."""
    return json.loads(_FIXTURE_PATH.read_text(encoding="utf-8"))


def _request(**overrides: Any) -> AnalyticsInput:
    """Builds a minimal valid provider request.

    Args:
        **overrides: Field overrides for the base request.

    Returns:
        The analytics input under test.
    """
    base: dict[str, Any] = {
        "symbol": "TWSE:0050",
        "strategy_id": "demo-strategy",
        "bars": 3,
        "bar_seconds": 86400,
        "periods_per_year": 365,
        "start": "2024-01-01",
        "end": "2024-01-03",
        "currency": "USD",
        "equity": list(_EQUITY),
    }
    base.update(overrides)
    return AnalyticsInput(**base)


def test_returns_and_timestamps_converts_pct_change() -> None:
    """Each later point yields value/previous - 1 at its own timestamp."""
    returns, timestamps = _returns_and_timestamps(_EQUITY)
    assert returns == pytest.approx([0.1, -0.1])
    assert timestamps == [
        "1970-01-02 00:00:00",
        "1970-01-03 00:00:00",
    ]


def test_returns_and_timestamps_empty_and_single() -> None:
    """Seeding-only curves produce no returns."""
    assert _returns_and_timestamps([]) == ([], [])
    assert _returns_and_timestamps([(0, 100.0)]) == ([], [])


def test_format_timestamp_is_utc() -> None:
    """Epoch milliseconds format as UTC calendar strings."""
    assert _format_timestamp(1_704_067_200_000) == "2024-01-01 00:00:00"


def test_request_payload_requires_equity() -> None:
    """A curve without returns is a loud error, never a silent null."""
    with pytest.raises(ValueError, match="no equity curve"):
        RustMetricsProvider(lambda payload: "{}").bundle(
            _request(equity=[])
        )


def test_request_payload_benchmark_keys_follow_input() -> None:
    """Benchmark keys appear only when an aligned curve exists."""
    payload = _request_payload(
        _request(
            benchmark_equity=[(0, 50.0), (86_400_000, 51.0)],
            benchmark_symbol="BINANCE:BTCUSDT",
        )
    )
    assert payload["benchmark"] == pytest.approx([0.02])
    assert payload["benchmark_timestamps"] == ["1970-01-02 00:00:00"]
    without = _request_payload(_request())
    assert "benchmark" not in without
    assert "benchmark_timestamps" not in without


def test_request_payload_carries_ppy_and_rf() -> None:
    """The annualization factor and risk-free rate pass through."""
    payload = _request_payload(
        _request(periods_per_year=252, rf=0.05)
    )
    assert payload["periods_per_year"] == 252
    assert payload["rf"] == 0.05


def test_meta_maps_request_fields() -> None:
    """Headline fields land in the contract meta verbatim."""
    meta = _meta_from_request(
        _request(benchmark_symbol="BINANCE:BTCUSDT")
    )
    assert meta.symbol == "TWSE:0050"
    assert meta.strategy_id == "demo-strategy"
    assert meta.bars == 3
    assert meta.bar_seconds == 86400
    assert meta.periods_per_year == 365
    assert meta.benchmark_symbol == "BINANCE:BTCUSDT"
    assert meta.start == "2024-01-01"
    assert meta.end == "2024-01-03"
    assert meta.currency == "USD"


def test_meta_derives_zero_headline_fields() -> None:
    """Zero bars/bar_seconds/ppy fall back to curve-derived values."""
    meta = _meta_from_request(
        _request(bars=0, bar_seconds=0, periods_per_year=0)
    )
    assert meta.bars == 3
    assert meta.bar_seconds == 86400
    assert meta.periods_per_year == 365


def test_bundle_validates_and_overrides_meta() -> None:
    """The crate reply validates; the request's meta wins."""
    fixture = _bundle_fixture()
    fixture["meta"]["symbol"] = "wrong"
    provider = RustMetricsProvider(lambda payload: json.dumps(fixture))
    bundle = provider.bundle(_request())
    assert isinstance(bundle, MetricsBundle)
    assert bundle.meta.symbol == "TWSE:0050"
    assert bundle.meta.strategy_id == "demo-strategy"
    assert bundle.series.equity
    assert bundle.metrics


def test_bundle_raises_binding_error() -> None:
    """The binding's error object surfaces as a ValueError."""
    provider = RustMetricsProvider(
        lambda payload: json.dumps({"error": "returns must not be empty"})
    )
    with pytest.raises(ValueError, match="returns must not be empty"):
        provider.bundle(_request())


def test_provider_injects_binding_callable() -> None:
    """An injected callable receives the contract payload."""
    seen: list[str] = []
    fixture = _bundle_fixture()

    def fake(payload: str) -> str:
        seen.append(payload)
        return json.dumps(fixture)

    RustMetricsProvider(fake).bundle(_request())
    assert len(seen) == 1
    payload = json.loads(seen[0])
    assert payload["returns"] == pytest.approx([0.1, -0.1])
    assert len(payload["timestamps"]) == 2


def test_default_provider_degrades_without_wheel() -> None:
    """Without the wheel the runtime provider is None, never a crash."""
    provider = default_provider()
    try:
        import joseph_backtest_analytics  # noqa: F401, PLC0415

        installed = True
    except ImportError:
        installed = False
    if installed:
        assert isinstance(provider, RustMetricsProvider)
    else:
        assert provider is None


def test_convert_series_maps_string_stamps_to_epoch_ms() -> None:
    """The crate's echoed timestamp strings become UTC epoch milliseconds."""
    from joseph.scripts.analytics_rust import _convert_series  # noqa: PLC0415

    parsed: dict[str, Any] = {
        "series": {
            "equity": [
                ["2024-01-01 00:00:00", 1.0],
                ["2024-01-02 00:00:00", 1.1],
            ],
            "benchmark_equity": None,
            "drawdown": [["2024-01-01", 0.0]],
            "rolling_sharpe": [["2024-01-02 00:00:00", 0.5]],
        }
    }
    _convert_series(parsed)
    assert parsed["series"]["equity"][0][0] == 1_704_067_200_000
    assert parsed["series"]["equity"][1][0] == 1_704_153_600_000
    assert parsed["series"]["drawdown"][0][0] == 1_704_067_200_000
    assert parsed["series"]["rolling_sharpe"][0][1] == 0.5
    assert parsed["series"]["benchmark_equity"] is None


def test_bundle_converts_series_and_strips_additive_details() -> None:
    """String stamps convert; the crate's additive field is dropped."""
    fixture = _bundle_fixture()
    fixture["series"]["equity"] = [["2024-01-01 00:00:00", 1.0]]
    fixture["drawdown_details"] = [{"days": 3.0, "end": "2024-02-01"}]
    provider = RustMetricsProvider(lambda payload: json.dumps(fixture))
    bundle = provider.bundle(_request())
    assert bundle.series.equity[0][0] == 1_704_067_200_000
    assert "drawdown_details" not in bundle.model_dump()


def test_convert_series_raises_on_unparseable_stamp() -> None:
    """An unparseable timestamp is a loud error, never a silent zero."""
    from joseph.scripts.analytics_rust import _convert_series  # noqa: PLC0415

    parsed: dict[str, Any] = {"series": {"equity": [["not-a-date", 1.0]]}}
    with pytest.raises(ValueError, match="unparseable"):
        _convert_series(parsed)


def test_convert_series_drops_null_valued_points() -> None:
    """Undefined windows (null values) leave the series; months too."""
    from joseph.scripts.analytics_rust import _convert_series  # noqa: PLC0415

    parsed: dict[str, Any] = {
        "series": {
            "equity": [
                ["2024-01-01 00:00:00", 1.0],
                ["2024-01-02 00:00:00", None],
            ],
            "rolling_sharpe": [
                ["2024-01-01 00:00:00", None],
                ["2024-01-02 00:00:00", 0.5],
            ],
            "monthly_returns": {"2024-01": 0.1, "2024-02": None},
        }
    }
    _convert_series(parsed)
    assert parsed["series"]["equity"] == [[1_704_067_200_000, 1.0]]
    assert parsed["series"]["rolling_sharpe"] == [
        [1_704_153_600_000, 0.5]
    ]
    assert parsed["series"]["monthly_returns"] == {"2024-01": 0.1}