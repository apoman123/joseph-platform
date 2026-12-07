# 04 — Joseph integration map for a Pine Script v5/v6 engine

Study only. Nothing under `the Joseph checkout` was changed. The study reads Joseph at
commit `61a2c31` on `main` (2026-12-07). Paths are relative to `the Joseph checkout`,
and `file:line` citations were checked against the source. The Code Review
Graph keyword search for `pine` finds only `Choppiness`
(`crates/indicators/src/families/trend.rs:369`), which agrees with the grep: no
Pine code exists in the repository. The private `the maintainer's private Pine repository` repository
was not read.

## 0. Findings and recommended shape

1. **Joseph has no script language field.**
   - Tenant source is Python everywhere: `ScriptInput.source` (`joseph-market-engine/src/joseph/scripts/models.py:201-259`).
   - Rust/Wasm modules are operator-installed catalog scripts only (`docs/scripting/RUST_SCRIPTS.md:10-13`).
   - The only `Language` enum is in the Wasm job type (`crates/script-runner/src/job.rs:16-23`).
   - Pine therefore needs a `language` discriminator on stored versions. Old bodies would default to `python`.
2. **The output contract is already Pine-shaped, but thin.**
   - `ScriptResult` has `plots`, `plot_styles`, `visuals` (13 kinds) and `bar_visuals`.
   - `ScriptVisual.data` is untyped JSON (`models.py:555-583`; `crates/market-engine/src/scripts/models.rs:485-494,558-562`).
   - Most Pine drawing options can be added as new `data` keys plus painter support. Only a few top-level fields need schema changes: format, precision, scale, logs, alertconditions, strategy fields and input types.
3. **The broker emulator is the largest gap.**
   - Joseph simulates one target-position intent per bar, filled at the next open. Stops and targets are advisory (`joseph-market-engine/src/joseph/scripts/worker.py:1166-1270`).
   - Host reconcile re-derives every fill from next-bar opens (`joseph-market-engine/src/joseph/scripts/accounting.py:16-129`), so limit, stop, intrabar or on-close fills would be rejected today.
   - The live path forwards only `ENTRY_CONFIRMED` signals as MARKET IOC orders, sized by the deployment (`joseph-market-engine/src/joseph/alerts/domain/model.py:365-372`; `joseph-execution-engine/src/joseph_execution/oms/signal_intake.py:105-260`).
4. **`request.security` has a precedent, but it is static.**
   - Joseph pre-declares at most 4 `Request` aliases per script and ships closed OHLCV bars (`joseph-market-engine/src/joseph/scripts/service.py:640-692`; Rust `crates/market-engine/src/scripts/mod.rs:928-967`).
   - A Pine engine must extract its `request.*` calls at compile time and evaluate expressions in the secondary context itself.
5. **Recommended architecture.**
   - Port the engine as a pure crate, e.g. `crates/pine`, named `joseph-pine`, with no I/O and no tokio.
   - The engine emits Python-shaped `ScriptResult` JSON.
   - **Rust Market:** add a fourth execution path next to Python workers, Wasm and Docker in `ScriptsHost::execute` (`crates/market-engine/src/scripts/mod.rs:364-409`). Run it in `spawn_blocking` with a step or time budget, as the Wasm path does (`mod.rs:418-430`).
   - **Python Market:** use a PyO3 binding, `crates/pine-py`, built like `crates/indicators-py` (section 9). This keeps the two services interchangeable without a network hop.

---

## 1. Script lifecycle

### 1.1 Model and storage (Python, the source of truth)

**Roles**
- `ScriptKind = Literal["indicator","strategy","library","filter","alert"]` (`joseph-market-engine/src/joseph/scripts/models.py:37-40`).
- Pine has three declaration statements: `indicator()`, `strategy()` and `library()`.
- Joseph's Alert and Filter roles have no Pine statement. Section 6 maps Alert to `alertcondition()`/`alert()` and section 7 maps Filter to screeners.

**References**
- Tenant slug: `^[a-z][a-z0-9-]{0,62}$` (`models.py:42-45`).
- Other forms: `builtin:<id>` and `plugin:<entry>:<id>` (`models.py:47-56`). The Rust service adds `plugin:wasm:<id>` (`crates/market-engine/src/scripts/wasm.rs:7-12`).

**`ScriptInput` fields** (`models.py:201-259`)
- `script_id`, `kind`, `name`
- `source`: UTF-8 Python, at most 64 KiB
- `overlay`, `defaults`
- `libraries`: alias mapped to `LibraryRef(script_id, version)`, always pinned (`models.py:89-99`)
- `expected_version`
- `requests`: at most 4 `SeriesRequest`
- `declared`, `module` and `modules`
- `inputs`: at most 200 `InputSpec` (`models.py:173-198`)
- `short_title`, `description`, `category`, `periods`, `metrics`

**Immutable versions**
- `ScriptVersion` adds `version`, `source_hash` and `created_at_ms` (`models.py:333-344`).
- Tables:
  - `python_script_versions(tenant_id, script_id, version, body_json)` holds immutable rows.
  - `python_script_heads(tenant_id, script_id, version)` holds the visible head (`joseph-market-engine/src/joseph/scripts/repository.py:20-37`).
- `save` (`repository.py:154-237`):
  - refuses a kind change;
  - checks `expected_version` by compare-and-swap and returns 409 on a mismatch;
  - continues numbering after an archive.
- `archive` deletes only the head, so pinned versions survive.

**Libraries**
- `ScriptService.bundle` resolves the pinned graph without running it (`joseph-market-engine/src/joseph/scripts/service.py:694-753`).
- Only libraries can be imported. Cycles are rejected; depth is at most 16; the graph is at most 64 nodes and 1 MB.
- The runner resolves `from libraries.<alias> import …` (`worker.py:1365-1472`).
- Pine's `import user/lib/version` maps naturally onto this pinned `(script_id, version)` model. Pine `export` functions and types correspond to `Library.exports()`.

**Validation and diagnostics**
- `validate_source` (`models.py:859-932`) parses the AST only, checking:
  - one class that subclasses the role base;
  - the role method;
  - at most 10,000 AST nodes.
- Errors are a single string such as "invalid Python source at line N" (`models.py:893-897`), returned as `VALIDATION_FAILED` with HTTP 422.
- `/validate` returns `{"valid", "kind", "executed": false}` (`service.py:755-776`).
- Structured diagnostics `[{line, col, end, severity, message}]` do not exist yet. Pine needs them.

**Save flow** (`service.py:778-810`)
1. `require_write`
2. validate
3. optional `declare()`: the isolated runner reads `TITLE`/`INPUTS`/`REQUESTS` (`service.py:847-876`)
4. `repository.save`

For Pine, step 3 becomes **compile**. The compiler extracts:
- the role from the declaration statement;
- inputs from `input.*` calls;
- requests from `request.*` calls;
- overlay, format, precision and the `max_*_count` limits.

Running user code is not needed for any of this. The result is stored as `declared` metadata.

**Import**
- `POST /v1/scripts/import` takes up to 500 `.py` files (`models.py:277-288`; `service.py:878-1041`; `joseph-market-engine/src/joseph/scripts/importer.py`).
- A `.pine` importer would be the natural migration path for users' TradingView scripts.

### 1.2 Languages supported today

| Language | Where | How |
|---|---|---|
| Python, tenant | Both services | Docker single-use containers only (`JOSEPH_SCRIPT_RUNTIME=docker`). Otherwise `UnsupportedError` / `RUNTIME_OFF` (`service.py:568-575`; `crates/market-engine/src/scripts/tenant.rs:28-29`). |
| Python, catalog (built-ins, `joseph.scripts` plugins) | Both | In process (threads or `CatalogProcesses`) in Python (`joseph-market-engine/src/joseph/scripts/processes.py`). Rust uses a long-lived Python worker pool (`crates/market-engine/src/scripts/python.rs:1-45`, driver `crates/market-engine/python/joseph_worker_driver.py`). |
| Rust/Wasm catalog | Rust service only | `*.wasm` from `JOSEPH_SCRIPT_WASM_DIR`, Wasmtime (`crates/market-engine/src/scripts/wasm.rs:7-21,201-203`). "The Python Market service does not load Wasm modules" (`docs/scripting/RUST_SCRIPTS.md:213-226`). |
| Rust built-in indicators in Python | Python, optional | `builtin:rust-<id>` through the PyO3 `rust` extra and `JOSEPH_SCRIPT_RUST_BUILTINS` (`joseph-market-engine/src/joseph/scripts/catalog.py:25-28,667-683`; `joseph-market-engine/src/joseph_script/ta.py:40-60`). |

### 1.3 How a run is requested

**HTTP, Python.** All routes are in `joseph-market-engine/src/joseph/api/routers/scripts.py`, prefix `/v1/scripts` (line 144):

| Method and path | Handler / purpose | Line |
| --- | --- | --- |
| GET `` | list scripts | 149 |
| POST `` | create | 174 |
| POST `/import` | import files | 193 |
| GET `/catalog`, `/catalog/{id}` | catalog | 218, 248 |
| POST `/validate` | validate | 276 |
| GET `/{id}`, `/{id}/versions`, `/{id}/versions/{v}` | read | 294-340 |
| POST `/{id}/versions` | save a version | 361 |
| DELETE `/{id}` | archive | 385 |
| POST `/run-batch` | 1-16 studies on one candle fetch | 406 |
| POST `/run-batch/stream` | NDJSON | 427-471 |
| POST `/{id}/run` | single run | 473 |

**`ScriptRun`** (`models.py:347-385`) carries:
- `version`, `instrument_id`, `tf`
- `limit` (2-5000), `from_ms`, `to_ms`, `window_from_ms`
- `include_open` (indicators only)
- `inputs`
- `initial_equity`, `commission_bps`, `slippage_bps`

