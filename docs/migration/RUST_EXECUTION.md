# Rust Execution service: run it, parity, cutover and rollback

`crates/execution-engine` builds `joseph-execution-engine`, the Rust
Execution service around the pure domain crate
[`crates/execution-core`](../../crates/execution-core/README.md). It serves
the routes of the Python service in `joseph-execution-engine` on the same
database schema, with the same vault envelopes, auth, request validation,
response shapes and error envelopes. This is stage 5 of the
[migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md) ("Rust Execution
與全端切換"; data cutover per "資料切換與回滾").

**Safety.** PAPER and SHADOW run on simulators. LIVE orders on Binance,
Bitget, Hyperliquid, Lighter and MEXC accounts go to the venue adapters of
[`crates/execution-venues`](../../crates/execution-venues/README.md), behind
exactly Python's gates: the global `JOSEPH_LIVE_TRADING_ENABLED` gate (off
by default), credentials opened from the vault per call, account
verification and LIVE arming, preview tokens, AUTO_LIVE consent with
step-up, the Risk Gateway and kill switches. With the gate off (the
default) LIVE arming and AUTO_LIVE consent are refused, capabilities report
`TRADING_UNAVAILABLE`, and the adapters refuse submit and amend before
sending, as in Python. LIVE orders on IBKR and SinoPac accounts go to the
broker adapters of
[`crates/execution-brokers`](../../crates/execution-brokers/README.md),
which open only when `JOSEPH_LIVE_TRADING_ENABLED`, the broker's own
`JOSEPH_IBKR_ENABLED` / `JOSEPH_SINOPAC_ENABLED` (both off by default) and
its configuration are all present; a gated broker opens no socket and
starts no sidecar. Cathay still ends in a
fail-closed adapter that refuses before anything leaves the process. Python
has no per-venue enable flag for crypto venues, so neither has this
service. LIVE orders need live quotes: with `JOSEPH_MARKET_GATEWAY=http`
the Risk Gateway checks the Market service's snapshots exactly as in
Python (a fresh `LIVE` snapshot passes `data.quote_fresh`; a stale, DEMO
or missing one refuses), while the default `static` DEMO market refuses
every LIVE order (`data.quote_fresh`: DEMO is not live data).

