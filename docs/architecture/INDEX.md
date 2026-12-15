# Architecture index

How Joseph fits together, for contributors: the three deployables and the Rust workspace behind them, where each concern lives, the dependency rules CI enforces and how a candle becomes an order.

```text
Browser: joseph-terminal (Next.js)                    Server side: Python services
┌──────────────────────────────────────────┐         ┌────────────────────────────────────────────┐
│ apps/web  composition root + React views │  HTTP   │ joseph-market-engine  :8000                │
│ features/* (drawing, watchlist, screener,│  + WS   │   market_data → scripts (filters, alerts)  │
│ strategy, trading, alerts, market-info,  │ ──────▶ │   market_data → scripts (Python roles)     │
│ data-health, portfolio, shell)           │         │   activations  → signals → alerts ──┐      │
│ packages/                                │         │   backtests = script runs           │      │
│   contracts       schemas, types, clients│         └─────────────────────────────────────┼──────┘
│   feature-registry manifests, lifecycle  │         ┌─────────────────────────────────────▼──────┐
│   chart-core      ChartPort + LWC adapter│  HTTP   │ joseph-execution-engine  :8100  (secrets)  │
│   drawing-core/-tools, script painter    │  + WS   │   intent → risk gateway → OMS → adapters   │
│   terminal-shell, chart-trading,         │ ──────▶ │   accounts/vault, reconciliation, audit    │
│   mock-provider (DEMO)                   │         │   adapters: paper, shadow, venues, brokers │
└──────────────────────────────────────────┘         └────────────────────────────────────────────┘
```

LWC is the Lightweight Charts library. Features reach the rest of the app only through `FeatureContext`. The browser holds only a session token; venue credentials never leave the execution engine.

## Where things live

| Concern | Location |
|---|---|
| Contracts (JSON Schema 2020-12) and shared examples | `joseph-terminal/packages/contracts/{schemas,fixtures}/` |
| Market data, Python scripts (indicators, strategies, filters, alerts) and strategy activations, signals, alerts | `joseph-market-engine/src/joseph/` ([modules](../../joseph-market-engine/README.md#modules-srcjoseph)) |
| Built-in indicator, strategy, filter and alert scripts, script catalog | `joseph-market-engine/src/joseph/scripts/` (`service.py` facade over the run/batch/authoring role modules, `builtin/`, `catalog.py`, `activations.py`; ADR 0010, ADR 0011) |
| Strategy backtests: script runs on the shared broker emulator, the Strategy Report and the run history | `crates/backtest/` (emulator and report), market-engine script runs and `/v1/backtests` history, the terminal Strategy panel ([ADR 0012](../adr/0012-strategy-backtests-from-strategy-scripts.md)) |
| Script plugin packages (optional) | Installed beside the market engine, never in this repository; entry-point group `joseph.scripts` ([operations](../OPERATIONS.md#script-plugins)) |
| Risk gateway, OMS, vault, audit, venue and broker adapters | `joseph-execution-engine/src/joseph_execution/` |
| Cross-service system tests | `system-tests/` |
| Rust Market and Rust Execution service replacements, the Wasm script runner and its parity suite, the Pine engine, the Python extension wheels and the terminal crates | `crates/` — the Rust workspace (28 members; [operations](../OPERATIONS.md#rust-services), `make compose-up-rust`, `deploy/docker-compose.rust-*.yml`; [ADR 0012](../adr/0012-strategy-backtests-from-strategy-scripts.md)) |
| Composition roots | `*/bootstrap.py`, `joseph-terminal/apps/web/src/composition/` |

## Decision records

The [ADRs](../adr/) record each decision and its reasons. `joseph-terminal/docs/adr/` holds identical copies of 0001–0003, 0007 and 0008 so the terminal can stand alone; change both copies together. "Private" in ADRs 0001–0002 means server side, not repository visibility.

## Dependency rules (enforced in CI)

- **Python** (`.importlinter`, `tests/architecture`): `domain` imports only the standard library; context domains import no framework or infrastructure; built-in scripts import only the `joseph_script` SDK and the standard library (contract `builtin-scripts-pure`); market data never imports downstream contexts; only `bootstrap.py` imports the API layer. Execution venue adapters cannot import the OMS or risk modules, so no adapter can bypass the gateway.
- **TypeScript** (`.dependency-cruiser.cjs`): only `chart-core/src/adapters/lwc` imports `lightweight-charts`; packages never import `apps/*` or React; drawing tools never import each other; browser code never imports Node built-ins or private engine paths; no cycles.

## From candle to order

1. A closed candle reaches each active strategy activation, which re-runs its Python `Strategy` on closed bars (declared higher-timeframe series only after they close).
2. An order the strategy queued on the newest closed bar becomes a `Signal` (`ENTRY_CONFIRMED` or `POSITION_EXITED`), deduplicated per activation, source hash, instrument, bar and kind; a per-instrument checkpoint keeps history from replaying ([ADR 0010](../adr/0010-python-strategy-scripts.md)). Alert jobs record `CUSTOM_ALERT` signals named after the matched condition. A signal carries only what the scripts produce: script and version, source hash, instrument, timeframe, direction, mode, bar times, data source, message, condition name, and for entries the planned entry, stop, target and reward/risk. Rows stored by the removed declarative strategies are migrated when the engine starts.
3. The alert outbox delivers it (UI, Telegram, LINE, e-mail, webhook); entries of PAPER and SHADOW activations are posted to `/internal/v1/signals`, where deployments bound to the activation's `strategy_version_id` pick them up.
4. Deployment sizing creates an `OrderIntent` → risk gateway → OMS → paper or shadow adapter, or a live adapter for a verified account (fail-closed without credentials or with the gate off).
