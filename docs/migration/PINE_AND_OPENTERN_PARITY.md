# Pine Script engine and OpenTern parity

On 2026-12-07 the maintainer reversed the proposal's decision to remove Pine
Script. Joseph gets a native Rust Pine Script v5/v6 engine, and every feature
that OpenTern has and Joseph lacks is implemented. This page records the
decision, the study behind it and the delivery plan. Delivered evidence goes
to [the migration baseline](OPENTERN_RUST_BASELINE.md).

## Decisions

- **Engine:** a native Rust engine in its own crate, ported from OpenTern's
  `crates/pine` (MIT, commit `3b1e4d7`) together with the parts of its
  `series`, `engine` and `core` crates it needs. Joseph's own calendars,
  instruments and indicator math replace OpenTern's where they exist.
- **Coverage:** every built-in in TradingView's
  [v6 reference](https://www.tradingview.com/pine-script-reference/v6/) and
  every language feature in the
  [Pine Script docs](https://www.tradingview.com/pine-script-docs/welcome/),
  not only what OpenTern covers. OpenTern's known deviations are fixed, not
  ported. They include the missing type and qualifier checker, enums
  compared as strings, libraries resolved by title only, `varip` collections
  reset on each tick, `barstate.isnew` always true, line-only diagnostics, and
  a memory leak on every compile.
- **One engine, both services:** the Rust Market service calls the crate
  directly. The Python Market service calls the same crate through a PyO3
  binding, as `crates/indicators-py` does. There is no second implementation.
- **Use cases:**
  - Indicators on the chart.
  - Strategies with TradingView's broker emulation and Strategy Report.
  - Alerts from `alert()` and `alertcondition()`.
  - The screener.
  - Libraries.
  - `request.*` data.
  - Drawings and tables.
  - Inputs.
  - The editor with diagnostics.
  - Logs and the debugger.
  - Realtime and replay.
  - Activations through Execution.
  - Agent and MCP tools.
- **Licensing:** ported files carry OpenTern's MIT copyright and their
  provenance. `libs.rs` and the bundled TradingView libraries stay MPL-2.0
  file by file, and their crate declares `MIT AND MPL-2.0`.
- **Separation:** Pine fixtures, examples and docs stay generic. Private
  strategy scripts are never part of the platform.

## Study

Read-only studies of OpenTern at `3b1e4d7` and of Joseph at `61a2c31`:

| Study | Contents |
| --- | --- |
| [Language core](opentern-study/01-language-core.md) | OpenTern's lexer, parser, compiler and interpreter; the execution model; each language feature against the Pine docs; tests and porting notes. |
| [Built-ins](opentern-study/02-builtins-coverage.md) | Every v6 reference item (475 functions, 213 methods, 163 variables, 243 constants, 20 types and the keywords, operators and annotations) against OpenTern: implemented, partial or missing. This is the engine's acceptance checklist. |
| [Dependencies and host](opentern-study/03-dependencies-and-host.md) | The `series`, `engine` and `core` subsets the engine needs; how OpenTern's app hosts each use case; the full output model. |
| [Joseph integration](opentern-study/04-joseph-integration.md) | Where each Pine use case plugs into Joseph, what exists and what is needed. |
| [Feature gaps](opentern-study/05-feature-gaps.md) | 965 OpenTern features, across the whole repository, against Joseph: 233 HAVE, 260 PARTIAL, 465 MISSING, 7 N/A, grouped into 154 work packages. |

## Delivery waves

Packages keep the IDs of the feature-gap study.

| Wave | Packages |
| --- | --- |
| 1 | **Pine core:** the engine crate (language, execution model, non-strategy built-ins) with Joseph's own conformance fixtures. **Backtest:** a shared Rust broker emulator and Strategy Report metric engine (C-WP16, C-WP18 engine side) with OpenTern's TradingView order-fill oracles. **Tier 0:** the 14 defects the study found. **WP-H1:** versioned database migrations. **C-WP8, C-WP10:** the code editor and structured diagnostics. **C-WP1:** the 102 Rust built-in indicators by default. |
| 2 | **Pine strategies:** on the shared broker. **Pine type checking:** the type and qualifier checker. **Pine built-ins:** the missing ones. **Pine in both services:** a `language` field, a compile API, the PyO3 binding and the Python image built from the repository root. **Output contracts and painter:** the Terminal painter for every Pine output. **Libraries:** with versions. **`request.*`:** data. **Alerts:** live evaluation with frequencies (WP-F12). **Strategy UI:** the Strategy Report and Properties (C-WP18, C-WP20). **Screener:** C-WP22. |
| 3 | **The rest of tier 1:** workspaces and keymap, chart core, drawing editing, symbol search and watchlists, market data, alerts on the chart, paper accounts, the agent panel, settings, platform safety. |
| 4 | **Tier 2:** chart types, Strategy Lab, market analysis screens, providers, calendars, i18n and the rest. |
| 5 | **Tier 3:** completeness and polish. |

Packages that need a provider key the maintainer has not supplied (OANDA,
Upstox, IBKR market data) are built against fixtures and listed as waiting
for credentials. F&O feeds stay deferred (decision 2026-11-23).

## Status

Work paused on 2026-12-11 so development could continue on another
computer. The continuation plan written for that pause has been carried
out and removed from the repository; its last revision stays in the git
history. The four branches it listed were merged into `main` on
2026-12-12, each re-verified before the next began
([the migration baseline](OPENTERN_RUST_BASELINE.md#verification-on-2026-12-12)).
Since then the strategy backtest redesign has been delivered in full:
Phases 1–5 of [the backtest plan](STRATEGY_BACKTEST_PLAN.md), verified on
2026-12-14 in its Appendix B, with the decisions recorded in
[ADR 0012](../adr/0012-strategy-backtests-from-strategy-scripts.md). The
plan's later work packages — free intervals and range bars, paper
accounts, the remaining market-data batches, the unified settings page,
the agent panel, the Pine remainder and tiers 2–3 — have no delivery
entries in the baseline yet, except the agent panel: the 2026-12-22
second wave delivered the in-app agent chat stack (status and
conversation panels, three CLIs, Hermes ACP approvals — see
[FEATURE_STATUS](../FEATURE_STATUS.md)), though not the OpenTern-parity
tool set the plan envisioned.
