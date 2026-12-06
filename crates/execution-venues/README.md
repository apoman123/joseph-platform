# joseph-execution-venues

Live crypto venue adapters of the Rust Execution service: a port of
`joseph-execution-engine/src/joseph_execution/adapters/venues`. Each
adapter implements the synchronous `TradingAdapter` port of
[`joseph-execution-core`](../execution-core/README.md) and streams private
account events; the service wires them in
[`crates/execution-engine`](../../docs/migration/RUST_EXECUTION.md).

Ported: the shared layer, **Binance** USDⓈ-M, **Bitget** UTA (API v3),
**Hyperliquid** perpetuals (API wallet signing: msgpack action hash and
EIP-712 phantom agent) and **MEXC** futures (with Protobuf pushes). Lighter
is not ported yet; the service keeps it fail-closed.

- [Safety](#safety)
- [Module map](#module-map)
- [Shared layer API (for new venues)](#shared-layer-api-for-new-venues)
- [Tests and fixtures](#tests-and-fixtures)
- [Known differences](#known-differences)

## Safety

The adapters are the last line, not the only one: the OMS, Risk Gateway,
kill switch, preview tokens, LIVE arming and AUTO_LIVE consent run first.
On top of that every adapter applies Python's guards
(`live.LiveVenueAdapter`):

- With the global gate (`JOSEPH_LIVE_TRADING_ENABLED`) off, capabilities
  report `TRADING_UNAVAILABLE`, `health` reports `UNAVAILABLE` without a
  network call, and submit and amend refuse with `LIVE_TRADING_DISABLED`
  before sending. Reads and cancels still work so resting orders can be
  managed after the gate is switched off.
- Without stored credentials every call is refused before sending;
  incomplete credentials or a test environment the venue lacks (MEXC)
  give `AUTH_SCOPE_MISSING`.
- `AVAILABLE` needs a healthy venue and a passing signed permission probe
  (trading scope, one-way mode, no withdrawal permission on Binance).
- A venue rejection of a submit becomes a `REJECTED` result, never an
  unknown outcome; timeouts and 5xx answers are `ORDER_UNKNOWN`, which the
  OMS resolves by querying the client order id.
- Messages never contain keys, signatures or signed URLs; credentials are
  redacted in `Debug`.

No test calls a real venue; every credential in the tests and fixtures is
fake.

## Module map

| Python (`adapters/venues`) | Rust (`joseph_execution_venues`) |
| --- | --- |
| `live.py` | `live` (`LiveVenueAdapter`, `VenueProtocol`, `VenueOptions`, `resync`) |
| `base.py` (fail-closed adapter) | `execution-engine` `resolver::FailClosedAdapter` |
| `http.py` | `http` (`VenueHttp`, `Request`, `Response`) |
| `ws.py` | `ws` (`run_private_stream`, `StreamDriver`, `Connector`, `TungsteniteConnector`) |
| `ratelimit.py` | `ratelimit` (`WindowLimiter`, `Budget`) |
| `signing.py` | `signing` |
| `wire.py` | `wire` |
| `credentials.py` | `credentials` (vault source in `execution-engine` `venues`) |
| `directory.py` | `directory` (repository directory in `execution-engine` `venues`) |
| `catalog.py` | `catalog` |
| `binance.py`, `bitget.py`, `mexc.py`, `mexc_protobuf.py` | `binance`, `bitget`, `mexc`, `mexc_protobuf` |
| `hyperliquid.py` | `hyperliquid` (adapter), `hyperliquid_signing` (msgpack, action hash, EIP-712 digest, secp256k1 signing, price rule) |
| `testing/venue_fakes.py` | `testing` (`ScriptedConnector`), `timer::ManualTimer` |
| `reconciliation/live_streams.py` | `execution-engine` `live_streams` |
| — | `pyjson` (Python `json.dumps` bytes, `str()`/`int()` of venue values), `errors`, `runtime`, `timer`, `log` |

## Shared layer API (for new venues)

A venue is a `VenueProtocol` implementation wrapped in
`LiveVenueAdapter::new(protocol)`; the wrapper supplies the guards, the
health and permission caches, the session cache keyed by the credential
fingerprint, the rejection mapping and the stream event sequencing.

```rust
pub struct Hyperliquid { ctx: VenueContext /* clients, caches */ }

impl VenueProtocol for Hyperliquid {
    type Session = HyperliquidSession;            // holds a SessionBase
    const REQUIRED_FIELDS: &'static [&'static str] = &["agent_private_key", "account_address"];
    const SANDBOX_NAME: Option<&'static str> = Some("the Hyperliquid testnet");
    fn context(&self) -> &VenueContext { &self.ctx }
    fn new_session(&self, base: SessionBase) -> HyperliquidSession { /* no network */ }
    fn extra_credential_problem(&self, c: &VenueCredentials) -> Option<String> { /* key checks */ }
    async fn probe_health(&self, sandbox: bool) -> PortResult<()> { /* public endpoint */ }
    async fn probe_permissions(&self, s: &Self::Session) -> PortResult<Vec<String>> { /* signed probe */ }
    // snapshot, open_orders, positions, fills, submit, cancel, amend, query
    fn stream_driver(p: Arc<Self>, s: Arc<Self::Session>) -> Arc<dyn StreamDriver> { /* ... */ }
}
```

- `VenueContext` gives the venue code, options (`live_trading_enabled`,
  `sandbox`, `timeout_s`, `recv_window_ms`, `market_slippage_bps`,
  `fills_lookback_ms`, `max_rate_wait_s` ...), endpoint overrides
  (`url(key, default)`, from `JOSEPH_VENUE_URLS`), the wall clock
  (`now_ms`), the monotonic timer, the OMS order directory, `limiter(...)`
  and `http(base_url, limiter)` constructors, and `instrument`/`symbol`
  conversions of canonical ids (`{venue}:perp:{symbol}`).
- `VenueHttp::request(Request { method, path, query, body, form, headers,
  costs })` sends exactly the bytes given (sign the query you pass), maps
  transport failures to unavailable/timeout and 429/418 to `RATE_LIMITED`
  with a limiter penalty. `form` covers Lighter's `sendTx`.
- `pyjson::Json` writes Python `json.dumps` bytes (insertion order,
  `ensure_ascii`, compact or default separators) for signed bodies;
  `pyjson::{get, py_str, py_int, truthy, ...}` read answers with Python's
  semantics. Venue-private signing code plugs in beside the adapter
  (`hyperliquid_signing` for EIP-712/msgpack; the native Lighter signer
  next); `signing` holds the HMAC helpers.
- `wire::{cloid_of, client_id_of_cloid}` (Hyperliquid 128-bit cloids),
  `wire::index_of(cid, 48)` (Lighter `client_order_index`) and
  `wire::{compact_id_of, client_id_of_compact}` are ported and covered by
  the Python vectors.
- Errors: `errors::{order_rejected, venue_permission, insufficient_margin,
  unavailable, timeout, rate_limited, bad_payload}` build the Python error
  classes; return a venue rejection from `submit` and the wrapper turns it
  into a `REJECTED` result.
- Streams: implement `StreamDriver` (`url`, `on_open` login and
  subscription, `parse`, `resync` via `live::resync`, optional
  `keepalive`, `StreamSettings` with ping, idle and age limits);
  `run_private_stream` reconnects with full-jitter backoff and replays the
  snapshot. Register the venue in `catalog::build_live_adapters` and
  `PORTED_VENUES`, and the service picks it up.

## Tests and fixtures

`cargo test -p joseph-execution-venues` runs offline:

| Test | Covers |
| --- | --- |
| unit tests | codecs, signing, JSON bytes, limiter, credentials, error tables, Protobuf transcription against the vendored `.proto` files, the Hyperliquid SDK's published signing vectors |
| `tests/goldens.rs` | 120 cases (Binance 34, Bitget 29, Hyperliquid 27, MEXC 30; 403 HTTP exchanges, 316 port calls) recorded from the Python adapters, replayed against a local mock venue: every request's method, path, signed query, headers and body (47 agent-signed Hyperliquid actions with their nonces, expiries and signatures), every WebSocket URL and frame sent, and every port outcome must match byte for byte |
| `tests/hyperliquid_signing.rs` | the `vectors` of `hyperliquid-goldens.json`, recorded with `msgpack` and `eth-account`: key parsing and addresses, msgpack bytes, action hashes, EIP-712 digests and 548 RFC 6979 signatures (`r`, `s`, `v`) across keys, vaults, expiries and both networks, the price rule and the error mapping |
| `tests/vectors.rs` | HMAC hex/Base64, Bitget signatures, query encoding, client id codecs and decimals from Python |
| `tests/streams.rs` | the reconnect loop (backoff, resubscribe, resync, pings, keepalives, giving up, refusals, session age) and the default connector against a local WebSocket server |
| `tests/live_ws.rs` | each venue's private stream over real local WebSockets (login signatures or Hyperliquid's subscriptions checked by the server, JSON and Protobuf pushes) |

Regenerate the fixtures after changing a Python adapter or a case
(`tools/execution_venue_golden_cases/<venue>.py`); the Hyperliquid case
module also records its signing vectors (`vectors()`) and needs the
`hyperliquid` extra (`eth-account`, `msgpack`):

```sh
uv run --project joseph-execution-engine --extra hyperliquid \
  python tools/execution_venue_goldens.py crates/execution-venues/tests/fixtures
```

## Known differences

- The port is blocking: adapters run their I/O on an owned two-thread
  runtime (`runtime::VenueRuntime`) and the caller waits on a channel.
- Transport failures in transit are reported as `ReadError` or
  `TransportError` instead of the httpx class name.
- Binance's spot host (`apiRestrictions`) can be overridden with the
  `sapi_url` key; Python hard-codes it.
- A login acknowledgement that never comes ends the attempt after the
  stream's idle timeout (Python waits for the connection to die).
- Unreadable venue answers (Python `KeyError`/`ValueError`) are `INTERNAL`
  errors; on submit the OMS treats them as unknown outcomes, like Python.
  For Hyperliquid this includes answers where Python fails with
  `AttributeError`/`TypeError` (for example a string order status).
- Hyperliquid's stream URL can be overridden with the `ws_url` and
  `testnet_ws_url` keys; by default it is derived from the REST host as in
  Python (`https://` to `wss://`, plus `/ws`).
- Hyperliquid's agent key is parsed once per session (Python re-reads it
  for every signature); leverage beyond the 64-bit range is refused as not
  whole instead of being sent.
