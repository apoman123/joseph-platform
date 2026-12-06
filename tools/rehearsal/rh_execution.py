# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Execution helpers: realistic PAPER/SHADOW activity, readback, checks.

Activity goes through the public Execution API only, as the Terminal and
the Market signal forwarder would send it. Nothing here can reach a venue:
the rehearsal runs both services with ``JOSEPH_LIVE_TRADING_ENABLED=false``,
only PAPER and SHADOW orders are sent, and connected venue accounts hold
fake credentials.
"""

from __future__ import annotations

import concurrent.futures
import dataclasses
import decimal
import logging
import random
import secrets
import threading
import time
import uuid
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx
import rh_common

_LOG = logging.getLogger("rehearsal.execution")
_D = decimal.Decimal

OPEN_STATES = ("RESERVED", "SUBMITTING", "ACKNOWLEDGED", "PARTIALLY_FILLED")
"""Order states that can still change."""
ALL_STATES = (
    "RESERVED",
    "SUBMITTING",
    "ACKNOWLEDGED",
    "PARTIALLY_FILLED",
    "CANCEL_PENDING",
    "UNKNOWN_RECONCILING",
    "FILLED",
    "CANCELED",
    "REJECTED",
    "EXPIRED",
)
"""Order states, partitioning the order listing below its row limit."""
# Venue credential fields (fake values only) of connected accounts.
_FAKE_FIELDS = {
    "binance": ("api_key", "api_secret"),
    "bitget": ("api_key", "api_secret", "passphrase"),
    "mexc": ("api_key", "api_secret"),
    "hyperliquid": ("agent_private_key", "account_address"),
}
_LABELS = ("Main", "Swing", "Scalp desk", "Hedge", "Research", "Bot 2")


@dataclasses.dataclass(frozen=True)
class Instrument:
    """Order sizing rules of an instrument.

    Attributes:
        instrument_id: Canonical id.
        tick: Price tick.
        lot: Quantity step.
        min_qty: Smallest quantity.
    """

    instrument_id: str
    tick: decimal.Decimal
    lot: decimal.Decimal
    min_qty: decimal.Decimal


MOCK_INSTRUMENTS = (
    Instrument("mock:perp:BTCUSD", _D("0.1"), _D("0.001"), _D("0.001")),
    Instrument("mock:perp:ETHUSD", _D("0.01"), _D("0.01"), _D("0.01")),
    Instrument("mock:perp:SOLUSD", _D("0.001"), _D("0.1"), _D("0.1")),
)
"""The DEMO instruments of the static market gateway."""


def instruments_from_catalog(
    catalog: Mapping[str, Sequence[Any]], ids: Iterable[str]
) -> list[Instrument]:
    """Builds sizing rules from a Market catalog.

    Args:
        catalog: Instruments by venue.
        ids: Wanted instrument ids.

    Returns:
        Instruments found in the catalog, in the order of ``ids``.
    """
    by_id = {i["instrument_id"]: i for v in catalog.values() for i in v}
    return [
        Instrument(
            i,
            _D(by_id[i]["tick_size"]),
            _D(by_id[i]["lot_size"]),
            _D(by_id[i]["min_qty"]),
        )
        for i in ids
        if i in by_id
    ]


def _floor(value: decimal.Decimal, step: decimal.Decimal) -> decimal.Decimal:
    """Rounds down to a multiple of a step.

    Args:
        value: Value.
        step: Positive step.

    Returns:
        The rounded value, normalized.
    """
    return (
        (value / step).to_integral_value(decimal.ROUND_FLOOR) * step
    ).normalize()


def _text(value: decimal.Decimal) -> str:
    """Formats a decimal without exponent.

    Args:
        value: Decimal.

    Returns:
        Plain decimal text.
    """
    return format(value.normalize(), "f")


@dataclasses.dataclass
class Counters:
    """Thread-safe activity counters.

    Attributes:
        actions: Outcomes by ``action:status``.
        lock: Guard.
    """

    actions: dict[str, int] = dataclasses.field(default_factory=dict)
    lock: threading.Lock = dataclasses.field(default_factory=threading.Lock)

    def add(self, action: str, status: int | str) -> None:
        """Counts one outcome.

        Args:
            action: Action name.
            status: HTTP status or outcome.
        """
        key = f"{action}:{status}"
        with self.lock:
            self.actions[key] = self.actions.get(key, 0) + 1


class Trader:
    """Sends one tenant's manual trading activity.

    Attributes:
        tenant: Tenant.
        client: HTTP client with the tenant's token.
        rng: Seeded generator.
        instruments: Tradable instruments.
        counters: Shared counters.
        account_id: The tenant's USD paper account.
    """

    def __init__(
        self,
        base_url: str,
        tenant: rh_common.Tenant,
        rng: random.Random,
        instruments: Sequence[Instrument],
        counters: Counters,
    ) -> None:
        """Initializes the trader.

        Args:
            base_url: Execution origin.
            tenant: Tenant.
            rng: Seeded generator.
            instruments: Tradable instruments.
            counters: Shared counters.
        """
        self.tenant = tenant
        self.client = httpx.Client(
            base_url=base_url,
            timeout=60.0,
            headers={"Authorization": f"Bearer {tenant.token}"},
        )
        self.rng = rng
        self.instruments = list(instruments)
        self.counters = counters
        self.account_id = f"acct-paper-{tenant.tenant_id}"

    def close(self) -> None:
        """Closes the HTTP client."""
        self.client.close()

    def _key(self) -> str:
        """Returns a fresh idempotency key."""
        return f"rh-{uuid.uuid4().hex}"

    def intent(
        self, instrument: Instrument, **fields: object
    ) -> dict[str, Any]:
        """Builds an order intent body.

        Args:
            instrument: Instrument.
            **fields: Field overrides.

        Returns:
            Contract ``OrderIntentRequest``.
        """
        body: dict[str, Any] = {
            "account_id": self.account_id,
            "instrument_id": instrument.instrument_id,
            "side": "buy",
            "position_effect": "open",
            "order_type": "market",
            "quantity_base": "0",
            "time_in_force": "IOC",
            "reduce_only": False,
            "margin_mode": self.rng.choice(("isolated", "cross")),
            "leverage": str(self.rng.choice((1, 2, 3, 5))),
            "mode": "PAPER" if self.rng.random() < 0.8 else "SHADOW",
            "source": self.rng.choice(
                ("MANUAL_TICKET", "CHART", "QUICK_TRADE")
            ),
        }
        if ":spot:" in instrument.instrument_id:
            # Spot orders carry no leverage.
            body["leverage"] = None
        body.update(fields)
        return body

    def mark(self, instrument: Instrument) -> decimal.Decimal | None:
        """Reads the current mark through an order preview.

        Args:
            instrument: Instrument.

        Returns:
            Mark price (the best bid and ask midpoint for spot instruments,
            which have no mark), or ``None`` when the gateway has neither.
        """
        body = self.intent(
            instrument, quantity_base=_text(instrument.min_qty), mode="PAPER"
        )
        response = self.client.post("/v1/orders/preview", json=body)
        if response.status_code != 200:
            return None
        preview = response.json()
        if preview.get("mark_price"):
            return _D(preview["mark_price"])
        if preview.get("best_bid") and preview.get("best_ask"):
            return (_D(preview["best_bid"]) + _D(preview["best_ask"])) / 2
        return None

    def qty(self, instrument: Instrument, price: decimal.Decimal) -> str:
        """Picks a quantity worth 50 to 2,000 USD.

        Args:
            instrument: Instrument.
            price: Reference price.

        Returns:
            Quantity text, at least the minimum.
        """
        notional = _D(self.rng.choice((50, 120, 250, 500, 1000, 2000)))
        qty = max(instrument.min_qty, _floor(notional / price, instrument.lot))
        return _text(qty)

    def _price(
        self, instrument: Instrument, mark: decimal.Decimal, offset: float
    ) -> str:
        """Returns a tick-aligned price at a relative offset from the mark.

        Args:
            instrument: Instrument.
            mark: Mark price.
            offset: Relative offset, such as -0.03.

        Returns:
            Price text.
        """
        raw = mark * (1 + _D(str(round(offset, 4))))
        return _text(_floor(raw, instrument.tick))

    def submit(self, action: str, body: Mapping[str, Any]) -> dict[str, Any]:
        """Submits an intent and counts the outcome.

        Args:
            action: Action name.
            body: Intent body.

        Returns:
            Response JSON (an error envelope on failure).
        """
        response = self.client.post(
            "/v1/orders/intents",
            json=body,
            headers={"Idempotency-Key": self._key()},
        )
        self.counters.add(action, response.status_code)
        return dict(response.json())

    def resting(self) -> list[dict[str, Any]]:
        """Lists the tenant's resting orders.

        Returns:
            ACKNOWLEDGED or PARTIALLY_FILLED orders.
        """
        response = self.client.get(
            "/v1/orders",
            params={
                "account_id": self.account_id,
                "state": "ACKNOWLEDGED,PARTIALLY_FILLED",
            },
        )
        return list(response.json().get("orders", []))

    def step(self) -> None:
        """Performs one random action."""
        instrument = self.rng.choice(self.instruments)
        roll = self.rng.random()
        if roll < 0.08:
            self.amend_one()
            return
        if roll < 0.16:
            self.cancel_one()
            return
        if roll < 0.24:
            self.close_one()
            return
        mark = self.mark(instrument)
        if mark is None:
            self.counters.add("mark", "missing")
            return
        side = self.rng.choice(("buy", "sell"))
        sign = -1 if side == "buy" else 1
        qty = self.qty(instrument, mark)
        if roll < 0.50:
            self.submit(
                "market", self.intent(instrument, side=side, quantity_base=qty)
            )
        elif roll < 0.72:
            self.submit(
                "limit",
                self.intent(
                    instrument,
                    side=side,
                    quantity_base=qty,
                    order_type="limit",
                    time_in_force=self.rng.choice(("GTC", "GTC", "POST_ONLY")),
                    limit_price=self._price(
                        instrument, mark, sign * self.rng.uniform(0.01, 0.08)
                    ),
                ),
            )
        elif roll < 0.88:
            stop = self._price(
                instrument, mark, sign * self.rng.uniform(0.02, 0.05)
            )
            target = self._price(
                instrument, mark, -sign * self.rng.uniform(0.03, 0.09)
            )
            self.submit(
                "bracket",
                self.intent(
                    instrument,
                    side=side,
                    quantity_base=qty,
                    bracket={
                        "stop_loss": {"trigger": stop},
                        "take_profit": [{"trigger": target}],
                    },
                ),
            )
        else:
            self.submit(
                "stop_market",
                self.intent(
                    instrument,
                    side=side,
                    quantity_base=qty,
                    order_type="stop_market",
                    time_in_force="GTC",
                    trigger_price=self._price(
                        instrument, mark, -sign * self.rng.uniform(0.03, 0.1)
                    ),
                    trigger_basis="mark",
                ),
            )

    def amend_one(self) -> None:
        """Moves the price of a random resting limit order."""
        limits = [o for o in self.resting() if o.get("limit_price")]
        if not limits:
            self.counters.add("amend", "none")
            return
        order = self.rng.choice(limits)
        price = _D(order["limit_price"]) * _D(
            str(1 + self.rng.uniform(-0.01, 0.01))
        )
        instrument = next(
            (
                i
                for i in self.instruments
                if i.instrument_id == order["instrument_id"]
            ),
            None,
        )
        tick = instrument.tick if instrument else _D("0.01")
        response = self.client.post(
            f"/v1/orders/{order['order_id']}/amend",
            json={
                "limit_price": _text(_floor(price, tick)),
                "expected_version": order["version"],
            },
        )
        self.counters.add("amend", response.status_code)

    def cancel_one(self) -> None:
        """Cancels a random resting order."""
        orders = self.resting()
        if not orders:
            self.counters.add("cancel", "none")
            return
        order = self.rng.choice(orders)
        response = self.client.post(f"/v1/orders/{order['order_id']}/cancel")
        self.counters.add("cancel", response.status_code)

    def close_one(self) -> None:
        """Closes part or all of a random open position."""
        response = self.client.get(
            "/v1/positions", params={"account_id": self.account_id}
        )
        positions = [
            p
            for p in response.json().get("positions", [])
            if _D(str(p.get("quantity_base") or "0")) != 0
        ]
        if not positions:
            self.counters.add("close", "none")
            return
        position = self.rng.choice(positions)
        response = self.client.post(
            f"/v1/positions/{position['position_id']}/close",
            json={
                "fraction": self.rng.choice(("0.25", "0.5", "1")),
                "order_type": "market",
            },
            headers={"Idempotency-Key": self._key()},
        )
        self.counters.add("close", response.status_code)


def setup_tenant(
    base_url: str,
    tenant: rh_common.Tenant,
    rng: random.Random,
    counters: Counters,
) -> dict[str, Any]:
    """Provisions accounts, fake credentials and limits of a tenant.

    Args:
        base_url: Execution origin.
        tenant: Tenant.
        rng: Seeded generator.
        counters: Shared counters.

    Returns:
        Connected account ids.
    """
    connected = []
    with httpx.Client(
        base_url=base_url,
        timeout=60.0,
        headers={"Authorization": f"Bearer {tenant.token}"},
    ) as client:
        client.get("/v1/accounts").raise_for_status()
        venues = rng.sample(
            sorted(_FAKE_FIELDS), k=1 + (tenant.profile == "active")
        )
        for venue in venues:
            fields = {
                name: f"FAKE{secrets.token_hex(24)}"
                for name in _FAKE_FIELDS[venue]
            }
            if venue == "hyperliquid":
                fields["account_address"] = f"0x{secrets.token_hex(20)}"
            response = client.post(
                "/v1/accounts/connect/start",
                json={
                    "venue": venue,
                    "label": rng.choice(_LABELS),
                    "credentials": fields,
                    "withdrawal_permission_disabled": True,
                },
            )
            counters.add("connect", response.status_code)
            if response.status_code == 201:
                account_id = response.json()["account_id"]
                connected.append(account_id)
                verified = client.post(f"/v1/accounts/{account_id}/verify")
                counters.add("verify", verified.status_code)
        limits = {
            "max_open_positions": str(rng.choice((5, 8, 12))),
            "max_leverage": str(rng.choice((3, 5, 10))),
        }
        response = client.put(
            "/v1/risk/limits",
            json={
                "account_id": f"acct-paper-{tenant.tenant_id}",
                "limits": limits,
            },
        )
        counters.add("limits", response.status_code)
    return {"connected": connected}


def deploy(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    base_url: str,
    tenant: rh_common.Tenant,
    version_id: str,
    mode: str,
    instruments: Sequence[str],
    counters: Counters,
) -> str | None:
    """Binds a strategy version to the tenant's paper account.

    Args:
        base_url: Execution origin.
        tenant: Tenant.
        version_id: Strategy version.
        mode: ``PAPER`` or ``SHADOW``.
        instruments: Allowed instruments.
        counters: Shared counters.

    Returns:
        Deployment id, or ``None`` when refused.
    """
    with httpx.Client(
        base_url=base_url,
        timeout=60.0,
        headers={"Authorization": f"Bearer {tenant.token}"},
    ) as client:
        response = client.post(
            "/v1/deployments",
            json={
                "strategy_version_id": version_id,
                "account_id": f"acct-paper-{tenant.tenant_id}",
                "mode": mode,
                "limits": {
                    "max_notional": "20000",
                    "max_open_positions": 4,
                    "max_daily_loss": "2000",
                    "allowed_instruments": list(instruments),
                    "max_leverage": "3",
                },
                "sizing": {"model": "RISK_PCT", "risk_pct": "0.5"},
            },
        )
    counters.add("deploy", response.status_code)
    if response.status_code != 201:
        return None
    return str(response.json()["deployment_id"])


def send_signal(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    base_url: str,
    tenant: rh_common.Tenant,
    version_id: str,
    instrument: str,
    mark: decimal.Decimal,
    mode: str,
    rng: random.Random,
    counters: Counters,
) -> None:
    """Posts a strategy entry as the Market forwarder would, sometimes twice.

    Args:
        base_url: Execution origin.
        tenant: Tenant.
        version_id: Strategy version of a deployment.
        instrument: Instrument.
        mark: Current price.
        mode: ``PAPER`` or ``SHADOW``.
        rng: Seeded generator.
        counters: Shared counters.
    """
    direction = rng.choice(("LONG", "SHORT"))
    sign = 1 if direction == "LONG" else -1
    stop = mark * (1 - sign * _D(str(round(rng.uniform(0.01, 0.03), 4))))
    target = mark * (1 + sign * _D(str(round(rng.uniform(0.02, 0.06), 4))))
    body = {
        "signal_id": f"sig-{uuid.uuid4().hex}",
        "tenant_id": tenant.tenant_id,
        "strategy_version_id": version_id,
        "instrument_id": instrument,
        "direction": direction,
        "kind": "ENTRY_CONFIRMED",
        "mode": mode,
        "bar_close_ms": rh_common.now_ms() // 60_000 * 60_000,
        "entry_price": None,
        "stop_price": format(stop.quantize(_D("0.0001")).normalize(), "f"),
        "target_price": format(target.quantize(_D("0.0001")).normalize(), "f"),
    }
    with httpx.Client(base_url=base_url, timeout=60.0) as client:
        for _ in range(2 if rng.random() < 0.2 else 1):
            response = client.post(
                "/internal/v1/signals",
                json=body,
                headers={"X-Joseph-Service-Token": rh_common.SERVICE_TOKEN},
            )
            counters.add("signal", response.status_code)


def kill_switch(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    base_url: str,
    tenant: rh_common.Tenant,
    scope: str,
    target: str | None,
    engage: bool,
    cancel: bool,
    reason: str,
) -> int:
    """Engages or releases a kill switch.

    Args:
        base_url: Execution origin.
        tenant: Tenant.
        scope: ``GLOBAL``, ``ACCOUNT`` or ``STRATEGY``.
        target: Account or strategy version; ``None`` for GLOBAL.
        engage: Engage (else release).
        cancel: Cancel open orders on engage.
        reason: Audit reason.

    Returns:
        HTTP status.
    """
    response = httpx.post(
        f"{base_url}/v1/risk/kill-switch",
        json={
            "scope": scope,
            "target_id": target,
            "engage": engage,
            "cancel_open_orders": cancel,
            "flatten_positions": False,
            "reason": reason,
        },
        headers={"Authorization": f"Bearer {tenant.token}"},
        timeout=60.0,
    )
    return response.status_code


def run_activity(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    base_url: str,
    tenants: Sequence[rh_common.Tenant],
    instruments: Sequence[Instrument],
    actions: int,
    seed: int,
    workers: int = 4,
    deadline_s: float | None = None,
    pause_s: float = 0.0,
) -> dict[str, int]:
    """Runs manual trading for every tenant in parallel.

    Active tenants act most, casual ones less and bots not at all (their
    orders come from signals).

    Args:
        base_url: Execution origin.
        tenants: Tenants.
        instruments: Tradable instruments.
        actions: Total actions across tenants.
        seed: Generator seed.
        workers: Parallel tenants.
        deadline_s: Optional wall-clock budget.
        pause_s: Pause after each action of a tenant.

    Returns:
        Outcome counts.
    """
    counters = Counters()
    weights = {"active": 4, "casual": 1, "bot": 0}
    humans = [t for t in tenants if weights[t.profile]]
    total = sum(weights[t.profile] for t in humans) or 1
    stop_at = None if deadline_s is None else time.monotonic() + deadline_s

    def run(tenant: rh_common.Tenant, index: int) -> None:
        """Runs one tenant's share of the actions."""
        trader = Trader(
            base_url,
            tenant,
            random.Random(seed * 1000 + index),  # noqa: S311 - reproducible generated data, not security.
            instruments,
            counters,
        )
        try:
            for _ in range(actions * weights[tenant.profile] // total):
                if stop_at is not None and time.monotonic() > stop_at:
                    break
                try:
                    trader.step()
                except (httpx.HTTPError, ValueError) as err:
                    counters.add("error", type(err).__name__)
                time.sleep(pause_s)
        finally:
            trader.close()

    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        futures = [pool.submit(run, t, i) for i, t in enumerate(humans)]
        for future in futures:
            future.result()
    return dict(sorted(counters.actions.items()))


def burst(
    base_url: str,
    tenants: Sequence[rh_common.Tenant],
    instrument: Instrument,
    count: int,
    workers: int,
) -> list[str]:
    """Sends a burst of small PAPER market orders as fast as possible.

    Args:
        base_url: Execution origin.
        tenants: Tenants sending the burst.
        instrument: Instrument.
        count: Orders.
        workers: Concurrent requests.

    Returns:
        Idempotency keys sent (some may not have been answered).
    """
    keys = [f"rh-burst-{uuid.uuid4().hex}" for _ in range(count)]

    def send(index: int) -> None:
        """Sends one order of the burst."""
        tenant = tenants[index % len(tenants)]
        body = {
            "account_id": f"acct-paper-{tenant.tenant_id}",
            "instrument_id": instrument.instrument_id,
            "side": "buy" if index % 2 else "sell",
            "position_effect": "open",
            "order_type": "market",
            "quantity_base": _text(instrument.min_qty),
            "time_in_force": "IOC",
            "reduce_only": False,
            "leverage": "2",
            "mode": "PAPER",
            "source": "QUICK_TRADE",
        }
        try:
            httpx.post(
                f"{base_url}/v1/orders/intents",
                json=body,
                headers={
                    "Authorization": f"Bearer {tenant.token}",
                    "Idempotency-Key": keys[index],
                },
                timeout=10.0,
            )
        except httpx.HTTPError:
            return

    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        list(pool.map(send, range(count)))
    return keys


# --- Readback ----------------------------------------------------------------

# Fields that depend on the market gateway's marks or on read time.
_VOLATILE = {
    "equity",
    "available_margin",
    "unrealized_pnl",
    "mark_price",
    "liquidation_price",
    "margin_used",
    "notional",
    "as_of_ms",
    "updated_at_ms_read",
    "last_sync_ms",
    # Paper simulator cash lives in process memory (see the report gaps).
    "settled_cash",
    "unsettled_cash",
}


def _strip(value: Any) -> Any:
    """Drops gateway-dependent fields recursively.

    Args:
        value: JSON value.

    Returns:
        The value without volatile fields.
    """
    if isinstance(value, dict):
        return {k: _strip(v) for k, v in value.items() if k not in _VOLATILE}
    if isinstance(value, list):
        return [_strip(v) for v in value]
    return value


def snapshot(
    base_url: str, tenants: Sequence[rh_common.Tenant]
) -> dict[str, Any]:
    """Reads every tenant's state through the public API.

    Args:
        base_url: Execution origin.
        tenants: Tenants.

    Returns:
        Per tenant: accounts, summaries, capabilities statuses, orders by
        account and state, positions, fills, deployments, kill switches,
        limits and audit events with ``chain_valid``; gateway-dependent
        fields are dropped.
    """
    result: dict[str, Any] = {}
    for tenant in tenants:
        with httpx.Client(
            base_url=base_url,
            timeout=120.0,
            headers={"Authorization": f"Bearer {tenant.token}"},
        ) as client:
            accounts = client.get("/v1/accounts").json()["accounts"]
            state: dict[str, Any] = {"accounts": _strip(accounts)}
            orders = {}
            limits = {}
            for account in accounts:
                account_id = account["account_id"]
                for order_state in ALL_STATES:
                    rows = client.get(
                        "/v1/orders",
                        params={"account_id": account_id, "state": order_state},
                    ).json()["orders"]
                    if rows:
                        orders[f"{account_id}/{order_state}"] = sorted(
                            rows, key=lambda o: o["order_id"]
                        )
                limits[account_id] = client.get(
                    "/v1/risk/limits", params={"account_id": account_id}
                ).json()
            state["orders"] = orders
            state["limits"] = limits
            state["positions"] = _strip(
                sorted(
                    client.get("/v1/positions").json()["positions"],
                    key=lambda p: p["position_id"],
                )
            )
            state["fills"] = client.get("/v1/fills").json()["fills"]
            state["deployments"] = client.get("/v1/deployments").json()
            state["kill_switches"] = client.get("/v1/risk/kill-switch").json()
            audit = client.get(
                "/v1/audit/events", params={"limit": "1000"}
            ).json()
            state["audit_events"] = audit["events"]
            state["chain_valid"] = audit["chain_valid"]
        result[tenant.tenant_id] = state
    return result


def summarize(snap: Mapping[str, Any]) -> dict[str, Any]:
    """Counts the contents of a snapshot.

    Args:
        snap: Output of ``snapshot``.

    Returns:
        Totals across tenants and whether every chain verifies.
    """
    totals = {
        "tenants": len(snap),
        "accounts": 0,
        "orders": 0,
        "positions": 0,
        "fills": 0,
        "audit_events": 0,
        "chains_valid": all(s["chain_valid"] for s in snap.values()),
    }
    for state in snap.values():
        totals["accounts"] += len(state["accounts"])
        totals["orders"] += sum(len(v) for v in state["orders"].values())
        totals["positions"] += len(state["positions"])
        totals["fills"] += len(state["fills"])
        totals["audit_events"] += len(state["audit_events"])
    return totals


def compare(
    left: Mapping[str, Any],
    right: Mapping[str, Any],
    appended_audit: bool = False,
) -> dict[str, Any]:
    """Compares two snapshots section by section.

    Args:
        left: Earlier snapshot.
        right: Later snapshot.
        appended_audit: Accept audit events added after ``left`` (a writer
            kept running), as long as every earlier event is unchanged.

    Returns:
        ``equal``, the differing ``tenant/section`` names and the actions of
        appended audit events.
    """
    different = []
    appended: dict[str, int] = {}
    for tenant in sorted(set(left) | set(right)):
        lhs = left.get(tenant, {})
        rhs = right.get(tenant, {})
        for section in sorted(set(lhs) | set(rhs)):
            if lhs.get(section) == rhs.get(section):
                continue
            if appended_audit and section in ("audit_events", "chain_valid"):
                later = {e["event_id"]: e for e in rhs.get("audit_events", [])}
                kept = all(
                    later.get(e["event_id"]) == e
                    for e in lhs.get("audit_events", [])[:-50]
                )
                for event in rhs.get("audit_events", []):
                    if event not in lhs.get("audit_events", []):
                        action = event["action"]
                        appended[action] = appended.get(action, 0) + 1
                if kept and rhs.get("chain_valid"):
                    continue
            different.append(f"{tenant}/{section}")
    return {
        "equal": not different,
        "different": different,
        "appended": appended,
    }


def duplicate_check(db: rh_common.Database) -> dict[str, Any]:
    """Looks for duplicate orders and over-filled orders in the database.

    Args:
        db: Execution database.

    Returns:
        Intents with more than one primary order, orders whose fills
        exceed their quantity, and duplicate client order ids.
    """
    multi = rh_common.query(
        db,
        "SELECT intent_id, COUNT(*) FROM orders WHERE role = 'PRIMARY' "
        "GROUP BY intent_id HAVING COUNT(*) > 1",
    )
    client_ids = rh_common.query(
        db,
        "SELECT account_id, client_order_id, COUNT(*) FROM orders "
        "GROUP BY account_id, client_order_id HAVING COUNT(*) > 1",
    )
    fills = rh_common.query(
        db,
        "SELECT o.order_id, o.quantity_base, f.quantity_base FROM orders o "
        "JOIN fills f ON f.order_id = o.order_id",
    )
    filled: dict[str, decimal.Decimal] = {}
    quantity: dict[str, decimal.Decimal] = {}
    for order_id, order_qty, fill_qty in fills:
        filled[order_id] = filled.get(order_id, _D(0)) + _D(fill_qty)
        quantity[order_id] = _D(order_qty)
    over = [k for k, v in filled.items() if v > quantity[k]]
    return {
        "intents_with_several_primaries": len(multi),
        "duplicate_client_order_ids": len(client_ids),
        "overfilled_orders": len(over),
        "examples": [list(m) for m in multi[:5]] + over[:5],
    }


def burst_outcome(
    db: rh_common.Database, keys: Sequence[str]
) -> dict[str, Any]:
    """Reports what became of a burst's intents.

    Args:
        db: Execution database.
        keys: Idempotency keys of the burst.

    Returns:
        Intents stored, orders by state, primaries per intent and pending
        SUBMIT outbox items of the burst.
    """
    rows = rh_common.query(
        db,
        "SELECT i.idempotency_key, o.state, o.order_id FROM order_intents i "
        "LEFT JOIN orders o "
        "ON o.intent_id = i.intent_id AND o.role = 'PRIMARY' "
        "WHERE i.idempotency_key LIKE 'rh-burst-%'",
    )
    wanted = set(keys)
    mine = [r for r in rows if r[0] in wanted]
    states: dict[str, int] = {}
    per_intent: dict[str, int] = {}
    order_ids = set()
    for key, state, order_id in mine:
        label = str(state) if state else "BLOCKED_BY_RISK"
        states[label] = states.get(label, 0) + 1
        per_intent[key] = per_intent.get(key, 0) + (order_id is not None)
        if order_id:
            order_ids.add(order_id)
    pending = rh_common.query(
        db,
        "SELECT aggregate_id FROM outbox WHERE kind = 'SUBMIT' "
        "AND status = 'PENDING'",
    )
    return {
        "sent": len(keys),
        "intents_stored": len(per_intent),
        "orders_by_state": states,
        "max_primaries_per_intent": max(per_intent.values(), default=0),
        "pending_submits": sum(1 for (a,) in pending if a in order_ids),
    }
