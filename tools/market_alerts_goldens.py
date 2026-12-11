# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Records Python Market alert API responses as goldens for the Rust service.

Runs the Python Market application in process on the DEMO venue with a
fixed clock and fake channel credentials (nothing is contacted), then
replays a sequence of ``/v1/alerts/*`` and ``/v1/script-alerts`` requests,
advancing the clock by ``STEP_MS`` before each, and writes each response to
``crates/market-engine/fixtures/v1/alerts-cases.json``. Random ids (alert
job ids and test delivery ids) become placeholders such as ``{job:0}``,
which later requests reference; trace ids are removed. The Rust test
``tests/alerts_api.rs`` replays the same requests against the Rust service
and compares.

It also writes ``crates/market-engine/fixtures/alerts/webpush-vector.json``:
an ``aes128gcm`` Web Push body that ``http_ece`` (what ``pywebpush`` uses)
encrypts from fixed test keys and salt, which the Rust encryption must
reproduce byte for byte.

Run from the repository root::

    uv run --project joseph-market-engine \
        python tools/market_alerts_goldens.py
    uv run --project joseph-market-engine \
        python tools/market_alerts_goldens.py --check
"""

from __future__ import annotations

import argparse
import base64
import dataclasses
import json
import pathlib
import sys
from typing import Any

import http_ece
from cryptography.hazmat.primitives import serialization
from cryptography.hazmat.primitives.asymmetric import ec
from fastapi import testclient

from joseph import bootstrap
from joseph.domain import clock
from joseph.platform import config

ROOT = pathlib.Path(__file__).resolve().parents[1]
FIXTURES = ROOT / "crates" / "market-engine" / "fixtures"
NOW_MS = 1_795_538_833_250
"""Fixed service clock: Tuesday 24 Nov 2026, inside the XNYS session."""
STEP_MS = 1_000
"""Clock advance before each request."""
TOKENS = {"t1": "alerts-token-1", "t2": "alerts-token-2"}
"""Bearer tokens of the two tenants."""
SETTINGS = {
    "JOSEPH_TELEGRAM_BOT_TOKEN": "000000:goldens-fake-bot-token",
    "JOSEPH_WEBHOOK_SECRET": "goldens-fake-webhook-secret",
}
"""Fake credentials that configure TELEGRAM and WEBHOOK."""

_ALERT = {
    "script_id": "builtin:channel",
    "version": 0,
    "instrument_id": "mock:perp:BTCUSD",
    "tf": "1m",
    "history_bars": 20,
    "inputs": {"lower": 0, "upper": 1e12, "condition": "inside"},
}
"""A valid alert job body (disabled, so no pass evaluates it)."""
_PRICE = {
    "condition": "price",
    "price": {"operator": "crossing_up", "value": "100.50"},
    "frequency": "only_once",
    "instrument_id": "mock:perp:BTCUSD",
    "tf": "5m",
    "message": "{{ticker}} crossed {{close}}",
}
"""A valid quick price alert body (disabled)."""
_SMA = {
    "script_id": "builtin:sma",
    "version": 0,
    "instrument_id": "mock:perp:BTCUSD",
    "tf": "1m",
    "history_bars": 20,
    "inputs": {"length": 2},
}
"""A script alert body on the built-in SMA indicator (disabled)."""
_ENDPOINT = "https://fcm.googleapis.com/fcm/send/goldens"
_DEVICE = "device-" + "0" * 32
_QUIET = {"start": "22:00", "end": "07:30", "tz": "Asia/Taipei"}

CASES: list[tuple[str, str, str | None, Any]] = [
    ("GET", "/v1/alerts/subscriptions", None, None),
    ("GET", "/v1/alerts/subscriptions", "t1", None),
    (
        "PUT",
        "/v1/alerts/subscriptions/tg-main",
        "t1",
        {
            "channel": "TELEGRAM",
            "target": " @joseph_alerts ",
            "kinds": ["CUSTOM_ALERT"],
            "quiet_hours": _QUIET,
        },
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/hook-1",
        "t1",
        {
            "subscription_id": "hook-1",
            "channel": "WEBHOOK",
            "target": "https://hooks.example.test/joseph",
            "min_severity": "WARNING",
            "strategy_ids": ["builtin:channel", "builtin:ema"],
            "quiet_hours": None,
        },
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/mail-1",
        "t1",
        {"channel": "EMAIL", "target": "trader@example.test"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/tg-main",
        "t2",
        {"channel": "TELEGRAM", "target": "-100123"},
    ),
    ("PUT", "/v1/alerts/subscriptions/Bad_Id", "t1", {"channel": "EMAIL"}),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"subscription_id": "a2", "channel": "EMAIL", "target": "a@b.co"},
    ),
    ("PUT", "/v1/alerts/subscriptions/a1", "t1", {"channel": "SMS"}),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "TELEGRAM", "target": "@x"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "WHATSAPP", "target": "+0123"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "LINE", "target": "U123"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "WEBHOOK", "target": "http://hooks.example.test"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "EMAIL", "target": "a@b.co", "min_severity": "HIGH"},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {
            "channel": "EMAIL",
            "target": "a@b.co",
            "quiet_hours": {
                "start": "22:00",
                "end": "07:00",
                "tz": "Mars/Base",
            },
        },
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {
            "channel": "EMAIL",
            "target": "a@b.co",
            "quiet_hours": {"start": "late", "end": "07:00"},
        },
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/a1",
        "t1",
        {"channel": "EMAIL", "target": "a@b.co", "kinds": ["WATCHING_AOI"]},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/push-1",
        "t1",
        {"channel": "WEB_PUSH", "target": _DEVICE},
    ),
    (
        "PUT",
        "/v1/alerts/subscriptions/push-1",
        "t1",
        {
            "channel": "WEB_PUSH",
            "target": _DEVICE,
            "web_push": {
                "endpoint": "https://push.example.test/x",
                "keys": {"p256dh": "AA", "auth": "AA"},
            },
        },
    ),
    ("PUT", "/v1/alerts/subscriptions/a1", "t1", ["not", "an", "object"]),
    ("GET", "/v1/alerts/subscriptions", "t1", None),
    ("GET", "/v1/alerts/subscriptions", "t2", None),
    ("POST", "/v1/alerts/subscriptions/tg-main/test", "t1", None),
    ("GET", "/v1/alerts/deliveries/{delivery:0}", "t1", None),
    ("GET", "/v1/alerts/deliveries/{delivery:0}", "t2", None),
    ("POST", "/v1/alerts/subscriptions/mail-1/test", "t1", None),
    ("POST", "/v1/alerts/subscriptions/missing/test", "t1", None),
    ("GET", "/v1/alerts/deliveries/dlv-missing", "t1", None),
    ("DELETE", "/v1/alerts/subscriptions/mail-1", "t1", None),
    ("DELETE", "/v1/alerts/subscriptions/mail-1", "t1", None),
    ("DELETE", "/v1/alerts/subscriptions/tg-main", "t2", None),
    ("GET", "/v1/script-alerts", None, None),
    ("GET", "/v1/script-alerts", "t1", None),
    ("POST", "/v1/script-alerts", "t1", _ALERT),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "subscription_ids": ["tg-main", "hook-1"]},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_ALERT, "version": 1}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "script_id": "builtin:price"},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "inputs": {"level": 1}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "subscription_ids": ["tg-main", "mail-1"]},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_ALERT, "surprise": True}),
    ("POST", "/v1/script-alerts", "t1", {**_ALERT, "history_bars": 1}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "script_id": "builtin:nothing"},
    ),
    (
        "PUT",
        "/v1/script-alerts/{job:0}",
        "t1",
        {**_ALERT, "history_bars": 30, "subscription_ids": ["hook-1"]},
    ),
    ("PUT", "/v1/script-alerts/{job:0}", "t2", _ALERT),
    ("PUT", "/v1/script-alerts/missing", "t1", _ALERT),
    ("GET", "/v1/script-alerts", "t1", None),
    ("GET", "/v1/script-alerts", "t2", None),
    ("DELETE", "/v1/script-alerts/{job:1}", "t2", None),
    ("DELETE", "/v1/script-alerts/{job:1}", "t1", None),
    ("DELETE", "/v1/script-alerts/{job:1}", "t1", None),
    ("GET", "/v1/script-alerts", "t1", None),
    ("POST", "/v1/script-alerts", "t1", _PRICE),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "price": None}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "script_id": "builtin:channel"},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "inputs": {"a": 1}}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "price": _PRICE["price"]},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "enabled": True, "expires_ms": NOW_MS},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "frequency": "hourly"}),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "condition": "line"}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "price": {"operator": "crossing", "value": "1e3"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "price": {"operator": "above", "value": "1"}},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "message": "x" * 1001}),
    ("POST", "/v1/script-alerts", "t1", {**_PRICE, "expires_ms": -1}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {
            **_ALERT,
            "frequency": "once_per_bar",
            "expires_ms": NOW_MS + 86_400_000,
            "message": "{{ticker}} inside on {{interval}}",
        },
    ),
    (
        "PUT",
        "/v1/script-alerts/{job:3}",
        "t1",
        {
            **_PRICE,
            "price": {"operator": "less_than", "value": "7", "source": "hl2"},
            "frequency": "every_time",
        },
    ),
    ("GET", "/v1/script-alerts", "t1", None),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {
            **_SMA,
            "study": {
                "kind": "plot",
                "plot": "SMA",
                "operator": "crossing_up",
                "value": "64000.50",
            },
            "sound": {"tone": "harp", "repeat": 3},
        },
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {
            **_SMA,
            "study": {
                "kind": "plot",
                "plot": "SMA",
                "operator": "crossing",
                "other_plot": "SMA",
            },
        },
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "study": {"kind": "alertcondition", "name": "Inside"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "study": {"kind": "alert"}, "sound": {"repeat": 0}},
    ),
    (
        "PUT",
        "/v1/script-alerts/{job:5}",
        "t1",
        {**_ALERT, "study": {"kind": "alert"}, "sound": {"tone": "alarm"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "sound": {"tone": "ping"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_PRICE, "study": {"kind": "alert"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_SMA, "study": {"kind": "plot", "plot": "SMA", "value": "1"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {
            **_SMA,
            "study": {
                "kind": "plot",
                "plot": "SMA",
                "operator": "crossing",
                "value": "1",
                "other_plot": "SMA",
            },
        },
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "study": {"kind": "alertcondition"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "study": {"kind": "alert", "plot": "SMA"}},
    ),
    ("POST", "/v1/script-alerts", "t1", {**_ALERT, "study": {"kind": "x"}}),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "study": {"kind": "alert", "extra": 1}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {
            **_SMA,
            "study": {
                "kind": "plot",
                "plot": "SMA",
                "operator": "crossing",
                "value": "1e3",
            },
        },
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "sound": {"tone": "bell"}},
    ),
    (
        "POST",
        "/v1/script-alerts",
        "t1",
        {**_ALERT, "sound": {"repeat": 101}},
    ),
    ("GET", "/v1/script-alerts", "t1", None),
]
"""Requests in order: method, path (with placeholders), tenant, body."""


def _ids(value: Any, found: list[tuple[str, str]]) -> None:
    """Collects new random ids of a response as ``(kind, id)`` pairs.

    Args:
        value: Decoded response body.
        found: Pairs collected so far, in order of appearance.
    """
    if isinstance(value, list):
        for item in value:
            _ids(item, found)
        return
    if not isinstance(value, dict):
        return
    job_id = value.get("job_id")
    if isinstance(job_id, str) and ("job", job_id) not in found:
        found.append(("job", job_id))
    delivery_id = value.get("delivery_id")
    if (
        isinstance(delivery_id, str)
        and delivery_id.startswith("test-")
        and ("delivery", delivery_id) not in found
    ):
        found.append(("delivery", delivery_id))


def _placeholders(found: list[tuple[str, str]]) -> dict[str, str]:
    """Names collected ids ``{job:N}`` and ``{delivery:N}`` by kind order.

    Args:
        found: ``(kind, id)`` pairs in order of appearance.

    Returns:
        Actual id to placeholder.
    """
    names: dict[str, str] = {}
    counts: dict[str, int] = {}
    for kind, value in found:
        index = counts.get(kind, 0)
        counts[kind] = index + 1
        names[value] = f"{{{kind}:{index}}}"
    return names


def _normalize(value: Any, names: dict[str, str]) -> Any:
    """Replaces actual ids by placeholders and drops trace ids.

    Args:
        value: Decoded body.
        names: Actual id to placeholder.

    Returns:
        The normalized body.
    """
    if isinstance(value, list):
        return [_normalize(item, names) for item in value]
    if isinstance(value, dict):
        return {
            key: _normalize(item, names)
            for key, item in value.items()
            if key != "trace_id"
        }
    if isinstance(value, str):
        return names.get(value, value)
    return value


def build_cases() -> list[dict[str, Any]]:
    """Replays ``CASES`` against the Python application.

    Returns:
        One record per request: method, path, tenant, request body,
        status and normalized response body.
    """
    settings = dataclasses.replace(
        config.Settings.from_env(
            {
                "JOSEPH_ENABLED_VENUES": "mock",
                "JOSEPH_DEMO_ONLY": "true",
                "JOSEPH_DATABASE_URL": "sqlite://",
                "JOSEPH_TRADE_RECORDING": "false",
                "JOSEPH_STRATEGY_ACTIVATIONS_ENABLED": "false",
                **SETTINGS,
            }
        ),
        dev_tokens=config.parse_dev_tokens(
            ",".join(f"{token}:{tenant}:u" for tenant, token in TOKENS.items())
        ),
    )
    now = clock.ManualClock(NOW_MS)
    container = bootstrap.build_container(settings, clock=now)
    records: list[dict[str, Any]] = []
    found: list[tuple[str, str]] = []
    with testclient.TestClient(
        bootstrap.create_application(container)
    ) as client:
        for method, template, tenant, body in CASES:
            # Every request runs one second later, so jobs have distinct
            # creation times and a deterministic list order.
            now.advance(STEP_MS)
            names = _placeholders(found)
            path = template
            for actual, name in names.items():
                path = path.replace(name, actual)
            headers = (
                {"Authorization": f"Bearer {TOKENS[tenant]}"} if tenant else {}
            )
            response = client.request(
                method,
                path,
                headers=headers,
                json=body,
            )
            decoded = response.json() if response.content else None
            _ids(decoded, found)
            records.append(
                {
                    "method": method,
                    "path": template,
                    "tenant": tenant,
                    "body": body,
                    "status": response.status_code,
                    "response": _normalize(decoded, _placeholders(found)),
                }
            )
    return records


def _b64(value: bytes) -> str:
    """Encodes unpadded base64url.

    Args:
        value: Raw bytes.

    Returns:
        Text.
    """
    return base64.urlsafe_b64encode(value).decode().rstrip("=")


def build_vector() -> dict[str, str]:
    """Encrypts a two-record body with ``http_ece`` from fixed keys.

    Returns:
        The inputs, the ECDH secret and the body; private keys are left out.
    """
    curve = ec.SECP256R1()
    server = ec.derive_private_key(int("12" * 32, 16), curve)
    browser = ec.derive_private_key(int("fe" * 32, 16), curve)

    def public(key: ec.EllipticCurvePrivateKey) -> bytes:
        """Returns the uncompressed point of a key.

        Args:
            key: Private key.

        Returns:
            65 bytes.
        """
        return key.public_key().public_bytes(
            serialization.Encoding.X962,
            serialization.PublicFormat.UncompressedPoint,
        )

    salt = bytes(range(16))
    auth = bytes(range(100, 116))
    plain = ("Joseph alert é " * 400).encode()
    body = http_ece.encrypt(
        plain,
        salt=salt,
        private_key=server,
        dh=public(browser),
        auth_secret=auth,
        version="aes128gcm",
    )
    return {
        "note": "http_ece encrypt(version='aes128gcm', rs=4096) with fixed "
        "test keys; the private keys are not stored",
        "plaintext": _b64(plain),
        "salt": _b64(salt),
        "auth": _b64(auth),
        "ua_public": _b64(public(browser)),
        "as_public": _b64(public(server)),
        "ecdh_secret": _b64(server.exchange(ec.ECDH(), browser.public_key())),
        "body": _b64(body),
    }


def main() -> int:
    """Writes the goldens, or with ``--check`` compares them.

    Returns:
        Process exit status: 1 when ``--check`` finds a difference.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    documents = {
        FIXTURES / "v1" / "alerts-cases.json": {
            "now_ms": NOW_MS,
            "step_ms": STEP_MS,
            "tokens": TOKENS,
            "cases": build_cases(),
        },
        FIXTURES / "alerts" / "webpush-vector.json": build_vector(),
    }
    stale = []
    for path, document in documents.items():
        text = json.dumps(document, indent=2, ensure_ascii=False) + "\n"
        if args.check:
            if not path.exists() or path.read_text() != text:
                stale.append(path.name)
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
    if stale:
        print("stale goldens: " + ", ".join(stale), file=sys.stderr)  # noqa: T201 - CLI script output
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
