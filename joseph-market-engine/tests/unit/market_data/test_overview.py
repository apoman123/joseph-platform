# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Curated basket, CoinGecko global summary and Bitcoin pulse tests."""

from __future__ import annotations

import decimal

import fastapi
import httpx
import pytest
import respx
from fastapi import testclient
from tests import conftest

from joseph.api import errors as api_errors
from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.domain import market
from joseph.domain import quality
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import http
from joseph.market_data.app import overview

D = decimal.Decimal

_NOW = 1_797_400_000_000
"""Fixed current time reported by the fake snapshot reader."""

_UPDATED_AT_MS = 1797397946000
"""CoinGecko global update time of the recorded fixture."""


def _client(base_url: str) -> http.VenueHttp:
    """Builds a fixture-backed client.

    Args:
        base_url: Public origin.

    Returns:
        Client.
    """
    return http.VenueHttp(
        instruments.Venue.BINANCE, base_url, client=httpx.AsyncClient()
    )


def _snapshot(
    instrument_id: str,
    *,
    last: str = "100",
    change: str | None = None,
    turnover: str | None = None,
    age_ms: int = 0,
) -> market.MarketSnapshot:
    """Builds one canned LIVE snapshot.

    Args:
        instrument_id: Canonical instrument id.
        last: Last price as a decimal string.
        change: 24h change percent, or None.
        turnover: 24h quote turnover, or None.
        age_ms: Age of the observation below ``_NOW``.

    Returns:
        Snapshot stamped ``age_ms`` before the fake clock.
    """
    return market.MarketSnapshot(
        instrument_id=instruments.InstrumentId.parse(instrument_id),
        feed_state=quality.FeedState.LIVE,
        source="test",
        as_of_ms=_NOW - age_ms,
        last=D(last),
        change_24h_pct=D(change) if change is not None else None,
        turnover_24h_quote=D(turnover) if turnover is not None else None,
    )


def _basket_rows() -> dict[str, market.MarketSnapshot]:
    """Returns canned rows for every curated basket instrument.

    Returns:
        Snapshot per instrument id of ``GLOBAL_BASKET``.
    """
    rows: dict[str, market.MarketSnapshot] = {}
    for group in overview.GLOBAL_BASKET:
        for item in group.instruments:
            rows[item.instrument_id] = _snapshot(item.instrument_id)
    return rows


def _global_summary(
    *,
    btc: str = "53.4",
    eth: str = "10.1",
    cap: str = "1693240143689.859",
    cap_change: str = "-2.03",
    volume: str = "78730103304.82",
    volume_change: str = "22.57",
    active: int = 20812,
) -> coingecko.GlobalMarket:
    """Builds one canned CoinGecko global summary.

    Args:
        btc: BTC dominance percent.
        eth: ETH dominance percent.
        cap: Total market capitalization in USD.
        cap_change: Market-cap 24h change percent.
        volume: 24h trading volume in USD.
        volume_change: Volume 24h change percent.
        active: Number of tracked coins.

    Returns:
        Summary stamped with the fixture's update time.
    """
    return coingecko.GlobalMarket(
        btc_dominance=D(btc),
        eth_dominance=D(eth),
        total_market_cap_usd=D(cap),
        total_market_cap_change_24h_usd=D(cap_change),
        total_volume_usd=D(volume),
        volume_change_24h_usd=D(volume_change),
        active_cryptocurrencies=active,
        updated_at_ms=_UPDATED_AT_MS,
    )


class _FakeSnapshots:
    """Stores canned snapshot rows for the overview tests.

    Attributes:
        stale_after_ms: Staleness budget in milliseconds.
    """

    def __init__(
        self,
        rows: dict[str, market.MarketSnapshot],
        failures: dict[str, errors.JosephError] | None = None,
    ) -> None:
        """Stores the canned rows.

        Args:
            rows: Snapshot per canonical instrument id.
            failures: Errors to raise for the listed ids.
        """
        self.stale_after_ms = 30_000
        self._rows = rows
        self._failures = failures or {}

    def now_ms(self) -> int:
        """Returns the fixed current time.

        Returns:
            ``_NOW`` in UTC epoch milliseconds.
        """
        return _NOW

    async def get_snapshot(
        self, instrument_id: instruments.InstrumentId | str
    ) -> market.MarketSnapshot:
        """Returns the canned row or raises its canned failure.

        Args:
            instrument_id: Canonical instrument id or its text.

        Returns:
            The canned snapshot.

        Raises:
            errors.NotFoundError: When no row is canned for the id.
        """
        key = str(instrument_id)
        failure = self._failures.get(key)
        if failure is not None:
            raise failure
        row = self._rows.get(key)
        if row is None:
            raise errors.NotFoundError(f"no canned row for {key}")
        return row


