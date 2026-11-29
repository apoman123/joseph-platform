# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Unit tests for previews, vault, step-up, config, logging, metrics, hub."""

from __future__ import annotations

import asyncio
import base64
import dataclasses
import decimal
import logging
from collections.abc import Callable
from typing import TypeAlias

import pytest

from joseph_execution.adapters import step_up
from joseph_execution.adapters import vault
from joseph_execution.domain import enums
from joseph_execution.domain import errors
from joseph_execution.domain import intents
from joseph_execution.domain import market
from joseph_execution.oms import preview
from joseph_execution.platform import clock as clock_lib
from joseph_execution.platform import config
from joseph_execution.platform import logging as log_lib
from joseph_execution.platform import metrics
from joseph_execution.platform import streams

_Decimal = decimal.Decimal
BTC = "mock:perp:BTCUSD"
META = market.InstrumentMeta(
    BTC,
    "mock",
    _Decimal("0.5"),
    _Decimal("0.001"),
    _Decimal("0.001"),
    enums.InstrumentStatus.TRADING,
)
_Validate: TypeAlias = Callable[[str, str, object], None]


def _req(**overrides: object) -> intents.OrderIntentRequest:
    """Builds a limit request off the ``META`` lot and tick grid.

    Args:
        **overrides: Request fields that replace the defaults.

    Returns:
        By default a paper GTC limit buy of 0.0109 BTC at 100.26, 2x.
    """
    fields: dict[str, object] = {
        "account_id": "a",
        "instrument_id": BTC,
        "side": enums.OrderSide.BUY,
        "position_effect": enums.PositionEffect.OPEN,
        "order_type": enums.OrderType.LIMIT,
        "quantity_base": _Decimal("0.0109"),
        "time_in_force": enums.TimeInForce.GTC,
        "reduce_only": False,
        "mode": enums.OrderMode.PAPER,
        "source": enums.IntentSource.MANUAL_TICKET,
        "limit_price": _Decimal("100.26"),
        "leverage": _Decimal(2),
    }
    fields.update(overrides)
    return intents.OrderIntentRequest(**fields)  # type: ignore[arg-type]  # dict[str, object] holds each field's own type


def test_normalize_floors_quantity_and_rounds_prices() -> None:
    """Quantities round down to the lot; prices to the nearest tick."""
    req = _req(
        bracket=intents.Bracket(
            stop_loss=intents.StopLossSpec(_Decimal("95.1")),
            take_profit=(intents.TakeProfitSpec(_Decimal("110.3")),),
        )
    )
    normalized, warnings = preview.normalize(req, META)
    assert normalized.quantity_base == _Decimal("0.010")
    assert normalized.limit_price == _Decimal("100.5")
    assert normalized.bracket.stop_loss is not None
    assert normalized.bracket.stop_loss.trigger == _Decimal(95)
    assert normalized.bracket.take_profit[0].trigger == _Decimal("110.5")
    assert len(warnings) == 4


def test_normalize_rejects_zero_quantity() -> None:
    """A quantity below one lot is rejected, not rounded up."""
    with pytest.raises(errors.ExecutionError) as info:
        preview.normalize(_req(quantity_base=_Decimal("0.0004")), META)
    assert info.value.code == "INVALID_LOT_SIZE"


def test_book_walk_of_nothing_fills_nothing() -> None:
    """A zero or negative quantity has no average price; it never raises."""
    book = market.BookView(
        BTC, ((_Decimal(99), _Decimal(1)),), ((_Decimal(100), _Decimal(1)),), 1
    )
    for side in enums.OrderSide:
        assert book.walk(side, _Decimal(0)) is None
        assert book.walk(side, _Decimal(-1)) is None
        assert book.slippage_pct(side, _Decimal(0)) is None
    assert book.walk(enums.OrderSide.BUY, _Decimal("0.5")) == _Decimal(100)