**NDJSON stream**
- `application/x-ndjson` with `no-store` and `X-Accel-Buffering: no`.
- Each line is `ScriptBatchFrame{index, entry}` in completion order (`models.py:996-1007`).
- An entry is a result, an error, or an etag plus a structural patch against the client's `base_etag` (`models.py:972-993`; `joseph-market-engine/src/joseph/scripts/delta.py`).

**Run pipeline** (`service.run`, `service.py:1302-1431`)
1. Refuse libraries.
2. Fetch closed candles.
3. Load the instrument.
4. Load the snapshot (filters only).
5. Fetch `extra_series` (`_request_bars`, 640-692).
6. Compute period bounds.
7. Execute.
8. Validate `ScriptResult`.
9. Run `accounting.reconcile`.

**Other entry points**
- Jobs (`joseph-market-engine/src/joseph/api/routers/script_jobs.py:35-147`):
  - `/v1/scripts/{id}/scan`
  - `/v1/script-scans[/{job}[/cancel]]`
  - `/v1/script-alerts[/{job}]`
- Activations: `/v1/strategy-activations` with pause, resume and delete (`joseph-market-engine/src/joseph/api/routers/strategy_activations.py:32-114`).
- Signals: `/v1/signals` (`joseph-market-engine/src/joseph/api/routers/signals.py:41`).

**MCP**
- Both MCP servers generate tools mechanically from OpenAPI: each `/v1/` operation becomes `{service}_{method}_{path_slug}`.
  - Python: `joseph-market-engine/src/joseph/mcp/catalog.py:126-142`.
  - Rust: a line-for-line port in `crates/market-mcp/src/catalog.rs:1-25`, with 71 tools at parity (`docs/migration/RUST_MCP.md:129`).
- A POST is read-only when its path ends in `/validate`, `/preview`, `/close-preview` or `/run` (`joseph-market-engine/src/joseph/mcp/catalog.py:18,191-207`; `crates/market-mcp/src/catalog.rs:23`). Other writes need a grant and elicitation (`crates/market-mcp/src/confirm.rs:1-20`).
- Script tools today include:
  - `market_post_scripts`, `market_post_scripts_validate`, `market_post_scripts_import`
  - `market_post_scripts_script_id_run`, `market_post_scripts_run_batch[_stream]`
  - `market_post_script_scans`, `market_post_script_alerts`, `market_post_strategy_activations`
  - see `crates/market-mcp/fixtures/python-tools.json`
- Resources: `joseph://scripts/sdk` and the `review_script` prompt (`joseph-market-engine/src/joseph/mcp/protocol.py:155-200`; `crates/market-mcp/src/resources.rs:3-16,100`).
- **For Pine:** a `language` field on the existing routes changes no tool names. A new route such as `/v1/scripts/compile` becomes a tool automatically. The parity fixture (`crates/market-mcp/tests/tool_parity.rs`) and `joseph://scripts/sdk` would need a Pine section.

### 1.4 Sandboxing and resource limits

**Docker runner, Python** (`joseph-market-engine/src/joseph/scripts/runner.py:117-380`)
- Pool of 1-16 prestarted single-use containers (default 2). Each lease is destroyed after one request.
- Timeout 1-30 s, default 10 (`runner.py:157`).
- Container flags (`runner.py:191-210`):
  - `network_mode=none`, read-only rootfs, `user 65534`, `cap_drop ALL`, `no-new-privileges`
  - 256 MiB memory and swap, 1 CPU, `pids_limit 32`
  - `/tmp` as a 16 MB noexec tmpfs
- Input is at most 8 MB and output at most 16 MB (`runner.py:93-96,288-289`). User stdout is discarded (`worker.py:1929-1930`).
- Image: `joseph-market-engine/script-runner/Dockerfile` (python:3.12-slim, `USER 65534`, `python -I worker.py`).
- Compose overlay: `deploy/docker-compose.scripts.yml`.
- The Rust Docker runner mirrors these flags (`crates/market-engine/src/scripts/docker.rs:51-111,389-400`).

**Wasmtime, Rust** (`crates/script-runner`)
- Wasmtime 36 LTS (`Cargo.toml` workspace dependencies).
- Engine config (`crates/script-runner/src/runner.rs:204-224`): fuel and epoch interruption, Cranelift Speed, NaN canonicalization, deterministic relaxed SIMD. An epoch tick runs every 5 ms (`runner.rs:19-20`).
- Default limits (`crates/script-runner/src/job.rs:128-157`):

  | Limit | Default |
  | --- | --- |
  | Fuel | 5e9 |
  | Timeout | 10 s |
  | Linear memory | 256 MiB (via `ResourceLimiter`) |
  | Job input | 8 MB |
  | Reply | 16 MB |
  | Module | 32 MiB |

- A guest gets no imports at all; any import is refused with `ForbiddenImport` (`crates/script-runner/src/lib.rs:16-18`).
- ABI 1 exports: `joseph_describe`, `joseph_run`, `joseph_alloc` (`lib.rs:20-55`).
- Guests build with pinned Rust 1.88.0 (`crates/script-runner/src/guest_build.rs:262`; `.github/workflows/rust-migration.yml:94-96`).

**Choosing a sandbox for Pine.** Pine has no I/O, so an interpreter or VM written in Rust can run tenant source on the host. That still needs:
- a step or instruction budget;
- memory caps on collections and drawings;
- a wall-clock deadline.

Two placements are possible:
- **(a) Host-side, simpler.** The engine runs in-process under `spawn_blocking`, with budgets enforced by the VM. This removes the need for host reconcile, because the trusted host emulator produces the fills.
- **(b) Defence in depth.** Compile the engine itself to `wasm32-unknown-unknown` as a catalog-style guest and run each job through `script-runner`, which supplies fuel, memory and epoch limits for free. All `request.*` data must then be pre-fetched into the job JSON, because guests have no imports. The compile-time extraction needs this anyway.

Option (b) has a constraint: the engine crate must build with Rust 1.88, the guest toolchain.

### 1.5 Activations, signals, scans and alert jobs

**Live strategies**
- Python `StrategyActivations.evaluate` (`joseph-market-engine/src/joseph/scripts/activations.py:712-797`):
  - re-runs the full `history_bars` window (50-2000) per instrument every `interval_s`;
  - calls `build_signals` (266-372);
  - commits signals, deliveries and the outbox in one compare-and-swap transaction (`_commit`, 799-846).
- Modes are ALERT_ONLY, PAPER and SHADOW. AUTO_LIVE is refused (`activations.py:67-70,142-172,569-575`).
- Rust port: `crates/market-engine/src/scripts/activations.rs:1-17,562-623,781-822`.

**Signals.** `build_signals` takes only the **last pending order on the newest closed bar**:
- It emits `POSITION_EXITED` and/or `ENTRY_CONFIRMED`.
- The entry price is the bar close; stop and target pass through.
- Dedupe key: `strategy|tenant|activation|source_hash|instrument|bar|kind|direction` (`activations.py:318-330`; Rust `crates/market-engine/src/scripts/signals.rs:35-80`).

**Scans.**
- Python: `ScriptJobs._decide` calls `scripts.execute(..., {"symbols":[...]}, cache=False)` (`joseph-market-engine/src/joseph/scripts/jobs.py:496-570`).
- Rust: `crates/market-engine/src/scripts/scans.rs:716-740`.

**Alert jobs.**
- Python: `ScriptJobs.evaluate_alert` (`jobs.py:835-926`) runs every 10 s (`jobs.py:928-958`).
- Rust: `crates/market-engine/src/alerts/jobs.rs:393-505`.
- Section 6 covers the flow.

### 1.6 Rust Market equivalents

- **Tables.** Same as Python (`crates/market-store/src/schema.rs:104-127`).
- **Tenant scripts.** `crates/market-engine/src/scripts/tenant.rs`:
  - get: 73-90
  - archive: 112
  - library graph: 191-220
  - validate: 256-266
  - save: 423-426
  - import: 477-550
- **Routes.** Registered at `crates/market-engine/src/lib.rs:143-199` and `crates/market-engine/src/api/alerts.rs:30-46`. The NDJSON stream is in `crates/market-engine/src/api/scripts.rs` (writer around lines 276-283) and `crates/market-engine/src/scripts/mod.rs:712-738`. Batch patches: `mod.rs:655-692`.
- **Run bundle** (`ScriptsHost::run`, `mod.rs:531-604`):
  - `kind`, `instrument`, `bars`, `extra_series`, `inputs`, `periods`, `snapshot`, simulation settings.
  - A live window fetches `limit + 250` bars with a stable anchor (`mod.rs:467-529`).
- **Results.** `ScriptResult::check` re-applies Python's bounds (`crates/market-engine/src/scripts/models.rs:559-634`).

---

## 2. Output contracts

### 2.1 Where they live