class _FakeCoins:
    """Stores a canned CoinGecko global summary or failure."""

    def __init__(
        self,
        summary: coingecko.GlobalMarket | None = None,
        error: errors.JosephError | None = None,
    ) -> None:
        """Stores the canned summary or failure.

        Args:
            summary: Global summary to serve.
            error: Failure to raise instead of serving.
        """
        self._summary = summary
        self._error = error

    async def global_market(self) -> coingecko.GlobalMarket:
        """Returns the canned summary or raises the canned failure.

        Returns:
            The canned global summary.

        Raises:
            errors.JosephError: The canned failure when one is set.
            errors.VenueUnavailableError: Without a canned summary.
        """
        if self._error is not None:
            raise self._error
        if self._summary is None:
            raise errors.VenueUnavailableError("no canned summary")
        return self._summary


def _principal() -> identity.Principal:
    """Returns the fixed test principal.

    Returns:
        Principal of tenant ``t1``.
    """
    return identity.Principal(tenant_id="t1", user_id="u1")


def test_parse_global_reads_recorded_summary() -> None:
    """Reads dominance, capitalization, volume and update time."""
    summary = coingecko.parse_global(
        conftest.heatmap_fixture("coingecko/global")
    )
    assert summary.btc_dominance == D("53.40446522646769")
    assert summary.eth_dominance == D("10.145457484572988")
    assert summary.total_market_cap_usd == D("1693240143689.859")
    change = summary.total_market_cap_change_24h_usd
    assert change == D("-2.0324658756177367")
    assert summary.total_volume_usd == D("78730103304.81985")
    assert summary.volume_change_24h_usd == D("22.568162686589847")
    assert summary.active_cryptocurrencies == 20812
    assert summary.updated_at_ms == _UPDATED_AT_MS


def test_parse_global_rejects_malformed_bodies() -> None:
    """Rejects bodies without a ``data`` map with a venue failure."""
    bodies: tuple[object, ...] = (
        {"status": "error"},
        [],
        "text",
        {"data": []},
        {"data": 5},
    )
    for body in bodies:
        with pytest.raises(errors.VenueUnavailableError):
            coingecko.parse_global(body)


@pytest.mark.asyncio
async def test_global_market_reads_summary_and_backs_off() -> None:
    """Reads the summary once, then pauses after HTTP 429."""
    clock = clock_lib.ManualClock(1_000_000)
    hits: list[str] = []

    def answer(request: httpx.Request) -> httpx.Response:
        """Serves the summary, one 429, then the summary again.

        Args:
            request: Mocked request.

        Returns:
            The recorded body, or 429 on the second hit.
        """
        hits.append(request.url.path)
        if len(hits) == 2:
            return httpx.Response(429)
        return httpx.Response(
            200, json=conftest.heatmap_fixture("coingecko/global")
        )

    with respx.mock() as router:
        router.route(host="api.coingecko.com").mock(side_effect=answer)
        source = coingecko.CoinGeckoSource(_client(coingecko.API_URL), clock)
        summary = await source.global_market()
        assert summary.btc_dominance == D("53.40446522646769")
        assert hits == [coingecko.GLOBAL_PATH]
        with pytest.raises(errors.RateLimitedError):
            await source.global_market()
        with pytest.raises(errors.RateLimitedError, match="backing off"):
            await source.global_market()
        assert len(hits) == 2
        clock.advance(coingecko.BACKOFF_MS)
        again = await source.global_market()
        assert again.updated_at_ms == _UPDATED_AT_MS
        assert len(hits) == 3
        await source.close()


