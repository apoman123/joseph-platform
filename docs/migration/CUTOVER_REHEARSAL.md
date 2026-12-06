# Cutover and rollback rehearsal on production-like data

This records the first rehearsal of the Python -> Rust cutover and the
rollback for the Market and Execution services on production-like
datasets built from real public market data, and the first performance
baselines of both services on the same data and hardware. It provides the
evidence for three open items of
[the migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md#資料切換與回滾)
(stages 0, 1 and 5): "anonymized production database and workspace
fixtures", "performance baselines with tolerances" and "the cutover and
rollback rehearsal on production-like data". It also lists what remains
open.

There is no production deployment, so the datasets are generated. The
Python services ran for an hour against the keyless public market data of
Binance, Bybit, OKX, Coinbase, Kraken and Hyperliquid while pseudonymous
tenants traded PAPER and SHADOW on real prices, then traded in volume on
the DEMO instruments. Everything is scripted in
[`tools/rehearsal`](../../tools/rehearsal) and repeatable. Raw data stays
outside the repository.

- [Verdict](#verdict)
- [Environment](#environment)
- [Datasets](#datasets)
- [Market cutover and rollback](#market-cutover-and-rollback)
- [Execution cutover and rollback](#execution-cutover-and-rollback)
- [Compose path](#compose-path)
- [SQLite to PostgreSQL and Compose](#sqlite-to-postgresql-and-compose)
- [Performance baselines and tolerances](#performance-baselines-and-tolerances)
- [Bugs found and fixed](#bugs-found-and-fixed)
- [Gaps](#gaps)
- [Reproduce](#reproduce)

## Verdict

| Rehearsal | SQLite | PostgreSQL |
| --- | --- | --- |
| Market, Python -> Rust -> Python (rerun after the scripts merge: small plan, SQLite default, PostgreSQL with the Rust scripts loops) | Data reads back identically (catalog, search ranking, 96,000 candles and their gaps, tenant state, Python's tables); Rust's cache survives restarts; Python resumes its outbox. Differences: documented gaps only (Coinbase `4h`, Kraken trade count, 5 contract-invalid Binance IDs, a catalog that does not refresh). | same |
| Execution, Python -> Rust -> Python, DEMO gateway | Pass: equal handover reports, identical API readback, valid audit chains, vault envelopes open both ways, crash drills both ways without a duplicate order | Pass |
| Execution, HTTP gateway (real Binance prices) | Pass (small activity) | not run |
| Compose overlay and exit path | Pass | — |
| Benchmarks against the proposed tolerances | Execution: Rust better on every latency and memory rule; fails idle and loaded CPU on SQLite. Market: Rust better on cold reads, fan-out, memory and CPU; fails warm closed-window latency (2.6–2.9 × Python; Rust on PostgreSQL is faster than Python) | Execution and Market: pass every rule |

Write authority moved Python -> Rust -> Python on both backends without a
data difference, after fixing one Rust rounding bug and one Rust startup
bug. One thing still blocks calling the cutover done: the Rust Market
service does not yet carry alert jobs or any external notification channel,
so with its dispatcher running it dead-letters the notifications Python
queued before the handover (gap 2). The PAPER simulators losing their state
on every restart (gap 1) is fixed: a rerun of the Execution rehearsal on
PostgreSQL flagged no position and refused no order for unknown account
state.
On SQLite the Rust Market candle reads miss the latency tolerances
(gap 4).

## Environment

| Item | Value |
| --- | --- |
| Date | 2026-12-06, 07:30–11:20 UTC (Sunday: crypto venues only; Taiwan and US sessions closed) |
| Revision | Branch `worktree-agent-a3532aaeba05407ad`: the seeds ran on `9c83178` plus the rehearsal tools; every rehearsal and benchmark ran after merging `main` at `2b271da` (Rust Execution HTTP gateway, single-writer lock, PostgreSQL audit guard) and the fixes below; the Market rehearsal ran again, with a small plan, after merging `main` at `6c30e03` (Rust Market scripts API, activations, signals, DEMO venue). |
| Host | AMD EPYC 7K62, 32 vCPUs, 31 GiB RAM, Ubuntu 24.04, kernel 7.0.0-30. Shared with other agents building and testing in parallel, so load and disk latency varied. |
| Disk | Data on the root disk (95 % full, slow `fsync`). Benchmark SQLite copies on tmpfs (`/dev/shm`). |
| Python services | CPython 3.14.7, `uv sync --frozen`, uvicorn, one worker each; `psycopg[binary]` 3.3.9 added for PostgreSQL (a dependency since, finding 14). |
| Rust services | rustc 1.96.0, `cargo build --release`. |
| PostgreSQL | 17.11 in Docker (`joseph-pg-test`), databases `rh_*`. |
| Docker | 29.8.0, Compose 5.5.1. |
| Venues | Public, keyless REST and WebSocket market data of Binance USDⓈ-M, Bybit, OKX, Coinbase Exchange, Kraken and Hyperliquid. No credentials, no Yahoo, LIVE trading off, private streams off. |

## Datasets

[`seed.py`](../../tools/rehearsal/seed.py) starts the Python Market service
on the six venues and the Python Execution service on the HTTP market
gateway, then provisions twelve pseudonymous tenants (`tn-` and `usr-` plus
ten random base32 characters, random bearer tokens; half active traders, a
quarter casual users, a quarter strategy-only bots). For an hour it runs
four things at once: a backfill of the candle plan through the Market API,
a recording of the market stream, manual trading spread over the hour, and
strategy signals with kill-switch drills. It then trades the DEMO
instruments in volume on the static gateway, leaves loose ends (a GLOBAL
kill switch on one tenant, an ACCOUNT switch on another, resting orders,
open positions) and stops both services with SIGTERM. Venue accounts get
fake credentials (`FAKE` and random hex) that the vault encrypts; their
verification reports `TRADING_UNAVAILABLE` because the LIVE gate is off, so
nothing is sent to a venue. Alert webhooks point at `https://….invalid`,
so their deliveries fail, retry and die as real ones would.

The Terminal persists no workspace server-side (they live in the browser),
so 26 workspace exports (`joseph.workspace-export` v2, validated against
`workspace.schema.json`) stand in as workspace fixtures.

| Dataset | SQLite | PostgreSQL |
| --- | --- | --- |
| Instrument catalog (both) | 6,195 instruments: Binance 957, Bybit 1,467, OKX 1,258, Coinbase 499, Kraken 1,437, Hyperliquid 577 | same |
| Candle plan | 662 series on 138 instruments: 12 × 1m (up to 90 days), 138 × 5m, 118 × 15m, 138 × 1h, 118 × 4h, 138 × 1d (up to 3 years) | same plan |
| Reference history (served by Python, `reference/`) | 3,350,720 final bars, 112 MB gzip JSON lines, 1,324 files | — (shared) |
| Market stream recordings | 15,347 envelopes, 20 minutes, 11 channels | 15,388 envelopes |
| Market database (Python tables) | 2.6 MB: 17 alert destinations, 36 alert jobs, 23 strategy activations, 14 tenant script versions, 177 signals, 341 alert deliveries (184 delivered, 157 dead), 9,733 recorded seconds bars | 13 MB: 359 deliveries (202 delivered, 157 dead), 187 signals, 14,086 seconds bars |
| Execution database | 75 MB: 42 accounts (24 paper, 18 venue accounts with 18 sealed credentials), 5,776 intents (3,073 refused by risk), 3,671 orders (2,874 PAPER, 797 SHADOW; 2,383 primary, 484 stop-loss, 484 take-profit, 320 close), 1,541 fills, 52 positions, 18,849 audit events, 29 deployments, 6 kill switches, 12 limit sets | 55 MB: 6,205 intents, 5,092 orders, 2,129 fills, 63 positions, 22,513 audit events, 12 kill switches |
| Real-price fills | 9 on the Binance BTC perpetual (others were refused, see the gaps) | 9 |
| Workspace exports | 26 files (shared) | — |
| Venue requests of the seed | Bybit 10,188, Coinbase 5,522, OKX 2,809, Binance 1,519 (7 HTTP 429), Hyperliquid 705, Kraken 469 | Bybit 11,344, Coinbase 2,645, OKX 2,356, Kraken 640, Hyperliquid 291, Binance 267 (2 × 429) |

Everything lives in `/root/joseph-rehearsal-data`: about 220 MB of seeds,
1.9 GB with the run records and the 714 MB benchmark database. The
PostgreSQL seeds are `rh_seed_market` and `rh_seed_execution`; the scratch
databases of the runs are dropped.
Nothing raw is committed. The datasets contain no user data: identities,
tokens, labels, credentials and webhook targets are generated.

Being gentle with the venues shaped the dataset. The first attempt drew an
IP ban from Binance (HTTP 418) within four minutes, at about 1,500 request
weight a minute: the Python Market's trade recorder backfills every used
instrument over `aggTrades` (weight 20 each), and the paper simulator of
the Python Execution service reads a full Market snapshot (four Binance
requests) for every instrument with open orders or positions on every
one-second tick. The final seed therefore paces each venue in the backfill
(Binance one 1,500-bar request every 2 s, Hyperliquid one every 6 s), limits
recording to two instruments, and trades real prices only on Bybit, OKX and
Coinbase. Binance still answered nine HTTP 429s over the two hours (the IP
is shared with other agents); the scripts back off for a minute each time.

## Market cutover and rollback

[`rehearse.py market`](../../tools/rehearsal/rehearse.py) runs on a copy of
the seed and hashes every table (row counts and a SHA-256 of the sorted
rows) between steps. Python runs with strategy activations, trade recording
and the alert outbox paused so that its own writes do not blur the
comparison; its script alert jobs cannot be paused and keep writing
`python_script_jobs`, `signals` and `alert_outbox`, which the checks allow.

1. **Python reads the seed**: the catalog of every venue (in ranking
   order), seven instrument searches, 200 candle windows of 500 closed bars
   (every 1m series and a reproducible sample of the rest, inside the
   backfilled history), and every tenant's alert destinations, alert jobs,
   activations, signals and scripts. The catalog is saved as the Rust
   service's `JOSEPH_RUST_INSTRUMENTS_FILE`. Python stops.
2. **Rust reads the Python database**: the same catalog, searches and
   windows. Bars are compared field by field (OHLC, volumes, turnover,
   trade count, taker volume, finality) along with the gaps, and against
   the reference history Python served during the seed.
3. **Rust backfills its cache and streams live**: the full candle plan
   through the Rust API, then the market stream of every 1m series and two
   5m ones for the live period. Every final bar streamed must be in the
   cache afterwards. Rust stops; every table but its own three
   (`candle_cache`, `candle_cache_coverage`, `instrument_catalog`) must
   hash as before.
4. **Rust restarts on its own cache**: the windows must read back as before
   the restart.
5. **Rollback: Python reads the database Rust wrote**: the same reads, and
   Python's tenant state must equal step 1 (alert jobs may only advance
   their check times, signals may only be added). Rust's tables must hash
   as Rust left them.
6. **Python resumes its loops** for 45 s with the normal settings: alert
   deliveries that were due must be attempted.

| Check | SQLite (full plan) | PostgreSQL (medium plan) |
| --- | --- | --- |
| Python reads the seed (200 windows, paced for the venues) | 350 s | 334 s |
| Python-written tables Python itself changed while reading | `alert_outbox`, `python_script_jobs`, `signals` (allowed) | same |
| Catalog identical, Python -> Rust (6,195 instruments, ranking order included) | pass, except the 5 contract-invalid Binance IDs Rust skips | same |
| Seven searches ranked identically | pass | pass |
| Candles and gaps, Python -> Rust | 96,000 bars: 81,500 equal, 14,500 known difference (Kraken trade count), 0 different; gaps equal; 8 Coinbase `4h` windows unsupported by Rust | same |
| Rust candles against the seed reference | 79,000 equal, 14,500 known difference, 0 different, 2,500 outside the reference (finding 10) | same |
| Rust backfill | 662 series, 4,139 requests, 3,759,378 final bars, 58 min (Binance-paced); 95 refused windows (Coinbase `4h`) | 337 series, 880 requests, 639,734 bars, 12 min |
| Rust candle cache after backfill and stream | 3,183,244 rows, 962 coverage spans; database 714 MB | 718,127 rows, 490 spans |
| Live stream (15 min SQLite, 10 min PostgreSQL) | 22,498 envelopes, 201 final bars, sequences increasing, no drop | 14,700 envelopes, 136 final bars |
| Every final bar streamed after the subscription is in the cache, with the same close and volume | 172 of 172 (one Coinbase bar was finalized and then revised on the stream, finding 16) | 108 of 108 |
| Tables other than Rust's three unchanged by Rust | pass (Rust created the empty `sparse_bars` tables) | pass |
| Rust start on its own database | 0.64 s | 1.67 s |
| Cache survives a restart (96,000 bars) | identical | identical |
| Rollback: Python tenant state (alert destinations, jobs, activations, signals, scripts) | identical | identical |
| Rollback: candles and gaps, Rust -> Python | same as forward | same as forward |
| Rollback: catalog | 1 Hyperliquid instrument differs: Python reread `xyz/NBIS` with tick `0.01`, Rust still serves the saved `0.001` (finding 17) | same |
| Rust's tables unchanged by Python | pass | pass |
| Python resumes the alert outbox | 546 due deliveries: 225 delivered (UI), 225 dead-lettered (webhooks; this Python ran without the webhook secret), 107 pending after 45 s | 500 due: 252 delivered, 251 dead-lettered, none pending |

After merging the Rust Market's scripts API, activations and signals
(`main` at `6c30e03`), the Market rehearsal ran again with the small plan
(80 windows, 5-minute stream): on SQLite with the Rust defaults
(`runs/20261206T111959Z-market-sqlite`), every check passed, and on
PostgreSQL with `--rust-scripts`, which starts the Rust service with its
Python worker and activation loop (`runs/20261206T112001Z-market-postgres`),
every check passed once activation progress is allowed to advance. The
Rust activation loop advanced all 23 activations and Python read them back
unchanged otherwise. Its alert dispatcher, which has no external senders
yet, dead-lettered the 419 webhook deliveries Python had queued before the
cutover with `no sender configured for WEBHOOK` (gap 2).

Two checks of the scripted runs failed for reasons in the scripts, now
fixed and rerun on the recorded data (`streamed-finals-recheck.json`,
`state-recheck.json` in each run): the streamed-bar check counted the bars
a subscription repairs before it starts, and the state check compared
alert jobs in listing order, which PostgreSQL does not keep stable (Python
lists them without `ORDER BY`). Reports are in
`runs/20261206T085717Z-market-sqlite` and
`runs/20261206T094544Z-market-postgres`.

## Execution cutover and rollback

[`rehearse.py execution`](../../tools/rehearsal/rehearse.py) follows the
handover procedure of [the Rust Execution guide](RUST_EXECUTION.md#cutover-and-rollback)
on a copy of the seed (a file copy, or `CREATE DATABASE … TEMPLATE`), with
the same tokens, vault master key and preview secret on both services. Both
run on the static DEMO gateway here: the activity and the crash drills send
thousands of orders, which on real prices would cost venue requests for
every order and every simulator tick (finding 9). The
[HTTP-gateway run](#http-market-gateway) below covers the other gateway.

1. **Python reads the seed.** The Python vault opens all 18 sealed
   credentials.
2. **Pause and drain** on Python: a GLOBAL kill switch per tenant
   (`cancel_open_orders: false`), cancel every resting PAPER and SHADOW
   order, poll the Rust `handover-report` until `ready_to_hand_over`, save
   the full API readback, stop Python (SIGTERM).
3. **Rust takes over** on the same database. `handover-report` must equal
   Python's (table counts, open orders by state, open positions,
   idempotency keys, every tenant's audit head), and the readback of every
   tenant (accounts, summaries, orders of every account and state,
   positions, fills, deployments, kill switches, limits, the newest 1,000
   audit events and `chain_valid`) must be identical, minus fields that
   depend on marks or read time.
4. **Rust is the writer** for four to seven minutes: it releases the
   switches, connects five more venue accounts with fake credentials (the
   Rust vault seals them) and trades about 1,500 actions: market, limit,
   post-only, stop and bracket orders, amends, cancels and closes.
5. **Rollback**: the same pause and drain on Rust, stop, start Python on
   the database Rust wrote, compare reports and readback again, release the
   switches and trade. The Python vault must open every envelope, the 18
   seed envelopes unchanged and the 5 Rust-sealed ones.
6. **Crash drills**, both directions: a burst of 400 small PAPER orders from
   32 threads, SIGKILL of the writer after 1.5 s (repeated until an order is
   left RESERVED or SUBMITTING), then the other service starts on the
   database. Every pending SUBMIT must be dispatched or reconciled, with one
   primary order per intent, no duplicate client order ID and no order
   filled beyond its quantity. The bursts trade on a tenant of their own,
   so its order counts can be checked; since gap 1 was fixed the seed
   tenants keep their positions through every restart as well.

| Check | SQLite | PostgreSQL |
| --- | --- | --- |
| Python vault opens the seed envelopes | 18/18 | 18/18 |
| Python drained (pause, cancel, outbox) | 18.9 s, 956 cancels | 32.3 s, 1,196 cancels |
| Handover reports equal, Python -> Rust | pass | pass |
| API readback identical, Python -> Rust | pass | pass |
| Rust start, to first request | 0.27 s | 0.27 s |
| Rust as writer | 409 s, 1,497 actions | 257 s, 1,497 actions |
| Rust drained | 40.5 s | 18.7 s |
| Handover reports equal, Rust -> Python | pass | pass |
| API readback identical, Rust -> Python | pass | pass |
| Audit chains verify (every step, every tenant) | pass | pass |
| Python vault after Rust: seed envelopes unchanged, Rust-sealed ones open | 23/23 | 23/23 |
| Crash Python -> Rust: left in flight | 1 RESERVED | 1 SUBMITTING (second attempt) |
| Crash Python -> Rust: after Rust resumed | 1 ACKNOWLEDGED, 14 FILLED, nothing pending | 33 ACKNOWLEDGED, 6 FILLED, nothing pending |
| Crash Rust -> Python: left in flight | 7 RESERVED, 1 SUBMITTING | 3 RESERVED, 6 SUBMITTING |
| Crash Rust -> Python: after Python resumed | 22 ACKNOWLEDGED, 44 FILLED, nothing pending | 47 ACKNOWLEDGED, 17 FILLED, nothing pending |
| Duplicate primaries, duplicate client IDs, overfills | 0, 0, 0 | 0, 0, 0 |
| Database after the run | 94 MB | 66 MB |

The first runs failed the readback comparison on position and account
margins: Rust returned `2185.8501313304721030042918455` where Python returned
`2185.850131330472103004291845`. That is fixed (see
[bugs](#bugs-found-and-fixed)); the table shows the runs after the fix.
Reports and readbacks are in `runs/20261206T092031Z-execution-sqlite` and
`runs/20261206T092034Z-execution-postgres`.

### HTTP market gateway

The same handover and rollback ran with `JOSEPH_MARKET_GATEWAY=http` on
both services, priced by a Python Market service on the six venues
(`--gateway http`, SQLite, `runs/20261206T092907Z-execution-sqlite`). Every
check passed: drains, equal handover reports, identical readback, valid
chains and the vault. The activity was kept small (27 actions on the
Binance BTC perpetual, the one traded instrument with a Market order book
and a modest snapshot cost): the Rust writer filled a PAPER market order
on the live Binance price, and most other intents were refused by the
risk gateway for the reasons in [the gaps](#gaps). The crash drills need
hundreds of orders and run on the DEMO gateway only.

## Compose path

[`compose.py`](../../tools/rehearsal/compose.py) rehearses the documented
Compose path of [the Rust workspace guide](RUST_WORKSPACE.md#connect-the-existing-services)
with production settings (`JOSEPH_ENV=production`, a fixed vault key, LIVE
gate off) under the project name `rh-compose`:

| Step | Seconds | Outcome |
| --- | --- | --- |
| Build the Market and Execution images from this checkout | 17.7 (cached) | pass |
| Create the containers, copy the SQLite seeds into the named volumes (owned by uid 10001) | 0.7 | pass |
| `up -d market execution` until healthy | 8.1 | 12 tenants, 3,671 orders, 1,541 fills, every audit chain valid |
| Build the Rust helper image (`crates/market-engine/Dockerfile`) | 345.8 | pass |
| Overlay `up -d market binance-rust-feed` | 7.4 | Market relayed 7 BTCUSDT perpetual candle requests to `127.0.0.1:8040`; 12 candle windows (6,000 bars) identical to the base stack |
| Exit path: stop and remove the helper, `up -d market` from the base file | 18.2 | Python feed again; 12 windows identical |
| Execution across the overlay | — | readback unchanged and the volume's table digests identical |
| `down -v --rmi all` | — | containers, volumes and images removed |

While running on the HTTP gateway the Python Execution service appended 37
`position.mismatch` audit events: its fresh paper simulator did not know
the positions in the database (gap 1, since fixed). There was no
Compose service, image or overlay for the Rust Execution service then, so
its cutover was rehearsed with processes only; both now exist and were
rehearsed below (finding 6).

## SQLite to PostgreSQL and Compose

PostgreSQL became the database of the default deployment after this
rehearsal. On 2026-12-06 and 07 the SQLite seeds were moved to PostgreSQL
17 with [`tools/sqlite_to_postgres.py`](../../tools/sqlite_to_postgres.py)
([procedure](../OPERATIONS.md#move-from-sqlite-to-postgresql)), the
services were run on the copies, and the Compose stack (PostgreSQL by
default) was rehearsed with the new Rust Execution overlay and the full
Rust stack. Binance was left out of every Market read: this host's IP was
banned there again (HTTP 418) when the runs started. Records are in
`runs/deploy-sqlite-to-postgres/`.

| Migration (one transaction, verified before commit) | Rows | Seconds | Checks |
| --- | --- | --- | --- |
| Execution seed (70.8 MB SQLite, 13 tables) | 37,338 | 5.1 | row counts and content hashes of every table; 12 audit chains valid and equal to the source; append-only triggers present; 18/18 vault envelopes byte-identical and opened with the seed's master key |
| Market seed (2.6 MB, 14 tables) | 10,543 | 1.6 | row counts and content hashes |
| Market database with the Rust candle cache (714 MB, 19 tables; `candle_cache`, `candle_cache_coverage` and `instrument_catalog` created from the Rust service's own DDL) | 3,202,709 | 111 | row counts and content hashes; 145 MiB peak memory |
| Reruns | — | — | a filled target refused; `--replace` copied again; `--verify-only` passed; refused while the source's `flock` or the target's advisory lock was held, or another session was connected |

| Run on the migrated databases | Result |
| --- | --- |
| [`rehearse.py execution --backend postgres`](#execution-cutover-and-rollback) on the migrated Execution seed (DEMO gateway) | every check passed: Python vault 18/18, drains, equal handover reports and identical API readback both ways, Rust writer for 234 s, valid chains, 23/23 envelopes after Rust, both crash drills without a duplicate |
| Python Market -> Rust Market -> Python Market on the migrated Market seed (Bybit, OKX, Coinbase, Kraken, Hyperliquid; Rust with its scripts API) | catalogs identical (5,238 instruments, ranking order included), 7 searches identical, 20 windows (10,000 bars) equal both ways, every tenant's activations and signals identical in Rust, Python's tenant state unchanged after Rust |

The Compose run used project `joseph-deploytest`, production settings
(`JOSEPH_ENV=production`, the seed's vault key, LIVE gate off) and
`deploy/.env` built from `.env.example`:

| Step | Outcome |
| --- | --- |
| Default stack from scratch: `up -d --build --wait` | postgres, market, execution and web healthy; one role and database per engine, neither role can connect to the other's database; 13 Execution tables with the three audit triggers; the Terminal (headless Chromium) called both engines over HTTP and WebSocket with no failed request |
| SQLite stack (`docker-compose.sqlite.yml`) on the seeds | healthy; readback of 12 tenants: 42 accounts, 3,671 orders, 40 positions, 1,541 fills, chains valid |
| The documented migration: stop, `up -d postgres`, `run … sqlite_to_postgres.py` in the Python images | both passed (37,375 and 13,091 rows) |
| Python stack on PostgreSQL | readback identical to SQLite's (the reconciler appended 28 `position.mismatch` events, finding 1); Market activations, signals and alert destinations identical; the Terminal reached both engines |
| Handover to Rust Execution (`docker-compose.rust-execution.yml`): pause and drain, `run … handover-report`, `up -d execution` | handover reports equal; readback identical; a second Python or Rust writer started next to it exited with the writer-lock error |
| Rust as the writer, then back to Python (`up -d execution` with the base file) | 59 actions accepted or refused and audited; after the drain, equal handover reports and identical readback in Python |
| Full Rust stack (`make compose-up-rust`, after the Rust Market alerts merged; catalog seeded from the Python Market's saved list) | postgres, Rust Market, Rust Execution and web healthy. Execution readback identical (one account's `stale` flag follows the Rust Market's snapshots). Market: catalog identical (4,661 instruments on four venues, ranking order included), 7 searches, 12 windows (6,000 bars) equal; activations and alert destinations identical (the Python image built before the merge listed destinations unordered; both now order them by id); the Rust activation loop only added signals. The Terminal reached both over HTTP and WebSocket. Found and fixed on the way: the Rust Market service sent no CORS headers and refused the Terminal's cross-origin market stream (`crates/market-engine/src/cors.rs`, `V1Options::stream_origins`) |
| Exit path (`make compose-up`) after a pause and drain of the Rust writer | Python Market and Execution healthy; readback identical and every chain valid; handover reports equal but for 4 intents the restarted Python Market's activation loop forwarded, which the paused writer refused (`risk.blocked`); Market windows equal; the Terminal reached both |
| Full Rust stack with tenant scripts (`JOSEPH_SCRIPT_RUNTIME=docker`, so `make compose-up-rust` adds the scripts overlay; DEMO venue, fresh databases) | the Rust Market service ran a built-in through its Python worker and a tenant indicator in a runner container; after `make compose-up` the Python Market service listed the tenant script from the shared tables and answered the same run request as Rust had |

## Performance baselines and tolerances

[`perf.py`](../../tools/rehearsal/perf.py) measures both services on the
same data and host, alternating Python and Rust, each run from a fresh
process; Execution runs also start from a fresh copy of the seed. SQLite
working copies live on tmpfs so that the root disk's `fsync` stalls do not
dominate; PostgreSQL runs use the Docker PostgreSQL. Each cell is the
median of the runs with the range in parentheses. The host was shared with
other agents (load average 5–9 during the runs), so the ranges are wider
than on a quiet machine; the tolerances below allow for that.

**Market** (the seed plus the Rust candle cache of the full plan, 714 MB;
60 closed 500-bar windows of 1m to 1d series and 12 closed 5,000-bar 1m
windows, read once cold and then 300 and 60 times warm, one request at a
time; 20 reads ending now on Bybit and Coinbase; 100 WebSocket clients on 8
candle channels of Binance, Bybit, OKX and Hyperliquid for 60 s):

| Metric (SQLite, 5 runs) | Python | Rust |
| --- | --- | --- |
| Start until ready (s) | 2.32 (2.07–2.37) | 0.64 (0.63–0.64) |
| Idle RSS (MiB) | 355 (353–357) | 108 (107–109) |
| Idle CPU (% of a core) | 7.89 (5.57–16.9) | 0.00 |
| First read of a window, p50 / p95 (ms) | 62.5 / 1,239 | 17.2 / 160 |
| Closed 500-bar window, warm, p50 (ms) | 6.10 (6.05–6.23) | 16.1 (15.9–16.6) |
| Closed 500-bar window, warm, p95 (ms) | 6.78 (6.62–7.24) | 18.5 (18.4–19.4) |
| Closed 500-bar window, warm, p99 (ms) | 7.95 (6.81–8.74) | 19.5 (19.1–21.1) |
| Closed 5,000-bar 1m window, warm, p50 (ms) | 51.8 (51.5–53.3) | 152 (146–155) |
| Closed 5,000-bar 1m window, warm, p95 (ms) | 5,117 (318–7,013) | 173 (171–175) |
| Closed 5,000-bar 1m window, warm, p99 (ms) | 6,665 (5,092–7,477) | 177 (174–182) |
| 500 bars ending now, p50 / p95 (ms) | 5.83 / 714 | 67.1 / 425 |
| Fan-out deliveries per second (100 clients × 8 channels) | 1,110 (1,055–1,208) | 1,178 (1,087–1,587) |
| Fan-out loss | 0 | 0 |
| Fan-out latency after the envelope's `event_ts_ms`, p50 / p95 / p99 (ms) | 7 / 10 / 14 | 3 / 5 / 8 |
| Spread of one update across the 100 clients, p95 (ms) | 5 | 5 |
| RSS while streaming (MiB) | 461 | 147 |
| CPU while streaming (% of a core) | 10.6 | 7.08 |

Python keeps recent history in memory: a warm closed window costs it 6 ms
and a window touching the current bar is served from its stream. Rust
reads every closed window from the database (16 ms for 500 bars, 152 ms
for 5,000) and fetches the current bar from the venue on every read
(67 ms). Python's large-window p95 and p99 are venue fetches: some
5,000-bar windows were fetched from the venue again on repeated reads (its
in-memory store is bounded per series), and one OKX read failed with
`VENUE_UNAVAILABLE`. Throughput of the fan-out is bound by the venues' update rate
(both services delivered every update to every client).

On PostgreSQL (the medium plan's cache, 718,127 rows; 3 runs) the same
reads are much faster for Rust, so its SQLite read path, not the cache
design, is what is slow:

| Metric (PostgreSQL, 3 runs) | Python | Rust |
| --- | --- | --- |
| Start until ready (s) | 2.33 | 1.67 |
| Idle RSS (MiB) | 369 | 104 |
| First read of a window, p50 / p95 (ms) | 63.7 / 776 | 6.41 / 42.7 |
| Closed 500-bar window, warm, p50 / p95 / p99 (ms) | 6.18 / 9.44 / 12.0 | 5.40 / 6.89 / 7.89 |
| Closed 5,000-bar 1m window, warm, p50 / p95 / p99 (ms) | 51.3 / 6,495 / 7,560 | 40.3 / 93.1 / 107 |
| 500 bars ending now, p50 / p95 (ms) | 5.64 / 650 | 57.5 / 367 |
| Fan-out deliveries per second | 1,233 | 1,342 |
| Fan-out latency, p50 / p95 / p99 (ms) | 7 / 10 / 15 | 3 / 5 / 8 |
| Spread across clients, p95 (ms) | 5 | 6 |
| RSS / CPU while streaming | 474 MiB / 12.8 % | 133 MiB / 7.78 % |

**Execution** (PAPER on the DEMO gateway, a fresh tenant: 400 sequential
market orders, then 8 clients sending 50 each, then 100 resting limit
orders placed and canceled, then 30 s at 5 orders a second; idle sampled
for 15 s after start):

| Metric | SQLite: Python | SQLite: Rust | PostgreSQL: Python | PostgreSQL: Rust |
| --- | --- | --- | --- | --- |
| Start until ready (s) | 0.80 | 0.27 | 0.80 | 0.27 |
| Idle RSS (MiB) | 102 | 26.6 | 115 | 24.7 |
| Idle CPU (% of a core) | 2.89 | 6.00 | 3.51 | 1.79 |
| Intent to ack (HTTP response), p50 / p95 / p99 (ms) | 14.3 / 17.8 / 65.7 | 11.3 / 14.2 / 64.1 | 40.3 / 61.0 / 204 | 26.2 / 32.0 / 182 |
| Intent to order event on the user stream, p50 / p95 (ms) | 14 / 17 | 10 / 12 | 40 / 45 | 23 / 27 |
| Orders per second, 8 clients | 59.8 | 68.8 | 18.1 | 29.3 |
| Latency under 8 clients, p95 (ms) | 205 | 212 | 704 | 411 |
| Resting limit order placement, p95 (ms) | 16.1 | 12.7 | 54.9 | 26.9 |
| Cancel of a resting order, p95 (ms) | 6.98 | 5.98 | 20.1 | 13.4 |
| RSS at 5 orders/s (MiB) | 110 | 53.2 | 122 | 45.2 |
| CPU at 5 orders/s (% of a core) | 15.0 | 19.4 | 20.1 | 11.4 |

With inline dispatch, a PAPER market order is acknowledged and filled
before the HTTP response returns, so the response time is the
intent-to-ack latency; the user-stream column confirms it from the
client's side. Coefficients of variation across runs were mostly below
0.2; the 8-client throughput varied most (0.4). In two of the ten Rust
runs the stream client saw only part of the order events and in two others
none of the resting orders was accepted; neither repeated in three
isolated replays, the medians are unaffected, and the benchmark now waits
for the stream subscription before sending (a loaded host connected late).

### Rerun after the market-data fixes (PostgreSQL)

After closing gaps 3, 4, 8, 10–13, 16 and 17 the Market benchmark ran again
on PostgreSQL (3 runs, medium plan, the same cache of 3,183,244 bars
restored from a dump before each run) for `main` and for the fixes, on the
same host and day (2026-12-06, 15:50–17:05 UTC). Binance had banned the
host's IP, so both runs used `perf.py --exclude-venue binance` (Binance left
out of both services, its windows and its fan-out channels) and the Python
service ran without its trade recorder (`JOSEPH_TRADE_RECORDING=false`).
Medians of p50 / p95 / p99 in milliseconds:

| Metric | Python, before | Rust, before | Python, after | Rust, after |
| --- | --- | --- | --- | --- |
| Closed 500-bar window, warm | 6.32 / 9.46 / 14.2 | 5.99 / 8.06 / 8.94 | 6.94 / 13.7 / 18.6 | 1.55 / 1.93 / 2.83 |
| Closed 5,000-bar 1m window, warm | 53.5 / 6,661 / 7,462 | 42.9 / 131 / 146 | 57.6 / 6,460 / 7,312 | 10.6 / 65.6 / 83.2 |
| 500 bars ending now | 7.11 / 633 / 668 | 58.6 / 990 / 1,284 | 6.58 / 603 / 662 | 1.91 / 79.8 / 328 |
| First read of a window | 334 / 3,000 / 6,095 | 7.53 / 50.4 / 124 | 333 / 2,960 / 5,440 | 7.47 / 63.6 / 98.8 |
| Idle / streaming RSS (MiB) | 366 / 386 | 105 / 118 | 367 / 401 | 167 / 175 |
| Fan-out deliveries per second | 553 | 713 | 540 | 710 |
| Start until ready (s) | 2.87 | 2.23 | 3.37 | 1.96 |

`check_tolerances.py` failed `main` on `recent_ms.p95` (990 against the
bound 950) and `fan_out.loss_ratio` (a few lost deliveries); it passes every
rule for the fixes. One process meets the targets, so Redis was not added.
Results: `perf/20261206T155015Z-market-postgres` (before) and
`perf/20261206T164736Z-market-postgres` (after).

### Tolerances

[`tolerances.json`](../../tools/rehearsal/tolerances.json) holds the
proposed rules and
[`check_tolerances.py`](../../tools/rehearsal/check_tolerances.py) checks
results against them (exit 1 on a failure). Each rule bounds the median
over the runs:

- **Rust against Python on the same data and host** (`max_ratio`): every
  latency percentile p50 and p95 at most 1.1 × Python's, p99 at most
  1.25 ×; throughput at least Python's ÷ 1.1; memory at most Python's
  (1.0 ×); CPU at most 1.1 ×; startup at most 1.1 ×. Venue-bound reads
  ending now get 1.5 ×.
- **Absolute bounds** (`max_value`): no fan-out loss, fan-out latency
  p95 under 250 ms and spread under 100 ms.
- **Rust against its own baseline** (`baseline_slack`, with
  `--baseline`): p50 and p95 latencies and memory at most 25 % worse, p99
  and CPU at most 50 %, throughput at most 20 % lower. The slack is two to
  three times the run-to-run variation observed here.

Latency rules that count whole milliseconds (stream latency and spread,
stream acknowledgements) also allow Python's median plus 2 ms
(`min_slack`), since one millisecond is already 20 % of a 5 ms median.

Against these rules, the results of this rehearsal are:

| Results | Failing rules (Rust median against the bound) |
| --- | --- |
| Execution, SQLite | `idle.cpu_pct` 6.00 against 3.18; `loaded.cpu_pct` 19.4 against 16.5 (gap 18; idle since fixed, 1.67 % in a separate measurement, `perf.py` not rerun) |
| Execution, PostgreSQL | none |
| Market, SQLite | `typical_ms` p50 16.1 against 6.71, p95 18.5 against 7.46, p99 19.5 against 9.94; `large_ms.p50` 152 against 57.0 (gap 4) |
| Market, PostgreSQL | none |

The results files are committed as the first baselines in
[`tools/rehearsal/baseline`](../../tools/rehearsal/baseline) (metrics,
machine description and arguments only), for
`check_tolerances.py --baseline`. A baseline is only comparable on the same
hardware; rerecord it when the benchmark machine changes.

## Bugs found and fixed

| Bug | Found by | Fix | Test |
| --- | --- | --- | --- |
| Rust Execution returned and stored prices with more digits than Python: `rust_decimal` division keeps 28 decimal places, Python's context 28 significant digits, and Python also rounds every product and sum. Position margins in `/v1/accounts` and `/v1/positions` differed after the cutover (`686.8617970370370370370370371` against `686.861797037037037037037037`), and a Rust writer stored average fill and entry prices Python would not. | Execution readback, Python -> Rust | `decimals::py_div`, `py_mul`, `py_add` and `py_round` in `execution-core` (exact long division, half-even to 28 significant digits), used for average fill and entry prices, margins, the paper venue's entry price, the preview margin and the book's fill estimate. | `decimals::tests::divides_like_python_decimal_context`, with vectors from Python's `decimal` |
| Rust `py_mul` and `py_add` rounded twice when the exact result did not fit a `Decimal` mantissa (rust_decimal first, then to 28 digits): a short ETH position's margin read back as `579.960375675675675675675676` from Rust and `579.9603756756756756756756755` from Python. | Execution readback, Rust -> Python (rerun after gap 1) | Both form the exact product or sum in limbs and round once, half-even. | `decimals::tests::wide_products_and_sums_round_once_like_python` |
| The Python paper simulator filled one order twice when a tick ran while the order's submission awaited market data (HTTP gateway): the OMS refused the overfill, but the simulator's cash kept the extra fee. | System test `crash_recovery_system` | Submissions, cancels and ticks take turns on an `asyncio.Lock`, as the Rust simulator's mutex makes them. | `test_a_tick_never_matches_an_order_still_being_submitted` |
| The Rust Market service refused to start on the saved Python catalog: Binance lists five USDⓈ-M perpetuals named in Chinese characters (`binance:perp:龙虾USDT`), outside the contract ID alphabet, and one such row failed the whole `JOSEPH_RUST_INSTRUMENTS_FILE`. | Market cutover start | `Listing::parse_list_lenient` keeps the valid rows, skips the others and names them on stderr. | `api::instruments::tests::lenient_list_skips_invalid_instruments` |

Both fixes are in commits `88c9d37`, `b1356d9` and `1df66b7`; `cargo fmt`,
`cargo clippy -D warnings` and the tests of `execution-core`,
`execution-engine` and `market-engine` pass.

## Gaps

Large gaps, reported rather than fixed:

1. **Fixed: PAPER and SHADOW simulator state lived in process memory, in
   both services.** After any restart, cutover or rollback the fresh
   simulator knew none of the database's positions or resting orders. The
   reconciler then recorded `position.mismatch` (37 in the Compose run) and
   the risk gateway refused every new order of those accounts with
   `account.state_known`: 3,532 refusals in the SQLite run, 2,630 on
   PostgreSQL. Market orders acknowledged just before a crash stayed
   `ACKNOWLEDGED` (979 at the end of the SQLite run), cancels of forgotten
   orders stayed `CANCEL_PENDING`, and `settled_cash` restarted from the
   starting equity.

   *Fix:* both services rebuild their simulators from the database at
   start, identically, and either restores what the other wrote. The OMS
   already stores positions, fills (with their realized PnL) and orders;
   it now also stores, in the transaction of each change, the two facts it
   could not derive: each securities fill's settlement time and amount
   (`simulator_settlements`) and each working order's acceptance time and
   stop trigger (`simulator_orders`). Restoring puts positions back as
   stored, rebuilds equity and settled cash from the fills, keeps unsettled
   flows pending, rests ACKNOWLEDGED and PARTIALLY_FILLED orders again,
   completes pending cancels, and continues the simulator ids. Cash amounts
   are kept at a fixed scale so the rebuilt cash equals the accumulated cash
   to the last digit. The reconciler compares a simulator exactly: it
   reads the simulator's positions and fill ids in one step and compares
   them only when the database holds exactly those fills (a fill in flight
   defers the account to the next pass); other venues are read a second
   time before a difference is flagged. Design and tests:
   [PAPER and SHADOW durability](RUST_EXECUTION.md#paper-and-shadow-durability).

   *Evidence:* `rehearse.py execution --backend postgres` (seed converted
   from the SQLite seed with `convert_seed.py`, DEMO gateway, no venue
   called) now counts what the run adds: **0** positions flagged
   (`position.mismatch` or `position.unexpected`) and **0**
   `account.state_known` refusals, across the Python -> Rust handover, 245
   s of Rust trading on the seed tenants' positions, the rollback and both
   crash drills; the readbacks now also compare `settled_cash` and
   `unsettled_cash` and are identical in both directions; every check
   passes (`runs/20261206T183323Z-execution-postgres`, the final code;
   also `runs/20261206T171036Z-execution-postgres`). Earlier reruns
   found the remaining issues fixed above: one transient mismatch and 10
   refusals before the confirmation read, and a 28th-digit difference in one
   account's settled cash before the fixed-scale ledger; the system test
   then caught a mismatch flagged during a burst, which the exact simulator
   comparison closed, and a Python double fill (see the bugs table); a
   later rerun found a Rust margin rounding bug (also in the table). The
   system test
   `crash_recovery_system` kills Market and Execution with SIGKILL in the
   middle of a burst and restarts them Python -> Python -> Rust -> Rust ->
   Python; the unit and engine tests cover a crash with an open position, a
   resting limit, a triggered stop-limit, an ACKNOWLEDGED market order and a
   CANCEL_PENDING order, and the Python -> Rust -> Python -> Rust -> Python
   handover byte for byte, on SQLite and PostgreSQL.
2. **The Rust Market service does not yet carry the whole Market
   service.** By default it serves market data only: the 546 (SQLite) and
   500 (PostgreSQL) deliveries Python's alert jobs had queued stayed pending
   through the Rust phase and Python delivered or retired them after the
   rollback. With the scripts API enabled (merged during this rehearsal)
   Rust runs activations, signals and the alert dispatcher, but not alert
   jobs, tenant scripts or any external notification channel, and its
   dispatcher dead-letters every delivery to a channel it cannot send:
   after a cutover it would permanently drop the webhook, Telegram, LINE,
   e-mail, WhatsApp and web-push notifications Python queued before the
   handover (419 in the rehearsal). Until the senders are ported, either
   leave the dispatcher to Python or keep undeliverable channels pending.
   **Fixed for alerts:** the Rust service now ports alert jobs
   (`/v1/script-alerts`), subscriptions (`/v1/alerts/*`) and every
   notification channel (webhook, Telegram, LINE, e-mail, WhatsApp, Web
   Push), configured by the Market service's variables. Both dispatchers
   claim only deliveries on channels they can send, so a channel without
   credentials stays pending, never dead-lettered, and either service
   delivers or resumes what the other queued (SQLite and PostgreSQL,
   `crates/market-engine/tests/alert_handover.rs`). See
   [Alerts and notifications](RUST_WORKSPACE.md#alerts-and-notifications).
3. **Aggregated timeframes.** Python serves timeframes a venue does not
   publish by folding a shorter one (Coinbase `4h` from `1h`; Binance
   `10m`, `45m`, `8h`); the Rust service refuses them with
   `VALIDATION_FAILED` (8 Coinbase `4h` windows of every Market run).
   **Fixed:** the Rust Market folds them like Python
   (`joseph_market_core::aggregate`: same bars, completeness, finality and
   `.agg{child}` labels; Binance `8h` is folded from `4h` in both). Tests:
   `aggregate::tests`, `tests/aggregated.rs` against Python goldens
   (`candles-aggregated-cases.json`). Seconds bars are served on Binance
   perpetuals, Hyperliquid and the DEMO venue as Python builds them
   (`market-core` `trade_bars`, `seconds`; `tests/seconds_bars.rs`); Bitget,
   MEXC and Lighter seconds bars are still missing in Rust.
4. **Rust candle reads on SQLite and the open bar.** Warm reads of closed
   windows come from the database: on SQLite 2.6 to 2.9 times slower than
   Python's in-memory store (16 ms against 6 ms for 500 bars), on
   PostgreSQL faster (5.4 ms), so the SQLite read path is the cost; a
   memory layer or a faster SQLite decode would meet the tolerance. Every
   read that reaches the current bar also asks the venue for it again
   (57–67 ms against Python's 6 ms): under many charts this multiplies venue
   requests that Python serves from its stream.
   **Fixed:** the read-through cache keeps recent closed windows in a
   bounded memory (`JOSEPH_RUST_CANDLE_MEMORY_BARS`), serves the open bar
   from an edge cache the live stream keeps current (refetched after a
   twelfth of a bar, 1–10 s, like Python), fetches the edge concurrently
   with the closed part, writes fetched bars behind the read and shares one
   venue request among identical concurrent fetches. Tests:
   `cache::tests`, `tests/read_through.rs`. See [the rerun](#rerun-after-the-market-data-fixes-postgresql): every PostgreSQL tolerance passes.
5. **PAPER market orders on real prices need a Market order book, which
   the Python Market service has only for Binance and Hyperliquid.** With
   the HTTP gateway, PAPER market orders on Bybit, OKX and Coinbase were
   refused with `liquidity.slippage` ("Order book is missing or stale"),
   and Bybit order book requests answered `UNSUPPORTED`. The venues that
   have books are the ones whose snapshots are expensive (finding 9).
   **Fixed** (2026-12-07). Both Market services now serve
   `/v1/market/orderbook` from a live L2 book for Binance, Bybit, OKX,
   Coinbase, Kraken, Hyperliquid, Bitget, MEXC and Lighter (spot and
   perpetual markets as each venue lists them), with each venue's sequence
   rule and Kraken's checksum, resyncing on a gap. A request opens the
   instrument's book on demand, one upstream subscription shared by every
   caller, closed 60 s after the last request; REST is only the fallback,
   at most once per instrument a second (see
   [order books](RUST_WORKSPACE.md#order-books)). Both services replay the
   same synthetic fixtures (`joseph-market-engine/fixtures/books/`) to the
   same contract JSON. Deriv publishes no order book and stays unsupported,
   so PAPER market orders on Deriv are still refused with
   `liquidity.slippage`. A paced live smoke (one book and one PAPER market
   buy of about 120 USD per instrument, 3 s apart) filled every order:

   | Market / Execution | Binance perp | Bybit spot, perp | OKX spot | Coinbase | Kraken | Hyperliquid | Bitget perp | MEXC | Lighter | Deriv |
   | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
   | Python / Python | filled | filled, filled | filled | filled | filled | filled | filled | filled | filled | refused (no book) |
   | Python / Rust (`JOSEPH_MARKET_GATEWAY=http`) | filled | filled, filled | filled | filled | filled | filled | filled | filled | filled | refused (no book) |
   | Rust / Rust | filled | filled, filled | filled | filled | filled | filled | filled | filled | filled | refused (no book) |
   | Rust / Python | filled | filled, filled | filled | filled | filled | filled | filled | filled | filled | refused (no book) |

   Every book came from the venue WebSocket (`*.ws`, not stale, 0.2–3.4 s
   for the first request, Coinbase slowest for its ~4 MB snapshot; Kraken
   `checksum_verified: true`), from both Market services, including the
   Rust-only Binance spot, OKX swap and Bitget spot books. The Rust rows
   needed the Rust Market snapshot to carry what the Python one does: the
   Rust service now builds `/v1/market/snapshot` from the same venue ticker
   endpoints as Python (replayed against Python goldens), and both services
   take the best bid and ask from the instrument's open live book.
6. **Fixed: no Compose service or image for the Rust Execution service.**
   `crates/execution-engine/Dockerfile` (Rust 1.94, with the Shioaji sidecar
   on a Python runtime; SinoPac's SDK installed at build time on request,
   since its licence grants no redistribution) and
   `deploy/docker-compose.rust-execution.yml` swap it in on the same
   PostgreSQL database, settings, vault key and writer lock, with the
   exit path back to Python; `make compose-up-rust` runs the full Rust
   stack. Rehearsed in [Compose](#sqlite-to-postgresql-and-compose); CI
   runs it in `compose.yml`.
7. **SQLite on a slow disk.** On this host's root disk the services
   occasionally stalled: one Python Execution request took over 60 s under
   concurrent load, and the Rust writer drained 957 cancels in 40 s (once
   212 s) where Python took 19 s on the same SQLite data; on PostgreSQL
   Rust drained faster than Python. The benchmarks therefore use tmpfs.

Smaller findings:

8. **Python Market lists contract-invalid instrument IDs** (the five
   Binance perpetuals above): its own candle route cannot accept them.
   **Fixed:** the Python registry skips and logs them like Rust
   (`test_registry_contract_ids.py`).
9. **Venue load of the Python services.** The paper simulator reads a full
   Market snapshot per instrument with open orders or positions on every
   one-second tick (four Binance requests, or Hyperliquid info requests of
   weight 20), and the trade recorder backfills each used Binance
   instrument with `aggTrades` (weight 20). One hour of modest PAPER
   trading on Binance and Hyperliquid instruments exceeds their per-IP
   limits; this rehearsal got a Binance IP ban (HTTP 418) on its first try.
   *Fixed for the Execution simulators* (both services): one tick reads
   each instrument's quote and book at most once, shared by every order,
   account and both simulators, and with the HTTP gateway resting orders
   reuse a quote for `JOSEPH_SIM_QUOTE_INTERVAL_MS` (default 3,000 ms), so
   simulator snapshot reads fall from one per open order per second to one
   per traded instrument every three seconds; submissions still read fresh
   prices (tests `test_resting_orders_share_one_quote_per_instrument` and
   `resting_orders_share_one_quote_per_instrument`). Not measured against a
   live venue: Binance banned this host again while the fix was made, so
   every run used DEMO prices. The Market recorder's `aggTrades` backfill
   is Market-side and still open.
10. **Python Market deep history in a long-running process.** During the
    seed backfill the Python service reported windows more than about
    50,000 1m bars back as gaps (`JOSEPH_MAX_ANCHORED_BARS`), although a
    fresh process served them; the reference history of the Binance 1m
    series therefore covers 35 of the planned 90 days. The Rust cache
    holds the full 90 days. **Fixed:** the store, full of recent bars,
    evicted the deep window it had just fetched as the oldest bars; it now
    spares the bars just written (`test_deep_history.py`).
11. **Python Market WebSocket keepalive.** The recorder's socket was
    closed with "keepalive ping timeout" four times in about three hours
    (three on SQLite, one on PostgreSQL); the recorder now resumes with
    `last_sequence`. **Fixed:** the trade recorder committed its archive
    on the event loop, so a slow commit starved the pings; archive writes
    now run on one writer thread
    (`test_archive_writes_never_block_the_event_loop`).
12. **Slow Python Market shutdown.** SIGTERM took up to 35 s with stream
    clients connected (Rust: under 1 s). **Fixed:** venue sockets waited up
    to 10 s for Binance's close frame (about 9 s late), one feed after
    another; they now wait at most 1 s and stop concurrently (18.2 s to
    1.2 s in a measured run; `test_ws_close.py`,
    `test_close_stops_sessions_concurrently`).
13. **Known differences** kept out of the pass/fail comparisons and listed
    in each report: the Rust Kraken adapter keeps Kraken's trade count
    (`trade_count`), Python's drops it (14,500 of 96,000 compared bars);
    **fixed:** the contract field is the venue's trade count, so Python
    keeps it too (`test_public_venues.py`);
    paper account cash no longer differs (finding 1 fixed); equity still
    depends on the DEMO marks.
14. **Fixed: PostgreSQL driver.** Both Python services documented
    `postgresql+psycopg://` but did not depend on psycopg, so `uv sync`
    removed a manually installed driver. `psycopg[binary]` is now a locked
    dependency of both (in their images too; LGPL-3.0, the reviewed
    licence exception), and PostgreSQL 17 is the Compose default. The
    Python services otherwise ran an hour of load on PostgreSQL 17 without
    errors, and their databases cut over to Rust and back.
16. **Premature finals on polled venues.** The Rust stream closed a
    Coinbase 1m bar at the minute boundary with the last polled values
    (volume 2.13), then sent revision 1 six seconds later (volume 27.71);
    the cache holds the revised bar. Coinbase's REST candles lag the
    minute, so a consumer acting on the first final sees a partial bar.
    Python had the same flaw. **Fixed** in both: Coinbase and Kraken REST
    bars are final only 15 s after their end (`POLL_SETTLE_MS`); a settling
    bar is live, not a gap, and Rust stream recovery repairs only settled
    bars (`coinbase::tests::finalizes_bars_once_settled`,
    `polled_streams_repair_only_settled_bars`, `test_poll_settle.py`).
17. **The Rust catalog does not refresh.** Rust serves the instrument
    file it was started with; during the 1.5-hour run Hyperliquid changed
    the tick size of `xyz/NBIS` and only Python, which rereads the venues,
    picked it up. **Fixed:** the Rust Market lists Binance, Bybit, OKX,
    Coinbase, Kraken and Hyperliquid itself, parsed like Python, on
    Python's cadence (every 60 s, a venue at most every 5 minutes;
    `JOSEPH_RUST_INSTRUMENT_REFRESH_S`), skipping and naming invalid IDs
    (`catalog::tests`, `tests/catalog_refresh.rs`). Bitget, Deriv, MEXC and
    Lighter keep their seeded rows. `/v1/venues` now lists every enabled
    crypto venue with its capabilities and feed health, as Python does
    (`tests/live_venues.rs`).
18. **Fixed: Rust Execution idle CPU on SQLite.** On the seed database the
    Rust service used 6 % of a core at idle against Python's 3 %; disabling
    the one-second loops (the simulator tick and the broker pass share
    `JOSEPH_TICK_INTERVAL_MS`) brought it to 1 %, and on PostgreSQL Rust
    used 1.8 % against Python's 3.5 %. The cost was the broker pass: every
    tick it decoded up to 2,000 working orders of every mode to find the
    LIVE ones. Both services now filter the LIVE mode in the database
    (`OrderQuery.mode`, `orders.list(mode=...)`), so an idle pass reads no
    row: Rust idle CPU on a tmpfs copy of the SQLite seed fell from 6.07 %
    to 1.67 % of a core (30 s samples, release build), now with the 956
    restored resting orders ticking; the reconcile pass is most of the
    rest (0.3 % without it).
19. **Python lists alert jobs without an order**; on PostgreSQL the order
    changes after updates. **Fixed:** both services list a tenant's alert
    jobs newest first, then by id, and subscriptions by storage key.
20. **Not exercised:** Taiwan and US sessions in progress, Yahoo, LIVE
    trading and private streams, broker adapters, and a Market database
    with years of Python-recorded trades. *Partly covered since:* the
    [credentialed live smoke of 2026-12-06](RUST_WORKSPACE.md#credentialed-live-smoke-2026-12-06)
    read the closed Taiwan (Fugle) and US (Alpaca, IEX) history of both
    Market services on PostgreSQL, bar for bar, and fixed three Rust and
    one shared bug it found. Live sessions are still not exercised (it also
    ran on a Sunday). A Fugle key does not fill `sparse_bars`: only the
    Python Taiwan adapter's MIS recording during a session and SinoPac
    kbars write it, never Fugle REST history, so the table stays empty
    until a weekday run records a session.

## Reproduce

From the repository root. Data goes to `$JOSEPH_REHEARSAL_DATA` (default
`/root/joseph-rehearsal-data`) and PostgreSQL databases named `rh_*` to
`$JOSEPH_REHEARSAL_PG` (default the shared PostgreSQL 17 on
`127.0.0.1:55471`). The scripts start and stop every process they use (by
PID, SIGTERM then SIGKILL) and drop their scratch databases unless told to
keep them.

```sh
export CARGO_BUILD_JOBS=6 TMPDIR=/dev/shm
cargo build --locked --release -p joseph-market-engine -p joseph-execution-engine
(cd joseph-market-engine && uv sync --frozen)
(cd joseph-execution-engine && uv sync --frozen)
PY=joseph-market-engine/.venv/bin/python
# Both services depend on psycopg, so uv sync installs the PostgreSQL driver.

# Datasets (about 80 minutes each; run them side by side).
$PY tools/rehearsal/seed.py --backend sqlite --scale full
$PY tools/rehearsal/seed.py --backend postgres --scale full --port 18200 --skip-reference
# If a seed stops after its live period: finish it on the same databases.
$PY tools/rehearsal/seed.py --backend sqlite --finish-only --live-minutes 20

# Cutover and rollback.
$PY tools/rehearsal/rehearse.py market --backend sqlite --scale full --live-minutes 15 --save-perf-db
$PY tools/rehearsal/rehearse.py market --backend postgres --scale medium --save-perf-db --port 19200
$PY tools/rehearsal/rehearse.py market --backend postgres --scale small --rust-scripts --port 19300
$PY tools/rehearsal/rehearse.py execution --backend sqlite --port 19400
$PY tools/rehearsal/rehearse.py execution --backend postgres --port 19600
# Without the PostgreSQL seed: build it from the SQLite one, offline.
(cd tools/rehearsal && uv run --project ../../joseph-execution-engine \
  --with 'psycopg[binary]>=3.2,<4' python convert_seed.py \
  /root/joseph-rehearsal-data/seed/sqlite/execution.db rh_seed_execution)
$PY tools/rehearsal/rehearse.py execution --backend sqlite --gateway http --actions 30 --port 19800
$PY tools/rehearsal/compose.py

# Benchmarks and tolerances.
$PY tools/rehearsal/perf.py execution --backend sqlite --runs 5
$PY tools/rehearsal/perf.py execution --backend postgres --runs 5
$PY tools/rehearsal/perf.py market --backend sqlite --scale full --runs 5
python3 tools/rehearsal/check_tolerances.py $JOSEPH_REHEARSAL_DATA/perf/*/results.json \
  --baseline baseline/results.json   # optional regression bounds
```

Each run writes `report.json` (steps with durations, checks with their
evidence), the readbacks and table digests to
`$JOSEPH_REHEARSAL_DATA/runs/<UTC stamp>-<service>-<backend>/`; each
benchmark writes `results.json` to `$JOSEPH_REHEARSAL_DATA/perf/`. Clean
up with `rm -rf $JOSEPH_REHEARSAL_DATA` and `DROP DATABASE` of the `rh_*`
databases. The Python tools pass `ruff format --check`, `ruff check` and
`pydoclint` with the Market service's configuration:

```sh
cd joseph-market-engine
uv run ruff format --check --config pyproject.toml ../tools/rehearsal
uv run ruff check --config pyproject.toml ../tools/rehearsal
uv run pydoclint --config=pyproject.toml ../tools/rehearsal
```