- [Run it](#run-it)
- [Container image and Compose](#container-image-and-compose)
- [Module map](#module-map)
- [Parity status](#parity-status)
- [Tests and fixtures](#tests-and-fixtures)
- [Cutover and rollback](#cutover-and-rollback)
- [Follow-ups](#follow-ups)

## Run it

```sh
export JOSEPH_DATABASE_URL=sqlite:///./var/execution.db   # same file as Python
export JOSEPH_VAULT_MASTER_KEY=...                         # same key as Python
cargo run --locked -p joseph-execution-engine -- migrate          # apply pending migrations
cargo run --locked -p joseph-execution-engine                     # serve (default command)
cargo run --locked -p joseph-execution-engine -- handover-report  # JSON report, read-only
```

The service reads the Python service's `JOSEPH_*` variables with the same
defaults (`platform/config.py`); `development` (the default `JOSEPH_ENV`)
gets the dev token `dev-local-token`, the service token `dev-service-token`
and an ephemeral vault key, every other environment must set
`JOSEPH_VAULT_MASTER_KEY`.

| Variable | Default | Effect |
| --- | --- | --- |
| `JOSEPH_EXECUTION_BIND` | `127.0.0.1:8100` | Listen address (new; Python takes it from uvicorn). |
| `JOSEPH_DATABASE_URL` | `sqlite:///./var/execution.db` | SQLAlchemy or SQLx URL, SQLite or PostgreSQL (`postgresql+psycopg://` works). |
| `JOSEPH_VAULT_MASTER_KEY` | ephemeral in development | Base64 of the 32-byte master key; same key opens Python envelopes. |
| `JOSEPH_DEV_TOKENS`, `JOSEPH_SERVICE_TOKEN` | dev values in development | Bearer tokens `token:tenant:user`; service token of `/internal/v1/signals` and `/metrics`. |
| `JOSEPH_LIVE_TRADING_ENABLED` | `false` | Global LIVE gate, also passed to every venue adapter. |
| `JOSEPH_VENUE_SANDBOX` | none | Comma-separated crypto venues (or `all`) whose accounts default to the venue's test environment; an account's `environment` credential field overrides it. |
| `JOSEPH_VENUE_TIMEOUT_S`, `JOSEPH_VENUE_RECV_WINDOW_MS`, `JOSEPH_VENUE_MARKET_SLIPPAGE_BPS` | 10, 5000, 50 | Venue HTTP timeout (positive), signed-request window, market-order band (Hyperliquid, Lighter). |
| `JOSEPH_VENUE_URLS` | none | Endpoint overrides `venue.key=url`, comma separated (`rest_url`, `testnet_rest_url`, `ws_url`, `testnet_ws_url`, `demo_ws_url`, and Rust's `binance.sapi_url`). |
| `JOSEPH_LIVE_STREAMS` | `true` | Private account streams of live crypto accounts (also need the LIVE gate). |
| `JOSEPH_IBKR_ENABLED`, `JOSEPH_IBKR_HOST`, `JOSEPH_IBKR_PORT`, `JOSEPH_IBKR_CLIENT_ID`, `JOSEPH_IBKR_PAPER`, `JOSEPH_IBKR_SHORT_SELLING`, `JOSEPH_IBKR_READONLY` | `false`, `127.0.0.1`, 4002, 17, `true`, `false`, `false` | IB Gateway/TWS connection (Python's variables and checks: a paper flag that contradicts the port fails at startup). |
| `JOSEPH_SINOPAC_ENABLED`, `JOSEPH_SINOPAC_SIMULATION`, `JOSEPH_SINOPAC_API_KEY`, `JOSEPH_SINOPAC_SECRET_KEY`, `JOSEPH_SINOPAC_CA_PATH`, `JOSEPH_SINOPAC_CA_PASSWORD`, `JOSEPH_SINOPAC_PERSON_ID` | `false`, `true`, none | Shioaji login (secrets also as `*_FILE`; registered for redaction). |
| `JOSEPH_SINOPAC_SIDECAR` | `python3 -m joseph_execution.adapters.brokers.shioaji_sidecar` | New: the command that starts the Shioaji sidecar (a Python with the `sinopac` extra; the sidecar file also runs by path). |
| `JOSEPH_BROKER_RESYNC_INTERVAL_MS` | 60000 | Periodic broker resync. |
| `JOSEPH_EMERGENCY_HALT` | `false` | Blocks all new exposure. |
| `JOSEPH_PREVIEW_SECRET` | random | HMAC secret of preview tokens; share it with Python during a dual run so tokens verify on both. |
| `JOSEPH_STEP_UP_TOTP_SECRET` | unset (fail closed) | Base32 TOTP secret of step-up checks. |
| `JOSEPH_LIVE_ARM_MAX_MS` | 8 h | Longest LIVE arming (at most 24 h). |
| `JOSEPH_PAPER_STARTING_EQUITY`, `JOSEPH_PAPER_TWD_STARTING_CASH` | `100000`, `3000000` | Paper account funding (`off` skips TWD). |
| `JOSEPH_EQUITY_CLOSED_MARKET_ORDERS`, `JOSEPH_TWD_LIMIT_FACTOR` | `reject`, `30` | Securities policies. |
| `JOSEPH_CORS_ORIGINS` | localhost:3000 | Allowed browser origins. |
| `JOSEPH_BACKGROUND_TASKS` | `true` | Runs the loops below. |
| `JOSEPH_TICK_INTERVAL_MS`, `JOSEPH_OUTBOX_INTERVAL_MS`, `JOSEPH_RECONCILE_INTERVAL_MS`, `JOSEPH_KILL_SWITCH_INTERVAL_MS` | 1000, 500, 10000, 5000 | Loop intervals (outbox and kill switch are new names; Python hard-codes 500 ms and has no enforcement loop). |
| `JOSEPH_STREAM_HEARTBEAT_S`, `JOSEPH_DEMO_WALK_BPS` | 15, 3 | Stream heartbeat; DEMO mark walk. |
| `JOSEPH_SIM_QUOTE_INTERVAL_MS` | 3000 | With the `http` gateway, how long resting PAPER and SHADOW orders reuse a Market quote between ticks (0: one quote per instrument and tick). Submissions always read fresh prices; the DEMO market is read every tick. Same variable in Python. |
| `JOSEPH_MARKET_GATEWAY` | `static` | `static` (the built-in DEMO market) or `http` (the Market service). |
| `JOSEPH_MARKET_URL` | `http://localhost:8000` | Market service base URL of the `http` gateway. |

PostgreSQL is the database of the default deployment; SQLite stays for
development and tests.

Background loops (graceful shutdown on SIGINT/SIGTERM: the server stops
accepting, running passes finish, nothing in flight is cut off):

| Loop | Work |
| --- | --- |
| ticker | DEMO mark walk, PAPER and SHADOW simulator tick, venue events into the OMS |
| outbox | `Oms::dispatch_pending(50)`: pending SUBMITs and due RECONCILE items |
| reconcile | `Reconciler::run_once` |
| kill switch | re-cancels ACKNOWLEDGED/PARTIALLY_FILLED opening orders still covered by an engaged switch with `cancel_open_orders` (new: covers switches engaged by another writer or orders whose first cancel failed) |
| brokers | every tick: periodic broker resync, binding of accounts with working LIVE orders (the database filters the LIVE mode, so an idle pass reads no row), broker events into the OMS (`bootstrap.pump_brokers`) |
| live streams | only with `JOSEPH_LIVE_TRADING_ENABLED` and `JOSEPH_LIVE_STREAMS`: every 10 s, one private stream per live crypto account with working orders or open positions; order and fill events go to `Oms::apply_venue_events`, failed streams restart after 15 s (`reconciliation/live_streams.py`) |

## Container image and Compose

[`crates/execution-engine/Dockerfile`](../../crates/execution-engine/Dockerfile)
builds the image from the repository root with Rust 1.94, like the Rust
Market image:

```sh
docker build -f crates/execution-engine/Dockerfile -t joseph-rust-execution-engine .
```

It runs `joseph-execution-engine serve` as the non-root user 10001 (the
Python image's, so both can own the `/app/var` volume) on
`JOSEPH_EXECUTION_BIND=0.0.0.0:8100`, with the Python image's `/health`
healthcheck; `migrate` and `handover-report` are its other commands. It
also carries a Python runtime with the Shioaji sidecar
(`/opt/joseph/shioaji_sidecar.py`, started through
`JOSEPH_SINOPAC_SIDECAR`), so SinoPac works from this image. SinoPac's
`shioaji` SDK is proprietary and its wheels carry no licence or
redistribution grant, so the image does not ship it by default: the build
argument `UV_EXTRAS="--extra sinopac"` (Compose passes
`EXECUTION_UV_EXTRAS`, as for the Python image) installs the version and
hashes locked in `joseph-execution-engine/uv.lock` at build time. Without
it a SinoPac account fails closed (the sidecar reports
`sdk_available: false`). Keep an image built with it private, as CI does
for the engine images ([licensing](../reports/LICENSING_REPORT.md)).

[`deploy/docker-compose.rust-execution.yml`](../../deploy/docker-compose.rust-execution.yml)
swaps the Python Execution service for this one. It keeps the service
name, environment (`JOSEPH_DATABASE_URL` on the same PostgreSQL database,
`JOSEPH_VAULT_MASTER_KEY`, `JOSEPH_PREVIEW_SECRET`, tokens, broker
settings and `*_FILE` secrets), volume, port and dependents, so the
Terminal and the Market service reach it unchanged:

```sh
compose="docker compose -f deploy/docker-compose.yml --env-file deploy/.env"
# Pause and drain the Python writer (steps 3-4 below), then:
$compose -f deploy/docker-compose.rust-execution.yml run --rm --no-deps execution handover-report
$compose -f deploy/docker-compose.rust-execution.yml up -d --build --wait execution
# Exit path: pause and drain the Rust writer, then
$compose up -d --wait execution
```

Recreating `execution` stops the old container (SIGTERM, a 30 s grace
period for running passes) before the new one starts, and the new one
refuses to start while the old process still holds the
[writer lock](#single-writer-lock), so the two never write at once.
`make compose-up-rust` also swaps in the Rust Market service
([full Rust stack](RUST_WORKSPACE.md#full-rust-stack-in-compose)). The
handover through Compose, both ways on PostgreSQL, is recorded in
[the cutover rehearsal](CUTOVER_REHEARSAL.md#sqlite-to-postgresql-and-compose).

## Module map

| Python (`joseph_execution`) | Rust (`joseph_execution_engine`) |
| --- | --- |
| `adapters/persistence/{schema,sql}.py` | `storage` (`schema`, `repos`, `url`, `pyjson`) |
| `adapters/vault.py` | `vault` |
| `adapters/step_up.py` | `step_up` |
| `adapters/market_http.py` | `market_http` |
| `adapters/market_static.py` | `joseph_execution_core::demo_market` |
| `adapters/shadow.py` | `shadow` |
| `adapters/resolver.py`, `adapters/venues/base.FailClosedVenueAdapter`, venue `DOCUMENTED` capabilities | `resolver` |
| `adapters/venues/{live,http,ws,wire,signing,ratelimit,catalog,binance,bitget,hyperliquid,lighter,mexc,mexc_protobuf}.py` | crate `joseph-execution-venues` (Lighter's native `lighter-sdk` signer ported to Rust in `lighter_signer`/`lighter_crypto`) |
| `adapters/venues/{credentials.VaultCredentialSource,directory.RepositoryOrderDirectory}`, `platform/config.venue_settings`, `bootstrap._live_adapters` | `venues` |
| `reconciliation/live_streams.py` | `live_streams` |
| `adapters/brokers/{base,capabilities,catalog,ibkr,sinopac,cathay}.py` | crate `joseph-execution-brokers` (`ib_async` itself: its native `ibkr::wire` and `ibkr::session`; Shioaji: the sidecar `adapters/brokers/shioaji_sidecar.py`) |
| `bootstrap.{broker_account_lookup,build_brokers,pump_brokers}`, `platform/config.securities_from_env` (brokers) | `brokers`, `config` |
| `api/{app,auth,errors,schemas}.py`, `api/routers/*.py` | `api` (`mod`, `error`, `validate`, `routes`, `stream`) |
| `accounts/service.py` (except arming, in the core) | `services::accounts` |
| `oms/deployments.py` (except consent, in the core) | `services::deployments` |
| `oms/signal_intake.py` | `services::intake` |
| `platform/{config,logging,metrics,streams}.py` | `config`, `redact`, `metrics`, `streams` |
| `bootstrap.py` | `app` (composition root), `jobs` (background loops), `main.rs` |
| — | `handover` (cutover report) |

## Parity status

| Area | Status |
| --- | --- |
| Schema | The same versioned migrations as Python ([database migrations](../OPERATIONS.md#database-migrations)): one SQL file per dialect and version, embedded from the Python package, creating all 15 tables, indexes and the append-only audit triggers (SQLite, and on PostgreSQL a trigger function refusing UPDATE, DELETE and TRUNCATE). A Python database from before versioning is adopted unchanged; databases migrated by either runtime have the same schema dump and ledger (`tests/schema_migrations.rs`, SQLite and PostgreSQL). |
| Storage semantics | One process-wide lock per unit of work, transaction per unit, `orders.version` compare-and-set in SQL, unique constraints from the database (savepoints keep PostgreSQL transactions usable after a violation). JSON columns are written in `json.dumps` format. |
| Python DB -> Rust | Every row of a database written by the Python service reads back identically (snapshot test); the Rust OMS resumes its pending SUBMIT and reconciles its unknown ACK, keeps its idempotency keys and extends its audit chains. |
| Rust DB -> Python | The Python repositories read a Rust-written database to the same snapshot; chains verify and envelopes open. |
| Vault | Same envelope (v1, AES-256-GCM, raw 32-byte master key, key id as AAD, URL-safe Base64, `json.dumps(sort_keys=True)` payload): Python envelopes open in Rust, Rust seals byte-identical envelopes from the same inputs, Python opens Rust envelopes. Plaintext values are registered for log redaction; `Debug` never shows key material. |
| HTTP routes | All 29 operations of the OpenAPI document plus `WS /v1/stream/user`, with the same auth (bearer dev tokens, service token, paper provisioning on every authenticated request), status codes (Python `STATUS_BY_CODE`), error envelope, `X-Trace-Id` and CORS policy. |
| Responses | 75-step golden scenario against the Python service: equal up to id allocation order (see below); 2xx bodies validate against `execution.schema.json`, errors against `ErrorResponse`. |
| Validation | Pydantic rules and messages of `api/schemas.py` (extra fields, patterns, lengths, literals, lax booleans and integers, `body.<path>` locations, JSON decode position). |
| PAPER / SHADOW | Same simulators (core) and SHADOW recorder (decision mark, hypothetical price, deviation in bps). Both survive a restart, cutover or rollback the same way (see [PAPER and SHADOW durability](#paper-and-shadow-durability)); either service restores the state the other wrote. |
| LIVE | Same gates as Python (preview token, global gate, verification, arming, consent, Risk Gateway, kill switch). Binance, Bitget, Hyperliquid and MEXC adapters send requests byte-identical to Python's (signing goldens; Hyperliquid's EIP-712 signatures included). Lighter sends Python's requests with transactions and auth tokens signed like the SDK's native signer (randomized Schnorr signatures verified, every other byte compared; signer vectors re-signed byte for byte). IBKR sends `ib_async`'s bytes and decodes TWS messages as `ib_async` does (wire goldens); SinoPac maps orders, tags, fees and states as Python and drives Shioaji through the sidecar. Cathay fails closed. |
| Market gateway | `static` (DEMO) and `http`. The HTTP gateway sends the Python requests (`/v1/instruments?venue=&q=<native>` with an exact id match, `/v1/market/snapshot`, `/v1/market/orderbook?depth=`, `/v1/calendars/{id}/sessions?from_ms=&to_ms=`, `/v1/candles?tf=1d&limit=5`) without credentials, with a 5 s timeout and no redirects, and keeps the Python caches (instrument metadata 300 s, sessions 1 h per calendar and window hours, previous close 5 min, failures never cached). A transport error, timeout, non-200 status, body that is not JSON or JSON that is not an object answers `None`, so risk sees UNKNOWN and fails closed. |
| Metrics, user stream | Same Prometheus text and stream envelopes, sequencing, filters, replay window and `snapshot_required`. |

Known differences (all covered or documented by the tests):

- The core allocates an order's id before the `intent.created` audit record,
  Python after it. Ids are UUIDv7 in production, so only sequential test ids
  reveal it; the golden test compares ids up to a one-to-one renaming.
- Repeating quotients in risk-check `observed` texts carry 28 decimals in
  Rust instead of Python's 28 significant digits (core README).
- `INTERNAL` errors return `internal error` instead of the storage message.
- Lighter signs with a pure-Rust port of the SDK's native signer, so it
  needs no `lighter` extra or native library (crate README, "Lighter
  signing").
- Broker adapter differences (and the Python behaviours kept on purpose)
  are listed in the
  [crate README](../../crates/execution-brokers/README.md#known-differences).
- Venue adapter differences are listed in the
  [crate README](../../crates/execution-venues/README.md#known-differences).
- A Market response that is JSON but breaks the contract (missing
  precision field, bad decimal, unknown status or feed state) makes the
  HTTP gateway return an error where Python raises; the core treats both
  as unknown market data. httpx's 5 s timeout applies per phase, the Rust
  one to the whole request.
- The user stream sends heartbeats when the connection is idle in both
  directions (Python: when no event was sent).

## Tests and fixtures

`cargo test -p joseph-execution-engine` runs everything offline:

| Test | Covers |
| --- | --- |
| `tests/storage.rs` | unique constraints, CAS, rollback, row round trips, append-only audit, concurrent units of work |
| `tests/schema_migrations.rs` | with the Python migrator (`tools/execution_store_compat.py migrate`): the ladder from every version, Python- and Rust-migrated databases equal (schema dump, ledger, SQLite DDL), each runtime opening the other's, adoption of an unversioned database, both refusing a newer schema and an edited migration; audit rows stay append-only after either runtime's migration; a Market database is refused |
| `tests/python_compat.rs` | adoption of the committed pre-versioning Python database without a DDL change; committed Python database read + resumed by Rust; fresh Python database (with Python); Python reads a Rust database (with Python); PostgreSQL vs SQLite (`JOSEPH_TEST_POSTGRES_URL`); the PAPER simulator handover Python -> Rust -> Python -> Rust -> Python on SQLite and PostgreSQL (`tools/execution_simulator_handover.py`): after every crash the next engine reports the previous one's positions, settled and unsettled cash, simulated positions and open orders byte for byte, with no reconciliation mismatch |
| `tests/vault_vectors.rs` | Python envelopes open, byte-identical sealing, opaque failures, Python opens Rust envelopes (with Python) |
| `tests/api_goldens.rs` | the HTTP scenario against the Python goldens and the contract schemas |
| `tests/openapi_contract.rs` | every OpenAPI operation is routed and authenticated; every request model has the Python fields, required set, defaults and constraints |
| `tests/market_http.rs` | HTTP market gateway against a mock Market service: contract parsing (the Python gateway test), request shapes, caches, fail-closed answers (404, 500, not JSON, not an object, redirect, timeout, refused connection), and an engine with `JOSEPH_MARKET_GATEWAY=http` that refuses a preview while the Market is down and prices it once it answers |
| `tests/writer_lock.rs` | real processes on one database: Rust+Rust, Python then Rust, Rust then Python and Python+Python on SQLite (the second refuses to start, then starts once the first is gone; lock file contents); on PostgreSQL (`JOSEPH_TEST_POSTGRES_URL`) Rust+Rust (and Python+Rust both ways when the Python environment has psycopg), one writer per schema, a terminated lock session fences the next commit and calls the loss hook, and the lock is then free |
| `tests/flows.rs` | signal intake -> risk -> OMS -> PAPER -> audit over HTTP; SHADOW recording; LIVE refused at every gate with no adapter call; restart recovery (outbox resumes, unknown ACK reconciled without a second submit); the PAPER crash drill on SQLite and PostgreSQL (an open position, a resting limit, a triggered stop-limit, an ACKNOWLEDGED market order and a CANCEL_PENDING order survive a crash and complete); background loops and graceful shutdown; user stream auth, filters and replay |
| `tests/venues.rs` | a vault-stored Binance key against a local mock of the Binance API that checks every signature: unverified and unarmed accounts and unpreviewed orders are refused, a verified, armed, previewed LIVE order is sent signed and acknowledged, a kill switch blocks new exposure before the adapter, the gate off sends nothing; the stream supervisor applies a venue fill; the resolver's documented capabilities equal the venue catalog; with `JOSEPH_MARKET_GATEWAY=http` and a mock Market service a fresh LIVE snapshot passes `data.quote_fresh` and the order reaches the venue, while a stale or DEMO snapshot refuses it before the adapter |
| `tests/hyperliquid_live.rs` | a vault-stored Hyperliquid API wallet key against a local mock of the Hyperliquid API that recovers the EIP-712 signer of every action: unverified accounts are refused; a verified, armed, previewed LIVE order sends an agent-signed `updateLeverage` and `order` and is acknowledged |

| `tests/brokers.rs` | the default deployment and the LIVE flag alone never reach a broker (Python's refusal messages); an enabled IBKR broker reads the account number sealed in the vault and fails closed while the gateway is unreachable |

`cargo test -p joseph-execution-brokers` replays the broker goldens
(`tools/execution_broker_goldens.py`, recorded from the Python adapters and
`ib_async`) and runs the IBKR adapter against a mock IB Gateway, the SinoPac
adapter against a fake sidecar and, with Python, against the real sidecar
hosting a fake SDK; see the [crate README](../../crates/execution-brokers/README.md#tests-and-fixtures).

`cargo test -p joseph-execution-venues` replays the Python adapters'
request goldens (`tools/execution_venue_goldens.py`) byte for byte against
a local mock venue; see the [crate README](../../crates/execution-venues/README.md#tests-and-fixtures).

### System tests and PostgreSQL

`crates/system-tests` runs the 68 cross-service cases against this binary
as a real process (`JOSEPH_SYSTEM_EXECUTION_ENGINE=rust`; the clocked
instances run `joseph-system-clocked-execution`), behind the Python or the
Rust Market service, on SQLite or PostgreSQL
(`JOSEPH_SYSTEM_POSTGRES_URL`). Behind the Python Market all 68 pass, on
SQLite and on PostgreSQL; behind the Rust Market the gaps are the Rust
Market's (see the
[gap list](../../crates/system-tests/README.md#engine-mixes-and-known-gaps)).

CI runs this crate's storage, compatibility and writer-lock suites on
PostgreSQL 17 (`rust-migration.yml`, job `postgres`) and both Python
engines' pytest suites on PostgreSQL 17 (`ci-cd.yml`, job
`engines-postgres`, `JOSEPH_TEST_POSTGRES_URL`): every harness-built
Python engine gets a fresh schema. Both Python services depend on
`psycopg` (LGPL-3.0, the reviewed licence exception). Running them found that PostgreSQL databases had no
append-only guard on `audit_events`; both services now create the same
`audit_append_only()` trigger function and `BEFORE UPDATE`, `BEFORE
DELETE` and `BEFORE TRUNCATE` triggers there, as SQLite has triggers.

The Python checks run when `JOSEPH_EXECUTION_PYTHON` names an interpreter
with the Execution dependencies (this checkout's sources are put on
`PYTHONPATH`), or `joseph-execution-engine/.venv` exists; set
`JOSEPH_REQUIRE_PYTHON_COMPAT=1` to fail instead of skipping (then `uv run`
is used as a last resort). Regenerate the fixtures from the repository root
after changing the Python service or the scenario:

```sh
uv run --project joseph-execution-engine python tools/execution_store_compat.py \
  dump crates/execution-engine/tests/fixtures/python-execution.sql \
       crates/execution-engine/tests/fixtures/python-execution.snapshot.json
uv run --project joseph-execution-engine python tools/execution_store_compat.py \
  vault-vectors crates/execution-engine/tests/fixtures/vault-vectors.json
uv run --project joseph-execution-engine python tools/execution_api_goldens.py \
  crates/execution-engine/tests/fixtures/api-scenario.json \
  crates/execution-engine/tests/fixtures/api-goldens.json
```

## Cutover and rollback

The proposal's rule is one order writer per account at any time, dual-read,
and backward-readable schema. Both services use the same tables, so the
cutover moves write authority, not data; there is no schema change to undo.
SHADOW and PAPER validation come first; LIVE moves to Rust only with
`JOSEPH_MARKET_GATEWAY=http` and once every venue the deployment uses is
ported (see follow-ups).

1. **Shadow read.** Point a Rust instance with `JOSEPH_BACKGROUND_TASKS=false`
   at a copy of the production database (or a read replica) and compare
   `GET` responses and `handover-report` with Python's. Do not let it write:
   with background tasks off and no client traffic it only reads.
2. **PAPER/SHADOW validation.** Run the Rust service on its own database
   with PAPER and SHADOW deployments fed by the same Market signals, and
   compare decisions, fills and audit actions with Python's.
3. **Pause new exposure.** On the Python writer engage a GLOBAL kill switch
   per tenant (`cancel_open_orders: false`), or set `JOSEPH_EMERGENCY_HALT=true`
   and restart it. Reduce-only and protective orders keep working.
4. **Drain.** Let Python's outbox loop finish every pending SUBMIT. Run
   `handover-report` against the database until `ready_to_hand_over` is
   `true` (no pending SUBMIT, no RESERVED or SUBMITTING order).
   UNKNOWN_RECONCILING orders are listed in `unknown_ack_orders` and stay for
   the new writer to reconcile by client order id; never resubmit them by
   hand.
   PAPER and SHADOW need nothing: the new writer restores its simulators
   from the database (positions, cash, resting and ACKNOWLEDGED orders,
   triggers and id numbering), completes cancels left pending and
   resubmits PAPER unknown ACKs within the budget.
5. **Freeze and record.** Stop the Python service (it is now not a writer)
   and save the final `handover-report`: table counts, open orders by state,
   open positions, idempotency key count and every tenant's audit head.
6. **Start Rust as the writer** with the same `JOSEPH_DATABASE_URL`,
   `JOSEPH_VAULT_MASTER_KEY`, tokens and `JOSEPH_PREVIEW_SECRET`. Run
   `handover-report` again: counts, heads and positions must equal step 5,
   and every chain must verify. The outbox loop reconciles the unknown ACKs.
7. **Resume.** Release the kill switches through the Rust API (audited in
   the same chains). New orders are allowed only now.

**Rollback** (contract mismatch, unexplained gap, duplicate signal/order,
audit or tenant-isolation anomaly): repeat steps 3–7 in the other
direction — pause exposure on Rust, drain until `ready_to_hand_over`,
stop Rust, compare reports, start Python on the same database, release.
Because the Rust service writes only the Python schema (JSON in Python's
format, decimals in contract form, the same audit chain), Python reads every
row Rust wrote (`python_reads_a_rust_database`). If a newer Rust release
ever adds an irreversible schema change, freeze writes first and replay the
confirmed events since the checkpoint before switching back, as the
proposal requires; this release adds none. Both runtimes ship the same
versioned migrations, and either refuses a database migrated past the
versions it knows ([database migrations](../OPERATIONS.md#database-migrations)).

Both services refuse to run as a second writer of one database: see
[single-writer lock](#single-writer-lock).

### PAPER and SHADOW durability

The simulators work in memory, but nothing they hold is lost when the
process dies (SIGKILL, power loss, cutover, rollback). Their state is the
database's, written in the same transaction as the order, fill or position
change it belongs to:

| Simulator state | Stored in | Written by |
| --- | --- | --- |
| Positions and entry prices | `positions` | the OMS, with each fill |
| Realized PnL (equity) and cash settled at once | `fills.realized_pnl` | the OMS, with each fill |
| Securities cash flows and their T+n settlement time | `simulator_settlements` | the OMS, with each securities fill (the simulator computed the settlement from the calendar) |
| Working orders, fill quantity, amendments | `orders` | the OMS |
| Acceptance time (DAY expiry) and stop trigger | `simulator_orders` | the OMS, with each status report of the order; deleted when it ends |
| Order and fill id numbering | the stored `paper-N`, `paper-fill-N` ids | — |

At start, after the writer lock (Python `bootstrap.restore_simulators`,
Rust `Engine::restore_simulators`), each simulator reads one consistent
snapshot of its mode (`oms/simulators`) and rebuilds itself: positions as
stored; equity from every fill's realized PnL; settled cash from the fills
that settled at once plus the securities flows whose settlement time has
passed, the others pending; ACKNOWLEDGED, PARTIALLY_FILLED and
CANCEL_PENDING orders resting again with their fill, acceptance time and
trigger. A CANCEL_PENDING order is canceled and reported on the first tick,
so the cancel completes. SUBMITTING and UNKNOWN_RECONCILING orders are left
to the OMS, which finds the simulator has no record and resubmits within
its budget (a submit is idempotent by client id) or fails them. New ids
continue after the stored ones, so a new fill can never be mistaken for a
recorded one. A stop that triggers is reported even before it fills, so
the trigger is stored. Cash amounts are kept as the
database stores them (no trailing zeros), so a restored simulator reports
the same `settled_cash` text as the one that wrote it: each fill's
realized PnL and settlement flow is rounded half-even to 12 decimals, so
the sums are exact in any order and in both languages.

Reconciliation compares a simulator exactly: its positions and fill ids
are read in one step (`reconcile_view`, Python synchronously, Rust under
the simulator lock), and inside the comparing transaction the database
must hold exactly those fills of this process; otherwise a fill is in
flight (a request or the ticker produced it and has not recorded it yet)
and the account waits for the next pass. Other venues are read a second
time, fills pulled and applied again, before a difference is flagged.

Why not a separate simulator table with the whole simulator state: a
second copy written outside the OMS transaction could disagree with the
orders, fills and positions after a crash, and the reconciler would then
flag the difference. Rebuilding from the OMS's own records, plus the two
facts the OMS cannot derive (settlement times and triggers, written in the
same transaction), keeps one source of truth, needs no migration of
existing rows (old databases restore without the new rows: orders count
as accepted at creation and untriggered, securities fills as settled) and
behaves the same in both services by construction. What a crash can lose
is only what no transaction committed: a fill the simulator produced but
the OMS never applied, which the restored simulator simply produces again.

Tests: `tests/flows.rs` (crash drill), `tests/python_compat.rs`
(handover both ways, SQLite and PostgreSQL), Python
`tests/integration/test_simulator_restart.py`, and the system test
`crash_recovery_system` (both services killed mid-burst, every
Python/Rust handover).

### Single-writer lock

Every serving process takes a cross-process writer lock on its database
before it accepts requests (Rust `serve`; Python `create_application` and
the system-test clocked launcher); `migrate` and `handover-report` do not,
so the report can be read while the old writer drains. The lock is the
same in both languages, so any mix of Python and Rust processes
interlocks:

| Database | Lock | Released |
| --- | --- | --- |
| SQLite file | exclusive `flock(2)` on `<realpath of the database>.writer-lock`; the file holds `<pid> <python or rust>` of the holder | when the holder exits |
| PostgreSQL | session advisory lock `pg_try_advisory_lock(1246712645, hashtext(coalesce(current_schema(), '')))` on a dedicated connection, so each schema has its own writer | when that session ends |
| SQLite in memory | none | — |

A second process fails at startup with `another Execution engine is the
writer of this database (<holder>)` and a non-zero exit; it never waits.
On PostgreSQL the lock is a server session that can be lost (network,
`pg_terminate_backend`, server restart), so it is fenced: every unit of
work checks in its own transaction, just before it commits, that the lock
session still holds the lock and rolls back otherwise
(`the execution writer lock was lost`), and a monitor checks the session
every 2 s and stops the process at once (exit 1, no drain) when it is
gone. A supervisor that restarts the process then waits on the new
holder. SQLite's `flock` cannot be lost while the holder runs. The lock
does not cover NFS-mounted SQLite files, which SQLite itself does not
support.

In the cutover above, step 6 fails until the Python writer of step 5 has
exited, and rollback step "start Python" fails until Rust has exited.

## Follow-ups

- A Cathay adapter once Cathay publishes an SDK (it stays fail-closed,
  `CATHAY_AWAITING_SDK`, exactly as in Python).
- A paper-account run of both brokers like the Python `tests/brokers`
  opt-in suites (the image carries the Shioaji sidecar; see
  [Container image and Compose](#container-image-and-compose)).
