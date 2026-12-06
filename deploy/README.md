# Deploy with Docker Compose

`docker-compose.yml` runs the Joseph stack: the Market service (`market`,
:8000), the Execution service (`execution`, :8100), the Terminal (`web`,
:3000) and PostgreSQL 17 (`postgres`, not published), which holds one
database per engine. Settings and secrets come from `deploy/.env`, created
from [`.env.example`](.env.example) (the
[README](../README.md#containers-including-python-script-import-and-execution)
generates the keys and database passwords). The
[operations runbook](../docs/OPERATIONS.md#containers) is the full guide.

```sh
make compose-up        # Python services on PostgreSQL (the default)
make compose-up-rust   # Rust Market + Rust Execution + web + PostgreSQL
make compose-down      # stop; the volumes stay
```

Overlays go after `docker-compose.yml`, with the same project name and
`--env-file deploy/.env`:

| File | Purpose |
| --- | --- |
| `docker-compose.rust-execution.yml` | Rust Execution service in place of the Python one, same database and settings |
| `docker-compose.rust-market-service.yml` | Rust Market service in place of the Python one, same database and settings |
| `docker-compose.rust-market.yml` | Rust candle helper and private overview boards next to the Python Market |
| `docker-compose.scripts.yml` | Isolated runner for tenant Python scripts |
| `docker-compose.sqlite.yml` | SQLite for development instead of PostgreSQL (last file) |

| Topic | Where |
| --- | --- |
| Database roles, passwords, backups | [Database](../docs/OPERATIONS.md#database), [`postgres/initdb`](postgres/initdb/10-joseph-databases.sh) |
| Moving an SQLite deployment to PostgreSQL | [Move from SQLite to PostgreSQL](../docs/OPERATIONS.md#move-from-sqlite-to-postgresql), [`tools/sqlite_to_postgres.py`](../tools/sqlite_to_postgres.py) |
| Switching to the Rust services and back | [Rust services](../docs/OPERATIONS.md#rust-services), [Rust Execution handover](../docs/migration/RUST_EXECUTION.md#cutover-and-rollback) |
| Brokers, IB Gateway (`--profile ibkr`) | [BROKERS](../docs/BROKERS.md) |
| CI deployment to servers | [CI/CD](../docs/CI_CD.md#servers) |