def test_estimates() -> None:
    """Estimates walk the book, price fees and skip margin for reduce-only."""
    book = market.BookView(
        BTC,
        ((_Decimal(99), _Decimal(1)),),
        ((_Decimal(100), _Decimal("0.5")), (_Decimal(102), _Decimal(10))),
        1,
    )
    fees = preview.FeeSchedule()
    market_estimate = preview.estimate(
        _req(
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            quantity_base=_Decimal(1),
            time_in_force=enums.TimeInForce.IOC,
        ),
        META,
        None,
        book,
        fees,
        now_ms=0,
    )
    assert market_estimate.reference_price == _Decimal(101)
    assert market_estimate.slippage_pct == _Decimal(1)
    assert market_estimate.fee == _Decimal(101) * _Decimal(5) / _Decimal(10000)
    maker = preview.estimate(
        _req(
            time_in_force=enums.TimeInForce.POST_ONLY,
            quantity_base=_Decimal(1),
            limit_price=_Decimal(100),
        ),
        META,
        None,
        None,
        fees,
        now_ms=0,
    )
    assert maker.fee == _Decimal("0.02")
    reduce = preview.estimate(
        _req(
            reduce_only=True,
            position_effect=enums.PositionEffect.CLOSE,
            side=enums.OrderSide.SELL,
            quantity_base=_Decimal(1),
            limit_price=_Decimal(100),
        ),
        META,
        None,
        None,
        fees,
        now_ms=0,
    )
    assert reduce.margin_required == 0
    unknown = preview.estimate(
        _req(
            order_type=enums.OrderType.MARKET,
            limit_price=None,
            time_in_force=enums.TimeInForce.IOC,
        ),
        META,
        None,
        None,
        fees,
        now_ms=0,
    )
    assert unknown.notional is None


def test_preview_token_binding_tamper_and_expiry() -> None:
    """Tokens bind tenant and parameters and expire."""
    signer = preview.PreviewSigner(b"secret", ttl_ms=1000)
    req = _req(quantity_base=_Decimal("0.01"), limit_price=_Decimal(100))
    token, expires = signer.sign("t", req, 0)
    assert expires == 1000
    signer.verify("t", req, token, 500)
    for bad_req, tenant in (
        (dataclasses.replace(req, quantity_base=_Decimal("0.02")), "t"),
        (req, "other"),
    ):
        with pytest.raises(errors.ExecutionError) as info:
            signer.verify(tenant, bad_req, token, 500)
        assert info.value.code == "PREVIEW_REQUIRED"
    with pytest.raises(errors.ExecutionError) as info:
        signer.verify("t", req, token, 1001)
    assert info.value.code == "PREVIEW_EXPIRED"
    with pytest.raises(errors.ExecutionError):
        signer.verify("t", req, "garbage", 0)


def test_vault_round_trip_tamper_and_repr() -> None:
    """Envelopes decrypt only intact and never expose key material."""
    seen: list[str] = []
    box = vault.AesGcmVault(b"m" * 32, on_secret=seen.append)
    envelope = box.seal({"api_key": "AKIA123", "api_secret": "s3cr3t-value"})
    assert "s3cr3t-value" not in str(envelope)
    assert box.open(envelope) == {
        "api_key": "AKIA123",
        "api_secret": "s3cr3t-value",
    }
    assert "s3cr3t-value" in seen
    broken = dict(envelope)
    raw = bytearray(base64.urlsafe_b64decode(broken["ciphertext"]))
    raw[0] ^= 1
    broken["ciphertext"] = base64.urlsafe_b64encode(bytes(raw)).decode()
    with pytest.raises(errors.ExecutionError):
        box.open(broken)
    with pytest.raises(errors.ExecutionError):
        vault.AesGcmVault(b"x" * 32).open(envelope)
    assert "REDACTED" in repr(box)
    with pytest.raises(ValueError):
        vault.AesGcmVault(b"short")


def test_totp_step_up() -> None:
    """TOTP codes verify within one step and fail closed without a secret."""
    clock = clock_lib.ManualClock(1_700_000_000_000)
    verifier = step_up.TotpStepUpVerifier("JBSWY3DPEHPK3PXP", clock)
    code = step_up.totp("JBSWY3DPEHPK3PXP", clock.now_ms())
    assert verifier.verify("u", code)
    clock.advance(30_000)
    assert verifier.verify("u", code)
    clock.advance(90_000)
    assert not verifier.verify("u", code)
    assert not verifier.verify("u", "abcdef")
    assert not step_up.TotpStepUpVerifier(None, clock).verify("u", code)


def test_config_parsing_and_production_requirements() -> None:
    """Settings parse tokens and refuse insecure production defaults."""
    dev = config.from_env({"JOSEPH_ENV": "development"})
    assert dev.live_trading_enabled is False
    assert "dev-local-token" in dev.dev_tokens
    assert len(dev.vault_master_key) == 32
    assert "secret" not in repr(dev).lower().replace("secrets=[redacted]", "")
    with pytest.raises(ValueError):
        config.from_env({"JOSEPH_ENV": "production"})
    prod = config.from_env(
        {
            "JOSEPH_ENV": "production",
            "JOSEPH_VAULT_MASTER_KEY": base64.b64encode(b"k" * 32).decode(),
        }
    )
    assert prod.dev_tokens == {}
    assert prod.service_token is None
    with pytest.raises(ValueError):
        config.parse_tokens("only-token")
    live = config.from_env({"JOSEPH_LIVE_TRADING_ENABLED": "TRUE"})
    assert live.live_trading_enabled
    with pytest.raises(ValueError):
        config.from_env({"JOSEPH_MARKET_GATEWAY": "magic"})


