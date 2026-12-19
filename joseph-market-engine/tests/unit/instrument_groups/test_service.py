# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests of the instrument-group service over the real binding.

The registry runs on the DEMO ``mock`` venue adapter, the CoinGecko and
membership sources are protocol fakes, and the resolver is the installed
Rust wheel, so no test touches the network.
"""

from __future__ import annotations

import decimal

import pytest
import sqlalchemy as sa

from joseph.domain import clock as clock_lib
from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.instrument_groups import models
from joseph.instrument_groups import service
from joseph.instrument_groups import store
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import mock
from joseph.market_data.adapters import us_equities
from joseph.market_data.app import ports
from joseph.market_data.app import registry
from joseph.platform import db

_NOW = 1_795_277_530_000
"""Capture time of the venue fixtures; every clock starts here."""

_PRINCIPAL = identity.Principal(tenant_id="t1", user_id="u1")
_OTHER = identity.Principal(tenant_id="t2", user_id="u2")
_BTC = "mock:perp:BTCUSD"
_ETH = "mock:perp:ETHUSD"
_SOL = "mock:perp:SOLUSD"
_PRESET_IDS = (
    "crypto-majors",
    "crypto-top-n",
    "sp500",
    "us-equities",
    "tw-equities",
    "perps",
    "treasury-rates",
)


def _registry() -> registry.InstrumentRegistry:
    """Builds a registry over the DEMO mock venue.

    Returns:
        Registry listing the three mock perpetuals and the mock stock.
    """
    adapter = mock.MockAdapter(clock_lib.ManualClock(_NOW))
    return registry.InstrumentRegistry({instruments.Venue.MOCK: adapter})


def _clock() -> clock_lib.ManualClock:
    """Builds a clock pinned to the capture time.

    Returns:
        The clock.
    """
    return clock_lib.ManualClock(_NOW)


def _engine() -> sa.Engine:
    """Builds a fresh migrated in-memory database.

    Returns:
        The engine.
    """
    return db.create_engine("sqlite://")


def _service(
    *,
    coins: service.CoinMarkets | None = None,
    sp500: ports.MembershipPort[us_equities.ScreenerRow] | None = None,
    user_groups: store.UserGroupStore | None = None,
    clock: clock_lib.ManualClock | None = None,
) -> service.InstrumentGroupService:
    """Builds the service over the mock registry.

    Args:
        coins: Fake CoinGecko source, or None.
        sp500: Fake membership source, or None.
        user_groups: User-group store, or None.
        clock: Clock to pin, or a fresh one at the capture time.

    Returns:
        The wired service.
    """
    return service.InstrumentGroupService(
        _registry(),
        (clock or _clock()).now_ms,
        coins=coins,
        sp500=sp500,
        user_groups=user_groups,
    )


class _Coins:
    """Fake CoinGecko source answering with fixed caps.

    Attributes:
        caps: Configured coin symbol to market cap.
        calls: Times ``markets`` was called.
    """

    def __init__(self, caps: dict[str, decimal.Decimal]) -> None:
        """Initializes the fake.

        Args:
            caps: Coin symbol to market cap.
        """
        self.caps = caps
        self.calls = 0

    async def markets(
        self, *, category: str | None = None, pages: int = 1
    ) -> list[coingecko.Coin]:
        """Returns the fixed coin rows.

        Args:
            category: Ignored.
            pages: Ignored.

        Returns:
            One coin per configured symbol.
        """
        self.calls += 1
        return [
            coingecko.Coin(
                id=symbol.lower(),
                symbol=symbol,
                name=symbol,
                price=None,
                market_cap=cap,
                fd_market_cap=None,
                volume=None,
                high_24h=None,
                low_24h=None,
                changes={},
                as_of_ms=None,
            )
            for symbol, cap in self.caps.items()
        ]


class _Members:
    """Fake S&P 500 membership answering with fixed symbols.

    Attributes:
        symbols: Constituent symbols.
        calls: Times ``members`` was called.
    """

    def __init__(self, symbols: list[str]) -> None:
        """Initializes the fake.

        Args:
            symbols: Constituent symbols.
        """
        self.symbols = symbols
        self.calls = 0

    async def members(self) -> list[us_equities.ScreenerRow]:
        """Returns one metadata row per symbol.

        Returns:
            Screener rows in configured order.
        """
        self.calls += 1
        return [
            us_equities.ScreenerRow(
                symbol=symbol,
                name=f"{symbol} Inc",
                exchange=us_equities.EXCHANGES["nasdaq"],
                sector="Technology",
                industry=None,
                last=None,
                change_pct=None,
                volume=None,
                market_cap=None,
            )
            for symbol in self.symbols
        ]


def test_list_presets_covers_every_crate_preset() -> None:
    """The listing carries the seven presets in declaration order."""
    presets = _service().list_presets()
    assert [preset.group_id for preset in presets] == list(_PRESET_IDS)
    kinds = {preset.group_id: preset.rule_kind for preset in presets}
    assert kinds["crypto-majors"] == "static_ids"
    assert kinds["crypto-top-n"] == "top_n_by_market_cap"
    assert kinds["sp500"] == "index_constituents"
    assert kinds["us-equities"] == "asset_class_filter"


async def test_static_preset_resolves_verbatim() -> None:
    """A static rule answers its fixed ids with the service stamp."""
    resolved = await _service().resolve("crypto-majors")
    assert resolved.group_id == "crypto-majors"
    assert resolved.members == [
        "binance:spot:BTCUSDT",
        "binance:spot:ETHUSDT",
        "binance:spot:SOLUSDT",
    ]
    assert resolved.resolved_at_ms == _NOW
    assert resolved.rule["kind"] == "static_ids"


async def test_filter_preset_resolves_the_mock_perpetuals() -> None:
    """The perp preset keeps every mock perpetual and drops the stock."""
    resolved = await _service().resolve("perps")
    assert resolved.members == [_BTC, _ETH, _SOL]


async def test_top_n_ranks_by_market_cap() -> None:
    """Top-N ranks the matched instruments by cap, N from the request."""
    coins = _Coins(
        {
            "BTC": decimal.Decimal(300),
            "ETH": decimal.Decimal(200),
            "SOL": decimal.Decimal(100),
        }
    )
    resolved = await _service(coins=coins).resolve("crypto-top-n", top_n=2)
    assert resolved.members == [_BTC, _ETH]
    assert resolved.rule == {
        "kind": "top_n_by_market_cap",
        "effective_n": 2,
    }
    assert coins.calls == 1


async def test_top_n_defaults_to_the_preset_n() -> None:
    """Without a parameter every matched instrument stays in the group."""
    coins = _Coins(
        {
            "BTC": decimal.Decimal(300),
            "ETH": decimal.Decimal(200),
            "SOL": decimal.Decimal(100),
        }
    )
    resolved = await _service(coins=coins).resolve("crypto-top-n")
    assert resolved.members == [_BTC, _ETH, _SOL]
    assert resolved.rule["effective_n"] == 50


async def test_top_n_below_one_is_refused() -> None:
    """A zero N fails validation before the resolver runs."""
    with pytest.raises(errors.ValidationFailedError) as caught:
        await _service().resolve("crypto-top-n", top_n=0)
    assert caught.value.message == "top_n must be at least 1"


async def test_missing_runtime_data_is_missing_data() -> None:
    """Without the sources the resolver's data errors map to 422 shape."""
    groups = _service()
    with pytest.raises(errors.MissingDataError) as caught:
        await groups.resolve("crypto-top-n")
    assert caught.value.code == "MISSING_DATA"
    with pytest.raises(errors.MissingDataError):
        await groups.resolve("sp500")


