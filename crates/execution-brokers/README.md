# joseph-execution-brokers

Securities broker adapters of the Rust Execution service: a port of
`joseph-execution-engine/src/joseph_execution/adapters/brokers`. Each
adapter implements the synchronous `TradingAdapter` port of
[`joseph-execution-core`](../execution-core/README.md) plus the broker pump
hooks (`base::BrokerAdapter`); the service wires them in
[`crates/execution-engine`](../../docs/migration/RUST_EXECUTION.md).

| Broker | Markets | Transport |
| --- | --- | --- |
| **Interactive Brokers** (`ibkr`) | Nasdaq, NYSE, Cboe BZX stocks and ETFs | Native TWS API client (IB Gateway or TWS socket) |
| **SinoPac** (`sinopac`) | TWSE and TPEx stocks and ETFs | Shioaji SDK in a Python sidecar process |
| **Cathay** (`cathay`) | TWSE, TPEx | None: fail-closed (`CATHAY_AWAITING_SDK`) |

- [Safety](#safety)
- [Module map](#module-map)
- [IBKR: why a native protocol client](#ibkr-why-a-native-protocol-client)
- [SinoPac sidecar protocol](#sinopac-sidecar-protocol)
- [IBKR order answers](#ibkr-order-answers)
- [Tests and fixtures](#tests-and-fixtures)
- [Known differences](#known-differences)

## Safety

`catalog::build` applies Python's gates (`catalog.gate_reason`): a broker
opens only when `JOSEPH_LIVE_TRADING_ENABLED` is on, its own
`JOSEPH_IBKR_ENABLED` / `JOSEPH_SINOPAC_ENABLED` is on and (SinoPac) both
keys are configured. A gated adapter records the call and refuses it with
`LIVE_TRADING_DISABLED` and Python's message (`"<broker> trading is
unavailable: <reason>"`) before any lookup, socket or sidecar; capabilities
report `TRADING_UNAVAILABLE` with the reason. Cathay refuses everything,
always. The OMS gates (account LIVE mode, preview tokens, AUTO_LIVE consent
with step-up, Risk Gateway, kill switch) run before an adapter sees an
order. The adapters hold no broker login: IB Gateway logs in to IBKR, and
the Shioaji keys go over the sidecar's private stdin pipe only. Account
numbers and Taiwan person ids are masked in reasons and logs; SDK error
texts never leave the sidecar (only their type names do).

## Module map

| Python (`adapters/brokers`) | Rust |
| --- | --- |
| `base.py` | `base` (`EventBuffer`, `Pacer`, `FailClosedBrokerAdapter`, client-id and masking helpers), `pyfloat` (Python float semantics) |
| `capabilities.py` | `capabilities` |
| `catalog.py`, `platform/config.py` (securities) | `catalog` (`gate_reason`, `BrokerSettings`, `build`) |
| `cathay.py` | `cathay` |
| `ibkr.py` | `ibkr` (adapter), `ibkr::mapping` (pure mappings) |
| `ib_async` (`client`, `decoder`, `wrapper`, `ib`) | `ibkr::wire` (codec), `ibkr::session` (client state), `ibkr::model` (`Trade`, `Fill`, `Position`) |
| `sinopac.py` | `sinopac` (adapter), `sinopac::mapping` (pure mappings) |
| `shioaji` SDK calls | `sinopac::bridge` + `joseph_execution/adapters/brokers/shioaji_sidecar.py` |

## IBKR: why a native protocol client

The maintained Rust client is [`ibapi`](https://crates.io/crates/ibapi)
(6.2.0, MIT, MSRV 1.88, so licence and toolchain fit). It was not used:
6.2 refuses servers below version 213 and speaks the TWS API's Protobuf
messages (IB Gateway/TWS 10.4x or newer), whereas the Python engine's
`ib_async` 2.1 speaks the text protocol at client versions 157-178 and
works with the gateways deployed today. Its order, trade and error model
also differs from `ib_async`'s, which the Python adapter's semantics depend
on (trade logs, `Cancelled` on order errors, `orderRef` lookups, startup
synchronization). The crate therefore implements the needed subset of the
text protocol: the handshake (`v157..178`), `startApi`, `placeOrder`,
`cancelOrder`, `reqContractDetails`, `reqOpenOrders`, `reqAllOpenOrders`,
`reqCompletedOrders`, `reqExecutions`, `reqPositions`, `reqAccountSummary`
and `reqAutoOpenOrders`, and the decoding of `orderStatus`, `errMsg`,
`openOrder`, `completedOrder`, `execDetails`, `commissionReport`,
`position`, `accountSummary`, `contractData`, `nextValidId`,
`managedAccounts` and their end markers, with every server-version
conditional `ib_async` has in that range. `ibkr::session` reproduces the
`ib_async` state the adapter reads (trades keyed like `Wrapper.orderKey`,
`permId2Trade`, fills by execution id, positions, the account summary,
request futures, the 45 msg/s client throttle and the reset on disconnect).
Golden vectors recorded from `ib_async` pin both directions byte for byte.

## SinoPac sidecar protocol

Shioaji is a Python-only SDK with native components. The adapter starts the
sidecar (`JOSEPH_SINOPAC_SIDECAR`, default `python3 -m
joseph_execution.adapters.brokers.shioaji_sidecar`; the file also runs by
path and imports only the standard library and `shioaji`), supervises it
and keeps every rule in Rust; the sidecar only hosts SDK objects.

**Protocol 1** — one JSON object per line, UTF-8, both directions:

| Direction | Message |
| --- | --- |
| sidecar → adapter, first line | `{"type": "hello", "protocol": 1, "sdk_available": true, "sdk_version": "1.7.11"}` |
| adapter → sidecar | `{"id": 7, "method": "place_order", "params": {...}}` |
| sidecar → adapter | `{"type": "result", "id": 7, "ok": true, "result": ...}` or `{"type": "result", "id": 7, "ok": false, "error": {"type": "AccountNotSignError"}}` |
| sidecar → adapter, any time | `{"type": "order", "state": "SORDER", "event": {...}, "trade": {...} \| null}` (order/deal callback) |
| sidecar → adapter, any time | `{"type": "session", "resp_code": 0, "event_code": 13, "info": "...", "event": "..."}` |

Methods: `client {simulation}` (creates `sj.Shioaji` and registers the
callbacks), `login {api_key, secret_key}`, `activate_ca {ca_path,
ca_password, person_id}`, `logout`, `list_accounts`, `contract {code,
group}` (`group` `TSE`/`OTC`, or `null` for every exchange; `null` result
when not listed), `place_order {contract, order, account, timeout}`,
`cancel_order {trade_id}`, `update_order {trade_id, price | qty}`,
`update_status {account}`, `list_trades`, `list_positions {account}` (in
shares), `account_balance`, `settlements` and `trading_limits {account}`.
Accounts travel as `{broker_id, account_id}`; trades as `{id, action,
quantity, order_lot, custom_field, status, deal_quantity, msg, contract:
{code, exchange}}`. Errors carry the exception type name only; the
sidecar's own refusals are `NoClient`, `UnknownAccount`,
`UnknownContract`, `UnknownTrade`, `UnknownMethod` and `ImportError`.

The sidecar duplicates the protocol stream and points file descriptor 1 at
standard error, so SDK prints never corrupt it; the adapter logs standard
error lines masked. A sidecar of another protocol version or without the
SDK fails closed (`TRADING_UNAVAILABLE`). A sidecar that exits, or does not
answer an order call within the SDK timeout plus 5 s (other calls: 30 s,
login 120 s), is stopped and forgotten: the session turns `UNAVAILABLE`,
an order call reports an unknown outcome, and the next call starts a new
sidecar and logs in again.

Callback events are applied in arrival order between adapter operations
and right after each SDK call returns — after a placed order is
registered, so its own acknowledgement and deals are never dropped. The
sidecar forwards every callback as it fires; one fired inside
`place_order` precedes the call's result and carries `trade: null`. A
successful `UpdatePrice`/`UpdateQty` callback changes no state; a failed
one makes the amendment a `CONFLICT`. The Python adapter does the same:
it holds callbacks that arrive while `place_order` runs and applies them
once the order is registered.

## IBKR order answers

Both services (Python through `ib_async`, Rust through `ibkr::session`,
which reproduces it) handle these the same way:

- **Refusals.** `ib_async` marks a trade `Cancelled` on any non-warning
  order error. When the error refuses a cancel (135, 161, 10147, 10148) or
  answers a modification (the log entry before it, fills and warnings
  aside, is `Modify`), IBKR left the order as it was: `map_status`
  reports no state for it, the adapter puts back the status before the
  refusal (`PendingCancel` after a cancel request, the working status
  after a modification) and the waiting cancel or amend raises
  `CONFLICT` with the masked TWS text. Refusals never count as the error
  that ended an order, nor as its reason.
- **Amend.** `placeOrder` logs `Modify` at once, so the adapter waits for
  what follows it: a status entry (`Modified` or a change), or the
  `openOrder` echo with the requested values (the only answer when an
  unchanged `PreSubmitted` status is not logged). No answer within the
  acknowledgement timeout is an unknown outcome (`AdapterTimeoutError`).
- **Positions.** TWS position messages carry no primary exchange. A
  holding this process has not qualified is looked up by contract id
  (paced like every request); stocks are cached by contract id, other
  listings are remembered as unmanaged, and a failed lookup fails the
  call instead of hiding the holding.
- **Reconnect.** `ib_async` clears its trades on a disconnect and learns
  the open and completed orders again as new trade objects. After every
  connect and resync the adapter rebinds the orders it tracks to the
  session's trades, by `orderRef`.
- **Bounded waits.** Resync requests, contract lookups and the account
  summary wait at most 30 s; a timeout or a dropped connection is a
  refusal (`IBKR contract lookup failed (<Type>)`, `IBKR account summary
  failed (<Type>)`) or, for a resync, a logged failure.

## Tests and fixtures

`cargo test -p joseph-execution-brokers` (offline; no broker is ever
contacted):

| Test | Covers |
| --- | --- |
| unit tests | Python float `repr`, client ids, event buffer, pacer, framing, masking, tags, settings |
| `tests/goldens.rs` | `tests/fixtures/broker-goldens.json`: capabilities, gate reasons and refusals; IBKR order fields, contracts, statuses, fills; every request the adapter sends equals `ib_async`'s bytes (server versions 176 and 178), recorded server messages decode as `ib_async` decodes them, and modifying a decoded order sends `ib_async`'s bytes; SinoPac order fields, tags, states, masking, listings and fill ids |
| `tests/ibkr.rs` | the Python IBKR unit cases against a mock IB Gateway (`tests/support/mock_tws.rs`) built from the recorded server messages: gating, capabilities, read-only and unreachable gateways, submit, idempotency, rejections, unknown outcomes, commissions, cancels, amendments, lookups, connectivity codes, reconnect with resync and rebinding, restart, balances, positions qualified by contract id, refused cancels and modifications, amend answers (status, `openOrder` echo, none), masking |
| `tests/sinopac.rs` | the Python SinoPac unit cases against a fake sidecar (`tests/support/fake_sidecar.rs`): gating, login and CA, production signing, SDK errors, board and odd lots, TPEx contracts, unmanaged holdings, tax windows, cancels, amendments, restarts, balances, session events, sidecar failures |
| `tests/sidecar_python.rs` | the real sidecar hosting a fake `shioaji` package (`tests/fixtures/fake_sdk`) end to end (runs with an Execution Python; `JOSEPH_REQUIRE_PYTHON_COMPAT=1` makes it mandatory) |

The sidecar's own tests are `joseph-execution-engine/tests/unit/test_shioaji_sidecar.py`.
Regenerate the goldens after changing the Python adapters:

```sh
uv run --project joseph-execution-engine --extra ibkr python \
  tools/execution_broker_goldens.py \
  crates/execution-brokers/tests/fixtures/broker-goldens.json
```

## Known differences

Python behaviours kept on purpose (they follow from porting `ib_async`
faithfully):

- A failed connect after the handshake starts the background reconnect
  loop (`ib_async` emits `disconnectedEvent`), and an explicit call after
  `close` connects again.

Deliberate differences:

- A socket closed during the handshake fails at once
  (`ConnectionResetError`) instead of after the connect timeout.
- `ib_async`'s startup `reqAccountUpdates`/`reqAccountUpdatesMulti`
  subscriptions are not sent: the adapter never reads them.
- Sidecar failures (exit, no answer in time) are reported as described in
  [SinoPac sidecar protocol](#sinopac-sidecar-protocol); the Python
  adapter has no sidecar.

Shared behaviour that used to differ: SDK exceptions of SinoPac cancel,
update and query calls are unknown outcomes (`SinoPac <call> failed
(<Type>)`) and a failed account list or contract lookup is a refusal, in
both services; broker floats beyond the decimal range (infinities, NaN,
2**96 or more such as IBKR's unset double, more than 28 fractional digits)
read as zero in both (`base.exact_decimal`, `pyfloat::to_decimal`).
