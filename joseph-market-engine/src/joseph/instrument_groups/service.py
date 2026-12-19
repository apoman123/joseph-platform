# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Resolves preset and user-defined instrument groups through Rust.

The service wraps the ``joseph_instrument_groups_py`` binding: it reads
the live instrument list from the registry, the CoinGecko market caps for
top-N groups and the licensed S&P 500 membership for the index group,
then lets the Rust resolver decide membership and stamp the resolution.
Replies are cached for a five-minute TTL keyed by group and ``top_n``,
and a binding error naming missing runtime data becomes a
``MISSING_DATA`` (422) refusal instead of a silent empty group.
"""

from __future__ import annotations

import importlib
import json
import threading
import types
from collections.abc import Callable
from typing import Any
from typing import Protocol

from joseph.domain import errors
from joseph.domain import identity
from joseph.domain import instruments
from joseph.instrument_groups import models
from joseph.instrument_groups import store
from joseph.market_data.adapters import coingecko
from joseph.market_data.adapters import us_equities
from joseph.market_data.app import ports
from joseph.market_data.app import registry

TTL_S = 300.0
"""How long one resolution stays cached, in seconds."""

_MISSING_DATA = ("market-cap", "constituent", "matched none")
"""Binding error texts naming these report missing runtime data."""

_GROUPS_MODULE = "joseph_instrument_groups_py"
"""The native extension module (built from crates/instrument-groups-py)."""


def _binding() -> types.ModuleType:
    """Imports the native group resolver binding.

    Returns:
        The loaded binding module.

    Raises:
        ImportError: When the wheel is not installed.
    """
    try:
        return importlib.import_module(_GROUPS_MODULE)
    except ImportError:
        raise ImportError(
            "the joseph_instrument_groups_py wheel is not installed; "
            "build it from crates/instrument-groups-py"
        ) from None


class CoinMarkets(Protocol):
    """Coin market rows the top-N rule ranks."""

    async def markets(
        self, *, category: str | None = None, pages: int = 1
    ) -> list[coingecko.Coin]:
        """Downloads coins by market capitalization.

        Args:
            category: CoinGecko category id, or None for every coin.
            pages: Pages of coins to read at most.

        Returns:
            Coins, largest first.
        """
        ...


def _instrument_row(row: instruments.Instrument) -> dict[str, str]:
    """Serializes one registry row the way the binding consumes it.

    Args:
        row: Registry instrument.

    Returns:
        The binding's instrument object.
    """
    instrument_id = row.instrument_id
    return {
        "id": str(instrument_id),
        "venue": instrument_id.venue.value,
        "symbol": instrument_id.venue_market_id,
        "asset_class": row.asset_class.value,
        "market_type": instrument_id.market_type.value,
    }


def _binding_error(message: str) -> errors.JosephError:
    """Maps a binding error object onto a domain error.

    Args:
        message: The binding's error text.

    Returns:
        ``MISSING_DATA`` when the text names missing runtime data, else
        an internal ``JosephError``.
    """
    if any(marker in message for marker in _MISSING_DATA):
        return errors.MissingDataError(message)
    return errors.JosephError(message)


class InstrumentGroupService:
    """Resolves instrument groups against the live registry."""

    def __init__(
        self,
        instrument_registry: registry.InstrumentRegistry,
        now_ms: Callable[[], int],
        *,
        coins: CoinMarkets | None = None,
        sp500: ports.MembershipPort[us_equities.ScreenerRow] | None = None,
        user_groups: store.UserGroupStore | None = None,
        ttl_s: float = TTL_S,
    ) -> None:
        """Initializes the service.

        Args:
            instrument_registry: Source of the live instrument list.
            now_ms: Service clock in UTC epoch milliseconds.
            coins: CoinGecko coin markets for top-N groups, or None when
                the deployment builds no heatmap sources.
            sp500: Licensed S&P 500 membership source, or None.
            user_groups: User-group store resolving ``ug_`` ids, or None.
            ttl_s: Lifetime of a cached resolution, in seconds.
        """
        self._registry = instrument_registry
        self._now_ms = now_ms
        self._coins = coins
        self._sp500 = sp500
        self._user_groups = user_groups
        self._ttl_ms = int(ttl_s * 1000)
        self._lock = threading.Lock()
        self._cache: dict[
            tuple[str, int | None], tuple[int, models.ResolvedGroup]
        ] = {}

    def _presets(self) -> list[dict[str, Any]]:
        """Reads the crate's preset definitions.

        Returns:
            Raw preset objects in declaration order.
        """
        raw: list[dict[str, Any]] = json.loads(_binding().presets())
        return raw

    def _preset(self, group_id: str) -> dict[str, Any] | None:
        """Finds one preset definition by id.

        Args:
            group_id: Preset id.

        Returns:
            The raw preset object, or None for an unknown id.
        """
        for preset in self._presets():
            if str(preset["id"]) == group_id:
                return preset
        return None

    def list_presets(self) -> list[models.PresetSummary]:
        """Lists the crate's preset groups.

        Returns:
            Presets in the crate's declaration order.
        """
        return [
            models.PresetSummary(
                group_id=str(preset["id"]),
                name=str(preset["name"]),
                description=str(preset["description"]),
                rule_kind=str(preset["rule"]["kind"]),
            )
            for preset in self._presets()
        ]

    def _user_group_definition(self, group: models.UserGroup) -> dict[str, Any]:
        """Builds the resolver definition of one stored user group.

        Args:
            group: Stored group.

        Returns:
            The group object carrying the stored name and description and
            the rule of its source: the mirrored preset's rule or the
            explicit ids.

        Raises:
            errors.NotFoundError: If the mirrored preset is unknown.
        """
        if group.preset_id is not None:
            preset = self._preset(group.preset_id)
            if preset is None:
                raise errors.NotFoundError(f"unknown preset {group.preset_id}")
            rule: object = preset["rule"]
        else:
            rule = {
                "kind": "static_ids",
                "ids": list(group.instrument_ids),
            }
        return {
            "id": group.group_id,
            "name": group.name,
            "description": group.description,
            "rule": rule,
        }

    def _definition(
        self, group_id: str, principal: identity.Principal | None
    ) -> dict[str, Any]:
        """Finds the group definition the resolver consumes.

        Args:
            group_id: Preset or user-group id.
            principal: Caller; ``ug_`` ids resolve within it.

        Returns:
            The group object: id, name, description and rule.

        Raises:
            errors.NotFoundError: If the id names no group the caller can
                resolve.
        """
        preset = self._preset(group_id)
        if preset is not None:
            return preset
        if (
            principal is not None
            and self._user_groups is not None
            and group_id.startswith("ug_")
        ):
            return self._user_group_definition(
                self._user_groups.get(principal, group_id)
            )
        raise errors.NotFoundError(f"unknown instrument group {group_id}")

    async def _market_caps(
        self, rows: list[instruments.Instrument]
    ) -> dict[str, float] | None:
        """Reads market caps keyed by instrument id.

        Coins match on the instrument's canonical base; the map stays
        None when the deployment has no CoinGecko source, so the resolver
        reports the missing data itself.

        Args:
            rows: Live instruments.

        Returns:
            Caps keyed by instrument id, or None without a source.
        """
        if self._coins is None:
            return None
        coins = await self._coins.markets()
        by_base: dict[str, float] = {}
        for coin in coins:
            if coin.market_cap is not None:
                by_base[coin.symbol] = float(coin.market_cap)
        caps: dict[str, float] = {}
        for row in rows:
            cap = by_base.get(row.key.canonical_base)
            if cap is not None:
                caps[str(row.instrument_id)] = cap
        return caps

    async def _constituents(
        self, rows: list[instruments.Instrument]
    ) -> list[str] | None:
        """Reads S&P 500 constituent ids joined onto the registry.

        Args:
            rows: Live instruments.

        Returns:
            Constituent instrument ids, or None without a source.
        """
        if self._sp500 is None:
            return None
        members = await self._sp500.members()
        symbols = {row.symbol for row in members}
        return [
            str(row.instrument_id)
            for row in rows
            if row.instrument_id.venue_market_id in symbols
        ]

    async def _request(
        self,
        definition: dict[str, Any],
        *,
        top_n: int | None,
        resolved_at_ms: int,
    ) -> dict[str, object]:
        """Builds one resolver request against the live registry.

        Args:
            definition: The group object.
            top_n: Runtime top-N parameter, or None for the preset
                default.
            resolved_at_ms: Stamp of the resolution.

        Returns:
            The binding request object.
        """
        rows = await self._registry.all_instruments()
        kind = str(definition["rule"]["kind"])
        market_caps: dict[str, float] | None = None
        if kind == "top_n_by_market_cap":
            market_caps = await self._market_caps(rows)
        constituents: list[str] | None = None
        if kind == "index_constituents":
            constituents = await self._constituents(rows)
        return {
            "group": definition,
            "instruments": [_instrument_row(row) for row in rows],
            "market_caps": market_caps,
            "constituents": constituents,
            "top_n": top_n,
            "resolved_at_ms": resolved_at_ms,
        }

    def _cached(
        self, group_id: str, top_n: int | None
    ) -> models.ResolvedGroup | None:
        """Reads one cached resolution inside its TTL.

        Args:
            group_id: Group id.
            top_n: Runtime top-N parameter.

        Returns:
            A deep copy of the cached group, or None when the key is
            unknown or the entry expired.
        """
        with self._lock:
            entry = self._cache.get((group_id, top_n))
            if entry is None:
                return None
            stamp, resolved = entry
            if self._now_ms() - stamp >= self._ttl_ms:
                del self._cache[(group_id, top_n)]
                return None
            return resolved.model_copy(deep=True)

    def _cache_store(
        self,
        group_id: str,
        top_n: int | None,
        resolved: models.ResolvedGroup,
    ) -> None:
        """Caches one resolution with its stamp.

        Args:
            group_id: Group id.
            top_n: Runtime top-N parameter.
            resolved: The resolution to cache.
        """
        with self._lock:
            self._cache[(group_id, top_n)] = (
                resolved.resolved_at_ms,
                resolved.model_copy(deep=True),
            )

    def catalogue(
        self, principal: identity.Principal
    ) -> models.InstrumentGroupList:
        """Lists the group catalogue of one caller.

        Args:
            principal: Caller.

        Returns:
            The crate's presets and the caller's user groups with the
            service time.
        """
        user_groups = (
            self._user_groups.list_owned(principal)
            if self._user_groups is not None
            else []
        )
        return models.InstrumentGroupList(
            presets=self.list_presets(),
            user_groups=user_groups,
            as_of_ms=self._now_ms(),
        )

    async def resolve(
        self,
        group_id: str,
        *,
        top_n: int | None = None,
        principal: identity.Principal | None = None,
    ) -> models.ResolvedGroup:
        """Resolves one group and caches the answer.

        Args:
            group_id: Preset or user-group id.
            top_n: Runtime top-N parameter, or None for the preset
                default; it must be at least 1.
            principal: Caller; ``ug_`` ids resolve within the caller's
                tenant and user.

        Returns:
            The resolved group with its rule snapshot and stamp.

        Raises:
            errors.ValidationFailedError: If ``top_n`` is below 1.
            errors.NotFoundError: If the id names no group the caller can
                resolve.
            errors.MissingDataError: If the rule needs runtime data the
                deployment does not have.
            errors.JosephError: For any other binding refusal.
        """
        if top_n is not None and top_n < 1:
            raise errors.ValidationFailedError("top_n must be at least 1")
        definition = self._definition(group_id, principal)
        cached = self._cached(group_id, top_n)
        if cached is not None:
            return cached
        resolved_at_ms = self._now_ms()
        request = await self._request(
            definition, top_n=top_n, resolved_at_ms=resolved_at_ms
        )
        reply: dict[str, Any] = json.loads(
            _binding().resolve_group(json.dumps(request))
        )
        if "error" in reply:
            raise _binding_error(str(reply["error"]))
        resolved = models.ResolvedGroup.model_validate(reply)
        self._cache_store(group_id, top_n, resolved)
        return resolved.model_copy(deep=True)
