# Multi-instrument backtests

Run one strategy script across many instruments in a single operation — preset
groups (crypto top-N, S&P 500, US equities, …), watchlists, or explicit ids —
and get every instrument's existing per-instrument Strategy Report plus one
cross-instrument aggregate report. Each per-instrument run reuses the unchanged
single-instrument path, so its report is identical to running that instrument
alone ([plan](../plans/2026-12-18-multi-instrument-backtest-v1.md), Assumptions).
The architecture decisions behind this feature are recorded in
[ADR 0013](adr/0013-multi-instrument-backtest-aggregation.md); the aggregate
contract is computed by the Rust crates `joseph-backtest-multi` and
`joseph-instrument-groups`.

## How a multi-run works

- `POST /v1/backtests/multi` launches a background job on the script-jobs
  pattern and answers `202` with the new run id; the launch call never blocks
  on the batch (`joseph-market-engine/src/joseph/api/routers/multi_backtests.py:4-14`).
- The selection expands into an instrument list: the union of explicit ids,
  preset-group expansions and watchlist expansions, de-duplicated in that
  order; at least one source must be non-empty
  (`joseph-market-engine/src/joseph/scripts/multi_models.py:27-33`).
- Every instrument runs through the unchanged single-run path
  (`joseph.scripts.execution.ExecutionOperations.run`) under a bounded
  `asyncio.Semaphore` (default concurrency 4, at least one), keeping the
  indicator warmup / `sim_start` logic and the TradingView-parity broker
  semantics (`joseph-market-engine/src/joseph/scripts/multi_backtest.py:4-11,118-127,136,169`).
- A failing instrument becomes an error entry of the batch — never an HTTP
  failure, never an aborted batch (`multi_backtest.py:8-10`).
- The completed results are assembled into the `backtest-multi` request, sent
  to the native `joseph_backtest_multi_py` binding (`multi_bundle`, JSON in /
  JSON out), and the reply is validated against the frozen contract models
  (`multi_backtest.py:4-11,35-37`).
- The finished run keeps every instrument's outcome, the aggregate report and
  the single-run ids the completed runs were persisted under
  (`joseph-market-engine/src/joseph/scripts/multi_runs.py:4-14`).

## REST surface

All routes need a bearer token and runs belong to the token's tenant. The
multi router is mounted before the single-run router so `/multi` is not read
as a run id (`multi_backtests.py:4-11`).

| Method | Route | Answer |
|---|---|---|
| `POST` | `/v1/backtests/multi` | `202` — `MultiRunLaunch`: `run_id`, `script_id`, `version`, `status` (always `pending` at launch), `created_at_ms` |
| `GET` | `/v1/backtests/multi` | `MultiRunList` — the tenant's persisted multi-runs, newest first |
| `GET` | `/v1/backtests/multi/{run_id}` | `MultiRun` — the full record with outcomes and aggregate report |
| `POST` | `/v1/backtests/multi/{run_id}/cancel` | `200` — `MultiRun`: the cancelled, or already finished, run; `404` for an unknown or foreign run |
| `DELETE` | `/v1/backtests/multi/{run_id}` | `204` — deletes the multi-run |

Route definitions: `multi_backtests.py:42-116`; contracts:
`multi_runs.py:115-252`.

### Job semantics

- Statuses: `pending` → `running` → `complete`, `failed` or `cancelled`
  (`multi_runs.py:163,211`).
- A multi-run id is `mrun_` followed by 16 hexadecimal digits
  (`multi_runs.py:138`).
- `POST /v1/backtests/multi/{run_id}/cancel` cancels a `pending` or
  `running` run, mirroring the scan and screen job cancels: the guarded
  store write marks it `cancelled` (`multi_runs.py:591-615`) — a batch
  that finished in the meantime keeps its outcome, since the write only
  touches live statuses — and the batch task is cancelled at its next
  suspension point (`multi_runs.py:909-936`). The instruments still
  working keep no outcome, because the batch keeps its outcomes only
  when every instrument finishes; the history shows the run `cancelled`
  with zero completed, and the cancelled run frees its slot of the
  running cap. A run that already finished answers unchanged (the cancel
  is idempotent), and an unknown or foreign id answers `404`.