| Layer | File |
|---|---|
| Source of truth (Pydantic) | `joseph-market-engine/src/joseph/scripts/models.py`: `PlotPoint` 423-444 (per-bar `color`, `#rgb\|#rrggbb\|#rrggbbaa`), `PlotSeries` 446-457, `SimulatedFill` 459, `StrategyOrder` 480-508, `StrategyTrade` 510-541, `ScriptAlertEvent` 537-553, `ScriptVisual` 555-583, `ScriptResult` 585-655, batch frames 972-1018, `InputSpec` 173-199 |
| JSON Schema | `joseph-terminal/packages/contracts/schemas/python-scripts.schema.json` (`ScriptResult` 2092-2269, `ScriptVisual` 2562-2604, `InputSpec` 1100, `StrategyOrder` 2978, `StrategyTrade` 3070), exported by `joseph-market-engine/scripts/export_openapi.py` |
| OpenAPI | `joseph-terminal/packages/contracts/openapi/market-engine.openapi.json` (`ScriptResult` 2176, `ScriptVisual` 2639); `openapi/builtin-script-catalog.json` |
| Generated TS | `joseph-terminal/packages/contracts/src/generated/contracts.ts` (`ScriptResult` 3093, `Visuals` 710), from `packages/contracts/scripts/generate-types.mjs`; `pnpm contracts:check` |
| Rust host mirror | `crates/market-engine/src/scripts/models.rs:485-634` (`deny_unknown_fields`, `VISUAL_KINDS`, bounds) |
| Wasm guest wire | `crates/script-sdk/src/wire.rs`: `PlotStyle` 186-204, `PlotDisplay` 207-214, `PlotStyling` 217-230, `RunResult` 403-436 (**no visuals**) |
| `crates/contracts` | Market types only (`Candle`, `Instrument`, `Timeframe`…, `src/lib.rs:2-15`); no script output |
| Built-in indicator spec | `crates/indicators/src/spec.rs`: `Format` 57-70, `InputKind` 73-106, `PlotStyle` 124-142, `PlotOffset` 159-185, `FillSpec` 239-258; `Drawing` in `crates/indicators/src/study.rs:67-187`. Reaches `ScriptResult` only through `joseph-market-engine/src/joseph/scripts/builtin/rust_indicators.py:215-280`, which loses format, precision and per-bar fill colors. |

### 2.2 Visual outputs that exist today

The Python `Context` defines them in `joseph-market-engine/src/joseph/scripts/worker.py`, and `docs/PYTHON_SCRIPTS_AND_MCP.md:190-210` documents them under "Indicator API and legend":

| Output | API (worker.py line) | Fields and limits |
|---|---|---|
| plot | `plot` 401 | Styles line, step, area, histogram, columns, circles, crosses. Per-point color, width 1-5, offset ±500, display `all`/`data_window`. At most 64 series × 5000 points. `None` is a gap. |
| hline | 774 | name (also the id and text), price, color, style |
| fill | 797 | between two plots or hlines; one static color plus opacity |
| line | 586 | from/to (ms, price), color, width, style solid/dashed/dotted, extend none/left/right/both |
| linefill | 827 | two line ids, color, opacity |
| polyline | 628 | 2-64 straight-segment points, `closed`, `fill` |
| box | 665 | time and price corners, one color plus opacity, text ≤300 |
| label | 704 | text ≤300, time and price, color, position at/above/below (drawn as plain text) |
| table | 737 | ≤20×10 cells of ≤120 chars, 9 positions, one text color and one background |
| bgcolor | 863 | per bar, color, opacity |
| barcolor | 884 | per bar |
| plotshape | 904 | circle, square, diamond, cross, arrow_up, arrow_down, character; text ≤80; above/below/at |
| plotchar | 940 | wraps `plotshape` |
| plotarrow | 957 | sign only |
| plotcandle / plotbar | 975 / 1029 | OHLC, one color |
| delete | 572 | removes by id |
| alert / alertcondition | 475 / 1059 | confirmed bars only, one per name per bar, ≤2000 events |
| Strategy | `entry` 1088, `close` 1149 | orders, fills, trades, equity curve, metrics |

Visual limits (`worker.py:536-570`): each object is at most 8 KB and its id at most 100 characters. Persistent visuals are capped at 500 in total, and per-bar visuals at 16,000.

The Rust host accepts the same 13 kinds. Its `check` enforces the same bounds and allows only hex colors (`crates/market-engine/src/scripts/models.rs:558-634`).

### 2.3 Pine outputs that need new contract fields

Legend: **data** means a new key inside the untyped `ScriptVisual.data` or `plot_styles` (no schema regeneration). **schema** means a new top-level or `extra="forbid"` field, which requires rerunning `export_openapi.py`, `generate-types.mjs` and the Rust `models.rs` mirror.

**Declaration and scale**

| Pine | Needed | Kind |
|---|---|---|
| `indicator(format, precision)` | `ScriptResult.format` (price/volume/percent/mintick/inherit) and `precision`. Mirror `crates/indicators/src/spec.rs:57-70`. | schema |
| `scale.left/right/none` | `ScriptResult.scale` | schema |
| `max_lines_count`, `max_labels_count`, `max_boxes_count`, `max_polylines_count` | Per-kind caps (Pine default 50, max 500) with oldest-first garbage collection in the engine. Joseph has one combined cap of 500. | engine (+ bounds) |
| `explicit_plot_zorder`, `behind_chart` | `z` in data, or `ScriptResult.zorder` / `behind_chart`. The painter order is fixed (`joseph-terminal/apps/web/src/shell/python-painter.ts:408-505`). | data/schema |
| `force_overlay` (v6), plots in several panes | Per-plot and per-visual `pane`. The Terminal draws one pane per study (`joseph-terminal/apps/web/src/shell/python-studies.tsx:170-226`). | data + renderer |
| `timeframe`, `timeframe_gaps` | Declaration fields; the host runs on the higher timeframe. | schema |

**Plots and plot-like outputs**

| Pine | Needed | Kind |
|---|---|---|
| `plot` display bitmask (none/pane/price_scale/status_line/data_window) | `plot_styles.display` as a list | data |
| `plot` `trackprice`, `histbase`, `join`, `show_last`, `editable` | Same-named keys in `plot_styles` | data |
| `plot` `linestyle`, `style_linebr`/`areabr`/`stepline_diamond` | Widen the style enum. The Wasm `PlotStyle` enum must follow (`wire.rs:186-204`). | data (Python) / schema (Wasm) |
| `plot` `linewidth` > 5 | Relax the bound | bounds |
| `na` color (hide one point) | Explicit "hidden" point flag; today a null color means the default color | schema (`PlotPoint`) |
| `color.new` transparency | Already expressible as `#rrggbbaa` | none |
| `fill` per-bar color, gradient (`top_value`, `bottom_value`, `top_color`, `bottom_color`), `fillgaps` | per-bar `colors`, gradient keys | data |
| `hline` `linewidth`, `display`, separate title | keys | data |
| `bgcolor`/`barcolor` `offset` | key | data |
| `plotshape`/`plotchar` sizes, `textcolor`, `location` absolute/top/bottom, shapes xcross, triangle, flag, label | keys and enum values | data |
| `plotarrow` `colorup`/`colordown`, `minheight`/`maxheight` | keys | data |
| `plotcandle`/`plotbar` `wickcolor`, `bordercolor` | keys | data |

**Drawings**

| Pine | Needed | Kind |
|---|---|---|
| `xloc.bar_index`, `chart.point` | Resolved by the engine to `time_ms`. Future bars need time extrapolation from the session calendar. | engine |
| `line` arrow styles | Widen the style enum | data |
| `label` styles (13), `textcolor` vs background, `size`, `textalign`, `tooltip`, `text_font_family`, `text_formatting`, `yloc` | keys | data |
| `box` `border_color`/`width`/`style`, `bgcolor`, `extend`, text colour/size/alignment/wrap/font/formatting | keys | data |
| `table` per-cell colors, sizes, alignment, width/height, tooltips, `merge_cells`, frame and border | `cells[]`, `merges[]`, frame and border keys; raise the 20×10 cap | data + bounds |
| `polyline` `curved`, `line_style`, `line_width`, 10,000 points | keys; raise the 64-point cap | data + bounds |

**Logs, errors, alerts and strategy**

| Pine | Needed | Kind |
|---|---|---|
| `log.info`/`warning`/`error` | `ScriptResult.logs[{time_ms, level, message}]` | schema |
| `runtime.error`, compile errors | Structured `{line, col, bar_time_ms}` in the error and validation payloads | schema |
| `alertcondition` as a template | `ScriptResult.alertconditions[{id, title, message_template}]` or declared metadata | schema |
| `alert(freq)` | `ScriptAlertEvent.freq` | schema |
| Strategy orders and trades | `StrategyOrder.{id, type, limit, stop_price, trail_*, oca_name, oca_type, qty_percent, from_entry}`; status `cancelled`; `StrategyTrade.{entry_id, exit_id, comments, max_runup, max_drawdown, bars}` (section 4) | schema |
| `input.*` types | `InputSpec.type` plus `inline`, `confirm`, `display`, enum options | schema |

**Two companion gaps**
- The Wasm `RunResult` has no `visuals` or `bar_visuals`. A guest-hosted Pine engine (option b in 1.4) would need them. A host-side engine bypasses this, because it emits `ScriptResult` directly.
- `ScriptResult.metrics` is `dict[str, float]`, so new Pine report metrics fit without a schema change. Only their key names need documenting.

---

## 3. Terminal

### 3.1 Next.js Terminal (`joseph-terminal`)

**Chart port**
- Library: lightweight-charts 5.3.0 (`joseph-terminal/packages/chart-core/package.json:17`), behind the `ChartPort` interface (`joseph-terminal/packages/chart-core/src/chart-port.ts:324-432`).
- `LwcChartPort` (`joseph-terminal/packages/chart-core/src/adapters/lwc/lwc-chart-port.ts`) provides:
  - `addCanvasLayer` (1202, painted in `paint()` at 1227-1240);
  - `setStudyPane` (one native Line or Histogram series per pane plus a canvas host primitive, 665-735).

**Script painter**
- File: `joseph-terminal/apps/web/src/shell/python-painter.ts`.
- `pythonCanvas` (390-540) paints in three passes:
  1. bgcolor, fill and linefill
  2. plots by `plot_styles`
  3. other visuals, then strategy fill arrows
- `paintVisual` (61-388) handles: table 84, linefill 123, fill 177, hline 219, polyline 230, line and box 253, bgcolor 303, barcolor/candle/bar 308, label 345, shape 349.
- Colors must be literal hex (`pythonColor`, line 23).
- `packages/indicator-viz` and `packages/strategy-builder` are empty directories.
- **Pine work lands here.** Each new `data` key from section 2.3 needs painter code, especially label bubbles, box borders and text, table cells, gradients and z-order.

