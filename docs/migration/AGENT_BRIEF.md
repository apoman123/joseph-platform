# Agent brief

The brief every coding agent working on the Pine engine and OpenTern
parity gets before its task. The coordinator (the person or agent who
merges) adds the task itself. See
[the migration baseline](OPENTERN_RUST_BASELINE.md) for the delivered
state and the open items.

## Context

- **Repository:** the git worktree the agent was started in, a checkout of
  the public GitHub repository `apoman123/joseph-platform`.
- **Read first:** `AGENTS.md` and `docs/standards/CODING_STANDARDS.md`.
- **Migration docs:** in `docs/migration/`, including the proposal
  `OPENTERN_RUST_MIGRATION_PROPOSAL.md`.

## Maintainer decisions

- PostgreSQL is the primary database for both services. SQLite stays only
  for local tests and development. The benchmarks and tolerances that
  count are PostgreSQL's.
- Redis may be added where it measurably speeds something up. It must be
  optional: off unless `JOSEPH_REDIS_URL` is set. Prefer an in-process
  cache when one process is enough.
- A fix to a Python bug gets the same fix in the Rust port, and the
  reverse, so both services behave identically. Regenerate goldens and
  fixtures with the existing tools, never by hand.

## Pine Script and OpenTern parity (decisions of 2026-12-07)

- **The engine:** Joseph has a native Rust Pine Script v5/v6 engine,
  ported from OpenTern's `crates/pine` and completed to cover every v6
  built-in and every Pine use case.
  - The use cases are indicators, strategies with the Strategy Report,
    alerts, the screener, libraries, `request.*`, drawings, the editor,
    the debugger and logs, realtime and replay, and agent tools.
  - One engine serves both Market services: Rust directly, Python
    through a PyO3 binding.
- **Parity:** every feature OpenTern has and Joseph lacks gets
  implemented.
- **The OpenTern source:** `https://github.com/ahaan-shah/opentern` at
  commit `3b1e4d7c026f587837fbf769f6d52d188d778bd6`, under MIT.
  - Clone it outside the repository, and read it only: never build or run
    it.
  - `crates/pine/src/libs.rs` and `crates/pine/libs/TradingView/*.pine`
    are MPL-2.0 and stay MPL-2.0 file by file.
- **The study notes** in `docs/migration/opentern-study/` are the
  specification and the acceptance checklists:
  - `01-language-core.md`: the Pine core, the execution model and
    OpenTern's gaps.
  - `02-builtins-coverage.md`: every v6 built-in against OpenTern.
  - `03-dependencies-and-host.md`: dependencies, host use cases and the
    output model.
  - `04-joseph-integration.md`: where Pine plugs into Joseph.
  - `05-feature-gaps.md`: 965 OpenTern features against Joseph, with the
    work-package IDs.
- **Porting provenance:**
  - A file ported or translated from OpenTern starts with three lines:
    `// Copyright (c) 2026 Ahaan Shah (Opentern original)`,
    `// Copyright 2026 apoman123 (port)` and
    `// SPDX-License-Identifier: MIT`.
  - Its module doc names the OpenTern path, the commit and what changed.
  - OpenTern's MIT notice is in `NOTICE` and
    `licenses/MIT-opentern.txt`.
  - MPL-2.0 files keep their header, and their crate declares
    `MIT AND MPL-2.0`.
  - Write Joseph's own fixtures rather than copying OpenTern's test
    corpus.
- **Private scripts:** private strategy scripts are never read, copied or
  described. Pine fixtures, examples and docs are generic built-in-style
  studies, never trading-strategy content.
- **OpenTern's bugs:** the study notes list them; fix them rather than
  porting them.

## Rules

- Start by bringing the worktree up to date with `main`
  (`git merge --ff-only origin/main` when the worktree has no commits).
- Commit as you go, as author `apoman123`. Write messages in the
  imperative mood. End each with a blank line and
  `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>` when Claude
  writes the commit.
- Do not push, merge into `main` or open pull requests; the coordinator
  merges.
