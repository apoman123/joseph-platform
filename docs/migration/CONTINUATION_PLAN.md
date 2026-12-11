# Continuation plan for the Pine engine and OpenTern parity work

Written 2026-12-11, when the work paused so development could move to
another computer. It records the exact state of the repository, how to set
up a new machine, the order and method for merging the four unfinished
branches, the packages that come next with their scope and acceptance
criteria, and the decisions that wait on the maintainer.

Related documents:
- [Pine Script engine and OpenTern parity](PINE_AND_OPENTERN_PARITY.md): the decisions and delivery waves.
- [The feature-gap study](opentern-study/05-feature-gaps.md): every work package ID used below.
- [The agent brief](AGENT_BRIEF.md): rules and gates for each coding agent.
- [The migration baseline](OPENTERN_RUST_BASELINE.md): where delivered evidence is recorded.
- [Database migrations](../DATABASE_MIGRATIONS.md): how schema changes are numbered and tested.

## Contents

1. [Repository state](#1-repository-state)
2. [Setting up a new machine](#2-setting-up-a-new-machine)
3. [The merge procedure](#3-the-merge-procedure)
4. [Merging the four waiting branches](#4-merging-the-four-waiting-branches)
5. [Next work packages](#5-next-work-packages)
6. [Decisions waiting on the maintainer](#6-decisions-waiting-on-the-maintainer)
7. [Rules that stay in force](#7-rules-that-stay-in-force)
8. [Known gaps and follow-ups](#8-known-gaps-and-follow-ups)

## 1. Repository state

### 1.1 `main`

`main` on GitHub holds everything below. The last code commit is
`cd77a28` (two timing-dependent tests fixed). The commit after it adds
this plan, the agent brief and `tools/verify-all.sh`.

| Area | What is on `main` | Main paths |
| --- | --- | --- |
| Pine engine | Lexer, parser, compiler and interpreter for Pine v5/v6. A type and qualifier checker with TradingView error codes and warnings, plus `once` and multiline strings. 851 of the 901 v6 built-ins are implemented, 20 are partial and 30 are missing. The language table is 56 of 56. | `crates/pine` (`README.md` has the coverage table) |
| Pine in both Market services | The shared host and its PyO3 binding. Validate (with diagnostics), save with `language: "pine"`, and run single, batch and stream. Also: Pine filters and scans, alert jobs fed by `alert()` and `alertcondition()`, the Strategy Report, `strategy_properties` overrides, `.pine` import, and MCP with `language: "pine"`. | `crates/pine-host`, `crates/pine-py`, `docs/scripting/PINE_SCRIPTS.md` |
| Backtest | The TradingView broker emulator and the Strategy Report metric engine. Pine `strategy.*` drives it. | `crates/backtest` |
| Alerts | Live evaluation with frequencies and expiry (WP-F12), quick price alerts (WP-F13), and Pine `alert()` frequencies in the live engine. | `docs/scripting/ALERTS.md` |
| Terminal | Workspaces, the 76-action keymap, contextual keys and pointer modes (WP-A6, G-WP15, G-WP16, WP-B4, WP-B13). Watchlists and symbol search (WP-D1, WP-D2, WP-E1). The Pine painter for every output, and Pine Logs. The Pine editor mode, Inputs dialog and `.pine` import. The Strategy Report, equity chart, Strategy Properties and execution marks (C-WP18, C-WP19, C-WP20). | `joseph-terminal/apps/web/src` |
| Screener | C-WP22 with the Pine Screener: universes, performance and value columns, filters, jobs, saved setups and MCP tools. | `docs/SCREENER.md` |
| Platform | Versioned migrations (WP-H1), the tier-0 fixes, and the 102 Rust built-ins by default. | `crates/schema-migrations`, `docs/DATABASE_MIGRATIONS.md` |

**Migration ledger on `main`.**

| Database | Versions |
| --- | --- |
| Market | 1 `baseline`, 2 `alert_job_frequencies`, 3 `terminal_workspaces`, 4 `script_language`, 5 `watchlists`, 6 `screener_setups` |
| Execution | 1 `baseline` |

A new migration takes the next free number in both dialects
(`…/migrations/sqlite/` and `…/migrations/postgresql/`). It is also listed
in the Rust registry (`crates/market-store/src/migrations.rs` or
`crates/execution-engine/src/storage/migrations.rs`), in the history table
of `docs/DATABASE_MIGRATIONS.md`, and in the Market list in
`docs/OPERATIONS.md`. Tests that expect "the latest version" read it from
the catalog; tests about one migration pin `up_to(n)`. When two branches
both add a migration, the second to merge renumbers its migration.

**Last gate results on `main`** (the screener merge, `0feda80`, then
`cd77a28`):

| Gate | Result |
| --- | --- |
| Rust format, clippy on 1.94.1 and stable | pass |
| Rust workspace tests on PostgreSQL, `JOSEPH_REQUIRE_PYTHON_COMPAT=1` | 1,888 passed, 0 failed, 84 ignored |
| v1 and snapshot goldens, OpenAPI `--check` | current |
| Python Execution and Market suites, static gates | pass |
| Terminal typecheck, lint, arch, format, unit tests, contracts | pass |
| Playwright DEMO suite | 86 passed; the one failure (workspaces bar step) was a timing race, now fixed and passing 9 of 9 in its spec file |
| System tests on PostgreSQL | rust/rust 76/76, python/python 76/76 |
| gitleaks | no leaks |

Not rerun after `cd77a28`: the rust/python and python/rust system-test
mixes and the full Playwright suite. Run `tools/verify-all.sh` once on the
new machine before merging anything, to establish its own baseline.

**CI on GitHub.** The `security` and `ci-cd` workflows fail their Python
vulnerability audit because of `orjson` (see [section 6](#6-decisions-waiting-on-the-maintainer)).
Everything else passed on the last runs. A Playwright browser install once
failed with a 403 from `packages.microsoft.com` on the runner; that was an
outage on the runner, not in the repository, and it passed on the next run.

### 1.2 Branches waiting to merge

All four are pushed to GitHub and based on `2cf765a`, an earlier `main`
that predates the screener merge.

| Branch | Head | Commits | Files | State |
| --- | --- | --- | --- | --- |
| `wip/chart-settings` | `6aea245` | 5 | 41 | Finished; Terminal gates and Playwright passed |
| `wip/sdk-strategies-shared-broker` | `922b13e` | 14 + a merge | 98 | Finished; full gates passed |
| `wip/drawing-editing` | `3d61805` | 6 | 91 | Built; some gates still to run |
| `wip/chart-alerts` | `59f252e` | 12 | 66 | Built; some gates still to run; two WIP commits |

Section 4 describes each branch and how to finish it.

## 2. Setting up a new machine

### 2.1 Tools

| Tool | Version | Why |
| --- | --- | --- |
| Git, with an SSH key that can push to `apoman123/joseph-platform` | any | Pushes go over SSH |
| rustup, with toolchains `1.94.1` (the MSRV) and `stable` | 1.94.1 and current stable | All Rust gates run on both |
| Rust components `rustfmt`, `clippy` on both toolchains | | Format and lint gates |
| Rust target `wasm32-unknown-unknown` on 1.94.1 | | Terminal Wasm builds; after the SDK branch, the Rust system tests build a Wasm strategy guest |
| `wasm-bindgen-cli` | 0.2.108 (must match `Cargo.lock`) | `tools/build-terminal-web.sh` and `tools/build-terminal-app.sh` |
| uv | 0.12.15 or later | Python projects (Python 3.12 or later) |
| Node.js with corepack | 24.x (the Terminal needs 20.19 or later) | The Terminal; run pnpm as `corepack pnpm` from inside `joseph-terminal` |
| Docker with buildx | current | PostgreSQL for tests, images, gitleaks, the script runner |
| Playwright browsers | from the repo's Playwright 1.65.1 | `cd joseph-terminal && corepack pnpm --filter @joseph/web exec playwright install --with-deps chromium` |
| `code-review-graph` (optional) | | The project skills and MCP server in `.mcp.json` use it |

### 2.2 First-time setup

```sh
git clone git@github.com:apoman123/joseph-platform.git joseph
cd joseph
rustup toolchain install 1.94.1 stable --component rustfmt clippy
rustup target add wasm32-unknown-unknown --toolchain 1.94.1
cargo install wasm-bindgen-cli --version 0.2.108 --locked
(cd joseph-market-engine && uv sync --all-extras)
(cd joseph-execution-engine && uv sync --all-extras)
(cd joseph-terminal && corepack pnpm install --frozen-lockfile)
make script-runner          # the isolated Python script runner image
docker run -d --rm --name joseph-pg-test -p 127.0.0.1:55471:5432 \
  --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=joseph \
  -e POSTGRES_PASSWORD=joseph -e POSTGRES_DB=joseph postgres:17-alpine
tools/verify-all.sh > verify.log 2>&1
```

`tools/verify-all.sh` prints one line per gate and keeps the details in
`$TMPDIR/joseph-verify/`. A clean run ends with `fmt-ok`, `clippy-ok`,
`clippy-stable-ok`, `workspace … failed 0`, `v1-ok`, `snap-ok`,
`openapi-ok`, both Python suites at exit 0, every `term-…-ok`, `e2e-ok`,
`release-ok`, four system-test lines with `0 failed`, and `no leaks found`.

On a shared or small machine, export `CARGO_BUILD_JOBS=4` and
`TMPDIR=/dev/shm` (or another fast scratch disk). Run `cargo clean` in
finished worktrees, because each Rust worktree grows to 10–17 GB.

### 2.3 Private material that is not in the repository

- **Vendor credentials** for the credentialed smoke tests live in
  `~/.config/joseph/credentials.env` on the old machine. Copy that file by
  a private channel if you need it. Never commit it, print it, or send it
  anywhere except the vendor APIs. Before every push, check the tree for
  credential fragments with `git grep` (the old machine's command listed
  the specific fragments, which are not repeated here).
- **The OpenTern source** used as the porting reference is public:
  `https://github.com/ahaan-shah/opentern` at commit
  `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (MIT, with MPL-2.0 files in
  `crates/pine/src/libs.rs` and `crates/pine/libs/TradingView/`). Clone it
  outside the repository and read it only; never build or run it.
- **Private strategy scripts** are never read, copied or described by the
  platform work.

## 3. The merge procedure

Use this for every branch in section 4 and every later package.

1. Update `main` and check out the branch in its own worktree:
   `git fetch origin && git worktree add ../joseph-<name> origin/wip/<name> -b <name>`.
2. Merge `main` into the branch, not the reverse:
   `git merge origin/main`. Resolve conflicts by keeping both sides'
   intent:
   - **Generated files:** never resolve by hand. These are the OpenAPI
     documents, the contracts (`packages/contracts/src/generated/*`,
     validators), the MCP catalog (`crates/market-mcp/fixtures/python-tools.json`,
     `crates/market-mcp/contracts/market-openapi.json`), the goldens under
     `crates/market-engine/fixtures/v1/`, and `pine-builtins.json`. Take
     either side, then regenerate:
     ```sh
     (cd joseph-market-engine && uv sync --all-extras \
        --reinstall-package joseph-indicators --reinstall-package joseph-pine)
     # add --reinstall-package joseph-backtest once the SDK branch is merged
     uv run --project joseph-market-engine python joseph-market-engine/scripts/export_openapi.py
     uv run --project joseph-market-engine --extra rust python tools/market_v1_goldens.py
     uv run --project joseph-market-engine --extra rust python tools/market_snapshot_goldens.py
     uv run --project joseph-market-engine python tools/market_search_goldens.py
     (cd joseph-market-engine && uv run python ../tools/mcp_tool_catalog.py)
     (cd joseph-terminal && corepack pnpm contracts:gen)
     (cd joseph-terminal/apps/web && node scripts/pine-builtins.mjs)
     ```
   - **MCP tool count:** update it in `crates/market-mcp/tests/stdio_e2e.rs`
     and `docs/migration/RUST_MCP.md` when routes change. It is 92 on
     `main` after the screener.
   - **Migrations:** apply the numbering rule in section 1.1.
3. Run `tools/verify-all.sh` on the merged branch. Rerun a failed
   Playwright spec or timing test on its own before treating it as real.
   If it fails only under load, make the test wait for the condition it
   needs rather than for a fixed time.
4. Fast-forward `main` to the branch (`git checkout main && git merge
   --ff-only <name>`), or make a merge commit if `main` moved.
5. Check the tree for credential fragments, then push:
   `git push origin main`.
6. Watch CI (`gh run list -L 6`). Fix any failure on `main` with a new
   commit; never force-push `main`.
7. Record the merge in `OPENTERN_RUST_BASELINE.md`: a dated
   "Verification" section with the gate counts.
8. Delete the merged `wip/` branch on GitHub and its local worktree.

Commit rules: imperative subject, a body that says why, author
`apoman123`. Commits written with Claude end with
`Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`. Large merges can
hang the repository's code-review-graph git hook; commit them with
`--no-verify` and rebuild the graph once afterwards
(`code-review-graph update`).

## 4. Merging the four waiting branches

Merge in this order. Each step lists what the branch contains, the
expected conflicts and the exact work left.

### 4.1 `wip/chart-settings` (first)

**Contains** (WP-A4, WP-A5, G-WP11, G-WP22, WP-A11):
- **Price scale:**
  - modes: auto, log, percent, indexed to 100 (a new `PriceScaleMode`
    value `indexed`), invert, price-to-bar ratio lock;
  - "scale price chart only", left or right placement, merging compared
    symbols;
  - labels: last price, previous close, high/low in view, bid/ask from
    the snapshot, indicator values, and a countdown to bar close;
  - a precision override. Every toggle persists.
- **Chart settings dialog:**
  - six tabs: Symbol, Status line, Scales and lines, Canvas, Trading,
    Events;
  - live preview, and Cancel restores the opening settings;
  - colours kept per theme;
  - "Apply to all charts", user defaults and factory reset.
- **Contract:** `ChartState.settings`, optional throughout, so no stored
  workspace needs migrating. Templates move to format v3; v1 and v2 still
  load.
- **Time zone:** a picker in the status-bar clock and in Chart settings
  (exchange, UTC, local or a city). Lakh/crore numbers for India markets.
- **Menus:** the chart menu (reset view, remove drawings, remove
  indicators, settings, new window), a legend fold with a row menu, and an
  Object tree side panel that embeds the drawing feature's `ObjectsPanel`.
- **Chart port API:** new `setAppearance`, `setCountdown` and
  `setPaneShares`; events `autoScaleChange` and `paneResize`;
  `CanvasLayer.extent`.
- **Workspace actions:** `patchChartSettings`, `setChartSettings`,
  `moveStudy` and `applyChartSettings`.

**Expected conflicts** with `main` (painter, editor, screener):
`shell/chart-pane.tsx`, `shell/chart-grid.tsx`, `shell/python-studies.tsx`,
`shell/chrome.tsx`, `shell/top-bar.tsx`, `composition/runtime.ts`,
`composition/features.ts`, `chart-core/src/adapters/lwc/lwc-chart-port.ts`,
`workspace.schema.json` plus the generated contracts,
`terminal-shell/src/workspace.ts` and `styles/shell.css`.

**Left to do.**
1. Merge `main`, resolve, and regenerate the contracts.
2. Run the Terminal gates and the full Playwright suite. The services do
   not read `ChartState`, so the Rust, Python and system gates are
   needed only if a resolution touched them.
3. Known gaps, which are follow-up packages, not merge blockers:
   - the A/L/% toggles exist only on the main scale;
   - the large-number style is not applied to the volume axis;
   - dragged pane heights are saved but untested.

### 4.2 `wip/sdk-strategies-shared-broker` (second)

**Contains** (the C-WP16 host side):
- **`joseph-backtest` additions:**
  - `Session`, a bar-by-bar loop;
  - `outcome`, which builds the Report contract `{report, fills, pending}`
    and the summary fields;
  - `script`, with the property resolution, old `entry`/`close` mapping,
    command bounds, and `verify`, which replays a script's orders over the
    host's bars and refuses fills that don't match.
  - Each fill now carries its commission.
- **`crates/backtest-py`:** the `joseph_backtest` PyO3 module, in the Market
  `rust` extra. The script runner image now builds from the repository root
  and ships it.
- **SDK order API:** the same API in both SDKs, Python `ctx.strategy.*` and
  Rust `ctx.strategy()`:
  - entry, order, exit brackets with profit, loss and trailing stops,
    close, close_all, cancel, cancel_all;
  - risk rules and the readers;
  - declared properties (`PROPERTIES`, `Declaration::property`), with
    per-run `strategy_properties` overrides.
- **Host checks** in both services that refuse forged fills, bad tapes,
  bad ids and Pine-only properties.
- **Contract change:** every strategy result has `ScriptResult.strategy`,
  which holds the Report. Pine keeps `pine.strategy` too, and Pine results
  gain the summary fields. `BacktestFill` gains an optional `commission`.
  The Terminal's `strategyReportOf` reads `strategy`, then
  `pine.strategy`.
- **Activations:** pending orders and positions of SDK strategies feed
  them as Pine's do.
- **Tests:**
  - `crates/script-runner/tests/strategy_parity.rs` (Pine, Python and Rust
    agree);
  - the report-contract test;
  - the system test `sdk_strategies_system`.
- `joseph-script-sdk` becomes 0.2.0; Wasm guests must be rebuilt.

**Expected conflicts** with `main` (the screener):
- docs: `docs/scripting/STRATEGIES.md`, `docs/USER_MANUAL.md`,
  `crates/backtest/README.md`;
- Python: `worker.py`, `accounting.py`, `service.py`, `catalog.py`;
- Rust: `crates/market-engine/src/scripts/{accounting,mod,models,wasm}.rs`,
  `crates/pine-host/src/result.rs`, `crates/system-tests/src/stack.rs`;
- Terminal: `report-model.ts`, `python-api.ts`;
- the generated files listed in section 3.

**Left to do.**
1. Merge `main`, resolve, and regenerate every generated file (section 3),
   with `--reinstall-package joseph-backtest` in the `uv sync`.
2. Rebuild the script runner image from the repository root (the branch
   updates `make script-runner`, CI and the compose launcher).
3. Make sure `wasm32-unknown-unknown` is installed on 1.94.1; the Rust
   system tests build the `guest-strategy-orders` Wasm module.
4. Run `tools/verify-all.sh`. Expect built-in strategy results to differ
   from the old simulator; `STRATEGIES.md` ("Changes from the original
   simulator") records why, and the goldens are regenerated, not edited.
5. Known limits, which are follow-ups:
   - SDK strategies refuse `calc_on_order_fills`, `calc_on_every_tick`,
     `use_bar_magnifier` and `currency`;
   - SDK intraday risk sessions start at UTC midnight;
   - declared properties are not stored with tenant script versions (that
     needs a Market migration);
   - the Python Market cannot load Wasm, so the Rust-strategy system test
     runs on the Rust Market only.

### 4.3 `wip/drawing-editing` (third)

**Contains** (WP-B1, B2, B3, B5, B6, B7, B14; WP-B8 was already done):
- **Selection:** Ctrl/Cmd+click and Ctrl+drag box selection; group move,
  colour, lock and delete, each as one undo entry. The magnet now inverts
  with Alt.
- **Settings dialog:** Style (Fib and pitchfork levels), Text, Position
  (TP/SL, sizing, stats), Coordinates and Visibility tabs. Raw JSON stays
  only under "Advanced" for reference tools.
- **Tools:** first-party versions of all 15 kinds only the reference
  package drew. Old documents open through hidden aliases, and the Rust
  migration table maps them to the new ids.
- **Coordinates:** shown in the chart time zone, with bar-open snapping
  and an inline price for the horizontal line and ray.
- **Contract:** `DrawingDocument` schema 2 with `intervals` (visibility on
  intervals), migrated in TS and in the Rust drawing-core. The Terminal
  writes schema 2, so older builds show such drawings as newer-schema
  placeholders.
- **Templates and modes:** the star for "use for new drawings", named
  templates with keep-text, export and import. Stay-in-drawing, lock-all
  and hide-all modes, and Remove-all.
- **New browser storage keys:** `joseph.drawingTemplates.v1` and
  `joseph.drawing.{hideAll,lockAll,stayInDrawing}`.

**Gates already passed:** Terminal typecheck, lint, arch:check, format:check,
and unit tests (176 files, 1,544 tests). The 5 new Playwright specs passed
on their own, and so did `cargo fmt` and
`node tools/drawing_reference_kinds.mjs --check`.

**Left to do.**
1. Run the full Playwright suite on the branch.
2. Run workspace clippy on 1.94.1 and stable.
3. Run `cargo test` for `joseph-drawing-core`, `joseph-terminal-app` and
   `joseph-terminal-keymap` (the round-trip and migration tests must
   pass).
4. Run gitleaks.
5. Merge `main` (after 4.1). In `features/drawing/drawing-menus.tsx`,
   drop this branch's own "Remove drawings" chart-menu item and keep its
   "Hide all drawings" and mode items beside the chart menu's "Remove
   drawings". Decide whether to keep the standalone Objects panel now
   that the Object tree embeds it.
6. Expected conflicts: `chart-pane.tsx`, `chart-core` `chart-port.ts` and
   `lwc-chart-port.ts` (an optional `altKey`), `runtime.ts`,
   `drawing-toolbar.tsx`, `drawing-style-bar.tsx`, `objects-panel.tsx`,
   `shell.css`, `keymap.ts`.
7. Run `tools/verify-all.sh`.

### 4.4 `wip/chart-alerts` (fourth)

**Contains** (WP-F14, WP-A15, WP-B15, WP-F18, C-WP23, WP-F7):
- **Creating alerts on the chart:** Alt+A at the pointer price, the
  top-bar Alert button, right-click "Add alert at …", and the "+" at the
  price scale.
- **Price-alert lines and scale tags:**
  - drag to move the alert, saved at once, with undo and redo;
  - click to edit; right-click to edit, pause or delete;
  - the line style is configurable.
- **Alerts from a study:** a bell in each legend row, for a plot crossing
  a value or another plot, an `alertcondition()`, or any `alert()` call.
- **Alert pop-up and sound:**
  - a pop-up card at the top right;
  - six tones ported from OpenTern, with repeat, volume and a per-alert
    tone, and mute in the status bar;
  - a Stop action on the service-worker notification;
  - an "In the app" section in the Notifications panel;
  - pop-out windows stay silent.
- **Chart trading:** × buttons on order tags (cancel) and on the
  position tag (close), live P&L in the position label, and fill toasts.
  Stop-limit was already in the ticket (WP-F4).
- **Server:** alert jobs gain optional `study` and `sound` in both Market
  services, identical behaviour, omitted from the stored JSON when unset,
  so there is no migration. The goldens, OpenAPI, contracts and MCP
  catalog were regenerated on the branch.
- **DEMO:** study alerts on the built-ins, and a "Fire (demo)" button in
  the Alert manager.
- **Event change:** `chart.contextMenu` now says which alert line or tag
  was right-clicked.

**Gates already passed:** Terminal typecheck, lint, arch, format, and unit
tests (1,484). The new spec `e2e/chart-alerts.spec.ts` passed 7 of 7. The
server part passed the Python and Rust tests, the rust/rust and
python/python system tests and gitleaks on its own branch.

**Left to do.**
1. Run the full Playwright suite on the branch.
2. Reword the two WIP commits (`23a8dff`, `59f252e`) into normal messages,
   for example with an interactive-free rebase onto their parent.
3. Merge `main` (after 4.1–4.3). Regenerate OpenAPI, contracts, MCP
   catalog and goldens (section 3). This branch adds no migration; if a
   change needs one, it is Market 7.
4. Put the alert-line style editor in the chart settings' `chart-settings`
   slot (the Trading tab), storing its values in `settings.trading`, which
   accepts extra keys. Add "Add alert at price…" to the chart menu through
   the `chart-context-menu` slot if the merge does not already show it.
5. When `chart.contextMenu` names an alert, the price-scale menu must open
   the alert's own menu instead of the scale menu.
6. Run `tools/verify-all.sh`.

## 5. Next work packages

Do these after section 4, in this order. Each row of the feature-gap
study lists the OpenTern features behind its package ID; read those rows,
and OpenTern's code at the pinned commit, before starting. Every package
follows section 3 and the agent brief: both Market services stay identical,
goldens are regenerated by tools, and tests run offline against fixtures.

### 5.1 Free intervals and range bars (WP-A3 with WP-D19), size L

**Scope.**
- Change `Timeframe` in the contracts from an enum to a count plus a unit
  (seconds, minutes, hours, days, weeks, months), keeping the current
  tokens (`1m`, `5m`, `1h`, `1d`, `1M` …) as valid spellings so stored
  data and URLs keep working.
- Resample any count from the stored base bars in both Market services
  (`crates/market-core` aggregation and the Python resampler), with
  identical bar boundaries, including session-aware daily and weekly bars
  on exchange calendars.
- The candle store keys, the alert and screener timeframe validation, the
  Pine `timeframe.*` built-ins and `request.security` timeframes accept
  any valid interval.
- Range bars (A-27) as a bar type built from ticks or the finest stored
  bars.
- Terminal: an interval picker with custom entries, favourites, and
  type-to-interval accepting any count. Update `terminal-shell`
  timeframes, the top bar and the keymap.

**Acceptance.**
- Golden cases for 7m, 2h, 3d and 2W bars match between the two services
  on SQLite and PostgreSQL.
- Old workspaces and alerts using enum tokens load unchanged.
- Pine `timeframe.period` and `timeframe.multiplier` report the custom
  interval.
- Playwright: pick a custom interval, and see the chart, an indicator and
  an alert on it.

### 5.2 Paper accounts (WP-F1), size L

**Scope.**
- Users manage paper accounts: create, rename, starting capital,
  currency, commission, slippage, default leverage, reset and delete,
  several per currency, with tenant limits.
- An Execution migration (Execution 2) in both dialects and the Rust
  registry.
- APIs in both Execution services (`joseph_execution` accounts, the paper
  adapter and the accounts router; `crates/execution-core` and
  `crates/execution-engine`), plus contracts.
- The Terminal accounts view and a new dialog.

**Acceptance.**
- Fills in a paper account apply its commission and slippage.
- Reset restores the starting capital and clears positions.
- Both Execution engines pass the same goldens.
- System tests cover create, trade, reset and delete on all four mixes.

### 5.3 Market data (WP-D3, WP-D4, WP-D5), size M each

**Scope.**
- **WP-D3:** make the Binance spot and OKX perpetual catalogues complete
  (tier 0 fixed only the search gap). Add funding rates and the next
  funding time in the market info and the chart legend, and Bybit funding.
- **WP-D4:** the Yahoo second batch (world and India indices,
  VIX/VXN/India VIX/MOVE/DXY, intraday Treasury yields), in the Rust and
  Python paths. Yahoo stays opt-in (`JOSEPH_YAHOO_ENABLED`, off by
  default, personal use only, decision 2026-12-05).
- **WP-D5:** Yahoo stocks through the Python Market, the India group in
  the picker, the forming-bar fold and a 10-second pace.

**Acceptance.**
- Offline fixtures for every new listing and feed.
- No live calls in tests.
- No Binance calls from the old machine's IP, which was banned once. On a
  new network, still pace requests.

### 5.4 Settings page and platform safety (G-WP12, WP-H11, WP-H4, WP-H2)

- **G-WP12 (L):** a unified Settings page with these sections:
  - General: language, folders and scripts, theme, font, logos, large
    numbers, cache, startup;
  - Chart, which hosts the chart settings from 4.1;
  - Drawings, which hosts the drawing defaults from 4.3;
  - Data providers, for key entry (WP-D16);
  - Keyboard;
  - Notifications, which hosts the sound settings from 4.4;
  - Export and import;
  - About: version, updates, What's new, notes, source.
- **WP-H11 (M):**
  - `deny.toml` with cargo-deny for licences, advisories, yanked crates
    and targets, run in `security.yml`;
  - `cargo audit` with a reasoned ignore list;
  - a Rust notices generator, and licences in packages;
  - a `--licenses` flag and a `/notices` page.
  - This is part of the MIT release condition in the migration proposal.
- **WP-H4 (M):** the desktop update UX: a real startup check (tier 0
  wired the setting), an in-window "Update available" button, progress
  and steps, plain errors with "Try again", and What's new. Never
  generate or upload a real update key.
- **WP-H2 (L):** full setup export and import: an item picker; scripts,
  templates, alerts, watchlists, screener setups and paper accounts in
  the bundle; merge or replace; inspection before import; a backup
  before import. Needs per-tenant export and import APIs in both Market
  services and the Execution services.

### 5.5 Agent panel (G-WP1, G-WP2, G-WP3, G-WP7), size L each

Build desktop first, as the study recommends, unless the maintainer
chooses a web variant (section 6).
- **G-WP1:** long-lived Claude Code sessions (`stream-json`,
  `--permission-prompt-tool stdio`, in-process MCP) and Codex
  `app-server` sessions in `crates/terminal-desktop`. They stream events
  to the UI and support stop, queue and resume. Keep the opt-in dialog.
  Tier 0 already fixed the environment the bridge passes.
- **G-WP2:** the agent panel in the right dock:
  - a picker, chats per agent, and a chat list with search, rename and
    delete, persisted per user;
  - a composer, and markdown, code and tables in replies;
  - links into the editor, an attention dot, a virtualised list, and
    stream throttling.
- **G-WP3:** permissions: Ask first or Auto per chat, approval cards with
  a diff view, allow-for-this-chat, and expiry, mapped to the MCP
  confirmation semantics in `crates/market-mcp/src/confirm.rs`.
- **G-WP7:** the Terminal's capabilities as an MCP server for the in-app
  agent. It covers open symbol, timeframe, indicators and scripts, chart
  view, drawings, replay, and `get_chart` with study values. Reuse
  `applyTerminalAction` and the Market and Execution tools.

### 5.6 Pine remainder

| Item | Notes |
| --- | --- |
| Debugger (C-WP12, L) | Per-bar variable traces from the engine, a Debug tab in the editor, crosshair sync |
| Live-bar strategy semantics (C-WP17, M) | `calc_on_every_tick` and `calc_on_order_fills` for Pine and the SDKs; respect ADR-0003 (signals only on final bars) for activations; also `use_bar_magnifier` for SDK strategies |
| `request.financial`, `economic`, `dividends`, `splits`, `earnings`, `quandl`, `seed`, `footprint` | Need a data source; until then they return `na` and the docs say so. Corporate events (WP-D9, WP-E13) can feed dividends, splits and earnings |
| Currency conversion | Needs a rate source; same-currency only today |
| `timeframe.isticks`, `bid`, `ask` | No tick charts or quote stream in Joseph yet |
| `request.security` invalid symbol handling | `ignore_invalid_symbol` and `ignore_invalid_timeframe` are accepted, but an unknown symbol just stays `na` |
| Logs before a runtime error in batched runs | Needs a contract change in both services so a failed batch entry carries its console |
| `explicit_plot_zorder`, tooltips in a study's own pane | Painter follow-ups |
| Pine in DEMO | A WebAssembly build of the engine so the browser-only DEMO can compile and run Pine; today DEMO's editor check is signature-only |
| Pine type checker | 74 of the manual's 881 examples still fail, each with a known reason listed in `crates/pine/README.md` |

### 5.7 Tier 2, then tier 3

Follow the tier 2 and tier 3 tables of the feature-gap study in order:
- chart types and transformed bars (WP-A1, WP-A2, which need a
  `ChartType` contract change);
- compare and formula symbols (WP-A9, WP-D19), named layouts (WP-A7),
  multi-chart (WP-A8), and the rest of the legend and menus;
- sessions, time zones, extended hours and corporate events (WP-A10,
  WP-D6, WP-D9, WP-E13);
- exchange calendars and the calendar widget (WP-D7, WP-D8, WP-E12);
- drawing extras not done in 4.3, and indicator extras (C-WP2, C-WP4,
  C-WP5, C-WP6, C-WP7);
- Strategy Lab (C-WP21: optimizer, walk-forward, Monte Carlo, portfolio),
  which builds on C-WP18;
- market analysis screens, providers, i18n, then tier 3 polish.

Packages that need provider keys are built against fixtures: OANDA
(WP-D12), Upstox (WP-D13, WP-D8) and IBKR market data (WP-D14). F&O
(WP-D20) stays deferred.

## 6. Decisions waiting on the maintainer

| Decision | Options | Effect while undecided |
| --- | --- | --- |
| `orjson` 3.13.0 advisories (PYSEC-2026-4403, 4404, 4405 and 4406). `ccxt` requires it, Joseph doesn't use it directly, and there is no fixed release | (a) ignore the four IDs in the pip-audit step with a dated comment and remove the ignore when a fix ships; (b) leave the audit failing and upgrade when a fix ships | The Python vulnerability audit in `security.yml` and in `ci-cd.yml` "Dependency licenses and vulnerabilities" stays red |
| Provider keys for OANDA, Upstox and IBKR market data | supply keys, or keep fixtures only | Those feeds are built and tested against fixtures |
| Agent panel | desktop only, or also a hosted-web variant (needs a relay) | Build desktop first |
| F&O feeds | — | Deferred (decision 2026-11-23) |

## 7. Rules that stay in force

- **Public repository.** No secrets anywhere, and check for credential
  fragments before every push. Don't publish the maintainer's email.
- **Separation.** Platform code, tests and docs carry no trading-strategy
  or private indicator content; fixtures are generic built-in-style
  studies. Built-in scripts subclass the `joseph_script` base classes.
- **Two services, one behaviour.** A Python fix gets the same fix in the
  Rust port, and the reverse. Goldens and fixtures come from the tools,
  never from hand edits.
- **Databases.** PostgreSQL is primary and SQLite is for tests and
  development. Redis is optional, off unless `JOSEPH_REDIS_URL` is set.
- **CI and GitHub.**
  - Never add images to the GHCR publishing matrix.
  - Never create or modify repository secrets or variables.
  - Never generate or upload a real update key.
  - Don't dismiss Dependabot alerts without asking.
- **Processes.** Never kill processes by pattern (`pkill -f`, `killall`).
- **OpenTern.** Read only, never built or run. Ported files carry the
  provenance header (OpenTern's MIT copyright line, the port's copyright
  line and the SPDX identifier); MPL-2.0 files stay MPL-2.0; `NOTICE` and
  `licenses/MIT-opentern.txt` hold the notice.
- **Pushing.** Agents never push; the coordinator merges and pushes.
  `main` is never force-pushed.

## 8. Known gaps and follow-ups

These came out of the merged work and are not yet assigned to a package:

- **Filter columns:** the screener's Filter columns don't fetch missing
  open interest or funding from the venue (Python scans do), so a filter
  needing them can differ between a screen and a scan.
- **Strategy Properties:** "Using standard OHLC" is always on. The
  backtest date range has no warm-up before it. Strategies with different
  properties run in separate batches.
- **Python Market engine image size:** the Pine module adds about 7 MB;
  measure the total image delta when convenient.
- **Baseline:** `OPENTERN_RUST_BASELINE.md` has no entries yet for the
  2026-12-11 merges (Pine wave 2, Pine in both services, live alerts,
  workspaces, watchlists, painter, editor, Strategy UI, screener). Add
  them, with the gate counts above, when the next verification runs.