async def test_unmatched_caps_report_missing_data() -> None:
    """A cap map matching no instrument fails loudly, not empty."""
    coins = _Coins({"DOGE": decimal.Decimal(1)})
    with pytest.raises(errors.MissingDataError):
        await _service(coins=coins).resolve("crypto-top-n")


async def test_binding_refusal_without_a_marker_stays_internal() -> None:
    """A refusal naming no missing data is internal, not 422."""
    groups = _service()
    with pytest.raises(errors.JosephError) as caught:
        # 2**64 overflows the binding's u64 top_n parameter.
        await groups.resolve("crypto-top-n", top_n=2**64)
    assert not isinstance(caught.value, errors.MissingDataError)
    assert caught.value.code == "INTERNAL"


async def test_sp500_joins_constituents_on_venue_market_id() -> None:
    """Constituent symbols join the registry rows by venue market id."""
    members = _Members(["BTCUSD", "ETHUSD"])
    resolved = await _service(sp500=members).resolve("sp500")
    assert resolved.members == [_BTC, _ETH]
    assert members.calls == 1


async def test_unknown_group_is_not_found() -> None:
    """An unknown id answers 404, whatever the caller presented."""
    with pytest.raises(errors.NotFoundError):
        await _service().resolve("no-such-group")


async def test_cache_serves_a_resolution_within_the_ttl() -> None:
    """The second call inside the TTL reuses the stamp and the source."""
    clock = _clock()
    coins = _Coins({"BTC": decimal.Decimal(1), "ETH": decimal.Decimal(2)})
    groups = _service(coins=coins, clock=clock)
    first = await groups.resolve("crypto-top-n")
    second = await groups.resolve("crypto-top-n")
    assert second == first
    assert second.resolved_at_ms == _NOW
    assert coins.calls == 1
    clock.advance(300_000)
    third = await groups.resolve("crypto-top-n")
    assert third.resolved_at_ms == _NOW + 300_000
    assert coins.calls == 2