def test_classify_risk_bands_match_tradingmcp() -> None:
    """Keeps every TradingMCP band label and its reasoning."""
    label, text = overview.classify_risk(D("-6.2"), D("53.4"), D("-2.7"))
    assert label == "HIGH_RISK"
    assert "down 6.2%" in text
    label, text = overview.classify_risk(D("6.2"), D("58.0"), D("1.0"))
    assert label == "OPPORTUNITY_WITH_CAUTION"
    assert "BTC is leading" in text
    label, text = overview.classify_risk(D("6.2"), D("42.0"), D("1.0"))
    assert label == "OPPORTUNITY_WITH_CAUTION"
    assert "late-bull" in text
    label, text = overview.classify_risk(D("6.2"), D("50.0"), D("1.0"))
    assert label == "OPPORTUNITY_WITH_CAUTION"
    assert "balanced rotation" in text
    label, text = overview.classify_risk(D("-2.0"), D("58.0"), D("-1.0"))
    assert label == "ALT_RISK"
    assert "worst combo" in text
    label, text = overview.classify_risk(D("2.0"), D("42.0"), D("1.0"))
    assert label == "ALT_FAVORABLE"
    assert "capital-rotation" in text
    label, text = overview.classify_risk(D("-1.0"), D("50.0"), D("0.5"))
    assert label == "NEUTRAL"
    assert "No strong directional signal" in text


def test_classify_risk_boundaries_stay_strict() -> None:
    """Keeps the TradingMCP comparison operators exact."""
    label, _ = overview.classify_risk(D("-5.0"), D("50.0"), D("0.0"))
    assert label == "NEUTRAL"
    label, _ = overview.classify_risk(D("6.2"), D("55.0"), D("0.0"))
    assert label == "OPPORTUNITY_WITH_CAUTION"
    label, _ = overview.classify_risk(D("-1.5"), D("58.0"), D("0.0"))
    assert label == "NEUTRAL"
    label, _ = overview.classify_risk(D("1.5"), D("42.0"), D("0.0"))
    assert label == "NEUTRAL"
    label, _ = overview.classify_risk(D("-6.0"), D("42.0"), D("0.0"))
    assert label == "HIGH_RISK"


@pytest.mark.asyncio
async def test_overview_serves_every_curated_row() -> None:
    """Reads contract snapshots with provenance for all rows."""
    service = overview.OverviewService(_FakeSnapshots(_basket_rows()))
    response = await service.overview()
    assert [group.id for group in response.groups] == [
        "crypto",
        "taiwan",
        "us",
        "fx",
        "rates",
    ]
    assert sum(len(group.rows) for group in response.groups) == 17
    row = response.groups[0].rows[0]
    assert row.snapshot is not None
    assert row.snapshot["feed_state"] == "LIVE"
    assert row.snapshot["source"] == "test"
    assert row.snapshot["stale"] is False
    assert row.error is None
    assert response.as_of_ms == _NOW
    assert response.stale_after_ms == 30_000
    assert response.coverage == list(overview.COVERAGE_NOTES)


@pytest.mark.asyncio
async def test_overview_flags_stale_snapshots() -> None:
    """Marks rows older than the staleness budget."""
    rows = _basket_rows()
    rows["binance:perp:ETHUSDT"] = _snapshot(
        "binance:perp:ETHUSDT", age_ms=60_000
    )
    service = overview.OverviewService(_FakeSnapshots(rows))
    response = await service.overview(["crypto"])
    row = response.groups[0].rows[1]
    assert row.snapshot is not None
    assert row.snapshot["stale"] is True
    assert row.snapshot["data_age_ms"] == 60_000


@pytest.mark.asyncio
async def test_overview_isolates_a_venue_failure() -> None:
    """Fails one row without sinking the whole basket."""
    reader = _FakeSnapshots(
        _basket_rows(),
        failures={"twse:stock:2330": errors.NotFoundError("venue down")},
    )
    response = await overview.OverviewService(reader).overview()
    row = response.groups[1].rows[1]
    assert row.snapshot is None
    assert row.error == {"code": "NOT_FOUND", "message": "venue down"}
    served = 0
    for group in response.groups:
        for candidate in group.rows:
            if candidate.error is None:
                served += 1
    assert served == 16


