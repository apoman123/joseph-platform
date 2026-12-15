# Agent instructions

Instructions for coding agents working in this repository. `CLAUDE.md`
imports this file, so it is the single source of truth for every agent.

## Repository map

| Path | Contents |
| --- | --- |
| `joseph-market-engine/` | Python Market service: market data, scripts, MCP, alerts, signals. |
| `joseph-execution-engine/` | Python Execution service: risk gateway, OMS, broker adapters, vault. |
| `joseph-terminal/` | Next.js Terminal (pnpm workspace) and its packages. |
| `joseph-candles/` | Standalone NumPy client of the candles API. |
| `crates/` | Cargo workspace (28 members): the Rust Market and Execution service replacements, the Pine engine, the Wasm script runner and SDK, the backtest emulator, the Python extension wheels and the terminal crates. |
| `system-tests/` | Cross-service Python system tests. |
| `deploy/` | Docker Compose files for the services (Python and the Rust replacements) and opt-in overlays. |
| `tools/` | Repository scripts that are not part of a service build. |
| `docs/` | User, operator and design docs. `docs/migration/` tracks the Rust migration. |
| `licenses/` | License texts for vendored and third-party code. |

The Rust migration follows
[the migration proposal](docs/migration/OPENTERN_RUST_MIGRATION_PROPOSAL.md).
Record delivered evidence in
[the migration baseline](docs/migration/OPENTERN_RUST_BASELINE.md).

## Coding standards

Follow [the coding standards](docs/standards/CODING_STANDARDS.md): the Google
style guides for Python, TypeScript, JavaScript and HTML/CSS, and the Rust
section for crates. Agent artifacts (skills, `CLAUDE.md`, MCP configuration,
hooks) follow the Anthropic conventions for Claude Code.

Keep platform and strategy separate. Platform code, tests and docs carry no
private strategy or indicator-library content. Built-in indicators, strategies,
alerts and filters subclass the `joseph_script` base classes.

## Code Review Graph

Use Code Review Graph for repository exploration and dependency analysis.
Start with its MCP tools when the local graph is current, then verify the
results in the source. When the MCP server is unavailable, use the
`code-review-graph` CLI (`detect-changes`, `query`, `impact`, `search`). If the
graph is missing or stale, run `code-review-graph update` or inspect the
source directly.

| Task | Tool |
| --- | --- |
| Review a change | `detect_changes_tool`, then `get_review_context_tool` |
| Blast radius | `get_impact_radius_tool`, `get_affected_flows_tool` |
| Callers, callees, imports, tests | `query_graph_tool` with `callers_of`, `callees_of`, `imports_of`, `tests_for` |
| Find a symbol | `semantic_search_nodes_tool(include_source=True, expand_neighbors=True)` |
| Architecture | `get_architecture_overview_tool`, `list_communities_tool` |

- Read the implementation and its tests before changing behavior. The graph
  narrows scope; it does not replace the source.
- Verify the exact source when you touch database logic, migrations, retries,
  fallbacks, recovery or compatibility code.
- When the graph and the source disagree, the source wins. An empty result can
  mean "not indexed" rather than "does not exist".