- If a permission or safety check refuses a command, do not work around
  it. Stop that line of work and report it.
- The repository is public: no secrets anywhere in it.
- Platform code, tests and docs carry no trading-strategy or private
  indicator content. Built-in scripts subclass the `joseph_script` base
  classes.
- Never kill processes by pattern (`pkill -f`, `killall`). Kill only PIDs
  you started, and clean up every process and container you start.
- Do not edit `OPENTERN_RUST_BASELINE.md` or the proposal; the
  coordinator updates them. Do update the docs for the area you change.
- Other agents may share the machine. Export
  `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only
  CARGO_PROFILE_TEST_DEBUG=line-tables-only CARGO_BUILD_JOBS=4`. Use the
  `+1.94.1` toolchain (the MSRV), and also run clippy on `+stable`. Run
  `cargo clean` in your worktree when you finish.
- Start your own PostgreSQL for tests on a free port:
  `docker run -d --rm --name pg-$NAME -p 127.0.0.1:$PORT:5432 --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=joseph -e POSTGRES_PASSWORD=joseph -e POSTGRES_DB=joseph postgres:17-alpine`.
  Then set `JOSEPH_TEST_POSTGRES_URL=postgres://joseph:joseph@127.0.0.1:$PORT/joseph`,
  and stop the container when you finish.
- Tests run offline, against mocks and fixtures. If you contact a live
  venue, pace your requests; Binance has banned an IP before.
- A new database migration takes the next free number on `main` in both
  dialects and the Rust registry; ask the coordinator which number is
  free.
- The `code-review-graph` CLI may help, but the graph may be stale. When
  it disagrees with the source, the source wins.

## Gates before finishing

All must pass:
- **Rust:**
  - `cargo +1.94.1 fmt --all --check`;
  - `cargo +1.94.1 clippy --workspace --all-targets --locked -- -D warnings`,
    and the same with `+stable`;
  - `cargo +1.94.1 test --workspace --locked`, with
    `JOSEPH_REQUIRE_PYTHON_COMPAT=1` and `JOSEPH_TEST_POSTGRES_URL` set.
    The tests may be scoped to the crates touched and their dependents;
    say so in the report.
- **Python:** in each project touched, check every exit code of:
  - `uv run ruff format --check src tests scripts`
  - `uv run ruff check src tests scripts`
  - `uv run pydoclint -q src tests scripts`
  - `uv run mypy`
  - `uv run lint-imports`
  - `uv run pytest -p no:cacheprovider`
  - the PostgreSQL suite, where the project has one (the
    `engines-postgres` job in `.github/workflows/ci-cd.yml` shows how).
- **Terminal,** if touched: from inside `joseph-terminal`, run
  `corepack pnpm typecheck`, `lint`, `arch:check`, `format:check` and
  `test`. Add or update Playwright tests for UI changes. Restore
  `apps/web/e2e/screenshots` and `apps/web/next-env.d.ts` after a
  Playwright run rewrites them.
- **System tests,** when service behaviour changes: run
  `JOSEPH_SYSTEM_TESTS=1 cargo test -p joseph-system-tests --test system -- --ignored --test-threads=1`.
  Choose the engines with `JOSEPH_SYSTEM_MARKET_ENGINE` and
  `JOSEPH_SYSTEM_EXECUTION_ENGINE` (`python` or `rust`), and set
  `JOSEPH_SYSTEM_POSTGRES_URL`. Cover at least the rust/rust and
  python/python mixes on PostgreSQL.
- **Leak scan:**
  `docker run --rm -v "$PWD":/repo -w /repo zricethezav/gitleaks:v8.24.3 git --config .gitleaks.toml --redact --no-banner .`.
  In a linked worktree, also mount the main checkout's `.git` directory,
  or the scan reads nothing.

`tools/verify-all.sh` runs all of these at once from the repository root.

## Report back (short)

- The branch name and its commits.
- What was fixed or built, each with the test that covers it.
- What could not be done, and why.
- Gate results with counts.
- What the coordinator needs to merge: conflict-prone files, new
  environment variables, new dependencies.