**Wiring** (`joseph-terminal/apps/web/src/shell/python-studies.tsx`)
- `renderStudy` (170-226): an overlay result becomes a canvas layer. Otherwise the study gets one pane, built natively from the first drawn plot (`nativePlot`, 119).
- `useStudyRuns` (241+) batches up to 16 studies per role (`BATCH_SIZE`, 59; 500-5000 bars) through `runtime.clients.studies.runBatch`. That calls `POST /v1/scripts/run-batch/stream` with `base_etag` patches (`joseph-terminal/packages/contracts/src/client/python.ts:316-380`).

**Legend and data window**
- Legend: `StudyLegend` (`python-studies.tsx:458`), mounted at `joseph-terminal/apps/web/src/shell/chart-pane.tsx:1258`.
- Data window: `studyDataRows` in `joseph-terminal/apps/web/src/shell/data-window.tsx:64-100`.
- Strategy markers: `joseph-terminal/apps/web/src/shell/strategy-preview.ts:24-55`.

### 3.2 Script editor

The editor is a plain `<textarea>`, not Monaco or CodeMirror. No editor library appears in any `package.json`.

**Component:** `PythonEditor` in `joseph-terminal/apps/web/src/shell/python-editor.tsx`:
- source textarea at 405-414 (`spellCheck={false}`, 16 rows);
- roles in `PYTHON_KINDS` (35);
- templates at 51-89;
- JSON textareas for default inputs (417), library pins (427) and requests (437).

**Diagnostics**
- "Validate" calls `POST /v1/scripts/validate` (`python.ts:97`).
- Errors show as a single `<p role="alert">` (823).
- There is no highlighting, no autocomplete and no line markers.

**Related components**
- Import: `joseph-terminal/apps/web/src/shell/script-import.ts`.
- Picker: `joseph-terminal/apps/web/src/shell/indicator-library.tsx`.
- Source modal: `joseph-terminal/apps/web/src/shell/script-dialog.tsx`.

**Needed for Pine**
- A real editor component. CodeMirror 6 (MIT) or Monaco (MIT) both pass the current licence allowlist.
- A Pine language mode.
- Line and column diagnostics from structured compile errors.
- Role inferred from the declaration statement instead of a picker.
- The inputs, libraries and requests JSON textareas become unnecessary, because the compiler extracts them.

### 3.3 Inputs and settings dialog

**Components**
- `IndicatorSettingsDialog` (`joseph-terminal/apps/web/src/shell/indicator-settings-dialog.tsx:154`): `SettingsForm` (222) groups fields by `group`, and the Style fieldset (293-371) sets per-plot colors.
- `InputField` (416-506) **infers** the control from the default value: checkbox, select, `#` hex color (no alpha), or text/number.
- Validation is in `collectInputs` (108-150).
- A second copy exists: `joseph-terminal/apps/web/src/features/trading/ui/script-inputs.tsx`.

**Schema:** `InputSpec` / `CatalogInput` (`python-scripts.schema.json:1100+, 208-295`).

**Needed for Pine:**
- an explicit input type;
- source, timeframe, symbol, session and time (date picker or chart click), price (interactive), text_area and enum controls;
- `inline` rows and `confirm`;
- colors with alpha;
- a per-plot style tab with visibility, line style, width, precision and scale;
- per-timeframe visibility.

`crates/indicators/src/spec.rs:73-106` already has `InputKind` values for Source, Symbol, Color and Text, which is a ready vocabulary.

### 3.4 Strategy report UI

**Components**
- `joseph-terminal/apps/web/src/features/strategy/strategy-panel.tsx` has the tabs Inputs, Backtest, Activate, Signals and Source (42, 147-151).
- `BacktestTab` (398) shows six metrics (457-466), an SVG `EquityCurve` (367) and a trades table (469-497).
- Controller: `strategy-store.ts`, calling `/v1/scripts/{id}/run` and `/v1/strategy-activations`.
- The editor also shows a minimal report (`python-editor.tsx:833-866`).

**Missing compared with TradingView's Strategy Tester:**
- Performance Summary split into all, long and short.
- Per-trade run-up, drawdown and cumulative P&L.
- Buy-and-hold, drawdown and run-up charts.
- Profit factor, Sharpe and Sortino.
- Properties tab; order names, ids and comments.

### 3.5 Screener UI

- Component: `joseph-terminal/apps/web/src/features/screener/screener-panel.tsx`.
  - Combines built-in Filter scripts, or one owned Filter, with AND.
  - Presets: 122-166. `historyBarsFor`: 184. `scanRequest`: 211-227.
- Results show only snapshot columns. There are no script-value columns.

### 3.6 Alerts UI

**Components** (`joseph-terminal/apps/web/src/features/alerts/`)
- `alert-manager.tsx`: `AlertDialog` (131), `AlertManager` (357), conditions from catalog or owned scripts (64-80), subscription ids (240-300).
- `alerts-panel.tsx`: signal and alert log.
- `notifications-panel.tsx`: channels at 31-60.

**Missing for Pine:**
- a choice between "any alert() call" and a specific `alertcondition`;
- frequency (once, once per bar, once per bar close);
- `{{placeholder}}` messages and a webhook body template;
- expiry;
- conditions built from plot operands.

### 3.7 Rust/Leptos shell (`crates/terminal-app`, `crates/terminal-web`)

**What it renders today**
- Only built-in indicators, computed client-side with `joseph_indicators::run_batch` using default params (`crates/terminal-app/src/studies.rs:127-185`).
- It maps Line, Step and Area to Line; Histogram and Columns to Columns; Circles to Dots. Shape and Background are dropped (150-155).
- Geometry: `PlotMark::{Line, Columns, Dots, Level}` (`crates/terminal-app/src/viewport.rs:266-301`, `study_marks` 768-820).
- Painting: Canvas 2D in `crates/terminal-app/src/ui/chart.rs` (`frame` 866-950).
- Nothing calls `/v1/scripts`.

**Missing**
- Dialogs: the `Dialog` enum is only None, Symbol, Indicators and Interval (`crates/terminal-app/src/ui/mod.rs:28-37`).
- Bottom tabs: Indicators, Log and Shortcuts only (41-48).
- No editor, inputs dialog, data window, strategy report, screener or alerts.
- `docs/migration/RUST_TERMINAL.md:79-87` marks the Script Editor as Partial, and the Screener, Strategy Report and alerts as Open.

**Work needed for Pine**
- A `ScriptResult` client for the NDJSON stream.
- `PlotMark` variants for Fill, Shape, Label, Box, Line, Table, Bgcolor and Candle.
- All of the missing UI above.
- If the Pine crate is pure, it could also run client-side in the shell for chart-only previews, the way `joseph-indicators` already does. That would make the shell a third consumer of `joseph-pine`.

---

## 4. Strategy and backtests

### 4.1 Where backtests run today

**Location.** `joseph-market-engine/src/joseph/strategy/`, `backtest/`, `screening/`, `pipeline/` and `indicators/` contain only untracked `__pycache__` directories. `git ls-files` returns nothing, so there is no `.py` source. The backtest is `POST /v1/scripts/{id}/run` of a Strategy script (`docs/PYTHON_SCRIPTS_AND_MCP.md:317-322`).

**Simulation** (`joseph-market-engine/src/joseph/scripts/worker.py`)
- Script API: `ctx.entry(side, quantity, stop, target, comment)` (1088) and `ctx.close` (1149).
- One pending intent per bar: a later call replaces an earlier one (1202-1206).
- The intent is a **target absolute position**, so there is no pyramiding (1220-1227).
- Fill price: next bar open × (1 ± slippage_bps) (1228-1231).
- Commission is in bps only (1232).
- The account is fully funded, with no margin (1234-1239).
- Stop and target are **advisory** and never triggered (1100-1104).

**Rust guest equivalent**
- `crates/script-sdk/src/account.rs:1-7` and `crates/script-sdk/src/context.rs:566-646`.
- Its `cancel()` serializes status `cancelled`, but the host accepts only `pending|filled|rejected|unchanged` (`crates/market-engine/src/scripts/models.rs:599-604`). This is likely an existing bug: a Wasm strategy that calls `cancel()` on the last bar would fail validation. It was inferred from the code, not reproduced.

**Host reconcile**
- `joseph-market-engine/src/joseph/scripts/accounting.py:16-129` (Rust: `crates/market-engine/src/scripts/accounting.rs`) **re-derives fills from next-bar opens** and recomputes equity, drawdown, metrics and round trips (218-257).
- Metrics (`accounting.py:96-120`): `initial_equity`, `final_equity`, `net_profit`, `return_pct`, `max_drawdown_pct`, `fill_count`, `fees`, `unfilled_intents`, `rejected_orders`, `trade_count`, `win_rate_pct`.

**Report schema:** `ScriptResult.{fills, orders, trades, equity_curve, position_size, metrics}` (section 2.1).

### 4.2 From signal to orders through Execution

1. **Activation.** `build_signals` produces `ENTRY_CONFIRMED` / `POSITION_EXITED` (section 1.5).
2. **Routing.** `route` adds an EXECUTION delivery only for `ENTRY_CONFIRMED` in `FORWARDED_MODES = {PAPER, SHADOW, AUTO_LIVE}` (`joseph-market-engine/src/joseph/alerts/domain/model.py:47,365-372`). **Exits are never forwarded.**
3. **Forwarding.** `ExecutionForwarder` POSTs `/internal/v1/signals` with a service token and `Idempotency-Key: signal_id` (`joseph-market-engine/src/joseph/alerts/adapters/channels.py:361-425`; Rust `crates/market-engine/src/alerts/channels.rs:297-318`). Contract: `joseph-terminal/packages/contracts/schemas/signal.schema.json`.
4. **Intake.** `joseph-execution-engine/src/joseph_execution/oms/signal_intake.py` (Rust `crates/execution-engine/src/services/intake.rs:94-251`):
   - Non-entry signals create no orders (105-111).
   - Matching deployments are bound to `strategy_version_id` (115-123).
   - Idempotency key: `signal:<id>:<deployment>` (129-135).
   - Every request is MARKET IOC, OPEN, `reduce_only=False`, leverage 1, with a bracket: stop basis MARK and a single take-profit (180-260).
   - **Size comes from the deployment's `SizingModel`** (FIXED_QTY or RISK_PCT, up to 5%), floored to the lot and capped by `max_notional`. The script's quantity is ignored (`joseph-execution-engine/src/joseph_execution/domain/deployments.py:27-125`).