- Long batches run as background jobs so the HTTP call returns promptly; a
  server restart marks every run that was still `pending` or `running` as
  `failed` (`multi_runs.py:12-17,411-420`); a `cancelled` run is
  terminal and survives a restart.
- `MultiRun` carries: `settings` (limit, initial equity, commission, slippage,
  account currency, rf and, when the request carried them, the strategy
  properties every run used), `inputs`, `selection` (as asked), `resolution`
  (how the selection expanded: `GroupExpansion` with `group_id`, `top_n`,
  `instrument_ids` and a `resolved_at_ms` stamp; `WatchlistExpansion`; and the
  final de-duplicated `selected` list — `multi_models.py:101-147`),
  `periods_per_year` (the annualisation convention), `outcomes`, `aggregate`
  and `warnings` (`multi_runs.py:172-222`).
- Each outcome entry is one instrument's slot: `instrument_id`, `run_id` (the
  single-run id the completed run was kept under in the backtest history,
  readable at `GET /v1/backtests/{run_id}` — `None` when the instrument
  failed), `result` (its Strategy Report contract) and `error`
  (`multi_runs.py:115-131`).

### Launch request

`MultiRunRequest` (`multi_models.py:27-110`): `script_id` (tenant slug,
`builtin:<id>` or `plugin:<entry>:<id>`), `version`, `tf`, `limit` (2–5000
closed bars, default 500), `from_ms`/`to_ms` (optional UTC window), `inputs`,
`initial_equity` (positive, default 10000 — per instrument), `commission_bps`,
`slippage_bps`, `strategy_properties` (the single-run `strategy()` property
overrides — order size, pyramiding, commission type and value, tick slippage,
margin, recalculation and fill options — carried unchanged into every
instrument run; null keeps the script's values) and the selection:
`instrument_ids`, `group_ids`, `group_top_n` (membership cap handed to every
group resolver call), `watchlist_ids`, `account_currency` and `rf`.

### Instrument-group routes

| Method | Route | Answer |
|---|---|---|
| `GET` | `/v1/instrument-groups` | `InstrumentGroupList` — the system presets next to the caller's groups |
| `POST` | `/v1/instrument-groups` | `201` — create a user group |
| `GET` / `PUT` / `DELETE` | `/v1/instrument-groups/{group_id}` | read / update / `204` delete a user group |
| `GET` | `/v1/instrument-groups/{group_id}/instruments` | the group's resolved membership; optional `top_n` query parameter (1 to 1000, `MAX_INSTRUMENTS`); a group whose rule needs runtime data the deployment lacks answers `422 MISSING_DATA` |

Routes: `joseph-market-engine/src/joseph/api/routers/instrument_groups.py:45-147`;
cap constant: `instrument_groups/models.py:28`.

## Instrument groups

### Presets

The preset definitions and rules live in Rust
(`crates/instrument-groups/src/groups.rs`; the catalogue is summarised in
`crates/instrument-groups/src/lib.rs:26-36`):

| id | rule |
|---|---|
| `crypto-majors` | static BTC/ETH/SOL ids anchored to Binance spot |
| `crypto-top-n` | top-N crypto instruments by market cap; N defaults to 50 and can be overridden per request (`groups.rs:196-201`) |
| `sp500` | index constituents supplied by the caller (the licensed S&P 500 membership source) |
| `us-equities` | filter: `EQUITY` on nasdaq/nyse/cboe |
| `tw-equities` | filter: `EQUITY` (stock/etf) on twse/tpex |
| `perps` | filter: market type `perp`, all crypto venues |
| `treasury-rates` | filter: market type `rate`, venue `treasury` (published, non-tradable rate series) |

### Determinism and resolution stamps

The Rust resolver never reads the clock: the caller passes `resolved_at_ms`
and it is stamped through unchanged, so identical inputs always produce
identical output. Member ordering is pinned: static, filter and constituent
groups sort ids ascending; top-N groups rank by market cap descending with
ties broken by id ascending (`instrument-groups/src/lib.rs:19-24`). Missing
runtime data (a market-cap map for top-N groups, a constituent set for
`sp500`) is an error, never a silent empty group
(`instrument-groups/src/lib.rs:13-17`).

### The group service

`joseph-market-engine/src/joseph/instrument_groups/service.py` wraps the
`joseph_instrument_groups_py` binding: it reads the live instrument list from
the registry, the CoinGecko market caps for top-N groups and the licensed
S&P 500 membership for the index group, then lets the Rust resolver decide
membership (`service.py:4-12`). Replies are cached for a five-minute TTL
(`TTL_S = 300.0`, `service.py:35-36`) keyed by group and `top_n`, and a
binding error naming missing runtime data (`market-cap`, `constituent`,
`matched none`) becomes a `MISSING_DATA` (`422`) refusal instead of a silent
empty group (`service.py:38-40,79-91`).

### User groups

User-defined groups follow the watchlist shape: they belong to the token's
tenant and user, carry a revision, and mirror a preset or hold explicit
instrument ids (`instrument_groups.py:4-10`). They are expandable like
presets in a multi-run selection: the resolver adapter reads the owner of the
multi-run whose task is in flight, so `ug_` user groups resolve within the
tenant; outside a multi-run task it resolves with no principal, which serves
presets but not user groups (`multi_runs.py:697-707`).

## The aggregate report bundle

The bundle is computed by `joseph_backtest_multi_py.multi_bundle`
(`crates/backtest-multi/src/bundle.rs`): a request-JSON string in, a
contract-JSON string out, with malformed requests answered as
`{"error": "..."}` rather than a panic, and every non-finite metric emitted
as JSON `null` so the Python service and the HTTP layer never see NaN/inf
(`bundle.rs:4-9,40-48`).

The request contract (`crates/backtest-multi/src/request.rs:185-198`) is
`from_ms`, `to_ms`, `periods_per_year`, `rf`, `account_currency` and a
non-empty `instruments` list; one `InstrumentRun` per instrument carries
`instrument_id`, `venue`, `asset_class` (`CRYPTO`, `RWA`, `EQUITY`, `BOND`,
`UNKNOWN`), `market_type` (`perp`, `spot`, `stock`, `etf`, `rate`),
`initial_equity`, the equity curve as `[time_ms, equity]` pairs and the run's
trades (`request.rs:43-58`).

The bundle has twelve top-level sections (`bundle.rs:66-81`):

| Section | Fields |
|---|---|
| `meta` | the request's `meta` object, passed through unchanged |
| `headline` | `instruments`, `net_pnl`, `trades`, `wins`, `losses`, `win_rate`, `profit_factor`, `avg_win`, `avg_loss`, `best_trade`, `worst_trade`, `max_drawdown`, `sharpe`, `sortino`, `volatility`, `cagr` |
| `pooled_equity` | `points` (`[time_ms, equity]` pairs), `truncated` |
| `per_symbol` | one row per instrument: `instrument_id`, `venue`, `asset_class`, `market_type`, `net_pnl`, `trades`, `wins`, `losses`, `win_rate`, `profit_factor`, `avg_win`, `avg_loss`, `best_trade`, `worst_trade`, `max_consecutive_wins`, `max_consecutive_losses`, `max_drawdown`, `sharpe`, `sortino`, `volatility`, `cagr` |
| `leaderboard` | one entry per metric — `metric` (`net_pnl`, `profit_factor`, `sharpe` or `max_drawdown`), `best` and `worst` each `{instrument_id, value}` |
| `correlation` | `labels`, `matrix`, `average_pairwise`, `diversification_score` |
| `contributions` | `symbols` (`instrument_id`, `asset_class`, `venue`, `net_pnl`), `sectors` and `venues` (`key`, `instruments`, `net_pnl`) |
| `breakdown` | `by_asset_class`, `by_venue`, `by_market_type` (rows: `key`, `instruments`, `net_pnl`, `trades`, `wins`, `losses`) and `daily_pnl`, `weekly_pnl`, `monthly_pnl`, `yearly_pnl` (rows: `key`, `pnl`) |
| `tags` | `by_exit_reason` and `by_direction`; each stat: `tag`, `count`, `wins`, `losses`, `total_pnl`, `avg_pnl`, `win_rate` |
| `exposure` | `per_instrument` (`instrument_id`, `time_in_market_ms`, `time_in_market_frac`) and `concurrent` (`max_concurrent`, `avg_concurrent`, `time_with_any_position_ms`) |
| `open_trades` | positions still open at the window end: `instrument_id`, `direction`, `entry_time_ms`, `entry_price`, `quantity`, `pnl`, `exit_reason` |
| `drawdown` | `pooled_max_drawdown`, `pooled_episodes` (`start`, `valley`, `end`, `days`, `max_drawdown`, `max_drawdown_99`) and `per_instrument_max_drawdown` (`instrument_id`, `max_drawdown`) |

Field definitions: `bundle.rs:85-300`; leaderboard metrics:
`crates/backtest-multi/src/summary.rs:60-68`. Exit-reason tags include the
broker forced-close fills mapped to `margin_call` and `risk_management`
(`multi_backtest.py:40-50`). Per-symbol time breakdowns deliberately stay
behind the crate API — they would bloat the summary payload for large groups
(`bundle.rs:16-18`).

Risk metrics delegate to the `joseph-backtest-analytics` primitives
(sharpe/sortino/profit_factor/win_rate/drawdown/volatility/cagr) so the
aggregate report never re-derives a pinned convention; inputs are simple
returns derived from the supplied equity curves, never prices
(`crates/backtest-multi/src/lib.rs:16-23`).

## Pooled equity

The pooled equity curve sums each instrument's equity curve: at every instant
any instrument reports equity, the pool is the sum of all instruments' equity
there. Each instrument is forward filled across gaps and contributes nothing
before its first bar, so the pool only ever adds real, aligned equity
(`crates/backtest-multi/src/transforms.rs:71-77`).

Each instrument run keeps its own initial capital: v1 is **not** a
shared-cash portfolio simulation — no cash moves between instruments, and a
capital-shared or normalized-allocation mode is a documented later option
([plan](../plans/2026-12-18-multi-instrument-backtest-v1.md), Assumptions).
The pooled headline's risk metrics (drawdown, Sharpe, Sortino, volatility,
CAGR) are computed on simple returns derived from the pooled curve
(`summary.rs:136-140`).

