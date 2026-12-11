# Market store compatibility fixtures

`compat-dataset.json` is the dataset that both the Python Market adapters and
the Rust `joseph-market-store` crate write and check: sparse one-minute bars
and their coverage, alert outbox deliveries, signals, tenant script
versions and Terminal workspace sets. Signal bodies come
from the contract fixture
[`signal.fixture.json`](../../../joseph-terminal/packages/contracts/fixtures/signal.fixture.json),
selected by index.

`python-market.sql` is the SQLite dump of a database that the Python adapters
created and filled with that dataset, before versioned migrations (it has no
`joseph_schema_migrations` ledger). The Rust test `tests/python_compat.rs`
loads it, migrates it and reads every row through the Rust ports, and
`tests/schema_migrations.rs` checks that both runtimes adopt it alike (a
regenerated dump carries a ledger, which that test drops first). Regenerate it from the repository root after changing the dataset
or the Python tables:

```sh
uv run --project joseph-market-engine python tools/market_store_compat.py \
  dump crates/market-store/fixtures/python-market.sql
```

With a synced `joseph-market-engine/.venv` or `uv` on `PATH`, the same test
also writes a fresh Python database and asks the Python adapters
(`tools/market_store_compat.py verify`) to read a database the Rust store
wrote. The workspace sets are checked only in those databases: the
committed dump predates their table. Without either it skips those checks; set
`JOSEPH_REQUIRE_PYTHON_COMPAT=1` to fail instead. Set
`JOSEPH_TEST_POSTGRES_URL` to repeat the checks on PostgreSQL.

`tests/schema_migrations.rs` also drives the Python migrator
(`tools/market_store_compat.py migrate URL`) through the shared versioned
migrations on SQLite and, with `JOSEPH_TEST_POSTGRES_URL`, PostgreSQL; see
[adding a database migration](../../../docs/DATABASE_MIGRATIONS.md).