5. **Intent API.** `POST /orders/preview` and `/orders/intents`, with `Idempotency-Key` required (`joseph-execution-engine/src/joseph_execution/api/routers/trading.py:40-160`). `OrderIntentRequest` (`joseph-execution-engine/src/joseph_execution/domain/intents.py`; `execution.schema.json:131`) supports:
   - order types market, limit, stop_market, stop_limit;
   - TIF GTC, IOC, FOK, POST_ONLY, DAY;
   - `position_effect` open, close or reduce; `reduce_only`;
   - brackets with partial take-profits and emulated OCO (`joseph_execution/oms/service.py:1932-1957`).

   **There is no trailing-stop order type anywhere.**
6. **Risk Gateway.** It is deny-by-default (`joseph-execution-engine/src/joseph_execution/risk/gateway.py`; check pipeline `risk/checks.py:1882`). Two checks matter here:
   - `decision_quality` (997): signal age at most 120 s by default (`risk/limits.py:74,107`).
   - `protection` (1228): **a LIVE STRATEGY order fails without a stop leg.**
7. **Paper and shadow.**
   - Paper: `joseph-execution-engine/src/joseph_execution/adapters/paper.py` (Rust `crates/execution-core/src/paper.rs`) rests limit and stop orders and fills them with fees and sessions.
   - Shadow: `adapters/shadow.py`.
   - LIVE needs `JOSEPH_LIVE_TRADING_ENABLED`, consent and step-up (`docs/migration/RUST_EXECUTION.md:12-35`).

### 4.3 What Pine `strategy.*` needs

**Broker emulator**
- Port OpenTern's emulator into `joseph-pine`. It needs:
  - a book of **named orders**;
  - market, limit, stop and stop-limit entries filled on the TradingView OHLC path assumption;
  - `pyramiding`;
  - reversal sizing;
  - `strategy.exit` brackets with ticks converted through `syminfo.mintick`, trailing (`trail_price`/`trail_points`/`trail_offset`) and `qty_percent`;
  - `close` / `close_all(immediately)`;
  - `cancel` / `cancel_all`;
  - OCA cancel/reduce;
  - qty types fixed, cash and percent_of_equity;
  - `process_orders_on_close`;
  - `calc_on_order_fills`, which re-executes with rollback;
  - `use_bar_magnifier`, which needs lower-timeframe bars; the `REQUESTS` intrabars mechanism already supplies them;
  - slippage in ticks;
  - commission as percent, cash per contract and cash per order;
  - margin long and short with margin calls;
  - `risk.*` rules;
  - the `strategy.opentrades.*` / `closedtrades.*` ledger exposed to the script on each bar.
- `ScriptRun` (`models.py:347-385`) needs the `strategy()` declaration settings, or they live in `declared` metadata with run-time overrides from a Properties tab.
- **Reconcile.** `accounting.reconcile` must skip Pine results, because the trusted host engine produced them. Otherwise it must verify fills against bar high and low and the intrabar series instead of next-bar opens.
- **Report.** Extend `StrategyTrade` and `metrics` (section 2.3).

**Mapping Pine orders to Joseph intents**

| Pine | Joseph intent |
|---|---|
| market `strategy.entry` | MARKET IOC (as today) |
| `limit=` | LIMIT GTC/DAY |
| `stop=` | STOP_MARKET |
| `stop=` + `limit=` | STOP_LIMIT |
| `strategy.exit` profit/loss | the bracket `TakeProfitSpec` / `StopLossSpec`, with `fraction` from `qty_percent` |
| `strategy.close` / `exit` fill | `position_effect=CLOSE\|REDUCE`, `reduce_only=True`, or `/positions/{id}/close` |
| `strategy.cancel` | `POST /orders/{id}/cancel` |
| re-issued id with new prices | `/amend` |
| trailing stop | no target yet: a new `TRAILING_STOP` order type, or OMS software trailing through amend |
| OCA between primary orders | no target yet |

**Changes required for live and paper**
1. **Signal contract.** Change from one target-position signal per bar to **order-level signals**. Each carries the Pine order id, `from_entry`, type, prices and OCA. The dedupe key must include the order id. Files: `build_signals` and `signal.schema.json`.
2. **Exits.** Forward `POSITION_EXITED`/close orders in `model.py:365-372` and accept them at intake (`signal_intake.py:105`).
3. **Sizing.** Add a deployment `SizingModel`, for example `SCRIPT_QTY`, that honours the Pine quantity after qty-type resolution. It is still capped by the Risk Gateway.
4. **State.** Live `strategy.position_size` and the trade ledger should come from Execution positions and fills. The emulator's resting orders and the venue's resting orders otherwise diverge.
5. **Stops.** Pine strategies without `loss=` or `stop=` are blocked live by the `protection` check. Either document this, or have the activation inject a default protective stop.
6. **Realtime.** `calc_on_every_tick` needs tick-driven activations. Activations poll closed bars today (`activations.py:848-899`).

---

## 5. Data for `request.*` and `syminfo`

### 5.1 What exists

**Declaring requests**
- Scripts declare up to 4 aliases with `Request(tf, instrument_id, limit, intrabars, tf_input, unless, unless_input)` (`joseph-market-engine/src/joseph_script/__init__.py:83-135`; `models.py:239`).
- `limit` is at most 500 bars, or 5000 for intrabars (`models.py:102-130`).

**Fetching**
- Python: `_request_bars` (`service.py:640-692`) calls `market_data.get_batch` (`joseph-market-engine/src/joseph/market_data/app/service.py:1007`) and keeps only `is_final` bars.
- Rust: `crates/market-engine/src/scripts/mod.rs:867-967`. `auto_intrabar_tf` picks the lower timeframe for `tf="auto"`.

**Reading in a script** (`worker.py`)
- `ctx.request` (196-229) returns OHLCV of source bars with `end_ms` at or before the current bar's end. That matches `lookahead_off` with gaps off.
- `ctx.closed_bar` (258-283).
- `ctx.intrabars` (231-256) is the `security_lower_tf` analogue.
- `ctx.period` (285).

**Timeframes and bar fields**
- Timeframes: 1s, 5s, 15s, 30s through 1M (`joseph-market-engine/src/joseph/domain/timeframes.py:31-53`; `crates/contracts/src/timeframe.rs:13-25`).
- Seconds bars are built from trades (`joseph-market-engine/src/joseph/market_data/adapters/base.py:1053`; `crates/market-core/src/seconds.rs:1-12`).
- Derived timeframes: `joseph-market-engine/src/joseph/market_data/app/derived_bars.py`.
- Bar fields (`service.py:222-251`): OHLCV, `quote_turnover`, `trade_count`, `taker_buy_volume`.

**Wasm guests** get no requests at all (`crates/script-sdk/src/declare.rs:300-302`; `wire.rs:119-145`).

### 5.2 Each Pine function

| Pine | Joseph today | Needed |
|---|---|---|
| `request.security` | Static aliases, OHLCV only, ≤4, ≤500 bars | Compile-time extraction of every call (symbol, timeframe, expression); the engine evaluates the expression over `extra_series` itself; `lookahead_on` and `gaps_on`; raise the caps (Pine allows 40, or 64 in v6); dynamic symbols in v6 need a second fetch round or a run-time data callback (PyO3/host); realtime repaint of the higher-timeframe bar |
| `request.security_lower_tf` | `Request(intrabars=True)` up to 5000 | Higher caps (Pine allows 100k intrabars) |
| Seconds timeframes | 1/5/15/30 s where a trade port exists | Arbitrary multiples such as 10s; depth is bounded by trade history |
| `request.dividends` | Only adjustment factors (`joseph-market-engine/src/joseph/market_data/app/ports.py:143-173`; `docs/MARKET_DATA_SCOPE.md:225-280`) | A dividend event port and provider |
| `request.splits` | Rust Yahoo parses split events internally (`crates/market-feeds/src/yahoo/corporate.rs:52-100`) | A public split-event port in both services |
| `request.earnings`, `request.financial` | None. Market cap, sector and shares appear only in heatmaps (`joseph-market-engine/src/joseph/market_data/domain/sp500_overview.py:17-31`; `crates/market-feeds/src/upstox.rs:614`) | A fundamentals store and its licensing |
| `request.economic` | FRED and Treasury rates as `treasury:rate:*` instruments (`joseph-market-engine/src/joseph/market_data/adapters/fred.py:1-45`; `crates/market-feeds/src/fred.rs`), usable through `request.security` | A mapping from country and field codes to series, plus more series |
| `request.currency_rate` | FX instruments exist (Deriv `frx*`, `crates/market-feeds/src/deriv.rs:5,862`); `Instrument.quote`/`settlement` | A currency-pair resolver with inversion and triangulation (also for `strategy(currency=)` and `request.security(currency=)`) |
| `request.footprint` (v6) | Raw trades (`ports.py:321-345`), trade archive, taker-buy delta | Per-bar price-level rows and a footprint visual kind |
| `request.quandl`, `request.seed` | None | Unsupported; possibly tenant-uploaded series |

### 5.3 `syminfo` from the instrument catalog

