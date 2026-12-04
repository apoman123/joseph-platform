# SPDX-License-Identifier: AGPL-3.0-only
"""Generates cross-language test vectors from the Python execution engine."""

import decimal
import json
import sys

from joseph_execution.adapters.paper import PaperTradingAdapter  # noqa: F401 - import check only
from joseph_execution.domain import accounts
from joseph_execution.domain import audit
from joseph_execution.domain import decimals
from joseph_execution.domain import deployments
from joseph_execution.domain import enums
from joseph_execution.domain import ids
from joseph_execution.domain import intents
from joseph_execution.domain import positions
from joseph_execution.oms import preview

D = decimal.Decimal

payloads = [
    {"request": {"quantity_base": "0.010", "side": "buy"}, "decision": "ALLOW", "failed_checks": []},
    {"reason": "台積電 2330 é\n\t\"quoted\" \\ back", "nested": {"z": None, "a": [1, True, False, "x"]}},
    {"client_order_id": "j0193", "mode": "PAPER", "filled_base": "1.5", "new_fills": ["paper-fill-1"], "n": 12345678901234},
    {},
]
events = []
prev = audit.GENESIS_HASH
for index, payload in enumerate(payloads):
    event_id = f"0193f0a0-0000-7000-8000-00000000000{index}"
    fields = dict(
        event_id=event_id,
        tenant_id="tenant-a",
        actor="system:oms" if index % 2 else "user:user-a",
        action=["intent.created", "order.updated", "order.submitted", "kill_switch.engaged"][index],
        entity_type="order",
        entity_id=f"ord-{index}",
        ts_ms=1795482000000 + index,
        payload=payload,
    )
    digest = audit.chain_hash(prev, **fields)
    events.append({**fields, "prev_hash": prev, "hash": digest})
    prev = digest

request = intents.OrderIntentRequest(
    account_id="acct-paper-tenant-a",
    instrument_id="mock:perp:BTCUSD",
    side=enums.OrderSide.BUY,
    position_effect=enums.PositionEffect.OPEN,
    order_type=enums.OrderType.LIMIT,
    quantity_base=D("0.010"),
    time_in_force=enums.TimeInForce.GTC,
    reduce_only=False,
    mode=enums.OrderMode.LIVE,
    source=enums.IntentSource.MANUAL_TICKET,
    limit_price=D("95000.0"),
    leverage=D("2"),
    bracket=intents.Bracket(
        stop_loss=intents.StopLossSpec(trigger=D("90000")),
        take_profit=(intents.TakeProfitSpec(trigger=D("99000"), fraction=D("0.5")),),
    ),
)
signer = preview.PreviewSigner(b"preview-secret-for-tests", ttl_ms=30_000)
token, expires = signer.sign("tenant-a", request, 1795482000000)

account = accounts.Account(
    account_id="acct-binance-1",
    tenant_id="tenant-a",
    venue="binance",
    label="Binance",
    status=enums.AccountStatus.CONNECTED,
    modes=(enums.OrderMode.PAPER, enums.OrderMode.LIVE),
    currency="USD",
    created_at_ms=0,
    credential_id="cred-1",
)
limits = deployments.DeploymentLimits(
    max_notional=D("1000.50"),
    max_open_positions=3,
    max_daily_loss=D("100"),
    allowed_instruments=("binance:perp:ETHUSDT", "binance:perp:BTCUSDT"),
    max_leverage=D("5"),
)

out = {
    "audit_chain": events,
    "request_contract": request.to_contract(),
    "request_body_hash": request.body_hash(),
    "preview_secret": "preview-secret-for-tests",
    "preview_tenant": "tenant-a",
    "preview_now_ms": 1795482000000,
    "preview_token": token,
    "preview_expires_at_ms": expires,
    "arming_scope_hash": accounts.live_arming_scope_hash(account, "user:user-a", 1795510800000),
    "consent_scope_hash": deployments.consent_scope_hash(
        "acct-binance-1", "binance", "my-strategy:v3", limits, 1796086800000
    ),
    "position_id": positions.position_id("acct-paper-tenant-a", "mock:perp:BTCUSD", "PAPER"),
    "client_order_id": ids.client_order_id("0193f0a0-1234-7abc-8def-0123456789ab"),
    "fmt": {text: decimals.fmt(D(text)) for text in ["1.50", "1E+3", "-0.000", "0.00010", "123456789.123456789000"]},
}
json.dump(out, sys.stdout, ensure_ascii=False, indent=2, sort_keys=True)
sys.stdout.write("\n")
