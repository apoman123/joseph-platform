# Adding a database migration

The Market and Execution databases each have an ordered list of versioned
migrations. The Python and the Rust service of a database apply the same SQL
files and keep the same ledger (`joseph_schema_migrations`), so either runtime
can open a database the other migrated, and an older release refuses a newer
database. Operators find the startup behavior, the error messages and the
rollback procedure in [OPERATIONS](OPERATIONS.md#database-migrations); this
page is for developers who change a schema.

## Where things live

| What | Market | Execution |
|---|---|---|
| SQL files, one directory per dialect | `joseph-market-engine/src/joseph/platform/migrations/{sqlite,postgresql}/` | `joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/{sqlite,postgresql}/` |
| Python catalog (reads the files as package data) | `joseph.platform.db.migrations()` | `joseph_execution.adapters.persistence.sql.migrations()` |
| Rust catalog (embeds the files with `include_str!`) | `crates/market-store/src/migrations.rs` | `crates/execution-engine/src/storage/migrations.rs` |
| Table definitions the code queries | the adapters' `sa.Table`s and the `joseph-market-store` SQL | `adapters/persistence/schema.py` and `crates/execution-engine/src/storage/repos.rs` |

The runner is `crates/schema-migrations` in Rust and
`schema_migrations.py` in Python. The Python module exists twice,
byte-identical, in `joseph/platform/` and
`joseph_execution/adapters/persistence/`; after changing it, copy the Market
file over the Execution one (a Rust test compares them and the shared
constants and messages).

Version 1, `0001_baseline.sql`, is the schema the services created before
versioning. It must keep `IF NOT EXISTS` on every statement and one column
per line in each `CREATE TABLE`: an unversioned database is adopted by
comparing its tables' columns with those lines. Later migrations have no
such rules.

## Steps

1. **Pick the next number** and a snake-case name, and write both files with
   the same name, for example `migrations/sqlite/0002_order_tags.sql` and
   `migrations/postgresql/0002_order_tags.sql`. Start each with
   `-- SPDX-License-Identifier: MIT` and a comment saying what it does.
   Both dialects need the file even when the SQL is the same.
2. **Write the SQL** under these rules:
   - A statement ends at a `;` that ends a line. A semicolon inside a line
     does not end it, so write trigger and function bodies with their inner
     semicolons mid-line (see the Execution baseline's audit triggers).
     Lines starting with `--` are comments.
   - Do not write `BEGIN` or `COMMIT`: the runner runs each file in one
     transaction under the migration lock. Avoid statements that cannot run
     in a transaction (`CREATE INDEX CONCURRENTLY`, `VACUUM`).
   - Avoid `%` (the PostgreSQL drivers may read it as a parameter marker).
   - Add columns as nullable or with a `DEFAULT`, so existing rows stay
     valid. SQLite's `ALTER TABLE` adds, renames and drops columns; for
     anything else rebuild the table (create the new one, copy, drop, rename)
     in the same file.
   - Move data in SQL in the same file when the shape of rows changes. The
     services must never need a data fix-up at startup.
3. **Register it in Rust**: add one `Migration` entry to `MIGRATIONS` in the
   database's `migrations.rs`. Python finds the files by itself. The Rust
   test `lists_every_migration_file` fails when the entry and the files
   differ.
4. **Change both runtimes' code in the same change**: the Python `sa.Table`
   definitions and queries, and the Rust SQL. The Python tests
   `test_market_catalog_matches_the_adapters` and
   `test_catalog_creates_the_repository_tables` fail when the `sa.Table`
   columns differ from the migrated database. Regenerate any fixture whose
   rows change with the tools that made it (for example
   `tools/market_store_compat.py dump`), never by hand.
5. **Never edit a migration once it is merged.** Databases record each
   file's checksum and refuse a changed one. Fix a mistake with a new
   migration.
6. **List new migrations in the release notes** and in the
   [migration history](#migration-history), so operators back up before
   they upgrade.

## Migration history

Operators back up before an upgrade that adds a row here
([OPERATIONS](OPERATIONS.md#database-migrations)).

| Database | Version | File | What it does |
|---|---|---|---|
| Market | 1 | `0001_baseline.sql` | The schema the services created before versioning. |
| Market | 2 | `0002_alert_job_frequencies.sql` | Adds the frequency, expiry, price-alert, message and state fields to every stored alert job. |
| Market | 3 | `0003_terminal_workspaces.sql` | Adds `terminal_workspace_sets`: one Terminal workspace set per `(tenant_id, user_id)` as JSON text, with its save count (`revision`) and last save time (`/v1/terminal/workspaces`). |
| Market | 4 | `0004_script_language.sql` | Adds the `language` column (`python` or `pine`) to `python_script_versions`. |
| Market | 5 | `0005_watchlists.sql` | Adds `watchlists`: the named watchlists of each `(tenant_id, user_id)` as contract JSON with a `revision` (`/v1/watchlists`, [Watchlists](WATCHLISTS_AND_SEARCH.md)). |
| Market | 6 | `0006_screener_setups.sql` | Adds `screener_setups`: the saved screener setups of each `(tenant_id, user_id)` as contract JSON with a `revision` (`/v1/screener-setups`, [Screener](SCREENER.md)). |
| Market | 7 | `0007_backtest_runs.sql` | Adds `backtest_runs`: the persisted strategy backtest runs of each `tenant_id`, keyed `(tenant_id, run_id)`, with the run's settings, inputs, Summary and Strategy Report as JSON (`/v1/backtests`, [Strategies](scripting/STRATEGIES.md#keeping-runs-in-the-backtest-history)). |
| Market | 8 | `0008_multi_backtest_runs.sql` | Adds `backtest_multi_runs`: the persisted multi-instrument backtest runs of each `tenant_id`, keyed `(tenant_id, run_id)`, with the script pin, window, selection, status, resolution, per-instrument outcomes (with the single-run ids the completed runs were kept under) and the aggregate report as JSON (`/v1/backtests/multi`). |
| Market | 9 | `0009_user_instrument_groups.sql` | Adds `user_instrument_groups`: the user-defined instrument groups of each `(tenant_id, user_id)` as contract JSON with a `revision` (`/v1/instrument-groups`, [Multi-backtest](MULTI_BACKTEST.md#user-groups)). |
| Execution | 1 | `0001_baseline.sql` | The schema the services created before versioning. |

## Tests

The ladder and cross-runtime checks extend themselves to every new version.
Run them with a scratch PostgreSQL server (for example
`docker run -d --rm -p 127.0.0.1:5432:5432 -e POSTGRES_USER=joseph
-e POSTGRES_PASSWORD=joseph -e POSTGRES_DB=joseph postgres:17-alpine`) and
the Python environments synced (`uv sync` in `joseph-market-engine` and
`joseph-execution-engine`), and a Rust of 1.94 or newer (the workspace's `rust-version`; no toolchain file pins one, so `cargo +1.94.1 test …` also works where that rustup toolchain is installed):

```sh
export JOSEPH_TEST_POSTGRES_URL=postgres://joseph:joseph@127.0.0.1:5432/joseph
export JOSEPH_REQUIRE_PYTHON_COMPAT=1
cargo test --locked -p joseph-schema-migrations -p joseph-market-store -p joseph-execution-engine
(cd joseph-market-engine && uv run pytest -p no:cacheprovider tests/unit/platform/test_schema_migrations.py)
(cd joseph-execution-engine && uv run pytest -p no:cacheprovider tests/unit/test_schema_migrations.py)
(cd joseph-execution-engine && uv run pytest -p no:cacheprovider -c pyproject.toml --rootdir .. ../tools/tests)
```

- `crates/*/tests/schema_migrations.rs` (Market and Execution) run
  `joseph_schema_migrations::testing::check_cross_runtime` on SQLite and
  PostgreSQL: Rust leaves a database at every version and the Python
  migrator (`tools/*_compat.py migrate URL`) finishes it, and the result
  must equal a new database (`schema_dump`); a Python-migrated and a
  Rust-migrated database must have the same schema dump, ledger and (SQLite)
  stored DDL, and each runtime must open the other's without work; an
  unversioned database is adopted alike; both runtimes refuse a newer
  version and an edited checksum with the same message.
- The runner's own cases (ladder with data, adoption, guards, rollback of a
  failing migration, concurrent migrators) run in
  `crates/schema-migrations/tests/runner.rs` and in the Market Python test
  above.
- The ladder proves the schema, not your data transformation. When a
  migration rewrites rows, add a test that builds a database at the previous
  version (`MIGRATIONS.up_to(n - 1)` in Rust, `migrations().up_to(n - 1)` in
  Python), writes rows in the old shape, migrates and reads them back
  through the repositories.
- `tools/sqlite_to_postgres.py` builds its target from the migrations and
  needs no change; its tests (last command) cover a source at the current
  version.
- System tests start the services on PostgreSQL, so run them too
  (`crates/system-tests/README.md`) for the rust/rust and python/python
  mixes.