async def test_cache_keys_include_top_n() -> None:
    """Different N values never share one cached resolution."""
    coins = _Coins({"BTC": decimal.Decimal(1)})
    groups = _service(coins=coins)
    await groups.resolve("crypto-top-n", top_n=1)
    await groups.resolve("crypto-top-n")
    assert coins.calls == 2


async def test_user_group_resolves_within_its_owner() -> None:
    """A stored group resolves for its owner and not for another."""
    clock = _clock()
    user_groups = store.UserGroupStore(_engine(), clock.now_ms)
    groups = _service(user_groups=user_groups, clock=clock)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC, _ETH]),
    )
    resolved = await groups.resolve(created.group_id, principal=_PRINCIPAL)
    assert resolved.group_id == created.group_id
    assert resolved.members == [_BTC, _ETH]
    with pytest.raises(errors.NotFoundError):
        await groups.resolve(created.group_id, principal=_OTHER)


async def test_user_group_needs_its_principal() -> None:
    """A ``ug_`` id without a caller resolves as unknown."""
    user_groups = store.UserGroupStore(_engine(), _clock().now_ms)
    groups = _service(user_groups=user_groups)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC]),
    )
    with pytest.raises(errors.NotFoundError):
        await groups.resolve(created.group_id)


async def test_user_group_mirrors_its_preset() -> None:
    """A preset-mirroring group resolves with the preset's rule."""
    coins = _Coins(
        {
            "BTC": decimal.Decimal(3),
            "ETH": decimal.Decimal(2),
            "SOL": decimal.Decimal(1),
        }
    )
    user_groups = store.UserGroupStore(_engine(), _clock().now_ms)
    groups = _service(coins=coins, user_groups=user_groups)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Top", preset_id="crypto-top-n"),
    )
    resolved = await groups.resolve(
        created.group_id, top_n=1, principal=_PRINCIPAL
    )
    assert resolved.members == [_BTC]
    assert resolved.rule["effective_n"] == 1


async def test_unknown_mirror_preset_is_not_found() -> None:
    """A group pointing at an unknown preset answers 404."""
    user_groups = store.UserGroupStore(_engine(), _clock().now_ms)
    groups = _service(user_groups=user_groups)
    created = user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Odd", preset_id="no-such-preset"),
    )
    with pytest.raises(errors.NotFoundError):
        await groups.resolve(created.group_id, principal=_PRINCIPAL)


def test_catalogue_lists_presets_and_the_callers_groups() -> None:
    """The catalogue carries both halves and the service time."""
    clock = _clock()
    user_groups = store.UserGroupStore(_engine(), clock.now_ms)
    groups = _service(user_groups=user_groups, clock=clock)
    user_groups.create(
        _PRINCIPAL,
        models.UserGroupInput(name="Mine", instrument_ids=[_BTC]),
    )
    catalogue = groups.catalogue(_PRINCIPAL)
    assert [preset.group_id for preset in catalogue.presets] == list(
        _PRESET_IDS
    )
    assert [group.name for group in catalogue.user_groups] == ["Mine"]
    assert catalogue.as_of_ms == _NOW
    assert groups.catalogue(_OTHER).user_groups == []


def test_binding_absence_names_the_wheel_and_crate(
    monkeypatch: pytest.MonkeyPatch,
) -> None:
    """A missing binding wheel is reported with its build location."""
    monkeypatch.setattr(
        service, "_GROUPS_MODULE", "joseph_no_such_binding_module"
    )
    with pytest.raises(ImportError, match="crates/instrument-groups-py"):
        service._binding()