@pytest.mark.asyncio
async def test_overview_basket_override_selects_groups() -> None:
    """Resolves group subsets, custom ids and unknown tokens."""
    service = overview.OverviewService(_FakeSnapshots(_basket_rows()))
    response = await service.overview(["crypto", "rates"])
    assert [group.id for group in response.groups] == ["crypto", "rates"]
    twice = await service.overview(["crypto", "crypto"])
    assert len(twice.groups) == 1
    custom = await service.overview(["", "binance:perp:BTCUSDT", "rates"])
    assert [group.id for group in custom.groups] == ["rates", "custom"]
    assert custom.groups[1].rows[0].instrument_id == "binance:perp:BTCUSDT"
    with pytest.raises(errors.ValidationFailedError):
        await service.overview(["moon"])


@pytest.mark.asyncio
async def test_bitcoin_pulse_classifies_a_btc_dump() -> None:
    """Classifies a falling BTC as HIGH_RISK with full context."""
    reader = _FakeSnapshots(
        {
            overview.BTC_INSTRUMENT: _snapshot(
                overview.BTC_INSTRUMENT,
                last="44934.1",
                change="-6.2",
                turnover="81234567.89",
                age_ms=60_000,
            )
        }
    )
    service = overview.OverviewService(reader, _FakeCoins(_global_summary()))
    pulse = await service.bitcoin_pulse()
    assert pulse.errors == []
    assert pulse.assessment.label == "HIGH_RISK"
    assert pulse.bitcoin is not None
    assert pulse.bitcoin.price == "44934.1"
    assert pulse.bitcoin.change_24h_pct == "-6.2"
    assert pulse.bitcoin.volume_24h_usd == "81234567.89"
    assert pulse.bitcoin.stale is True
    assert pulse.dominance is not None
    assert pulse.dominance.btc_pct == "53.4"
    assert pulse.total_market is not None
    assert pulse.total_market.change_24h_pct == "-2.03"
    assert pulse.total_market.active_cryptocurrencies == 20812


@pytest.mark.asyncio
async def test_bitcoin_pulse_degrades_without_sources() -> None:
    """Records both upstream failures and answers UNKNOWN."""
    reader = _FakeSnapshots(
        {},
        failures={overview.BTC_INSTRUMENT: errors.NotFoundError("venue down")},
    )
    service = overview.OverviewService(
        reader, _FakeCoins(error=errors.VenueUnavailableError("429"))
    )
    pulse = await service.bitcoin_pulse()
    assert pulse.bitcoin is None
    assert pulse.dominance is None
    assert pulse.total_market is None
    assert pulse.assessment.label == "UNKNOWN"
    summary = pulse.assessment.summary
    assert summary == "Some metrics missing; cannot classify."
    assert len(pulse.errors) == 2
    assert pulse.errors[0].startswith("bitcoin quote:")
    assert pulse.errors[1].startswith("CoinGecko global:")


@pytest.mark.asyncio
async def test_bitcoin_pulse_without_coingecko_is_unknown() -> None:
    """Records a quote-only pulse with a disabled-source note."""
    reader = _FakeSnapshots(
        {
            overview.BTC_INSTRUMENT: _snapshot(
                overview.BTC_INSTRUMENT, change="6.2"
            )
        }
    )
    pulse = await overview.OverviewService(reader).bitcoin_pulse()
    assert pulse.bitcoin is not None
    assert pulse.dominance is None
    assert pulse.total_market is None
    assert pulse.assessment.label == "UNKNOWN"
    assert pulse.errors == ["CoinGecko global source is disabled"]


def test_router_serves_overview_and_pulse() -> None:
    """Mounts both routes behind the bearer dependency."""
    service = overview.OverviewService(_FakeSnapshots(_basket_rows()))
    app = fastapi.FastAPI()
    api_errors.install(app)
    app.include_router(overview.build_router(service, _principal))
    with testclient.TestClient(app) as client:
        body = client.get("/v1/overview").json()
        assert [group["id"] for group in body["groups"]] == [
            "crypto",
            "taiwan",
            "us",
            "fx",
            "rates",
        ]
        assert body["coverage"] == list(overview.COVERAGE_NOTES)
        narrowed = client.get("/v1/overview", params={"basket": "rates"})
        assert [group["id"] for group in narrowed.json()["groups"]] == ["rates"]
        bad = client.get("/v1/overview", params={"basket": "moon"})
        assert bad.status_code == 422
        pulse = client.get("/v1/overview/bitcoin-pulse").json()
        assert pulse["assessment"]["label"] == "UNKNOWN"
        assert pulse["errors"] == ["CoinGecko global source is disabled"]