Sources:
- Python: `Instrument` and `to_contract` (`joseph-market-engine/src/joseph/domain/instruments.py:279-394`).
- Rust: the catalog stores the same body (`crates/market-store/src/catalog.rs:13-30`). Run bundles carry it as `instrument` (`service.py:1360`; `crates/market-engine/src/scripts/mod.rs:797`).

| `syminfo` | Joseph |
|---|---|
| `tickerid`, `prefix`, `ticker` | `instrument_id` `venue:market_type:venue_market_id` (`instruments.py:152-163`; `crates/contracts/src/instrument.rs:14-50`), `display_symbol` |
| `root` | `key.canonical_base` (approximate) |
| `type` | `market_type` + `asset_class` (`instruments.py:43-80`); needs a mapping table to Pine types |
| `currency`, `basecurrency` | `key.quote` / `settlement`, `key.canonical_base` |
| `mintick`, `pricescale`, `minmove` | `tick_size`. A price-dependent `tick_ladder` (`instruments.py:128-137,334-349`) means one `mintick` is wrong on TWSE/TPEx; use `tick_for(price)`. |
| `pointvalue` | `contract_multiplier` + `linear` (inverse contracts need a formula) |
| `mincontract`, `volumetype` | `lot_size`, `min_qty`; base volume |
| `session` | `calendar` id (`instruments.py:84-125`; `crates/market-core/src/calendar.rs:270-290`); no regular/extended split |
| `timezone` | Not a field; implied by the calendar (`joseph-market-engine/src/joseph/domain/sessions.py:357-403`; `crates/market-core/src/calendar.rs:41-52`). Add a field. |
| `description` | `name` / `local_name` |
| `sector`, `industry`, `shares_outstanding`, `country`, `isin`, `employees`, `target_price_*`, `recommendations_*` | Absent from the catalog |

`timeframe.*`, `session.*` and `time()` with a session argument need the calendar. The `period_bounds` code (`service.py:183`; Rust `crates/market-engine/src/scripts/mod.rs:971`) and `/v1/calendars/{id}/sessions` are the building blocks.

**Dual-runtime gap.** The Python service has no `nse` venue (`instruments.py:83-87`), while Rust does (`crates/contracts/src/instrument.rs:46`).

---

## 6. Alerts

**Emitting.** `ctx.alert(message, name, severity)` (`worker.py:475-518`):
- allowed for the indicator, strategy and alert roles;
- confirmed bars only (502);
- one event per name per bar, at most 2000 (`ALERT_LIMIT`, 33).

`alertcondition` is sugar over it (1059-1086).

**Jobs**
- Routes: `/v1/script-alerts` (`script_jobs.py:102-147`).
- `save_alert` (`jobs.py:697-770`) pins a script and version, one instrument and timeframe, 2-2000 history bars, and up to 50 `subscription_ids` (`models.py:786-830`).
- Storage: table `python_script_jobs(kind='alert')` (`jobs.py:43-51`; `crates/market-store/src/schema.rs:104-110`).

**Evaluation**
- The loop runs every 10 s (`jobs.py:928-972`).
- `evaluate_alert` (835-926) re-runs the full window and keeps events after the `last_processed_ms` checkpoint.
- A `CUSTOM_ALERT` / `ALERT_ONLY` signal is built with dedupe key `python|tenant|job|pin|name|time` (`_signal`, 787-833).
- `signals.record` is idempotent (`joseph-market-engine/src/joseph/signals/app/service.py:36`).
- Rust: `crates/market-engine/src/alerts/jobs.rs:330-505`, which returns a `CHANGED` error when the catalog source hash moves.

**Routing**
- `route` (`joseph-market-engine/src/joseph/alerts/domain/model.py:311-375`) applies `Subscription.wants` (149-200): kinds, strategy ids and minimum severity.
- Quiet hours apply to push channels, with a severity bypass (36-46, 89-120).
- An implicit UI delivery is always added. EXECUTION is excluded for alert jobs.

**Outbox**
- Table `alert_outbox` with a unique `signal:channel:target` key (`joseph-market-engine/src/joseph/alerts/adapters/sql.py:25-42`).
- `OutboxWorker.run_once` (`joseph-market-engine/src/joseph/alerts/app/dispatcher.py:178-311`): leases, backoff from 2 s doubling to 5 min, or `Retry-After`, then dead letter.
- Rust `deliver_once` (`crates/market-engine/src/alerts/mod.rs:466-525`) claims only the channels it has senders for. That gives a two-way delivery handover between the services.

**Channels**
- Python: Telegram, LINE, Webhook, Email, UI and ExecutionForwarder (`joseph-market-engine/src/joseph/alerts/adapters/channels.py:96-525`); WhatsApp and Web Push (`mobile.py:24,129`).
- Rust: `crates/market-engine/src/alerts/model.rs:19-30`, `channels.rs`, `email.rs`, `webpush.rs`.
- Subscriptions API: `/v1/alerts/subscriptions*`.

**Pine gaps**

| Pine semantic | Joseph | Needed |
|---|---|---|
| `alert.freq_once_per_bar_close` | Matches the current behaviour | none |
| `alert.freq_once_per_bar`, `alert.freq_all` | Not supported: provisional-bar events are dropped (`worker.py:502`) | An update- or tick-driven evaluator and a dedupe key per update |
| `alertcondition` | Every emitted name fires | It must become a declaration the user selects. The job needs a `condition` selector and an "any alert() call" mode, and the compiler lists the titles. |
| Message placeholders (`{{ticker}}`, `{{close}}`, `{{plot_0}}`, `{{strategy.order.action}}`, …) | None | A placeholder renderer in the job, before `signals.record` |
| Strategy order-fill alerts with `alert_message` | Not routed as alerts | Route them with `alert_message` |
| Watchlist alerts (many symbols per job) | One instrument per job | Multi-symbol jobs |

---

## 7. Screener

**API and input**
- Routes: `POST /v1/script-scans`, `/v1/scripts/{id}/scan`, plus progress and cancel (`script_jobs.py:35-100`; Rust `crates/market-engine/src/lib.rs:172-182`).
- `ScanInput` (`models.py:699-742`) has:
  - `venue`, `market_type`, `query`
  - `max_symbols` up to 10,000
  - `history_bars` 0-500, `tf`
  - up to 10 AND conditions
  - metrics: order book, open interest, funding
  - `order_by`

**Running**
- Universe: `UniverseService.select` (`joseph-market-engine/src/joseph/market_data/app/universe.py:41-75`; Rust `crates/market-engine/src/scripts/scans.rs:544-598`).
- Batches of 25 (`jobs.py:50`); at most 4 scans per process (Rust `scans.rs:36`); `Semaphore(8)` for candidate loading (`jobs.py:99`).
- Each Filter runs once per batch with `{"symbols": [...]}`. The worker loops symbols (`worker.py:1621-1658`), and `Unavailable` counts as unavailable rather than as no match.

**Output.** `ScanJob` matches carry `instrument_id` plus a snapshot summary (`jobs.py:993-1007`). There are no script-computed columns, and `_resolve_filters` accepts only the Filter role (`jobs.py:239-299`).

**What a Pine Screener needs**
- Accept indicator scripts.
- Capture each symbol's last-bar plot values (by title) and `alertcondition` states as columns.
- Add a column-filter expression model in `ScanInput` and `ScanJob`.
- Add a results grid with script columns to `screener-panel.tsx`.
- Support watchlist universes.
- Raise the history cap for warm-up.

Running one compiled Pine program per symbol is the hot path, so this is where a native Rust engine pays off most.

---

## 8. Guards to change

**Search coverage.** I grepped `pine`, `pinets`, `vela` and `.pine` across `tools/`, `.github/`, `crates/`, `system-tests/`, `joseph-market-engine/tests`, `joseph-terminal/scripts` and the docs.
- **No CI step or test asserts that Pine is absent.**
- The workflow hits are `postgres:17-alpine`.
- The `crates/` hits are `Choppiness` and a provenance comment, `crates/indicators/src/families/cross.rs:5` (`correlation_coefficient.pine` from OpenTern).

The real guards:

| Location | Current text | Change |
|---|---|---|
| `joseph-terminal/scripts/license-check.mjs:88-92` | Fails if `pinets` or `@luxalgo/vela-pinets` is a prod dependency: "Joseph uses Python scripts; Pine runtimes must not ship" | A Rust engine does not trip this check. Reword the message. Keep the two package names blocked only if their licences are still unacceptable (not checked here), and give that as the reason instead of "Pine runtimes". |
| `joseph-terminal/docs/THIRD_PARTY_NOTICES.md:29-31` | "No Pine editor, PineTS runtime … Python remains the only user script language." | Rewrite: Pine is supported through Joseph's own Rust engine; there is still no PineTS or TradingView scraping. Add the engine's notices (section 10). |
| `docs/TRADEX_INTEGRATION.md:45-47, 174-176` | "Python remains the only user script language … No Pine editor, PineTS engine", and CI "rejects Pine runtimes" | This file is kept as history for the AGPL releases (`docs/migration/RIGHTS_REVIEW.md:408`). Add a dated note that the statement no longer describes `main`, rather than rewriting history. |
| `docs/PYTHON_SCRIPTS_AND_MCP.md:192-193` | "This is a Python API, not a Pine Script interpreter" | Keep the sentence, but link to a new Pine section or document. |
| `docs/scripting/RUST_SCRIPTS.md:10-13` | Editor and tenant `/v1/scripts` accept Python only | Update when the `language` field lands. |
| `docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md:100` | 腳本：移除所有 Pine Script 相關程式、依賴、範例、文件入口與設定 | Replace with: implement every Pine Script use case on a Rust engine ported from OpenTern `crates/pine` (MIT), alongside the four roles. |
| proposal `:128` | Retire TradeX PineTS and Vela-pinets | Still valid: TradeX stays retired. Clarify that this is not a Pine removal. |
| proposal `:324-325` | 上游的 Pine、Luau、JS/TS 語言執行器以本提案的 Rust/Python 四角色交付對應功能 | Pine is delivered as a language. Luau and JS/TS remain replaced unless the maintainer also reverses those. |
| proposal `:444-452` | Cites the Pine execution-model, other-timeframes and strategy specs as behaviour references | Keep. They become the conformance spec. |
| proposal `:519-529` (移除清單) | Remove `crates/pine/`, lexer, parser, compiler, VM, `.pine` scripts, editor modes; CI verifies that the editor and API accept only Rust/Python | Delete the Pine items. Replace the CI requirement with Pine conformance tests and licence or notice checks. Keep removal of embedded TradeX bundles. |
| proposal `:543` | Stage 2: 完成 Pine Script 移除清單 | Replace with a Pine engine stage, with its own entry criteria. |
| proposal `:647-648` | Release evidence: 逐項驗證 TradeX 與 Pine Script 移除 | Drop Pine; add Pine conformance evidence. |
| `docs/migration/OPENTERN_RUST_BASELINE.md` | No Pine mention | Add a row recording the ported `crates/pine` revision, its licence and deviations, as the Yahoo and Lighter rows do (lines 53, 62). |
| `docs/reports/TRADINGVIEW_GAPS_2026_11_26.md:13` | Lists browser authoring as a gap | Update once delivered. |
| `.github/workflows/rust-migration.yml:106` | `pure` crate set (no axum, reqwest, tungstenite or feeds) | Add `joseph-pine` (and `joseph-pine-py` if pure). If the engine also runs as a Wasm guest or in the shell, add a `cargo +1.88.0 build --target wasm32-unknown-unknown` step as at line 96. |
| `crates/script-runner` `Language` (`crates/script-runner/src/job.rs:16-23`) | `Python`, `Rust` | Add `Pine` if option (b) in 1.4 is chosen. |

**Platform and strategy separation.** `AGENTS.md` and the maintainer's rule keep private strategy and indicator content out of the platform. Pine examples, fixtures and conformance scripts must be generic, for example built-in-equivalent studies. The private PineScripts repository stays a plugin source.

---

## 9. Dual runtime: one Rust engine for both Market services

### 9.1 The PyO3 precedent: `crates/indicators-py`

**Crate setup**
- `crates/indicators-py/Cargo.toml`: `crate-type = ["cdylib","rlib"]`.
- Features:
  - `python` turns on `dep:pyo3` and is off by default, so `cargo test --workspace` needs no libpython;
  - `extension-module` is enabled only by maturin.
- Workspace PyO3: `pyo3 = { version = "0.30", features = ["abi3-py312"] }` (`Cargo.toml` workspace deps).

**Packaging**
- `crates/indicators-py/pyproject.toml`: maturin `>=1.9,<2` with `module-name = "joseph_indicators"`. It builds a stable-ABI (abi3, Python 3.12+) wheel, and `joseph_indicators.pyi` ships as the type stub.
- Python service wiring (`joseph-market-engine/pyproject.toml:36-43`):
  - optional extra `rust = ["joseph-indicators==0.1.0"]`;
  - `[tool.uv.sources] joseph-indicators = { path = "../crates/indicators-py" }`;
  - installed with `uv sync --extra rust`, which needs a Rust toolchain; locked in `uv.lock:1120,1177`.
- Python callers:
  - `joseph-market-engine/src/joseph_script/ta.py:40-60,229-591` (raises `RustUnavailableError` when the extension is missing);
  - `joseph-market-engine/src/joseph/scripts/builtin/rust_indicators.py`;
  - `catalog.py:667-683` behind `JOSEPH_SCRIPT_RUST_BUILTINS`.
- Parity tests: `crates/indicators-py/tests/parity.rs` regenerates `tests/fixtures/parity.json`, and `joseph-market-engine/tests/unit/scripts/test_rust_builtins.py` checks the Python side against it bit for bit.

**It is not shipped in the Python image today**
- `joseph-market-engine/Dockerfile:17-21`: "The `rust` extra … builds from ../crates, outside this build context, so this image leaves it out and joseph_script.ta raises RustUnavailableError."
- The Compose build context is `../joseph-market-engine` (`deploy/docker-compose.yml:61-72`), with `UV_EXTRAS` from `MARKET_UV_EXTRAS`.
- No CI workflow runs `--extra rust`. I found no `maturin` or `extra rust` in `.github/`.

**The other cross-language precedents run the opposite direction (Rust host → Python)**
- **Rust Market service → Python workers.** `crates/market-engine/Dockerfile.service` builds from the repository root (`context: ..`, `deploy/docker-compose.rust-market-service.yml:22-23`):
  - a `rust:1.94` build stage;
  - a Python and uv stage that installs `joseph-market-engine`;
  - a final image holding both, with `JOSEPH_RUST_PYTHON_WORKER='["/app/.venv/bin/python"]'`.

  The worker speaks JSON lines (`crates/market-engine/src/scripts/python.rs:1-45`; `crates/market-engine/python/joseph_worker_driver.py`).
- **Rust Execution → Shioaji Python sidecar** over JSON lines (`crates/execution-engine/Dockerfile:3-25`).

### 9.2 Options for a Pine engine

| Option | How | Pros | Cons |
|---|---|---|---|
| **A. PyO3 binding `crates/pine-py`** (recommended) | Copy the indicators-py layout: a `python` feature, maturin abi3-py312, a `joseph_pine` module with `compile(source) -> declarations + diagnostics` and `run(program, bundle_json) -> ScriptResult JSON`. JSON at the boundary keeps the binding thin and identical to the Rust host's call. Python `ScriptService.execute` dispatches `language == "pine"` to it in a thread (the GIL is released inside the run). | No network hop; bit-identical results in both services; same parity-fixture pattern | The image must ship the wheel (below); a native-code crash would kill the Market process unless run in `CatalogProcesses` (`processes.py`) |
| **B. Python delegates to Rust over a pipe** | A small `joseph-pine-worker` binary speaking the same JSON-lines protocol as `joseph_worker_driver.py`; Python spawns a pool, like Rust does for Python | Crash isolation; no PyO3 | New process protocol; a second binary in the Python image (which needs the same build-context fix) |
| **C. Python delegates over HTTP to the Rust Market service** | `POST /v1/scripts/{id}/run` proxied | No native code in Python | Breaks the "interchangeable services" rule, because the Python service would no longer stand alone; no precedent in Market |

**Shipping option A in the Python image**
- `joseph-market-engine/Dockerfile` must build from the repository root, as `Dockerfile.service` does:
  - add a `rust:1.94-slim-bookworm` stage that runs `maturin build --release -m crates/pine-py/pyproject.toml`;
  - install the wheel into `/app/.venv`, or make `uv sync --extra pine` resolve `../crates/pine-py`;
  - change `deploy/docker-compose.yml:63` to `context: ..` with `dockerfile: joseph-market-engine/Dockerfile`.
- The same change would finally ship `joseph_indicators` too (the `rust` extra).
- `Dockerfile.service` already copies `crates/` and the Python project, so it needs only the extra.
- CI (`.github/workflows/ci-cd.yml`, the Python job at around lines 140-155) must run `uv sync --extra rust --extra pine` so the parity tests are not skipped.

**Rust Market side.** Depend on `joseph-pine` directly and dispatch in `ScriptsHost::execute` (`crates/market-engine/src/scripts/mod.rs:364-409`). Use `spawn_blocking`, the existing execution caches (incremental checkpoints work as `crates/market-engine/src/scripts/cache.rs` does) and the existing `ScriptResult::check`.

---

## 10. Licensing guards

**Rust**
- There is **no `deny.toml`, `cargo-deny`, `cargo-about` or `cargo-license`** in the repository or CI.
- The only automated licence gate that sees `Cargo.lock` is GitHub's `dependency-review-action`, run on pull requests to public repositories only (or when `CODE_SCANNING_ENABLED`). It denies `GPL-2.0, GPL-3.0, AGPL-3.0*` and fails on high-severity advisories (`.github/workflows/security.yml:54-70`). **MPL-2.0 is not denied.**

**Other ecosystems**
- **Python.** `pip-licenses --fail-on="GPL;AGPL" --partial-match`, with a reviewed LGPL exception for psycopg (`.github/workflows/ci-cd.yml:145-155`). An MPL-2.0 Python package passes.
- **Terminal JS.** `ALLOWED` in `joseph-terminal/scripts/license-check.mjs:28-40` has no `MPL-2.0`. An MPL npm dependency would fail. That matters only if the Pine work adds an MPL JS package, for example an editor grammar. CodeMirror and Monaco are MIT.

**Images and source tracking**
- OCI labels default to `MIT`. They are overridden with `IMAGE_LICENSES` / `MARKET_IMAGE_LICENSES` (`joseph-market-engine/Dockerfile:58-63`; `crates/market-engine/Dockerfile.service:57-60`; `deploy/docker-compose.yml:72`; `.github/workflows/ci-cd.yml:354-356`).
- `tools/source_inventory.py` tracks only the old TradeX snapshot.

**The precedent for a non-MIT file: the Apache-2.0 Lighter signer port**
- File headers keep the upstream copyright, the translator line and `SPDX-License-Identifier: Apache-2.0` (`crates/execution-venues/src/lighter_signer.rs:1-4`).
- The crate declares `license = "MIT AND Apache-2.0"` (`crates/execution-venues/Cargo.toml:9`). Every other crate inherits `license.workspace = "MIT"` (`Cargo.toml` `[workspace.package]`).
- The licence text is under `licenses/Apache-2.0-lighter.txt`, with its SHA-256 recorded in `NOTICE`.
- The root `NOTICE` names the files, upstream versions and commits, and the changes.
- The baseline records it (`docs/migration/OPENTERN_RUST_BASELINE.md:62`).

