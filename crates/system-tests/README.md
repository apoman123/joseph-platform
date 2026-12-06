# joseph-system-tests

Rust harness for the cross-service system tests: it boots the market and
execution engines (each as the Python service or its Rust binary) and
drives end-to-end flows over HTTP and WebSocket. It is
the Rust counterpart of the Python suite in `system-tests/` (migration
proposal, "既有測試與新測試對應" and stage 5): the Python suite stays the
baseline until every case below runs green here, after which this harness
takes over the production-stack regression.

Test-only, `publish = false`.

## Topology

Same as `system-tests/tests/conftest.py`, started with the same commands:

| Instance | Command (from the engine's project directory) | Notes |
|---|---|---|
| market | `uv run --frozen uvicorn joseph.bootstrap:create_application --factory` | `JOSEPH_ENABLED_VENUES=mock`, `JOSEPH_DEMO_ONLY=true`, probe plugin on `PYTHONPATH`, `JOSEPH_STRATEGY_INTERVAL_S=2`, `JOSEPH_MAX_ANCHORED_BARS=2000` |
| execution | `uv run --frozen uvicorn joseph_execution.bootstrap:create_application --factory` | LIVE off, HTTP market gateway, paper simulator, background jobs every 500 ms |
| execution-clocked (on first use) | `uv run --frozen uvicorn clocked_execution:create_application --factory --app-dir system-tests/launchers` | settable clock (`PUT /system-test/clock`); closed markets `reject` |
| execution-queue (on first use) | as above | `JOSEPH_EQUITY_CLOSED_MARKET_ORDERS=queue` |
| execution-live (on first use) | stock entry point | `JOSEPH_LIVE_TRADING_ENABLED=true`, step-up TOTP secret, no venue or broker credentials, `JOSEPH_LIVE_STREAMS=false` |

All instances bind free `127.0.0.1` ports, use throwaway SQLite databases in
the work directory (or one new PostgreSQL schema each with
`JOSEPH_SYSTEM_POSTGRES_URL`) and write `<instance>.log` there. Only the deterministic
DEMO (`mock`) venue is enabled; no credentials and no live venue are used.
Each engine runs in its own process group and is stopped (TERM, then KILL
after 10 s) when the stack is dropped; a small `sh` watchdog per engine also
stops it once the test process is gone, because the per-binary test stack is
held in a `static` that Rust never drops.

### Rust engines

`JOSEPH_SYSTEM_MARKET_ENGINE=rust` and `JOSEPH_SYSTEM_EXECUTION_ENGINE=rust`
replace a service by its Rust binary; any mix works:

| Instance | Rust command (from the repository root) | Environment |
|---|---|---|
| market | `target/<profile>/joseph-market-engine` | `JOSEPH_RUST_BIND`, `JOSEPH_RUST_SOURCE=fixture` (it has no `mock` venue), `JOSEPH_RUST_DEV_TOKENS` with the harness tokens |
| execution, execution-live | `target/<profile>/joseph-execution-engine` (`serve`) | the Python instance's `JOSEPH_*` variables (HTTP market gateway, same database URL form) plus `JOSEPH_EXECUTION_BIND` |
| execution-clocked, execution-queue | `target/<profile>/joseph-system-clocked-execution` (this crate) | as above plus `JOSEPH_SYSTEM_TEST_CLOCK_MS`; the Rust counterpart of `system-tests/launchers/clocked_execution.py` (same `GET`/`PUT /system-test/clock`, service token, writer lock and background loops) |

Unless `JOSEPH_SYSTEM_RUST_BIN_DIR` names prebuilt binaries, the harness
runs `cargo build --locked --bins -p joseph-market-engine -p
joseph-execution-engine -p joseph-system-tests` into its own target
directory and profile before it starts the stack (a no-op when they are
up to date).

`deploy/docker-compose.yml` is the production deployment (real venues, LIVE
gate on by default) and is not a test topology; point URL mode at a
Compose stack only if it is configured like the table above.

## Running

```sh
# Offline (default): every system test is #[ignore]d.
cargo test -p joseph-system-tests

# Start the stack and run every system test (one at a time).
JOSEPH_SYSTEM_TESTS=1 cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1

# Reuse already synced engine environments (e.g. from a git worktree).
JOSEPH_SYSTEM_ENGINE_VENVS=/path/to/main/checkout JOSEPH_SYSTEM_TESTS=1 \
  cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1

# Rust Execution against the Python Market (any mix of python and rust).
JOSEPH_SYSTEM_EXECUTION_ENGINE=rust JOSEPH_SYSTEM_TESTS=1 \
  cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1

# Both engines on PostgreSQL (one new schema per engine instance).
JOSEPH_SYSTEM_POSTGRES_URL=postgres://joseph:joseph@127.0.0.1:5432/joseph \
  JOSEPH_SYSTEM_TESTS=1 cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1

# URL mode: keep a stack running and point the tests at it.
cargo run -p joseph-system-tests --bin joseph-system-stack -- clocked clocked-queue live
#   prints export lines; in another shell:
JOSEPH_SYSTEM_TESTS=1 JOSEPH_SYSTEM_MARKET_URL=... JOSEPH_SYSTEM_EXECUTION_URL=... \
  cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1
```

The tests hold a process-wide lock, so they never overlap even without
`--test-threads=1`; the flag keeps the order deterministic (alphabetical,
which matches the Python file order). A stack targeted by URL must accept the
harness tokens (`JOSEPH_DEV_TOKENS=system-token-a:tenant-a:user-a,system-token-b:tenant-b:user-b`,
`JOSEPH_SERVICE_TOKEN=system-test-service-token`) and load the probe plugin;
`joseph-system-stack` does both. Tests that need a clocked or live engine are
skipped (with a message) when its URL variable is not set.

| Variable | Effect |
|---|---|
| `JOSEPH_SYSTEM_TESTS=1` | Opt-in; without it the ignored tests return immediately |
| `JOSEPH_SYSTEM_MARKET_URL`, `JOSEPH_SYSTEM_EXECUTION_URL` | URL mode (both or neither) |
| `JOSEPH_SYSTEM_CLOCKED_URL`, `JOSEPH_SYSTEM_CLOCKED_QUEUE_URL`, `JOSEPH_SYSTEM_LIVE_URL` | Extra engines in URL mode |
| `JOSEPH_SYSTEM_ENGINE_VENVS` | Checkout whose `<engine>/.venv` runs this checkout's sources |
| `JOSEPH_SYSTEM_WORK_DIR` | Databases, probe plugin and logs (default: new temp dir, kept after the run) |
| `JOSEPH_SYSTEM_STARTUP_TIMEOUT_S` | Health-check budget per engine (default 120) |
| `JOSEPH_SYSTEM_ROOT` | Repository root (default: this checkout) |
| `JOSEPH_SYSTEM_MARKET_ENGINE`, `JOSEPH_SYSTEM_EXECUTION_ENGINE` | `python` (default) or `rust`; in URL mode they describe the running stack (for the gap list) |
| `JOSEPH_SYSTEM_RUST_BIN_DIR` | Prebuilt Rust binaries (default: build them, see above) |
| `JOSEPH_SYSTEM_POSTGRES_URL` | `postgres://` server: each engine instance gets a new schema `joseph_system_<pid>_<instance>` (Python engines run with `uv run --with "psycopg[binary]"`); schemas of finished harness processes are dropped at the next start |
| `JOSEPH_SYSTEM_RUN_KNOWN_GAPS=1` | Run the tests listed as known gaps instead of skipping them |

On a machine with a saturated disk, SQLite `fsync` during engine startup can
stall for minutes; put the work directory on tmpfs
(`JOSEPH_SYSTEM_WORK_DIR=/dev/shm/joseph-system`) to avoid it.

CI: `.github/workflows/system-tests-rust.yml` (manual and nightly), a matrix
over market × execution ∈ {python, rust} on SQLite plus Python/Python and
Python Market/Rust Execution on PostgreSQL 17.

## Engine mixes and known gaps

Results of full runs on 2026-12-06 (68 cases each; "skipped" = listed in
[`src/gaps.rs`](src/gaps.rs), which `session()` skips with the reason
printed; `JOSEPH_SYSTEM_RUN_KNOWN_GAPS=1` runs them):

| Market | Execution | Database | Passed | Known gaps (skipped) | Failed |
|---|---|---|---|---|---|
| Python | Python | SQLite | 68 | 0 | 0 |
| Python | Rust | SQLite | 65 | 3 | 0 |
| Rust | Python | SQLite | 28 | 40 | 0 |
| Rust | Rust | SQLite | 25 | 43 | 0 |
| Python | Python | PostgreSQL 17 | 68 | 0 | 0 |
| Python | Rust | PostgreSQL 17 | 65 | 3 | 0 |

Without the gap list the same runs failed exactly the listed cases (Rust
Execution: 3; Rust Market: 40; both Rust: 43), and nothing else.

Gaps, by cause (case names in `src/gaps.rs`):

| Cause | Engine | Cases |
|---|---|---|
| No `mock` DEMO venue in the Rust Market service (Python `market_data/adapters/mock.py`): no `mock:perp:BTCUSD`/`mock:stock:ACME` instruments, candles, snapshots, books or stream | Rust Market | 10: `cross_service_system::{test_candle_endpoint_latency_smoke, test_market_stream_delivers_candles}`, `demo_stock_system::{test_acme_buy_volume_is_classified, test_acme_daily_bars_are_sessions, test_acme_hourly_bars_follow_xnys_sessions, test_acme_instrument_contract_fields, test_acme_snapshot_has_no_funding_or_open_interest}`, `market_system::{test_candles_have_provenance_and_finality, test_instrument_search_is_venue_scoped, test_snapshot_orderbook_and_builtin_filter_scan}` |
| The execution engine (either language) prices `mock:*` from the Market service, which the Rust Market service does not serve, so previews have no mark and risk fails closed | Rust Market | 15: `cross_service_system::{test_signal_creates_exactly_one_paper_order, test_user_stream_requires_token_and_streams_orders}`, `equity_trading_system::{test_closed_market_refuses_market_and_ioc_orders_{weeknight,weekend,labor_day}, test_day_limit_rests_in_session_and_expires_at_the_close, test_day_orders_are_refused_on_24x7_markets, test_in_session_fill_settles_t_plus_one, test_paper_account_cannot_flag_outside_rth, test_queue_policy_queues_a_closed_market_day_order_for_the_open}`, `execution_system::{test_far_limit_is_rejected_by_price_band, test_idempotency_key_replays_and_conflicts, test_paper_market_order_fills_and_close_flattens, test_preview_reports_every_risk_check, test_tenant_isolation}` |
| No scripts API in the Rust Market service (`/v1/scripts/*`, `/v1/script-scans`, `/v1/strategy-activations`, `/v1/signals`), no plugin strategies, no signal relay | Rust Market | 13: `anchored_studies_system::*` (2), `cross_service_system::test_every_private_endpoint_requires_auth` (404 instead of 401 on `/v1/strategy-activations`), `demo_stock_system::{test_acme_is_screened_with_listed_security_thresholds, test_volume_delta_on_acme_is_trade_classification}`, `end_to_end_signal_system::*` (3), `market_system::{test_auto_live_cannot_be_activated_from_market_engine, test_builtin_indicator_catalog_and_default_studies, test_signals_are_tenant_scoped, test_strategy_backtest_and_activation_lifecycle}`, `rates_system::test_rate_series_cannot_be_activated` |
| No `/v1/venues` | Rust Market | `market_system::test_venues_report_capabilities_and_health` |
| `/health` exists, `/metrics` does not | Rust Market | `market_system::test_health_and_metrics` |
| No IBKR, SinoPac or Cathay adapter in the Rust Execution service yet (`crates/execution-brokers` in progress): `POST /v1/accounts/{id}/verify` reports the generic "No live trading adapter or credentials" note instead of Python's gate reason (`the broker is not enabled (JOSEPH_IBKR_ENABLED=false)`, `JOSEPH_SINOPAC_ENABLED=false`, the Cathay SDK note); every refusal before that assertion already matches | Rust Execution | 3: `live_arming_system::test_arming_an_unverified_account_is_refused_{cathay,ibkr,sinopac}` |

Fixed in the Rust services while pointing the harness at them: the Rust
Execution service gained the HTTP market gateway (`JOSEPH_MARKET_GATEWAY=http`)
and the writer lock; the Rust Market service gained `GET /health` and
`GET /v1/calendars/{id}/sessions` (all 10 `sessions_system` cases pass
against it; it also serves `XNSE`, which Python answers with 404).
The Rust Market cases that still pass besides the sessions are
`market_system::test_unknown_instrument_returns_contract_error`,
`rates_system::test_rate_series_cannot_be_backtested`, the execution-only
cases (accounts, kill switch, LIVE gates, audit, rates refusal) and
`cross_service_system::test_internal_endpoint_requires_service_token`.

## Python → Rust mapping

Rust tests live in `tests/system/<module>.rs`, one module per Python file
(`test_<module>.py`), with the Python test names. A parametrized Python case
`name[id]` becomes `name_<id>` (dashes as underscores). Contract checks use
the same JSON Schemas (`joseph-terminal/packages/contracts/schemas`) as the
Python `validate` fixture.

Status: **ported** = same requests and assertions; **not ported** = reason
given.

| Python test (`system-tests/tests/…`) | Rust test (`tests/system/…`) | Status |
|---|---|---|
| `test_anchored_studies_system.py::test_anchored_vwap_starts_at_its_anchor_bar` | `anchored_studies_system::test_anchored_vwap_starts_at_its_anchor_bar` | ported |
| `test_anchored_studies_system.py::test_anchor_beyond_the_run_limit_is_reported` | `anchored_studies_system::test_anchor_beyond_the_run_limit_is_reported` | ported |
| `test_cross_service_system.py::test_signal_creates_exactly_one_paper_order` | `cross_service_system::test_signal_creates_exactly_one_paper_order` | ported |
| `test_cross_service_system.py::test_internal_endpoint_requires_service_token` | `cross_service_system::test_internal_endpoint_requires_service_token` | ported |
| `test_cross_service_system.py::test_every_private_endpoint_requires_auth` | `cross_service_system::test_every_private_endpoint_requires_auth` | ported |
| `test_cross_service_system.py::test_market_stream_delivers_candles` | `cross_service_system::test_market_stream_delivers_candles` | ported (blocking WebSocket client) |
| `test_cross_service_system.py::test_user_stream_requires_token_and_streams_orders` | `cross_service_system::test_user_stream_requires_token_and_streams_orders` | ported (subscribes before the order instead of a concurrent task) |
| `test_cross_service_system.py::test_candle_endpoint_latency_smoke` (`load`) | `cross_service_system::test_candle_endpoint_latency_smoke` | ported (same p95 as `statistics.quantiles(n=20)[18]`) |
| `test_demo_stock_system.py::test_acme_instrument_contract_fields` | `demo_stock_system::test_acme_instrument_contract_fields` | ported |
| `test_demo_stock_system.py::test_acme_hourly_bars_follow_xnys_sessions` | `demo_stock_system::test_acme_hourly_bars_follow_xnys_sessions` | ported |
| `test_demo_stock_system.py::test_acme_buy_volume_is_classified` | `demo_stock_system::test_acme_buy_volume_is_classified` | ported (decimal instead of float comparison) |
| `test_demo_stock_system.py::test_acme_daily_bars_are_sessions` | `demo_stock_system::test_acme_daily_bars_are_sessions` | ported |
| `test_demo_stock_system.py::test_acme_snapshot_has_no_funding_or_open_interest` | `demo_stock_system::test_acme_snapshot_has_no_funding_or_open_interest` | ported |
| `test_demo_stock_system.py::test_volume_delta_on_acme_is_trade_classification` | `demo_stock_system::test_volume_delta_on_acme_is_trade_classification` | ported |
| `test_demo_stock_system.py::test_acme_is_screened_with_listed_security_thresholds` | `demo_stock_system::test_acme_is_screened_with_listed_security_thresholds` | ported |
| `test_end_to_end_signal_system.py::test_probe_catalog_entry_is_a_plugin_strategy` | `end_to_end_signal_system::test_probe_catalog_entry_is_a_plugin_strategy` | ported |
| `test_end_to_end_signal_system.py::test_activation_signal_becomes_one_paper_order` | `end_to_end_signal_system::test_activation_signal_becomes_one_paper_order` | ported |
| `test_end_to_end_signal_system.py::test_builtin_strategy_activation_evaluates_cleanly` | `end_to_end_signal_system::test_builtin_strategy_activation_evaluates_cleanly` | ported |
| `test_equity_trading_system.py::test_twd_paper_account_is_provisioned` | `equity_trading_system::test_twd_paper_account_is_provisioned` | ported |
| `test_equity_trading_system.py::test_paper_accounts_route_by_currency` | `equity_trading_system::test_paper_accounts_route_by_currency` | ported |
| `test_equity_trading_system.py::test_day_orders_are_refused_on_24x7_markets` | `equity_trading_system::test_day_orders_are_refused_on_24x7_markets` | ported |
| `test_equity_trading_system.py::test_paper_account_cannot_flag_outside_rth` | `equity_trading_system::test_paper_account_cannot_flag_outside_rth` | ported |
| `test_equity_trading_system.py::test_day_limit_rests_in_session_and_expires_at_the_close` | `equity_trading_system::test_day_limit_rests_in_session_and_expires_at_the_close` | ported (clocked engine) |
| `test_equity_trading_system.py::test_in_session_fill_settles_t_plus_one` | `equity_trading_system::test_in_session_fill_settles_t_plus_one` | ported (clocked engine) |
| `test_equity_trading_system.py::test_closed_market_refuses_market_and_ioc_orders[weeknight]` | `equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_weeknight` | ported (clocked engine) |
| `test_equity_trading_system.py::test_closed_market_refuses_market_and_ioc_orders[weekend]` | `equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_weekend` | ported (clocked engine) |
| `test_equity_trading_system.py::test_closed_market_refuses_market_and_ioc_orders[labor-day]` | `equity_trading_system::test_closed_market_refuses_market_and_ioc_orders_labor_day` | ported (clocked engine) |
| `test_equity_trading_system.py::test_queue_policy_queues_a_closed_market_day_order_for_the_open` | `equity_trading_system::test_queue_policy_queues_a_closed_market_day_order_for_the_open` | ported (clocked queue engine) |
| `test_execution_system.py::test_paper_account_is_provisioned` | `execution_system::test_paper_account_is_provisioned` | ported |
| `test_execution_system.py::test_preview_reports_every_risk_check` | `execution_system::test_preview_reports_every_risk_check` | ported |
| `test_execution_system.py::test_paper_market_order_fills_and_close_flattens` | `execution_system::test_paper_market_order_fills_and_close_flattens` | ported |
| `test_execution_system.py::test_idempotency_key_replays_and_conflicts` | `execution_system::test_idempotency_key_replays_and_conflicts` | ported |
| `test_execution_system.py::test_far_limit_is_rejected_by_price_band` | `execution_system::test_far_limit_is_rejected_by_price_band` | ported |
| `test_execution_system.py::test_kill_switch_blocks_opening_orders` | `execution_system::test_kill_switch_blocks_opening_orders` | ported (release in a drop guard, like `finally`) |
| `test_execution_system.py::test_live_mode_fails_closed` | `execution_system::test_live_mode_fails_closed` | ported |
| `test_execution_system.py::test_tenant_isolation` | `execution_system::test_tenant_isolation` | ported |
| `test_execution_system.py::test_audit_chain_is_valid` | `execution_system::test_audit_chain_is_valid` | ported |
| `test_live_arming_system.py::test_arming_a_paper_account_is_refused` | `live_arming_system::test_arming_a_paper_account_is_refused` | ported (live engine) |
| `test_live_arming_system.py::test_arming_an_unverified_account_is_refused[cathay]` | `live_arming_system::test_arming_an_unverified_account_is_refused_cathay` | ported (live engine) |
| `test_live_arming_system.py::test_arming_an_unverified_account_is_refused[ibkr]` | `live_arming_system::test_arming_an_unverified_account_is_refused_ibkr` | ported (live engine) |
| `test_live_arming_system.py::test_arming_an_unverified_account_is_refused[sinopac]` | `live_arming_system::test_arming_an_unverified_account_is_refused_sinopac` | ported (live engine) |
| `test_live_arming_system.py::test_unarmed_live_order_is_refused_past_the_open_gate[paper]` | `live_arming_system::test_unarmed_live_order_is_refused_past_the_open_gate_paper` | ported (live engine) |
| `test_live_arming_system.py::test_unarmed_live_order_is_refused_past_the_open_gate[unverified]` | `live_arming_system::test_unarmed_live_order_is_refused_past_the_open_gate_unverified` | ported (live engine) |
| `test_live_arming_system.py::test_gate_closed_engine_refuses_arming` | `live_arming_system::test_gate_closed_engine_refuses_arming` | ported |
| `test_market_system.py::test_health_and_metrics` | `market_system::test_health_and_metrics` | ported |
| `test_market_system.py::test_venues_report_capabilities_and_health` | `market_system::test_venues_report_capabilities_and_health` | ported |
| `test_market_system.py::test_instrument_search_is_venue_scoped` | `market_system::test_instrument_search_is_venue_scoped` | ported |
| `test_market_system.py::test_candles_have_provenance_and_finality` | `market_system::test_candles_have_provenance_and_finality` | ported |
| `test_market_system.py::test_snapshot_orderbook_and_builtin_filter_scan` | `market_system::test_snapshot_orderbook_and_builtin_filter_scan` | ported |
| `test_market_system.py::test_unknown_instrument_returns_contract_error` | `market_system::test_unknown_instrument_returns_contract_error` | ported |
| `test_market_system.py::test_builtin_indicator_catalog_and_default_studies` | `market_system::test_builtin_indicator_catalog_and_default_studies` | ported |
| `test_market_system.py::test_strategy_backtest_and_activation_lifecycle` | `market_system::test_strategy_backtest_and_activation_lifecycle` | ported |
| `test_market_system.py::test_auto_live_cannot_be_activated_from_market_engine` | `market_system::test_auto_live_cannot_be_activated_from_market_engine` | ported |
| `test_market_system.py::test_signals_are_tenant_scoped` | `market_system::test_signals_are_tenant_scoped` | ported |
| `test_rates_system.py::test_rate_series_cannot_be_activated` | `rates_system::test_rate_series_cannot_be_activated` | ported |
| `test_rates_system.py::test_rate_series_cannot_be_backtested` | `rates_system::test_rate_series_cannot_be_backtested` | ported |
| `test_rates_system.py::test_execution_engine_refuses_rate_orders` | `rates_system::test_execution_engine_refuses_rate_orders` | ported |
| `test_sessions_system.py::test_xnys_skips_thanksgiving_and_closes_early_the_day_after` | `sessions_system::test_xnys_skips_thanksgiving_and_closes_early_the_day_after` | ported |
| `test_sessions_system.py::test_xtai_closes_for_lunar_new_year_2027` | `sessions_system::test_xtai_closes_for_lunar_new_year_2027` | ported |
| `test_sessions_system.py::test_usbond_has_a_good_friday_2026_session` | `sessions_system::test_usbond_has_a_good_friday_2026_session` | ported |
| `test_sessions_system.py::test_continuous_calendar_has_no_sessions` | `sessions_system::test_continuous_calendar_has_no_sessions` | ported |
| `test_sessions_system.py::test_unknown_calendar_is_not_found` | `sessions_system::test_unknown_calendar_is_not_found` | ported |
| `test_sessions_system.py::test_bad_session_windows_are_rejected[over-400-days]` | `sessions_system::test_bad_session_windows_are_rejected_over_400_days` | ported |
| `test_sessions_system.py::test_bad_session_windows_are_rejected[empty]` | `sessions_system::test_bad_session_windows_are_rejected_empty` | ported |
| `test_sessions_system.py::test_bad_session_windows_are_rejected[reversed]` | `sessions_system::test_bad_session_windows_are_rejected_reversed` | ported |
| `test_sessions_system.py::test_bad_session_windows_are_rejected[negative]` | `sessions_system::test_bad_session_windows_are_rejected_negative` | ported |
| `test_sessions_system.py::test_bad_session_windows_are_rejected[missing-end]` | `sessions_system::test_bad_session_windows_are_rejected_missing_end` | ported |
| `test_sessions_system.py::test_a_400_day_window_is_accepted` | `sessions_system::test_a_400_day_window_is_accepted` | ported |
| `test_engine_launcher.py::test_start_closes_its_log_handle_and_the_process_still_logs` | `src/engine.rs` unit test `engine_process_logs_and_stops_its_group` | not ported as a system test: it tests the Python launcher's file handles; the Rust launcher has its own offline unit test (log file, process-group stop) |
| `test_dev_launcher.py::test_make_uses_each_project_environment[*]` (6 cases) | — | not ported: tests the `Makefile` uv environment selection, not cross-service behaviour |
| `test_dev_launcher.py::test_service_failure_stops_every_process[*]` (3 cases) | — | not ported: tests `make dev` process-tree cleanup with fake services |
| `test_dev_launcher.py::test_interrupt_stops_every_process[*]` (2 cases) | — | not ported: tests `make dev` signal handling with fake services |
| `test_compose_launcher.py::test_readme_initialization_preserves_existing_configuration[*]` (2 cases) | — | not ported: tests the README `.env` bootstrap script |
| `test_compose_launcher.py::test_compose_selects_runner_and_socket_permissions[*]` (5 cases) | — | not ported: tests `make compose-up` against a fake `docker` binary |
| `test_code_standards.py` (4 tests) | — | not ported: Python style checks of the Python suite (GPY rules); Rust style is `rustfmt`/Clippy |

Restart recovery has no Python system test yet (it is covered inside the
engines' own test suites), so there is nothing to port. A future recovery
case can stop an `EngineProcess` and start the same `EngineSpec` again on the
same database.
The browser flows of `joseph-terminal/apps/web/e2e-fullstack` (Playwright
against the same DEMO engines) are the browser tier and stay there.