The emitted curve is stride-sampled to at most `POOLED_EQUITY_MAX_POINTS` =
5000 points, always keeping the first and the last point; `truncated` says
whether sampling happened
(`bundle.rs:302-336`).

## Base-currency handling

Equity is pooled raw in the account currency: a curve quoted in another
currency is summed as-is and flagged, never converted
(`multi_backtest.py:452-481`). Every instrument whose quote currency differs
from `account_currency` produces one warning of the form
`"<instrument_id> is quoted in <quote>; equity is pooled in <account> without
conversion"`, collected into the run's `warnings`.

## Annualisation convention

The aggregate's `periods_per_year` is resolved from the instruments' session
calendars via `joseph.scripts.analytics.calendar_periods_per_year`; when the
instruments span different session calendars the run falls back to a default
and carries a warning that annualised metrics mix calendars
(`multi_backtest.py:523-566`).

## Persistence

One `backtest_multi_runs` row keeps one multi-run: the pinned script, the
window, the settings, inputs and selection, the status, the resolution
record, one outcome entry per instrument (its Strategy Report or its error,
plus the single-run id the completed run was kept under for deep links), the
aggregate report, the annualisation convention, the run's warnings and its
timestamps (`multi_runs.py:4-17`). The settings record carries the request's
`strategy_properties` when it carried any, and every completed instrument's
kept single run records them the same way, so the history reflects what a run
actually used. The table is added by migration
`0008_multi_backtest_runs.sql` ([DATABASE_MIGRATIONS](DATABASE_MIGRATIONS.md)).

## Limitations (v1 scope)

- No shared-cash portfolio simulation: each instrument keeps its own initial
  capital; the pooled curve is a sum, not a simulated portfolio. A
  capital-shared or normalized-allocation mode is a later option
  ([plan](../plans/2026-12-18-multi-instrument-backtest-v1.md), Assumptions).
- No FX conversion: mismatched quote currencies are summed raw and flagged
  by warnings; a multi-currency pool is not exchange-rate adjusted.
- Per-symbol Daily/Weekly/Monthly/Yearly breakdowns are not in the bundle;
  they stay behind the crate API and are fetched per instrument when a detail
  view needs them (`bundle.rs:16-18`).
- A deployment without the `joseph_backtest_multi_py` wheel degrades to no
  multi routes at all, the way analytics degrades without its provider
  (`joseph-market-engine/src/joseph/bootstrap.py:1019-1027`).
- The Joseph Terminal ships the picker, launch control, progress view, Multi
  Report and multi-run history (feature `MULTI_BACKTEST`); this document
  covers the engine and REST surface.