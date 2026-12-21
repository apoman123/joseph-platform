# Screener

Both Market services (Python and Rust) serve the same screener API: a
**screen** measures a list of instruments and keeps those that pass its
filters. Shared goldens keep the two services identical (see
[Tests](#tests)). The Terminal's Screener panel and the MCP tools use the
API; scripts for filters are described in
[Developing filters](scripting/FILTERS.md) and
[Pine scripts](scripting/PINE_SCRIPTS.md#filters-and-screeners).

## Contents

- [A screen](#a-screen)
- [Universes](#universes)
- [Fixed columns](#fixed-columns)
- [Value columns](#value-columns)
- [Filters](#filters)
- [Jobs: progress, cancel and retry](#jobs-progress-cancel-and-retry)
- [Pine Screener](#pine-screener)
- [Saved setups](#saved-setups)
- [API](#api)
- [MCP](#mcp)
- [Tests](#tests)

## A screen

```http
POST /v1/screens
{"universe": {"kind": "preset", "preset_id": "demo-all"},
 "columns": [
   {"column_id": "rsi", "script_id": "builtin:rsi", "tf": "1h"},
   {"column_id": "rsi_ma", "script_id": "my-rsi", "plot": "RSI MA", "tf": "1h"}
 ],
 "filters": [
   {"column": "perf_1m", "op": "above", "value": 5},
   {"column": "rsi", "op": "crossed_above", "against": "rsi_ma", "within": 3}
 ]}
```

It answers `202` with a `ScreenJob`. Each instrument becomes a **row**
with the latest value of every column. Only rows that pass every filter
(AND) are kept; the others are counted in `excluded`. Instruments the
screen cannot evaluate are listed under `unavailable` (missing data: no
daily bars, no bars of a column's timeframe, an instrument the service
does not know) or `errors` (a column's script failed), each with a
reason, never as rows.

Request fields: `universe`, `columns` (0 to 15), `filters` (0 to 20),
`max_symbols` (1 to 10,000, default 500), `order_by` (`symbol` or
`turnover`, venue universes only) and `history_bars` (50 to 1000, default
300: the bars each value column's script reads).

## Universes

| `kind` | Fields | Instruments |
|---|---|---|
| `watchlist` | `watchlist_id` | One of the caller's [watchlists](WATCHLISTS_AND_SEARCH.md#watchlists), in its order |
| `preset` | `preset_id` | A venue's preset list (`GET /v1/screener/presets`) |
| `venue` | `venue`, optional `market_type` and `query` | Every instrument of the venue, by id, or by 24h turnover with `order_by: "turnover"` |

The first `max_symbols` instruments are evaluated; `universe_count` is the
universe's size. Presets are fixed lists of liquid instruments per venue
(`joseph-market-engine/src/joseph/screening/presets.json`, which the Rust
service embeds): DEMO perpetuals and DEMO instruments, Binance spot and
perpetual majors, Nasdaq and NYSE large caps and Taiwan large caps. Only
the presets of enabled venues are listed. An unknown watchlist or preset
answers 404, as does a venue that is not enabled.

## Fixed columns

Every row has these columns, measured from the instrument's last 400
daily bars (the forming one included):

| Column id | Value |
|---|---|
| `price` | Close of the last daily bar |
| `change`, `change_pct` | Change from the previous daily close, absolute and in percent |
| `volume` | Volume of the last daily bar |
| `perf_1w` | Percent change from the close of the last bar starting at or before 7 days earlier |
| `perf_1m`, `perf_3m`, `perf_6m`, `perf_1y` | The same 1, 3, 6 or 12 calendar months earlier (the day clamped to the month's length) |
| `perf_ytd` | Percent change from the last close of the previous calendar year |

Dates are UTC. A column whose reference bar is missing (a short history)
is `null`.

## Value columns

A value column runs a script on each instrument's bars of the column's
timeframe (`tf`, default `1d`) with its own `inputs`:

- a built-in indicator (`builtin:<id>`, the 102 Rust built-ins and the
  Python ones), a plugin script, or one of your saved Python, Pine or
  Rust studies, filters, alerts or strategies (`script_id`, optional
  `version`; Rust sources are served by the Rust engine only);
- `plot` names the plot to read (its result series name); without it the
  first plot is read. The job's `columns[i].plots` lists the plot names a
  script gave, so a client can offer them after a first screen;
- `alertcondition` reads an alert condition (a Pine `alertcondition()`
  title, or a Python alert name) as `1` on bars where it fired and `0`
  elsewhere;
- a Filter script's column is its decision: `1` when it matches, `0` when
  not, `null` when it reports missing data. It reads the snapshot and the
  closed bars, as in a scan.

Indicators and alert scripts read the forming bar too, and their alerts on
it count; strategies and filters read closed bars. Columns with the same
script, version, inputs and timeframe share one run per instrument.
`GET /v1/screener/outputs?script_id=...&version=...` describes what a
script offers: its inputs and defaults, and for Pine scripts its plots,
its Pine Screener plots and its alert conditions (Python scripts report
their plots in a screen).

Column ids are 1 to 32 lowercase letters, digits or `_`, starting with a
letter, and not a fixed column id. A column `title` (at most 64
characters) replaces the script's name in the job.

## Filters

| `op` | Passes when |
|---|---|
| `above`, `below`, `at_least`, `at_most`, `equal`, `not_equal` | The latest value is `>`, `<`, `>=`, `<=`, `==`, `!=` the other side |
| `between`, `outside` | The latest value is within (outside) `value` to `value2`, inclusive |
| `crossed_above`, `crossed_below` | On one of the last `within` bars (1 to 20) the value is above (below) the other side and on the bar before at or below (at or above) it |

The other side is `value`, or another column (`against`); two columns are
aligned bar by bar from their latest bars back, so compare columns of the
same timeframe. With `closed: true` a column's forming bar is left out. A
missing value never passes.

Refusals answer 422 `VALIDATION_FAILED`, checked in this order: the
universe's fields, `max_symbols`, `history_bars`, the columns (count, id,
fixed id, duplicate, script id, version, plot or alertcondition, their
lengths, title), the filters (count, unknown column, range operators need
`value` and `value2` and no column, `value` not above `value2`, other
operators need exactly one of `value` and `against`, unknown `against`,
`within` range, `within` only for crosses), then each column's script
(unknown 404, a library, undeclared inputs of a catalog script, a Filter
column naming a plot), then the universe (404).

## Jobs: progress, cancel and retry

A screen runs in the background in batches of 25 instruments, stored after
each batch with the scans (`python_script_jobs`, kind `screen`): poll
`GET /v1/screens/{job_id}` for `status` (`pending`, `running`,
`complete`, `failed`, `cancelled`), `scanned`/`total`, `rows`,
`excluded`, `unavailable` and `errors`. `POST .../cancel` stops it and
keeps what it found. `POST .../retry` evaluates a finished screen's
unavailable and failed instruments again and appends the rows that pass;
it answers 409 while the screen runs. Four screens run at once per
service process; a fifth answers 409. A screen still running when its
service stops is failed on the next start.

## Pine Screener

A Pine indicator's plots whose `display` includes `display.pine_screener`
(the default `display.all` does) and its `alertcondition()`s are its Pine
Screener outputs. `GET /v1/screener/outputs` lists them as
`screener_plots` and `alertconditions`; each becomes a value column
(`plot` or `alertcondition`) that filters can compare and cross, as on
TradingView's Pine Screener. A plot with
`display = display.all - display.pine_screener` stays out.

## Saved setups

A user keeps up to 50 named setups: a screen plus its view (sort column
and direction, hidden columns, standard or Pine Screener mode). They are
saved per tenant and user in the `screener_setups` table (Market migration
6, `0006_screener_setups.sql`) with a `revision`; a write succeeds only on
the revision it read.

| Route | Does |
|---|---|
| `GET /v1/screener-setups` | `ScreenerSetupList`, oldest first |
| `POST /v1/screener-setups` | Saves a `ScreenerSetupInput` (201) |
| `GET /v1/screener-setups/{setup_id}` | One `ScreenerSetup` |
| `PUT /v1/screener-setups/{setup_id}` | Replaces it; a stale `revision` answers 409 |
| `DELETE /v1/screener-setups/{setup_id}` | Deletes it (204) |

Names are stripped and have 1 to 64 characters; the screen is checked as
when it runs; the view names known columns and hides at most 25.

## API

| Route | Does |
|---|---|
| `POST /v1/screens` | Starts a screen (202 `ScreenJob`) |
| `GET /v1/screens/{job_id}` | Progress and results |
| `POST /v1/screens/{job_id}/cancel` | Cancels it |
| `POST /v1/screens/{job_id}/retry` | Evaluates its failed instruments again (202) |
| `GET /v1/screener/presets` | `ScreenPresetList` of the enabled venues |
| `GET /v1/screener/outputs` | `ScreenSourceOutputs` of a script |
| `/v1/screener-setups...` | [Saved setups](#saved-setups) |

Every route needs a bearer token. Bodies and responses are the contracts
in `joseph-terminal/packages/contracts/schemas/screener.schema.json`,
generated from `joseph/screening/models.py` by
`joseph-market-engine/scripts/export_openapi.py`.

## MCP

The MCP server derives one tool per route: `market_post_screens`,
`market_get_screens_job_id`, `market_post_screens_job_id_cancel`,
`market_post_screens_job_id_retry`, `market_get_screener_presets`,
`market_get_screener_outputs` and the `market_*_screener_setups*` tools.
Starting, cancelling and retrying screens and changing setups need a
write-enabled connection. An agent builds a watchlist, describes a script
with the outputs tool, runs a screen and polls it.

## Tests

- Arithmetic: `tests/unit/screening/test_measure.py` (Python) and
  `crates/market-core/src/screener.rs` (Rust): fixed columns, calendar
  months, crosses, `within`, closed bars and columns against columns.
- API: `tests/integration/api/test_screening_api.py` on SQLite and, with
  `JOSEPH_TEST_POSTGRES_URL`, PostgreSQL.
- Parity: `tools/market_v1_goldens.py` records the screener API on the
  DEMO venue (`screener-cases.json`: presets, outputs, screens with
  built-in, Pine plot, Pine alertcondition and Filter columns, every
  universe kind, retry, cancel, every refusal and the setups);
  `crates/market-engine/tests/screener_api.rs` replays it on SQLite and
  PostgreSQL.
- System: `crates/system-tests/tests/system/screener_system.rs` through
  the service mixes.
- Terminal: unit tests next to the screener feature and the DEMO client,
  and `apps/web/e2e/screener.spec.ts` (Playwright).