@pytest.mark.parametrize("environment", ["development", "production"])
@pytest.mark.parametrize(
    "raw_key",
    [
        "change-me-base64-32-bytes",
        "invalid-\N{GREEK SMALL LETTER PI}-key-material",
        "!!!" + base64.b64encode(b"k" * 32).decode(),
        base64.b64encode(b"k" * 16).decode(),
        base64.b64encode(b"k" * 24).decode(),
        base64.b64encode(b"k" * 31).decode(),
        base64.b64encode(b"k" * 33).decode(),
    ],
)
def test_invalid_vault_key_names_setting_without_exposing_secret(
    environment: str, raw_key: str
) -> None:
    """Invalid vault keys fail early with an actionable, secret-free error."""
    with pytest.raises(
        ValueError, match=r"JOSEPH_VAULT_MASTER_KEY.*exactly 32 bytes"
    ) as failure:
        config.from_env(
            {
                "JOSEPH_ENV": environment,
                "JOSEPH_VAULT_MASTER_KEY": raw_key,
            }
        )
    assert raw_key not in str(failure.value)


def test_log_redaction(caplog: pytest.LogCaptureFixture) -> None:
    """Registered secrets and secret-like patterns never reach logs."""
    registry = log_lib.SecretRegistry()
    registry.add("my-super-secret")
    logger = logging.getLogger("joseph.test.redaction")
    logger.addFilter(log_lib.RedactingFilter(registry))
    with caplog.at_level(logging.INFO, logger="joseph.test.redaction"):
        logger.info("value=%s auth=%s", "my-super-secret", "Bearer abc.def-123")
        logger.info("api_secret=hunter22 token: xyz123")
    text = caplog.text
    assert "my-super-secret" not in text
    assert "abc.def-123" not in text
    assert "hunter22" not in text
    assert "xyz123" not in text
    assert text.count("[REDACTED]") >= 4


def test_metrics_render() -> None:
    """Metrics render in Prometheus format including required series."""
    registry = metrics.MetricsRegistry()
    registry.increment("risk_block_total", {"decision": "BLOCK"})
    registry.increment("risk_block_total", {"decision": "BLOCK"})
    registry.gauge("reconcile_lag_ms", 12.5)
    text = registry.render()
    assert 'joseph_risk_block_total{decision="BLOCK"} 2.0' in text
    assert "joseph_reconcile_lag_ms 12.5" in text
    assert "joseph_order_unknown_total 0" in text
    assert registry.value("risk_block_total", {"decision": "BLOCK"}) == 2


async def test_stream_hub_tenant_isolation_and_replay(
    contract_validate: _Validate,
) -> None:
    """Hub sequences per tenant, isolates tenants and bounds replay."""
    hub = streams.UserStreamHub(clock_lib.ManualClock(), retention=3)
    sub_a = hub.subscribe("a")
    sub_b = hub.subscribe("b")
    for n in range(5):
        hub.publish("a", "order.updated", "orders", {"n": n}, "acct-a")
    hub.publish("b", "order.updated", "orders", {"n": 0}, "acct-b")
    assert sub_a.queue.qsize() == 5
    assert sub_b.queue.qsize() == 1
    envelope = await asyncio.wait_for(sub_a.queue.get(), 1)
    contract_validate(
        "stream.schema.json",
        "StreamEnvelope",
        envelope,
    )
    assert hub.current_sequence("a") == 5
    assert hub.current_sequence("b") == 1
    replay = hub.replay(sub_a, 3)
    assert replay is not None
    assert [e["sequence"] for e in replay] == [4, 5]
    assert hub.replay(sub_a, 0) is None
    assert hub.replay(sub_a, 5) == []
    sub_a.account_id = "acct-x"
    assert hub.replay(sub_a, 3) == []
    hub.unsubscribe(sub_b)
    hub.publish("b", "order.updated", "orders", {}, None)
    assert sub_b.queue.qsize() == 1


def test_stream_hub_requires_snapshot_after_restart() -> None:
    """A last_sequence newer than the newest one means the server restarted.

    Sequences live in memory and begin again at 0, so a client that saw
    sequence 7 before the restart must refetch snapshots, not wait for an
    empty replay.
    """
    hub = streams.UserStreamHub(clock_lib.ManualClock())
    sub = hub.subscribe("a")
    assert hub.replay(sub, 7) is None
    for n in range(3):
        hub.publish("a", "order.updated", "orders", {"n": n}, None)
    assert hub.replay(sub, 7) is None
    assert hub.replay(sub, 3) == []
