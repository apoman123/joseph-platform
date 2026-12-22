# Operations runbook

For operators: starting Joseph, settings, monitoring, maintenance, incidents and the live-trading gates.

## Topology

| Service | Port | Secrets |
|---|---|---|
| `joseph-terminal` | 3000 | session token only (layouts stay in the browser) |
| `joseph-market-engine` | 8000 | notification tokens, Alpaca, Fugle and optional FRED data keys |
| `joseph-execution-engine` | 8100 | encrypted venue credentials, vault key, broker secrets |
| `postgres` (Compose) | none published | database passwords |

Engines store state in PostgreSQL 17 (`postgresql+psycopg://…`; both services depend on `psycopg`), one database per engine ([Database](#database)). SQLite (`./var/*.db`) remains for local development and tests. Each database has one execution writer: the execution engine (Python or Rust) takes a writer lock at startup (a `flock` on `<database>.writer-lock` for SQLite, an advisory lock per schema for PostgreSQL) and refuses to start while another engine holds it; a PostgreSQL engine that loses its lock session stops at once ([details](migration/RUST_EXECUTION.md#single-writer-lock)).

## Start

### Script plugins

The market engine always loads its built-in scripts, among them ten indicators: SMA, EMA, VWAP, regression channel, Bollinger Bands, RSI, ATR, volume delta, pivot points and smart money (`builtin:<id>`). Other indicators, strategies, filters and alerts come from **plugin packages**: Python distributions with entry points in the group `joseph.scripts` whose classes subclass a `joseph_script` role, installed next to the engine before it starts ([writing one](EXTENDING.md#add-or-change-an-indicator-python)). Nothing is fetched at run time, and without plugins nothing needs private access.

| Where | How |
|---|---|
| Local | After `make setup`: `make plugins PLUGIN_REQUIREMENTS="-e ../my-scripts"` (paths relative to the repository root). `uv sync`, and so `make setup`, removes plugins; run `make plugins` again. `uv run` keeps them |
| Image | Build arg `PLUGIN_REQUIREMENTS`, e.g. `make images PLUGIN_REQUIREMENTS="git+https://github.com/<owner>/<repo>.git@<commit>"`. For a private GitHub repository, export a read-only `PLUGIN_GIT_TOKEN`: it reaches the build only as the BuildKit secret `plugin_git_token`. A running ssh-agent serves `git+ssh://` URLs |
| Compose | `MARKET_PLUGIN_REQUIREMENTS` and `PLUGIN_GIT_TOKEN` in `deploy/.env`; `MARKET_IMAGE_LICENSES` sets the image's licence label |
| CI | Variable `MARKET_PLUGIN_REQUIREMENTS`, secret `PLUGIN_GIT_TOKEN` ([CI/CD](CI_CD.md#script-plugins-in-the-market-image)) |

- Requirements are space-separated pip requirements, installed **without their dependencies**: list every package a plugin needs and pin git URLs to a commit. `make plugins` and image builds then run `python -m joseph.scripts.catalog --check`, which prints the loaded catalog ids (`plugin:<entry point>:<ID>`) and fails if an entry point or class does not load.
- At startup the built-ins load first, then entry points sorted by name. A failing entry point or class is logged and skipped, and the engine still starts; `GET /v1/scripts/catalog` lists the failures. Plugin ids are namespaced by their entry point, so no package replaces a built-in.
- Plugin code runs inside the market engine with its full trust, like any installed package; tenant scripts never do (they need the isolated runner). In production, allowlist entry points with `JOSEPH_SCRIPT_PLUGIN_PACKAGES` and list the catalog ids you need in `JOSEPH_SCRIPT_PLUGINS_REQUIRED`, so a broken install fails startup instead of leaving them unavailable ([settings](#market-engine)).
- Disabling or removing a plugin keeps saved workspaces: its chart studies report the script as unavailable until it is back.
- A plugin package keeps its own licence; check it before you use or redistribute an image that contains it ([licensing](reports/LICENSING_REPORT.md)).

### Local

`make setup && make dev`: market :8000, execution :8100 (paper, LIVE off), terminal :3000, dev tokens. Market-data sources and trading adapters are selected separately; see [market data scope](MARKET_DATA_SCOPE.md).

### Containers

1. For a new installation, use the [README configuration step](../README.md#containers-including-python-script-import-and-execution) to create `deploy/.env` with generated keys and database passwords. For an existing installation, retain its vault key and working credentials, add `POSTGRES_PASSWORD`, `JOSEPH_MARKET_DB_PASSWORD` and `JOSEPH_EXECUTION_DB_PASSWORD`, and [move its SQLite data](#move-from-sqlite-to-postgresql) before the first start on PostgreSQL.
2. Set `JOSEPH_SCRIPT_RUNTIME=docker` to enable script import and execution. `make compose-up` builds the runner, loads the script overlay, and detects the Docker socket group. Set `DOCKER_GID` to override detection or `JOSEPH_DOCKER_SOCKET` to select another daemon.
3. Set `JOSEPH_LIVE_TRADING_ENABLED=false` for paper trading. Put broker secret files in `deploy/secrets/`, mounted at `/run/joseph-secrets` for the `*_FILE` variables.
4. Run `make compose-up`, then confirm postgres, market, execution, and web report `healthy` with `docker compose -f deploy/docker-compose.yml --env-file deploy/.env ps`.

CI deploys the same `deploy/docker-compose.yml` ([CI/CD](CI_CD.md#servers)). It enables every venue, turns the global LIVE gate on and passes the [settings](#settings) not marked †; add others to its `environment:`. Compose-only: `POSTGRES_PASSWORD`, `JOSEPH_{MARKET,EXECUTION}_DB_PASSWORD`, `JOSEPH_{MARKET,EXECUTION}_DATABASE_URL` and `POSTGRES_IMAGE` ([Database](#database)), build args `EXECUTION_UV_EXTRAS="--extra ibkr --extra sinopac"` (broker SDKs), `MARKET_PLUGIN_REQUIREMENTS` and `MARKET_IMAGE_LICENSES` with the build secret `PLUGIN_GIT_TOKEN` ([plugins](#script-plugins)), `PUBLIC_*` terminal URLs, image and port variables, and `IBKR_*` ([BROKERS](BROKERS.md#interactive-brokers)).

The compose files in `deploy/` ([overview](../deploy/README.md)) combine as overlays after `docker-compose.yml`, with the same project name and `deploy/.env`:

| File | Adds |
|---|---|
| `docker-compose.rust-execution.yml` | The Rust Execution service in place of the Python one ([Rust services](#rust-services)) |
| `docker-compose.rust-market-service.yml` | The Rust Market service in place of the Python one |
| `docker-compose.rust-market.yml` | The Rust BTCUSDT candle helper and private overview boards next to the Python Market ([guide](migration/RUST_WORKSPACE.md#connect-the-existing-services)); not with the previous file |
| `docker-compose.scripts.yml` | The isolated Python runner (`make compose-up` adds it for `JOSEPH_SCRIPT_RUNTIME=docker`) |
| `docker-compose.sqlite.yml` | SQLite for development: both engines on their `/app/var` volumes, no `postgres` service. Put it last |

### Database

The `postgres` service runs PostgreSQL 17 (`POSTGRES_IMAGE`, default `postgres:17-alpine`) on the `postgres-data` volume, with a `pg_isready` healthcheck that both engines wait for. Its first start runs [`deploy/postgres/initdb`](../deploy/postgres/initdb/10-joseph-databases.sh): the roles `joseph_market` and `joseph_execution`, each owning its own database of the same name, and neither able to connect to the other's (the Execution database holds the vault envelopes and audit chains). Each engine brings its database to the release's schema version at startup with the [versioned migrations](#database-migrations), which also install the Execution engine's append-only audit triggers.

- **Passwords:** `POSTGRES_PASSWORD` (superuser, unused by the engines), `JOSEPH_MARKET_DB_PASSWORD` and `JOSEPH_EXECUTION_DB_PASSWORD` in `deploy/.env`; empty values stop the first start. Use only letters and numbers: the engine passwords are part of the database URLs. They are read only when the volume is initialized; to change one later run `docker compose exec postgres psql -U postgres -c "ALTER ROLE joseph_market PASSWORD '…'"`, update `deploy/.env` and recreate the engine.
- **No published port:** use `docker compose exec postgres psql -U postgres -d joseph_execution`.
- **Another server:** set `JOSEPH_MARKET_DATABASE_URL` and `JOSEPH_EXECUTION_DATABASE_URL` (`postgresql+psycopg://user:password@host:5432/db`; `?options=-c%20search_path%3D<schema>` selects a schema). Give each engine its own database or schema: both have an `outbox` table.
- **SQLite for development:** add `-f deploy/docker-compose.sqlite.yml` last.

#### Move from SQLite to PostgreSQL

[`tools/sqlite_to_postgres.py`](../tools/sqlite_to_postgres.py) copies a Market or Execution SQLite database into an empty PostgreSQL database in one transaction and commits only after its checks pass: the schema exactly as this release's migrations build it, with the schema version ledger (the source must be at this release's schema version, so start this release on the SQLite database once first; source columns it cannot hold are refused, so nothing is dropped), every row, row counts and per-table content hashes on both sides, and for Execution every tenant's audit chain, the append-only triggers and byte-identical vault envelopes (opened with the master key named by `--vault-key-env`). It refuses while an Execution engine holds the source's or the target's writer lock, while other sessions use the target, when the source changes during the copy, and when the target already holds rows (`--replace` drops the service's tables there and copies again); `--verify-only` compares an existing copy. A refused or failed run changes nothing, so it can simply be run again. It prints a JSON report and exits 0 only when every check passed.

For a Compose installation whose databases are still on the `market-data` and `execution-data` volumes, from the repository root (on a server, copy `tools/sqlite_to_postgres.py` next to the compose file and mount that directory instead):

1. Keep `deploy/.env` with its vault key; add the three database passwords.
2. Pause and drain the Execution writer if it trades (kill switches, then wait until `ready_to_hand_over`, as in [the handover](migration/RUST_EXECUTION.md#cutover-and-rollback)), then stop the SQLite stack: `docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.sqlite.yml --env-file deploy/.env stop web execution market`.
3. Start PostgreSQL alone: `docker compose -f deploy/docker-compose.yml --env-file deploy/.env up -d --wait postgres`.
4. Copy each database with its engine's Python image, which mounts the old volume at `/app/var` and sets `JOSEPH_DATABASE_URL` to the new database:

   ```sh
   compose="docker compose -f deploy/docker-compose.yml --env-file deploy/.env"
   $compose run --rm --no-deps -v "$PWD/tools:/tools:ro" execution \
     python /tools/sqlite_to_postgres.py execution --source /app/var/execution.db \
     --vault-key-env JOSEPH_VAULT_MASTER_KEY --report /app/var/sqlite-to-postgres.json
   $compose run --rm --no-deps -v "$PWD/tools:/tools:ro" market \
     python /tools/sqlite_to_postgres.py market --source /app/var/market.db \
     --report /app/var/sqlite-to-postgres.json
   ```

5. `make compose-up`. The engines start on PostgreSQL; check `GET /v1/audit/events` (`chain_valid: true`) and your accounts and alerts.
6. The SQLite files stay on the volumes: to go back, stop the stack and start it with `docker-compose.sqlite.yml` (writes made on PostgreSQL in between stay there). Delete them once you no longer need that way back.

From a checkout, the same runs with `uv run --project joseph-execution-engine python tools/sqlite_to_postgres.py execution --source … --target postgresql+psycopg://…` (and `joseph-market-engine` for `market`). A Market database the Rust Market service used carries its candle cache and catalog along. The tool was tried on the [cutover rehearsal](migration/CUTOVER_REHEARSAL.md#sqlite-to-postgresql-and-compose) datasets.

### Database migrations

Each database (Market, Execution) has a numbered list of migrations, the same SQL for the Python and the Rust service, and a ledger table, `joseph_schema_migrations`, with one row per applied version: its number, name, SHA-256 checksum, whether it was `applied` or `stamped`, when and by which runtime (`python joseph-market-engine 0.5.0`, `rust joseph-execution-engine 0.1.0`, ...). At startup every engine, Python or Rust, compares the ledger with the migrations it ships:

- **Pending migrations** are applied in order, each in its own transaction (SQLite and PostgreSQL both roll back DDL), under a migration lock: `BEGIN IMMEDIATE` on SQLite and a transaction-scoped advisory lock of the schema on PostgreSQL. Two engines starting together on one database, a Python and a Rust one included, apply each migration once; the second waits for the first. A failing migration is rolled back and the engine does not start (`market migration 2 (name) failed and was rolled back: …`).
- **A database from before versioning** (no ledger) is adopted when every table it has carries the baseline's columns: missing tables are created, nothing is dropped or recreated, and version 1 is recorded as `stamped`. A table with other columns stops the start (`… does not match the baseline`).
- **A newer database** stops the start: `the execution database is at schema version 3, newer than version 2, the newest this release knows; …`. It was migrated by a newer release; see the rollback below.
- **An edited migration** stops the start: `… was applied with checksum …, but this release's file has checksum …`. Applied migrations never change; a build with a changed file is broken, so deploy the official release.
- **Another service's database** stops the start: `this database holds the market schema, not the execution schema; check the database URL`.

The current version: `docker compose -f deploy/docker-compose.yml --env-file deploy/.env exec postgres psql -U postgres -d joseph_execution -c "SELECT version, name, kind, applied_by FROM joseph_schema_migrations ORDER BY version"` (and `joseph_market`); SQLite: `sqlite3 var/execution.db "SELECT …"`. The Rust Execution image also runs pending migrations without serving: `docker compose … run --rm --no-deps execution migrate`.

Market migrations: 1 `baseline`; 2 `alert_job_frequencies` (adds the frequency, expiry, price-alert, message and state fields to every stored alert job; an older release then refuses the database); 3 `terminal_workspaces` (adds the per-user Terminal workspace sets); 4 `script_language` (records each script version's language, Python or Pine); 5 `watchlists` (named watchlists per tenant and user); 6 `screener_setups` (saved screener setups per tenant and user); 7 `backtest_runs` (the opt-in history of persisted strategy backtests).

**Before an upgrade** whose release notes list new migrations, take a [backup](#routine-tasks) of both databases with the engines stopped. Migrations only move forward; there are no down migrations. Every migration so far is listed under [migration history](DATABASE_MIGRATIONS.md#migration-history).

**Rollback.**

- *Python ↔ Rust on the same release:* both runtimes ship the same migrations, so switching languages ([Rust services](#rust-services)) needs nothing more; the engine that starts finds the database current.
- *To an older release, no migration in between* (the ledger's newest version is one the older release knows): redeploy it ([CI/CD](CI_CD.md#release-and-rollback)).
- *To an older release after a migration:* the older engines refuse the newer database by design, since they would misread its tables. Either fix forward (deploy a corrected newer release), or stop the engines, restore the backup taken before the upgrade (`pg_restore` into an emptied database, or the copied SQLite files) and start the older release. Writes made since the upgrade are lost with that restore: export what you need first, and for Execution pause and drain trading as in [the handover](migration/RUST_EXECUTION.md#cutover-and-rollback) before stopping. Never delete ledger rows or edit their checksums to force a start.

### Rust services

The Rust Market and Rust Execution services replace the Python ones on the same database, settings, volumes and ports; recreating a service moves the work from one language to the other without moving data.

| Command | Runs |
|---|---|
| `make compose-up` | Python Market and Execution (the default) |
| `make compose-up-rust` | The full Rust stack: Rust Market, Rust Execution, web and PostgreSQL |
| `make compose-up COMPOSE_OVERLAYS="-f deploy/docker-compose.rust-execution.yml"` | Python Market, Rust Execution |

The images are `joseph-rust-execution-engine` ([`crates/execution-engine/Dockerfile`](../crates/execution-engine/Dockerfile): the binary, plus a Python runtime and the Shioaji sidecar; `EXECUTION_UV_EXTRAS="--extra sinopac"` installs SinoPac's SDK at build time, as for the Python image) and `joseph-rust-market-engine` ([`crates/market-engine/Dockerfile.service`](../crates/market-engine/Dockerfile.service): the binary and the Python Market environment its script workers run, built with the same `MARKET_*` arguments).

- **Execution handover:** one writer per database. Pause and drain the current writer as in [the handover procedure](migration/RUST_EXECUTION.md#cutover-and-rollback), then recreate `execution` with the other file set: Compose stops the old container (SIGTERM, 30 s grace) before it starts the new one, and the new one refuses to start while the old one still holds the writer lock. A one-off `docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.rust-execution.yml --env-file deploy/.env run --rm --no-deps execution handover-report` prints the report whichever engine writes. Back to Python: `docker compose -f deploy/docker-compose.yml --env-file deploy/.env up -d execution`.
- **Market:** run one Market service per database. The Rust Market service reads and writes the shared tables in the Python format and adds its candle cache; a fresh database has no instrument catalog for it until you seed one (`docker compose cp` a saved Python `/v1/instruments?limit=5000` response to `market:/app/var/instruments.json` and set `JOSEPH_RUST_INSTRUMENTS_FILE=/app/var/instruments.json`). Its scripts run as the Python service's do: built-in and plugin scripts in the image's Python Market environment, tenant scripts in the isolated runner when `JOSEPH_SCRIPT_RUNTIME=docker` (`make compose-up-rust` adds the scripts overlay like `make compose-up`), and Rust (Wasm) catalog scripts from `JOSEPH_SCRIPT_WASM_DIR`. It does not yet serve everything the Python service does ([gaps](migration/RUST_WORKSPACE.md#full-rust-stack-in-compose)). Back to Python: `make compose-up`.

### Production checklist

- Execution engine: `JOSEPH_ENV=production` (no default dev or service token; requires `JOSEPH_VAULT_MASTER_KEY`), `JOSEPH_PREVIEW_SECRET`, `JOSEPH_STEP_UP_TOTP_SECRET` (also in an authenticator app).
- The same `JOSEPH_SERVICE_TOKEN` on both engines; empty `JOSEPH_DEV_TOKENS` (listed tokens work in any environment); restricted `JOSEPH_CORS_ORIGINS`.
- TLS in front of every service; a BFF or identity provider in front of the browser (dev tokens are not production auth).

### Market data setup

The selected public crypto feeds and official Treasury yields need no keys.

- **US stocks and ETFs:** a free Alpaca market-data key (`JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY`); without it US data calls fail with "configure Alpaca keys". Only the free `iex` feed is selectable. It covers IEX trades, not consolidated volume or the official closing print.
- **Taiwan stocks and ETFs:** the Compose configuration selects Fugle, which requires `JOSEPH_FUGLE_API_KEY`. Set it in `deploy/.env`; without it this feed remains unavailable. SinoPac's trading adapter remains separate in the execution engine.

## Settings

`[_FILE]` secrets may come from the file named by `NAME_FILE`. Secrets are never logged and are redacted from `repr`. † = not passed by `deploy/docker-compose.yml`; "compose:" gives its value where it differs from the code default.

### Both engines

| Variable | Default | Notes |
|---|---|---|
| `JOSEPH_DEV_TOKENS` | market none; execution `dev-local-token:tenant-01:user-01` in development | `token:tenant:user,…`; compose: empty |
| `JOSEPH_SERVICE_TOKEN` | execution `dev-service-token` in development | Signal forwarding and execution `/metrics`; compose: required |
| `JOSEPH_DATABASE_URL` | `sqlite:///./var/market.db`, `…/execution.db` | SQLAlchemy URL; compose: the engine's PostgreSQL database ([Database](#database)) |
| `JOSEPH_CORS_ORIGINS` | `http://localhost:3000,http://127.0.0.1:3000` | Browser origins; compose: `http://localhost:3000` |

### Market engine

| Variable | Default | Notes |
|---|---|---|
| `JOSEPH_SCRIPT_PROCESSES` | CPU count, at most `4` | 0–32 worker processes evaluating complete built-in and plugin study runs in parallel; `0` keeps them on threads. Each process holds its own interpreter and imported plugins |
| `JOSEPH_SCRIPT_WORKERS` | `2` | 1–16 prewarmed disposable Docker workers; enabled by the scripts Compose overlay. Each worker permits one concurrent job with 256 MiB memory and one CPU |
| `JOSEPH_ENABLED_VENUES` | `binance,bybit,okx,coinbase,kraken,deriv,twse,tpex,nasdaq,nyse,cboe,treasury` | Disabled venues return `NOT_FOUND`; `mock` is used only in DEMO mode |
| `JOSEPH_DEMO_ONLY` | `false` | Only `mock` |
| `JOSEPH_EXECUTION_URL` | `http://localhost:8100` | Signal forwarding; compose: `http://execution:8100` |
| `JOSEPH_REPLAY_DIR`† | unset | JSONL candles for the replay adapter |
| `JOSEPH_HTTP_TIMEOUT_S`†, `JOSEPH_POLL_INTERVAL_S`† | `10`, `5` (≥1) | Venue HTTP timeout; REST polling |
| `JOSEPH_SNAPSHOT_STALE_AFTER_MS`†, `JOSEPH_STREAM_RETENTION`† | `30000`, `2000` | Stale age; envelopes kept per stream for resume |
| `JOSEPH_ORDERBOOK_IDLE_S`† | `60` (≥0) | Seconds a crypto venue's live order book, opened by `/v1/market/orderbook`, stays open after the last request; `0` serves every request from a paced REST snapshot ([order books](migration/RUST_WORKSPACE.md#order-books)) |
| `JOSEPH_MAX_ANCHORED_BARS`† | `50000` (≥2000) | Deep history kept and refreshed per candle series; when a series is full, a newly read window evicts the bars outside it (older first), so deep windows stay readable in a long-running process. The store keeps at least 20,000 bars, so it always holds a whole script run; script runs read at most 5,000 bars whatever this says |
| `JOSEPH_SCRIPT_PLUGIN_PACKAGES` | `*` | [Plugin](#script-plugins) entry points (`joseph.scripts`) to load: `*` (all), `none`, or comma-separated entry-point names; built-ins always load |
| `JOSEPH_SCRIPT_PLUGINS_DISABLED` | empty | Comma-separated catalog ids (e.g. `builtin:rsi`, `plugin:<entry>:<id>`), listed but not runnable |
| `JOSEPH_SCRIPT_PLUGINS_REQUIRED` | empty | Comma-separated catalog ids that must load enabled, else startup fails |
| `JOSEPH_SCRIPT_RUST_BUILTINS` | `true` | List the 102 Rust built-in indicators as `builtin:<id>` with OpenTern's ids, in place of the Python built-ins they alias; needs the engine's `rust` extra, which the images ship. `false` keeps the ten Python built-ins ([built-in catalogue](scripting/INDICATORS.md#the-built-in-catalogue)) |
| `JOSEPH_STRATEGY_ACTIVATIONS_ENABLED`, `JOSEPH_STRATEGY_INTERVAL_S` | `true`, `10` (≥1) | Strategy activation loop (closed bars → signals) |
| `JOSEPH_FORWARD_SIGNALS`, `JOSEPH_ALERT_INTERVAL_S` | `true`, `2` (≥0.5) | Forward PAPER/SHADOW/AUTO_LIVE entries; alert outbox pass |
| `JOSEPH_ALERT_LIVE_INTERVAL_S`, `JOSEPH_ALERT_LIVE_CONCURRENCY` | `1` (≥0.1), `2` (1–32) | Live alert jobs (only once, once per bar, every time): shortest time between two script rounds of one symbol and timeframe, and script runs at once across all of them ([cost](scripting/ALERTS.md#live-evaluation-and-its-cost)); read alike by the Rust Market service |
| `JOSEPH_TELEGRAM_BOT_TOKEN`, `JOSEPH_LINE_CHANNEL_TOKEN`, `JOSEPH_WEBHOOK_SECRET`, `JOSEPH_SMTP_HOST`, `_PORT` (`587`), `_FROM`, `_USERNAME`, `_PASSWORD` | unset | Notification channels, read alike by the Rust Market service; secrets also as `[_FILE]`, compose: under `/run/joseph-secrets` |
| `JOSEPH_WHATSAPP_ACCESS_TOKEN`, `_PHONE_NUMBER_ID`, `_TEMPLATE`; `_LANGUAGE` (`en_US`), `_API_VERSION` (`v27.0`) | unset | Meta WhatsApp Cloud API sender: access token, business phone number id and an approved template with one BODY parameter; off unless the three core settings are set ([alert delivery](../README.md#alert-delivery)) |
| `JOSEPH_WEB_PUSH_PRIVATE_KEY`, `_PUBLIC_KEY`, `_CONTACT` | unset | VAPID key pair and contact for encrypted browser/mobile push; generate the keys with `uv run python scripts/generate_push_keys.py` in `joseph-market-engine` ([alert delivery](../README.md#alert-delivery)) |
| `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` | unset | [US data](#market-data-setup) |
| `JOSEPH_ALPACA_FEED` | `iex` | Free IEX only |
| `JOSEPH_ALPACA_SECONDS_HISTORY_MS`† | `1800000` | US seconds-bar history |
| `JOSEPH_TW_DATA_SOURCE` | `fugle` | `fugle` free-tier per-symbol data for Taiwan; `twse` is a legacy value that disables Taiwan data; SinoPac trading is configured separately |
| `JOSEPH_FUGLE_API_KEY[_FILE]` | unset | Required for `JOSEPH_TW_DATA_SOURCE=fugle`; the free plan is limited to Taiwan stocks/ETFs, 60 REST calls/minute and 5 WebSocket subscriptions (this adapter polls REST) |
| `JOSEPH_FRED_API_KEY[_FILE]` | unset | Enables separate daily `treasury:rate:FRED_*` series; official Treasury daily yields need no key |
| `JOSEPH_MARKETAUX_API_KEY` | unset | Licensed news and entity sentiment; without it both news routes answer 503 "not configured" (free tier about 100 requests/day at marketaux.com; [news routes](MCP_CAPABILITIES.md#news-and-sentiment)) |
| `JOSEPH_MARKETAUX_DAILY_BUDGET`† | `90` | Live Marketaux requests reserved per UTC day |
| `JOSEPH_YAHOO_ENABLED`† | `false` | Keyless, delayed Yahoo Finance boards: the heatmaps' fallback source and the [fundamentals](MCP_CAPABILITIES.md#fundamentals) board; Yahoo's terms allow personal, non-commercial use only; requires `JOSEPH_RUST_MARKET_URL`; Alpaca, the licensed S&P 500 file and Upstox win when configured |
| `JOSEPH_TRADE_RECORDING`, `JOSEPH_TRADE_BAR_RETENTION_DAYS` | `true`, `30` (≥1) | Record public trades; retention |
| `JOSEPH_TRADE_RECORD_INSTRUMENTS`†, `_MAX_INSTRUMENTS`† | none, `16` | Always recorded; concurrent cap |
| `JOSEPH_TRADE_BACKFILL_MAX_CALLS`† | `20` | REST calls per backfill |
| `JOSEPH_TRADE_ARCHIVE_URL` | `JOSEPH_DATABASE_URL` | Recorded trades and TWSE/TPEx recorded bars |
| `JOSEPH_BINANCE_ARCHIVE`, `_DIR`†; `JOSEPH_BITGET_ARCHIVE`, `_DIR`† | `true`, `./var/binance-vision`; `true`, `./var/bitget-archive` | Import past days from official archives |
| `JOSEPH_LIGHTER_ARCHIVE` | `true` | Lighter's AWS Parquet archive by range reads (about 14–19 MB per market-day, nothing on disk) |
| `JOSEPH_MEXC_WS_FORMAT` | `protobuf` | `json` works only until 2026-12-01 10:00 UTC ([Maintenance](#maintenance)) |

### Execution engine

| Variable | Default | Notes |
|---|---|---|
| `JOSEPH_ENV` | `development` | Any other value: no default dev or service token; vault key required |
| `JOSEPH_VAULT_MASTER_KEY` | ephemeral in development | Base64 32 bytes; wraps per-credential AES-GCM keys |
| `JOSEPH_PREVIEW_SECRET` | random per start | Preview-token HMAC key |
| `JOSEPH_STEP_UP_TOTP_SECRET` | unset (step-up always fails) | Base32 TOTP for arming and AUTO_LIVE consent |
| `JOSEPH_LIVE_TRADING_ENABLED` | `false` | Global LIVE gate; false stops new live orders and venue negotiation; compose: `true` |
| `JOSEPH_LIVE_ARM_MAX_MS` | `28800000` (8 h) | Longest and default arming; startup fails above 24 h |
| `JOSEPH_EMERGENCY_HALT`, `JOSEPH_LIVE_STREAMS` | `false`, `true` | Block all new exposure; private account streams |
| `JOSEPH_VENUE_SANDBOX` | empty | `all` or crypto venues defaulting to testnet/demo |
| `JOSEPH_VENUE_URLS` | empty | `venue.key=url,…` (`rest_url`, `testnet_rest_url`, `ws_url`, `testnet_ws_url`, `demo_ws_url`) |
| `JOSEPH_VENUE_TIMEOUT_S`, `JOSEPH_VENUE_RECV_WINDOW_MS`† | `10`, `5000` | Venue timeout; signed-request window |
| `JOSEPH_VENUE_MARKET_SLIPPAGE_BPS` | `50` | Hyperliquid/Lighter market-order price band |
| `JOSEPH_MARKET_GATEWAY`, `JOSEPH_MARKET_URL` | `static`, `http://localhost:8000` | `http`: real market data for risk and paper fills; compose: `http`, `http://market:8000` |
| `JOSEPH_BACKGROUND_TASKS`† | `true` | Outbox, paper ticker, reconciler, broker loops |
| `JOSEPH_TICK_INTERVAL_MS`†, `JOSEPH_RECONCILE_INTERVAL_MS`† | `1000`, `10000` | Paper tick; reconciliation |
| `JOSEPH_SIM_QUOTE_INTERVAL_MS`† | `3000` | With the `http` market gateway, how long resting paper orders reuse a Market quote (0: every tick); limits venue load |
| `JOSEPH_STREAM_HEARTBEAT_S`†, `JOSEPH_DEMO_WALK_BPS`† | `15`, `3` | User-stream heartbeat; DEMO price walk |
| `JOSEPH_PAPER_STARTING_EQUITY`†, `JOSEPH_PAPER_TWD_STARTING_CASH` | `100000`, `3000000` | Paper accounts (`off` disables TWD) |
| `JOSEPH_TWD_LIMIT_FACTOR` | `30` | TWD multiple of USD-sized limits and hard caps; saved limits are clamped to the new caps |
| `JOSEPH_EQUITY_CLOSED_MARKET_ORDERS` | `reject` | `queue`: DAY market orders wait for the open |
| `JOSEPH_BROKER_RESYNC_INTERVAL_MS`† | `60000` | Broker resync |
| `JOSEPH_IBKR_ENABLED`, `_HOST`, `_PORT`, `_PAPER`, `_CLIENT_ID`, `_SHORT_SELLING`, `_READONLY` | `false`, `127.0.0.1`, `4002`, `true`, `17`, `false`, `false` | [Interactive Brokers](BROKERS.md#interactive-brokers); compose: host `ib-gateway`, port `4004` |
| `JOSEPH_SINOPAC_ENABLED`, `_SIMULATION`, `_API_KEY[_FILE]`, `_SECRET_KEY[_FILE]`, `_CA_PATH`, `_CA_PASSWORD[_FILE]`, `_PERSON_ID[_FILE]` | `false`, `true`, unset | [SinoPac trading](BROKERS.md#sinopac-shioaji); compose: `_FILE` only |

**Terminal:** `NEXT_PUBLIC_{MARKET,EXECUTION}_{API,WS}_URL` and `NEXT_PUBLIC_DEV_TOKEN`, baked in at build time; no market URL means DEMO.

## Monitoring

- `GET /health` on each engine; `GET /metrics` (Prometheus; execution needs the service token). Watch `joseph_feed_lag_ms`, `joseph_feed_reconnects`, `joseph_candle_revisions_total`, `joseph_http_requests_total{status=5xx}`, `joseph_order_unknown_total`, `joseph_risk_block_total`, `joseph_reconcile_lag_ms`.
- The terminal's *Data health* tab shows per-venue transport, lag, reconnects and gaps. Unrecorded time is a gap, never invented bars; data sources per venue are in the [market engine README](../joseph-market-engine/README.md#venues).

## Routine tasks

- **Notification channel:** set its variables and restart the market engine (Python or Rust; both read the same variables); failed deliveries retry and dead-letter after 6 attempts. Until a channel is configured its deliveries stay pending, so they are sent once a market engine with its credentials runs. E-mail verifies the SMTP server's STARTTLS certificate; an internal CA goes in `SSL_CERT_FILE`.
- **Probe venues:** `cd joseph-market-engine && uv run python scripts/probe_venues.py`. **API docs:** `make openapi`.
- **Chart load benchmark:** `cd joseph-market-engine && uv run python scripts/bench_chart_history.py [--latency-ms 150] [--skip-twse]` times cold, warm, concurrent, study-loaded and adjustment-epoch chart batches over simulated slow venues with production rate limits (no network). The terminal's DEMO timing is `E2E_PORT=3301 pnpm --filter @joseph/web exec playwright test e2e/chart-load-perf.spec.ts`.
- **Backup:** PostgreSQL: `docker compose -f deploy/docker-compose.yml --env-file deploy/.env exec -T postgres pg_dump -U postgres -Fc joseph_execution > execution.dump` (and `joseph_market`); restore into an empty database with `pg_restore`. SQLite: stop and copy `var/*.db`. After a restore, `GET /v1/audit/events` must show `chain_valid: true`.
- **Upgrade:** `make ci` on the new version; the engines apply new [database migrations](#database-migrations) at startup (back up first) and saved documents migrate on read. A plugin package declares the engine versions it supports: bump its pinned requirement with the engine, and the discovery check fails the build if it no longer loads. **Rollback:** redeploy the previous build ([CI/CD](CI_CD.md#release-and-rollback)); after a database migration, see [rollback](#database-migrations).

## Maintenance

| When | Task |
|---|---|
| After 2026-12-01 10:00 UTC | MEXC retires its JSON market data: `make test-network` (the MEXC JSON case should fail); remove any `JOSEPH_MEXC_WS_FORMAT=json` |
| Taiwan extends the bond-ETF tax suspension (ends 2026-12-31; a 2036 extension is not law yet) | Update `BOND_ETF_TAX_SUSPENSION` in `joseph-execution-engine/src/joseph_execution/domain/equities.py` |
| Yearly, or after an ad hoc closure | In `joseph-market-engine/`: `uv run python scripts/generate_xtai_calendar.py` and `scripts/generate_usbond_calendar.py` (TWSE's published holidays also apply at runtime) |
| Before `PLUGIN_GIT_TOKEN` expires (if you use one) | [Rotate it](CI_CD.md#script-plugins-in-the-market-image) |
| Weekly | IBKR 2FA login ([BROKERS](BROKERS.md#interactive-brokers)) |

## Incidents

| Symptom | Action |
|---|---|
| Feed STALE or gaps | Check *Data health* and `probe_venues.py`; new exposure is already blocked |
| Market stream clients drop with `keepalive ping timeout` | The engine's event loop stalled. Trade-archive writes run on their own thread; look for other slow database commits (a full disk, slow `fsync`) |
| Charts slow to load | TWSE/TPEx daily history is paced at one month per 2 s and fills in progressively (scroll back for more); Alpaca shares 200 requests/min across US venues. Compare `scripts/bench_chart_history.py` with the numbers in [Market data scope](MARKET_DATA_SCOPE.md#loading-and-live-price-latency) |
| `ORDER_UNKNOWN` / `UNKNOWN_RECONCILING` | Do **not** resubmit. The reconciler queries by client order id; if it cannot, the order is flagged for manual intervention: check the venue, then cancel or confirm |
| Position mismatch blocks an account | A holding Joseph did not open, or a missed fill. Resolve it at the venue, or use a dedicated account |
| Runaway strategy or unexpected exposure | Kill switch (*Risk controls* or `POST /v1/risk/kill-switch`, GLOBAL) blocks new opening orders; tick *Cancel open orders* / *Close positions* only if intended. Then disable the deployment and pause the strategy activation |
| Audit `chain_valid: false` | Treat as tampering: freeze writes, restore from backup, compare chains |
| Execution engine exits with `another Execution engine is the writer of this database` | Another engine (the named pid, or PostgreSQL backend) still runs on the same database or schema; stop it first. Never delete the `.writer-lock` file to force a start |
| Engine exits with `… is at schema version N, newer than version M …` | A newer release migrated the database. Start that release, or follow the [rollback](#database-migrations) |
| Engine exits with `… applied with checksum …` or `… does not match the baseline …` | The build's migration files or the database were changed by hand. Deploy an official release; restore the database from a backup if its tables were edited |
| Alerts not arriving | Dead letters and pending rows in `alert_outbox` (pending on a channel no running market engine is configured for), channel credentials, quiet hours |

## Live enablement

Live adapters cover Binance, Bitget (UTA), Hyperliquid, Lighter, MEXC, IBKR and SinoPac, verified only against mocks and fakes; Cathay refuses every order. The deploy compose enables the global gate (`JOSEPH_LIVE_TRADING_ENABLED`); code defaults to off. With the gate on, an account trades LIVE only when all hold:

1. Withdrawal-disabled credentials are stored (`POST /v1/accounts/connect/start`); brokers also need `JOSEPH_IBKR_ENABLED` / `JOSEPH_SINOPAC_ENABLED`.
2. `POST /v1/accounts/{id}/verify` negotiates `AVAILABLE`: healthy venue, signed permission probe, one-way mode.
3. Manual orders: the account is armed (`POST /v1/accounts/{id}/live-consent` with a step-up code, at most `JOSEPH_LIVE_ARM_MAX_MS`; `DELETE` disarms) and the order previewed. Strategies: an AUTO_LIVE deployment with scoped consent, step-up and a venue-native stop-loss.
4. The risk gateway passes and no kill switch is engaged.

Before the first real order, meet the [per-venue prerequisites](BROKERS.md) and run a kill-switch drill.
