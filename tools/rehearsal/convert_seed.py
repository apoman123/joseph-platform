# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Copies the SQLite Execution seed into a PostgreSQL database.

``rehearse.py execution --backend postgres`` clones ``rh_seed_execution``
on ``$JOSEPH_REHEARSAL_PG``. The PostgreSQL seed normally comes from
``seed.py --backend postgres`` (about 80 minutes against live venues); this
script builds it from the SQLite seed instead, offline: it creates the
Execution schema with the Python service's own ``create_engine`` (tables,
indexes and the audit triggers), copies every row through SQLAlchemy (so
booleans and big integers convert), and moves the ``SERIAL`` sequences past
the copied keys.

Run it from the repository root::

    uv run --project joseph-execution-engine --with 'psycopg[binary]>=3.2,<4' \
        python tools/rehearsal/convert_seed.py \
        /root/joseph-rehearsal-data/seed/sqlite/execution.db rh_seed_execution
"""

from __future__ import annotations

import argparse
import sys

import rh_common
import sqlalchemy as sa

from joseph_execution.adapters.persistence import schema
from joseph_execution.adapters.persistence import sql

_BATCH = 2_000
"""Rows inserted per statement."""
_SERIALS = (("audit_events", "seq"), ("outbox", "outbox_id"))
"""Auto-increment keys whose sequences must continue after the copy."""


def convert(source: str, name: str) -> dict[str, int]:
    """Copies a SQLite Execution database into a new PostgreSQL database.

    Args:
        source: SQLite file.
        name: PostgreSQL database to (re)create on ``$JOSEPH_REHEARSAL_PG``.

    Returns:
        Rows copied by table.
    """
    target = rh_common.pg_db(name)
    rh_common.create_empty(target)
    url = target.dsn.replace("postgresql://", "postgresql+psycopg://", 1)
    pg = sql.create_engine(url)
    lite = sa.create_engine(f"sqlite:///{source}")
    copied: dict[str, int] = {}
    present = set(sa.inspect(lite).get_table_names())
    with lite.connect() as src, pg.begin() as dst:
        for table in schema.METADATA.sorted_tables:
            if table.name not in present:
                # A table newer than the seed starts empty.
                copied[table.name] = 0
                continue
            rows = [dict(r._mapping) for r in src.execute(sa.select(table))]
            for start in range(0, len(rows), _BATCH):
                dst.execute(table.insert(), rows[start : start + _BATCH])
            copied[table.name] = len(rows)
        for table, column in _SERIALS:
            dst.exec_driver_sql(
                f"SELECT setval(pg_get_serial_sequence('{table}', '{column}'), "  # noqa: S608 - fixed names.
                f"COALESCE((SELECT MAX({column}) FROM {table}), 0) + 1, false)"
            )
    pg.dispose()
    lite.dispose()
    return copied


def main() -> int:
    """Parses arguments and converts.

    Returns:
        Process exit code.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("source", help="SQLite Execution database")
    parser.add_argument("name", help="PostgreSQL database to create")
    args = parser.parse_args()
    for table, count in convert(args.source, args.name).items():
        sys.stdout.write(f"{table}: {count}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