**How to accept an MPL-2.0 file from the OpenTern port the same way**
1. Keep the MPL-2.0 files as separate files, unmodified or with modifications marked. Leave the upstream header in place and add `SPDX-License-Identifier: MPL-2.0`. MPL-2.0 is file-level copyleft: the files stay MPL, and the rest of the crate can be MIT.
2. Set the crate's `license = "MIT AND MPL-2.0"`.
3. Add `licenses/MPL-2.0-<upstream>.txt` and a `NOTICE` paragraph naming the files and the upstream commit.
4. **Source availability.** MPL requires source for covered files in every executable form. That covers the Market images, the Python wheel and, if the engine runs in the Leptos shell, the browser Wasm bundle. The public repository satisfies it; point to it from `NOTICE` and `joseph-terminal/docs/THIRD_PARTY_NOTICES.md`.
5. Set `IMAGE_LICENSES="MIT AND MPL-2.0"` for images that contain the engine, and update `docs/reports/LICENSING_REPORT.md`.
6. Recommended new guard: a `deny.toml` with `cargo deny check licenses` in `rust-migration.yml`. Allow MIT, Apache-2.0, BSD-2/3-Clause, ISC, Unicode-3.0 and Zlib, plus an `exceptions` entry admitting `MPL-2.0` for `joseph-pine` only. This would make the Rust side as strict as the JS and Python gates.
7. Record the ported revision, licences and deviations in `OPENTERN_RUST_BASELINE.md` and in a rights-review row (`docs/migration/RIGHTS_REVIEW.md`), as was done for `crates/market-feeds/src/yahoo/` (RIGHTS_REVIEW.md:381).

If the whole OpenTern `crates/pine` is MIT, as the brief says, steps 1-6 shrink to an OpenTern copyright line and a `NOTICE` entry for the MIT attribution. `crates/indicators` already cites OpenTern v0.3.15 as its source (`crates/indicators/src/lib.rs:13`).

---

## 11. Use-case table

| Pine use case | Joseph component(s) | What exists | What is needed |
|---|---|---|---|
| Write and save `.pine` source with versions | `scripts/models.py` `ScriptInput`, `repository.py`, `crates/market-engine/src/scripts/tenant.rs`, `python_script_versions`/`heads` | Tenant-scoped immutable versions, CAS saves, archive, import of `.py` | `language` field (default python); `.pine` import; 64 KiB limit review; role from the declaration statement |
| Compile, validate and show diagnostics | `/v1/scripts/validate`, `validate_source` (`models.py:859-932`), `python-editor.tsx` | AST check, one error string, no line markers | Pine compiler in `joseph-pine`; structured `diagnostics[{line,col,…}]`; extracted declarations stored in `declared` |
| Editor experience | `joseph-terminal/apps/web/src/shell/python-editor.tsx`; Rust shell has none | Plain textarea | CodeMirror or Monaco with a Pine grammar, inline diagnostics and autocomplete; Leptos editor later |
| Libraries (`import user/lib/1`, `export`) | `LibraryRef` pins, `ScriptService.bundle` | Pinned library graph (≤64 nodes, depth 16) | Map Pine import paths to tenant `script_id` and version; type and method exports |
| Run on a chart (indicator) | `/v1/scripts/run-batch/stream`, `python-studies.tsx`, `python-painter.ts` | NDJSON batch, etag patches, provisional refresh every 5 s | Dispatch `language=pine` to `joseph-pine` in both services; incremental checkpoints |
| `plot` and styles | `ScriptResult.plots`, `plot_styles` | 7 styles, per-bar colour, width 1-5, offset, display all/data_window | Display bitmask, trackprice, histbase, join, show_last, linebr styles, hidden-point colour, format and precision |
| `plotshape`/`plotchar`/`plotarrow`/`plotcandle`/`plotbar`/`bgcolor`/`barcolor` | `bar_visuals` kinds shape, candle, bar, bgcolor, barcolor | Basic shapes and positions, one colour | Sizes, textcolor, more shapes and locations, arrow scaling, wick and border colours, offset |
| `fill`/`hline` | Visual kinds fill, hline | Static fill between plots or hlines | Per-bar and gradient fills, `fillgaps`, hline width and display |
| `line`/`label`/`box`/`polyline`/`linefill`/`table` | Visual kinds; `python-painter.ts:61-388` | Time-anchored, basic styling, 500-object cap, 20×10 tables, 64-point polylines | Label styles, tooltips, fonts; box borders and text layout; table cells and merges; curved polylines; per-kind max counts; `xloc.bar_index` extrapolation; z-order; `force_overlay` and multi-pane |
| `input.*` and the settings dialog | `InputSpec`, `indicator-settings-dialog.tsx` | Type inferred from the default; groups, tooltips, options, bounds | `InputSpec.type` (source, timeframe, symbol, session, time, price, text_area, enum, colour with alpha), inline, confirm; style tab |
| `ta.*`, `math.*` built-ins | `crates/indicators` (102 studies, `src/ta.rs` primitives) | Rust primitives and studies with parity fixtures | Engine-side `ta.*`; conformance tests against `crates/indicators` |
| `request.security` | `REQUESTS`/`SeriesRequest`, `_request_bars`, `ctx.request`/`closed_bar` | ≤4 static aliases, OHLCV, closed bars (lookahead off) | Compile-time extraction; expression evaluation in the secondary context; lookahead and gaps modes; higher caps; dynamic symbols |
| `request.security_lower_tf`, bar magnifier | `Request(intrabars=True)`, `ctx.intrabars` | ≤5000 intrabars, `tf="auto"` | Higher caps; emulator use for fills |
| Seconds charts | Trade-built 1/5/15/30 s bars | Per-venue capability | Other multiples |
| `request.dividends`/`splits`/`earnings`/`financial` | Price-basis ports, Yahoo corporate parsing, heatmap fields | Factors only; split events internal to Rust | Corporate-event and fundamentals ports in both services, with licensed providers |
| `request.economic`/`currency_rate` | FRED and Treasury rate instruments, FX instruments | Rates usable as symbols; no FX resolver | Code-to-series mapping; currency conversion service |
| `request.footprint`, `request.quandl`, `request.seed` | Trade archive | Raw trades, taker delta | Footprint rows and visual kind; mark quandl and seed unsupported |
| `syminfo.*`, `timeframe.*`, `session.*` | Instrument catalog, calendars, `period_bounds` | tick size and ladder, multiplier, lot, quote and base, calendar | Pine type mapping, `timezone` field, sector, industry, shares, ISIN; Python `nse` venue |
| `alert()`, `alertcondition()` | `ctx.alert`, `/v1/script-alerts`, `jobs.py`/`alerts/jobs.rs`, outbox, 7 channels | Confirmed-bar events, subscriptions, quiet hours, durable outbox in both services | Frequencies; alertcondition picker; `{{placeholders}}`; multi-symbol jobs; alerts UI in Next.js and Leptos |
| Strategy backtest (`strategy.*`) | `worker.py` Context, `accounting.py`, `script-sdk/account.rs` | Single target position at next open, bps costs, advisory stops | Full broker emulator in `joseph-pine`; reconcile exemption or extension; `strategy()` properties in `ScriptRun` |
| Strategy report | `ScriptResult` orders, trades, metrics; `strategy-panel.tsx` | 11 metrics, equity curve, trades table | TradingView metric set with long/short split, trade run-up and drawdown, order ids and comments, Properties tab; Leptos report |
| Paper and live trading from a Pine strategy | `activations.py`/`.rs`, `build_signals`, `alerts/domain/model.py`, `signal_intake.py`, intents API, Risk Gateway | Entry-only forwarding, MARKET IOC with bracket, deployment-chosen size, PAPER/SHADOW, AUTO_LIVE with consent | Order-level signals; exit forwarding; limit/stop/stop-limit mapping; `SCRIPT_QTY` sizing; trailing and OCA in the OMS; position sync from Execution; stop requirement under `protection` |
| Realtime (`calc_on_every_tick`, `varip`, `barstate.isrealtime`) | Provisional refresh every 5 s; `include_open` (indicators only); polling activations | Rollback via checkpoints (`Study::checkpoint`, INCREMENTAL snapshots) | Tick-driven evaluation for strategies and alerts; `varip` persistence across rollbacks |
| Screener on Pine | `/v1/script-scans`, `jobs.py`/`scans.rs`, `screener-panel.tsx` | Filter-role AND chains, boolean result, snapshot columns | Indicator scripts as screeners; plot-value and alertcondition columns; column filters; watchlist universes |
| `log.*`, `runtime.error` | stdout discarded; single error string | — | `ScriptResult.logs`; structured error location; a Pine Logs panel |
| MCP authoring and backtesting | `joseph/mcp/catalog.py`, `crates/market-mcp` | OpenAPI-derived tools, `joseph://scripts/sdk` | Pine section in the SDK resource; regenerate tool parity if routes are added |
| Rendering in the Rust shell | `crates/terminal-app` studies, viewport, `ui/chart.rs` | Built-in lines, columns, dots and levels only | `ScriptResult` client, every visual kind, editor, dialogs, report, screener, alerts |
| Python and Rust services stay interchangeable | `crates/indicators-py` precedent, `Dockerfile.service` | PyO3 abi3 wheel, but not shipped in the Python image | `crates/pine-py`; Python image built from the repository root with the extra; CI runs the parity tests |
| Licence compliance | `license-check.mjs`, `security.yml` dependency-review, pip-licenses, `NOTICE`, `licenses/` | Lighter Apache-2.0 precedent; no cargo-deny | Reword the Pine guards; per-file MPL handling if needed; add `deny.toml` and cargo-deny; update `NOTICE`, image licence labels and docs |
