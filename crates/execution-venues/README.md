# joseph-execution-venues

Live crypto venue adapters of the Rust Execution service: a port of
`joseph-execution-engine/src/joseph_execution/adapters/venues`. Each
adapter implements the synchronous `TradingAdapter` port of
[`joseph-execution-core`](../execution-core/README.md) and streams private
account events; the service wires them in
[`crates/execution-engine`](../../docs/migration/RUST_EXECUTION.md).

Ported: the shared layer, **Binance** USDⓈ-M, **Bitget** UTA (API v3),
**Hyperliquid** perpetuals (API wallet signing: msgpack action hash and
EIP-712 phantom agent), **Lighter** perpetuals (a pure-Rust port of the
official native signer: Poseidon2 over Goldilocks, Schnorr on ECgFp5) and
**MEXC** futures (with Protobuf pushes). All five crypto venues are live.

- [Safety](#safety)
- [Module map](#module-map)
- [Shared layer API (for new venues)](#shared-layer-api-for-new-venues)
- [Lighter signing](#lighter-signing)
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
| `lighter.py` | `lighter` (adapter); the SDK's native signer is ported in `lighter_signer` (transactions, auth tokens) and `lighter_crypto` (field, hash, curve, Schnorr), both Apache-2.0 |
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
  (`hyperliquid_signing` for EIP-712/msgpack, `lighter_signer` and
  `lighter_crypto` for Lighter); `signing` holds the HMAC helpers.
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

## Lighter signing

Python signs Lighter transactions with `lighter-sdk` 1.1.9's
`SignerClient`, which loads a native library (`lighter-signer-*.so`, a Go
`c-shared` build of `elliottech/lighter-go` at commit `e8687faa`, with
`elliottech/poseidon_crypto` v0.0.15) through ctypes. What it computes:

- **Transaction hash**: Poseidon2 (Plonky3 parameters: width 12, rate 8,
  8 full and 22 partial rounds, x^7) over the Goldilocks field
  (`2^64 - 2^32 + 1`), absorbing the chain id (304 mainnet, 300 testnet),
  transaction type, nonce, `ExpiredAt` and the transaction fields, and
  squeezing a GF(p^5) element; `tx_hash` is its 40 little-endian bytes in
  hex.
- **Signature**: Schnorr on the ECgFp5 curve (Pornin's prime-order curve
  over GF(p^5)): `r = encode(k·G)`, `e = Poseidon2(r ‖ hash) mod n`,
  `s = k - e·sk`, `Sig = s ‖ e` (80 bytes, Base64 in `tx_info`). The
  nonce `k` comes from the OS random generator, so signatures are
  randomized.
- **Times**: `ExpiredAt` is the signer's wall clock plus 599 s and an
  order expiry of `-1` becomes the wall clock plus 28 days.
- **Auth token**: `"{deadline}:{account}:{key index}:" + hex(Sig)` over
  Poseidon2 of the message bytes.

The Rust adapter uses a **pure-Rust port** of exactly that code
(`lighter_crypto`, `lighter_signer`) instead of loading the native library
through FFI: it needs no per-platform binary, no Go runtime in the process
and no `unsafe`, and the upstream Go sources are Apache-2.0, so the port
keeps that license (see the repository `NOTICE` and
`licenses/Apache-2.0-lighter.txt`). The only published Rust crate for the
scheme (`goldilocks-crypto`) states it is unaudited and not for
production, so it is not used. The port takes its times from the
adapter's clock (the system clock in production, like the signer) and
validates transactions with the signer's own error texts.

Parity with the native library is proven by
`lighter-signer-vectors.json`, recorded by running the SDK with fake keys
(`tools/execution_venue_golden_cases/lighter.py`): public keys, hashes,
`tx_info` JSON and validation errors must match exactly, and because the
signatures are randomized, every recorded signature is checked byte for
byte by recovering its nonce (`k = s + e·sk`) with the fake key and
signing again with it (`tests/lighter_signer.rs`). The adapter goldens use
the native signer too; their signatures are verified and their time fields
checked rather than compared.

## Tests and fixtures

`cargo test -p joseph-execution-venues` runs offline:

| Test | Covers |
| --- | --- |
| unit tests | codecs, signing, JSON bytes, limiter, credentials, error tables, Protobuf transcription against the vendored `.proto` files, the Hyperliquid SDK's published signing vectors, Goldilocks/GF(p^5)/ECgFp5/Schnorr arithmetic |
| `tests/goldens.rs` | 160 cases (Binance 34, Bitget 32, Hyperliquid 29, Lighter 32, MEXC 33; 547 HTTP exchanges, 432 port calls) recorded from the Python adapters, replayed against a local mock venue: every request's method, path, signed query, headers and body (52 agent-signed Hyperliquid actions with their nonces, expiries and signatures), every WebSocket URL and frame sent, and every port outcome must match byte for byte. Lighter's 31 transactions and 45 auth tokens come from the native signer: their randomized signatures are verified, `ExpiredAt` and the 28-day expiry are checked against the clock, and the rest is compared byte for byte; the signer's own `/api/v1/apikeys` request is recorded through a local server and compared without Go's `User-Agent` |
| `tests/lighter_signer.rs` | `lighter-signer-vectors.json` from the native signer: 5 fake keys' public keys, 15 auth tokens, 13 transactions (hash, `tx_info`, signature re-made from the recovered nonce) on both chains, 21 validation errors and the key and account refusals |
| `tests/hyperliquid_signing.rs` | the `vectors` of `hyperliquid-goldens.json`, recorded with `msgpack` and `eth-account`: key parsing and addresses, msgpack bytes, action hashes, EIP-712 digests and 548 RFC 6979 signatures (`r`, `s`, `v`) across keys, vaults, expiries and both networks, the price rule and the error mapping |
| `tests/vectors.rs` | HMAC hex/Base64, Bitget signatures, query encoding, client id codecs and decimals from Python |
| `tests/streams.rs` | the reconnect loop (backoff, resubscribe, resync, pings, keepalives, giving up, refusals, session age) and the default connector against a local WebSocket server |
| `tests/live_ws.rs` | each venue's private stream over real local WebSockets (login signatures, Hyperliquid's subscriptions or Lighter's auth tokens checked by the server, JSON and Protobuf pushes) |

Regenerate the fixtures after changing a Python adapter or a case
(`tools/execution_venue_golden_cases/<venue>.py`); the Hyperliquid case
module also records its signing vectors (`vectors()`) and needs the
`hyperliquid` extra (`eth-account`, `msgpack`), and the Lighter one runs the
native signer (`lighter` extra, Linux or macOS) and writes
`lighter-signer-vectors.json`. Lighter's fixtures change on every run
(random signatures, the signer's clock); the tests accept any run:

```sh
uv run --project joseph-execution-engine --extra hyperliquid --extra lighter \
  python tools/execution_venue_goldens.py crates/execution-venues/tests/fixtures
```

## Known differences

- The port is blocking: adapters run their I/O on an owned two-thread
  runtime (`runtime::VenueRuntime`) and the caller waits on a channel.
- Transport failures in transit are reported as `ReadError` or
  `TransportError` instead of the httpx class name.
- Binance's spot host (`apiRestrictions`) can be overridden with the
  `sapi_url` key; Python hard-codes it.
- Unreadable venue answers (Python `KeyError`/`ValueError`) are `INTERNAL`
  errors; on submit the OMS treats them as unknown outcomes, like Python.
- Hyperliquid's stream URL can be overridden with the `ws_url` and
  `testnet_ws_url` keys; by default it is derived from the REST host as in
  Python (`https://` to `wss://`, plus `/ws`).
- Hyperliquid's agent key is parsed once per session (Python re-reads it
  for every signature); leverage beyond the 64-bit range is refused as not
  whole instead of being sent.
- Lighter signs in Rust instead of through the SDK's native library (see
  [Lighter signing](#lighter-signing)), so the Python credential note
  "Lighter signing needs the optional dependency" never appears, and the
  native library's process-wide cache of registered public keys
  (`check_client`) is per adapter in Rust. Its registry of signers by
  `(account index, API key index)` holds one key per pair, so both
  adapters refuse a second Joseph account's different key for a pair
  (`AUTH_SCOPE_MISSING`) and let an account replace its own key; the check
  is per adapter in both services, and the service builds one Lighter
  adapter per process.
- Lighter's `check_client` request goes through the adapter's HTTP client
  (Joseph's `User-Agent`, the adapter timeout, no rate budget); Go's
  error texts are reproduced for HTTP errors, `code` errors and missing or
  different keys, but a non-200 JSON body is quoted as compact JSON, Go's
  JSON decoding errors are paraphrased, a 429 also pauses the limiter, and
  transport failures read `failed to get Api Keys. err: <Rust message>`.
- Lighter's stream URLs can be overridden with the `ws_url` and
  `testnet_ws_url` keys; by default they are derived from the REST hosts
  as in Python (`https://` to `wss://`, plus `/stream`).
- Lighter prices and trigger prices above `2^31 - 1` (ctypes `c_int` in
  the SDK) are refused as off the grid by both adapters; the signer port
  (`lighter_signer::CreateOrder::from_sdk_args`) still keeps ctypes' low
  bits so the signer vectors match. Decimal scaling that overflows
  `rust_decimal` (beyond 28 digits) is refused as off the grid.
