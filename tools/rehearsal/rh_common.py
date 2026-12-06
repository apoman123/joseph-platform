# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Shared helpers of the cutover rehearsal: paths, identities, databases.

The rehearsal drives the real services as processes: the Python Market and
Execution services from their ``uv`` environments and the Rust services from
``target/release``. Data lives outside the repository, under
``JOSEPH_REHEARSAL_DATA`` (default ``/root/joseph-rehearsal-data``).
PostgreSQL databases are created on ``JOSEPH_REHEARSAL_PG`` (default the
shared PostgreSQL 17 at ``127.0.0.1:55471``), each named ``rh_*`` so they
can be listed and dropped together.
"""

from __future__ import annotations

import base64
import dataclasses
import hashlib
import json
import logging
import os
import pathlib
import random
import re
import shutil
import signal
import sqlite3
import statistics
import subprocess
import sys
import time
from collections.abc import Iterable
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

import httpx

REPO = pathlib.Path(__file__).resolve().parents[2]
"""Repository root."""
DATA_ROOT = pathlib.Path(
    os.environ.get("JOSEPH_REHEARSAL_DATA", "/root/joseph-rehearsal-data")
)
"""Root of the generated datasets, runs and results (never committed)."""
PG_URL = os.environ.get(
    "JOSEPH_REHEARSAL_PG", "postgresql://joseph:joseph@127.0.0.1:55471/joseph"
)
"""Administrative PostgreSQL URL; databases are created next to it."""
MARKET_DIR = REPO / "joseph-market-engine"
"""Python Market service project."""
EXECUTION_DIR = REPO / "joseph-execution-engine"
"""Python Execution service project."""
RUST_MARKET_BIN = REPO / "target" / "release" / "joseph-market-engine"
"""Rust Market service binary (``cargo build --release``)."""
RUST_EXECUTION_BIN = REPO / "target" / "release" / "joseph-execution-engine"
"""Rust Execution service binary (``cargo build --release``)."""
VENUES = ("binance", "bybit", "okx", "coinbase", "kraken", "hyperliquid")
"""Keyless crypto venues served by both Market services."""
SERVICE_TOKEN = "rh-service-token-0f6d"  # noqa: S105 - local rehearsal token.
"""Engine-to-engine token of the rehearsal stacks."""
PSYCOPG = "psycopg[binary]>=3.2,<4"
"""PostgreSQL driver the Python services need on PostgreSQL."""

_LOG = logging.getLogger("rehearsal")


def setup_logging(path: pathlib.Path | None = None) -> None:
    """Logs to stderr and, when given, to a file.

    Args:
        path: Optional log file.
    """
    handlers: list[logging.Handler] = [logging.StreamHandler(sys.stderr)]
    if path is not None:
        path.parent.mkdir(parents=True, exist_ok=True)
        handlers.append(logging.FileHandler(path))
    logging.basicConfig(
        level=logging.INFO,
        format="%(asctime)s %(levelname)s %(message)s",
        handlers=handlers,
        force=True,
    )


def exit_on_sigterm() -> None:
    """Turns SIGTERM into ``SystemExit`` so cleanup code runs."""
    signal.signal(signal.SIGTERM, _raise_exit)


def _raise_exit(signum: int, frame: object) -> None:
    """Exits with the conventional status of a terminated process.

    Args:
        signum: Signal number.
        frame: Interrupted frame (unused).

    Raises:
        SystemExit: Always.
    """
    del frame  # Unused.
    raise SystemExit(128 + signum)


def now_ms() -> int:
    """Returns the wall clock in UTC epoch milliseconds."""
    return int(time.time() * 1000)


def write_json(path: pathlib.Path, value: object) -> None:
    """Writes indented JSON, creating parent directories.

    Args:
        path: Target file.
        value: JSON value.
    """
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(value, indent=1, sort_keys=True) + "\n")


def read_json(path: pathlib.Path) -> Any:
    """Reads a JSON file.

    Args:
        path: Source file.

    Returns:
        The parsed value.
    """
    return json.loads(path.read_text())


# --- Pseudonymous identities -------------------------------------------------


@dataclasses.dataclass(frozen=True)
class Tenant:
    """A pseudonymous tenant with one user and its bearer token.

    Attributes:
        tenant_id: Tenant id, ``tn-`` and ten base32 characters.
        user_id: User id, ``usr-`` and ten base32 characters.
        token: Bearer token of the user.
        profile: Activity profile: ``active``, ``casual`` or ``bot``.
    """

    tenant_id: str
    user_id: str
    token: str
    profile: str


def _pseudonym(rng: random.Random, prefix: str) -> str:
    """Returns a random pseudonymous id.

    Args:
        rng: Seeded generator.
        prefix: Id prefix.

    Returns:
        ``prefix-`` and ten lowercase base32 characters.
    """
    raw = base64.b32encode(rng.randbytes(10)).decode().lower()
    return f"{prefix}-{raw[:10]}"


def make_tenants(seed: int, count: int) -> list[Tenant]:
    """Generates reproducible pseudonymous tenants.

    Args:
        seed: Generator seed.
        count: Number of tenants.

    Returns:
        Tenants; about half active traders, a quarter casual users and a
        quarter strategy-only bots.
    """
    rng = random.Random(seed)  # noqa: S311 - reproducible generated data, not security.
    profiles = ("active", "active", "casual", "bot")
    tenants = []
    for index in range(count):
        token = base64.urlsafe_b64encode(rng.randbytes(24)).decode()
        tenants.append(
            Tenant(
                tenant_id=_pseudonym(rng, "tn"),
                user_id=_pseudonym(rng, "usr"),
                token=f"rh_{token.rstrip('=')}",
                profile=profiles[index % len(profiles)],
            )
        )
    return tenants


def dev_tokens(tenants: Iterable[Tenant]) -> str:
    """Formats tenants as ``JOSEPH_DEV_TOKENS``.

    Args:
        tenants: Tenants.

    Returns:
        Comma-separated ``token:tenant:user`` entries.
    """
    return ",".join(f"{t.token}:{t.tenant_id}:{t.user_id}" for t in tenants)


def load_tenants(path: pathlib.Path) -> list[Tenant]:
    """Reads tenants written by the seed.

    Args:
        path: ``tenants.json``.

    Returns:
        Tenants.
    """
    return [Tenant(**row) for row in read_json(path)]


# --- Databases ---------------------------------------------------------------


@dataclasses.dataclass(frozen=True)
class Database:
    """A rehearsal database: a SQLite file or a PostgreSQL database.

    Attributes:
        backend: ``sqlite`` or ``postgres``.
        name: PostgreSQL database name, or the SQLite file stem.
        path: SQLite file, ``None`` on PostgreSQL.
    """

    backend: str
    name: str
    path: pathlib.Path | None = None

    @property
    def url(self) -> str:
        """SQLAlchemy URL, accepted by both the Python and Rust services."""
        if self.path is not None:
            return f"sqlite:///{self.path}"
        base = PG_URL.rsplit("/", 1)[0].replace(
            "postgresql://", "postgresql+psycopg://", 1
        )
        return f"{base}/{self.name}"

    @property
    def dsn(self) -> str:
        """Libpq DSN of a PostgreSQL database."""
        return f"{PG_URL.rsplit('/', 1)[0]}/{self.name}"


def sqlite_db(directory: pathlib.Path, name: str) -> Database:
    """Returns a SQLite database in a directory.

    Args:
        directory: Parent directory.
        name: File stem.

    Returns:
        The database.
    """
    return Database("sqlite", name, directory / f"{name}.db")


def pg_db(name: str) -> Database:
    """Returns a PostgreSQL database on the rehearsal server.

    Args:
        name: Database name; must start with ``rh_``.

    Returns:
        The database.

    Raises:
        ValueError: For a name outside the rehearsal namespace.
    """
    if not name.startswith("rh_") or not name.replace("_", "").isalnum():
        raise ValueError(f"rehearsal databases are named rh_*: {name}")
    return Database("postgres", name)


def _pg_admin() -> Any:
    """Opens an autocommit connection to the administrative database.

    Returns:
        A psycopg connection.
    """
    import psycopg  # noqa: PLC0415 - optional driver, needed on PostgreSQL only.

    return psycopg.connect(PG_URL, autocommit=True)


def _pg_terminate(cur: Any, name: str) -> None:
    """Terminates other sessions of a database.

    Args:
        cur: Administrative cursor.
        name: Database name.
    """
    cur.execute(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity "
        "WHERE datname = %s AND pid <> pg_backend_pid()",
        (name,),
    )


def drop(db: Database) -> None:
    """Drops a database (and the SQLite write-ahead files).

    Args:
        db: Database.
    """
    if db.path is not None:
        for suffix in ("", "-wal", "-shm", ".writer-lock"):
            pathlib.Path(f"{db.path}{suffix}").unlink(missing_ok=True)
        return
    with _pg_admin() as conn, conn.cursor() as cur:
        _pg_terminate(cur, db.name)
        cur.execute(f'DROP DATABASE IF EXISTS "{db.name}"')


def create_empty(db: Database) -> None:
    """Creates an empty database, dropping an existing one.

    Args:
        db: Database.
    """
    drop(db)
    if db.path is not None:
        db.path.parent.mkdir(parents=True, exist_ok=True)
        return
    with _pg_admin() as conn, conn.cursor() as cur:
        cur.execute(f'CREATE DATABASE "{db.name}"')


def clone(source: Database, target: Database) -> None:
    """Copies a database whose services are stopped.

    Args:
        source: Database to copy.
        target: New database of the same backend (replaced).

    Raises:
        ValueError: When the backends differ.
    """
    if source.backend != target.backend:
        raise ValueError("clone within one backend only")
    drop(target)
    if source.path is not None and target.path is not None:
        target.path.parent.mkdir(parents=True, exist_ok=True)
        with sqlite3.connect(source.path) as src:
            src.execute("PRAGMA wal_checkpoint(TRUNCATE)")
        shutil.copyfile(source.path, target.path)
        return
    with _pg_admin() as conn, conn.cursor() as cur:
        _pg_terminate(cur, source.name)
        cur.execute(f'CREATE DATABASE "{target.name}" TEMPLATE "{source.name}"')


def size_bytes(db: Database) -> int:
    """Returns the on-disk size of a database.

    Args:
        db: Database.

    Returns:
        Bytes, the write-ahead log included.
    """
    if db.path is not None:
        return sum(
            pathlib.Path(f"{db.path}{s}").stat().st_size
            for s in ("", "-wal")
            if pathlib.Path(f"{db.path}{s}").exists()
        )
    with _pg_admin() as conn, conn.cursor() as cur:
        cur.execute("SELECT pg_database_size(%s)", (db.name,))
        return int(cur.fetchone()[0])


def _connect(db: Database) -> Any:
    """Opens a DB-API connection.

    Args:
        db: Database.

    Returns:
        A sqlite3 or psycopg connection.
    """
    if db.path is not None:
        return sqlite3.connect(db.path)
    import psycopg  # noqa: PLC0415 - optional driver, needed on PostgreSQL only.

    return psycopg.connect(db.dsn)


def tables(db: Database) -> list[str]:
    """Lists the user tables of a database.

    Args:
        db: Database.

    Returns:
        Sorted table names.
    """
    with _connect(db) as conn:
        cur = conn.cursor()
        if db.path is not None:
            cur.execute(
                "SELECT name FROM sqlite_master WHERE type = 'table' "
                "AND name NOT LIKE 'sqlite_%'"
            )
        else:
            cur.execute(
                "SELECT tablename FROM pg_tables WHERE schemaname = 'public'"
            )
        return sorted(row[0] for row in cur.fetchall())


def _canonical(value: object) -> str:
    """Renders a column value the same way on both backends.

    Args:
        value: Column value.

    Returns:
        Text form: booleans as 0/1, bytes as hex, others as ``str``.
    """
    if value is None:
        return "\x00"
    if isinstance(value, bool):
        return str(int(value))
    if isinstance(value, bytes | memoryview):
        return bytes(value).hex()
    return str(value)


def table_digests(
    db: Database, only: Sequence[str] | None = None
) -> dict[str, dict[str, object]]:
    """Counts and hashes every row of the selected tables.

    Rows are rendered column by column in column order, sorted, and hashed,
    so the digest does not depend on physical row order.

    Args:
        db: Database.
        only: Tables to hash; all tables when ``None``.

    Returns:
        ``{table: {"rows": n, "sha256": hex}}``.
    """
    names = [t for t in tables(db) if only is None or t in only]
    result: dict[str, dict[str, object]] = {}
    with _connect(db) as conn:
        cur = conn.cursor()
        for name in names:
            cur.execute(f'SELECT * FROM "{name}"')  # noqa: S608 - catalog names.
            rows = sorted(
                "\x1f".join(_canonical(v) for v in row)
                for row in cur.fetchall()
            )
            digest = hashlib.sha256("\x1e".join(rows).encode()).hexdigest()
            result[name] = {"rows": len(rows), "sha256": digest}
    return result


def row_counts(db: Database) -> dict[str, int]:
    """Counts the rows of every table.

    Args:
        db: Database.

    Returns:
        ``{table: rows}``.
    """
    counts = {}
    with _connect(db) as conn:
        cur = conn.cursor()
        for name in tables(db):
            cur.execute(f'SELECT COUNT(*) FROM "{name}"')  # noqa: S608 - catalog names.
            counts[name] = int(cur.fetchone()[0])
    return counts


def query(db: Database, sql: str) -> list[tuple[Any, ...]]:
    """Runs a read-only query.

    Args:
        db: Database.
        sql: Statement without parameters.

    Returns:
        Rows.
    """
    with _connect(db) as conn:
        cur = conn.cursor()
        cur.execute(sql)
        return [tuple(r) for r in cur.fetchall()]


def ensure_psycopg(project: pathlib.Path) -> None:
    """Makes sure a service environment has the PostgreSQL driver.

    Both services depend on psycopg since the cutover rehearsal (finding
    14), so ``uv sync --frozen`` installs it; this only installs it into an
    environment synced from an older lock file.

    Args:
        project: Service project directory with a synced ``.venv``.
    """
    python = project / ".venv" / "bin" / "python"
    check = subprocess.run(  # noqa: S603 - fixed interpreter path.
        [str(python), "-c", "import psycopg"], check=False, capture_output=True
    )
    if check.returncode != 0:
        _LOG.info("installing %s into %s", PSYCOPG, project.name)
        subprocess.run(  # noqa: S603 - fixed arguments.
            ["uv", "pip", "install", "--python", str(python), PSYCOPG],  # noqa: S607 - uv from PATH.
            check=True,
            capture_output=True,
        )


# --- Processes ---------------------------------------------------------------


@dataclasses.dataclass
class Service:
    """A service process started by the rehearsal.

    Attributes:
        name: Log name, such as ``python-market``.
        argv: Command line.
        cwd: Working directory.
        env: Environment additions.
        log_path: File receiving stdout and stderr.
        ready_url: URL answering 2xx once the service serves.
        proc: Running process, ``None`` when stopped.
        started_s: Seconds the last start took until ready.
    """

    name: str
    argv: list[str]
    cwd: pathlib.Path
    env: dict[str, str]
    log_path: pathlib.Path
    ready_url: str
    proc: subprocess.Popen[bytes] | None = None
    started_s: float = 0.0

    @property
    def pid(self) -> int:
        """Process id of the running service."""
        if self.proc is None:
            raise RuntimeError(f"{self.name} is not running")
        return self.proc.pid

    def start(self, timeout_s: float = 240.0) -> float:
        """Starts the process and waits until it answers.

        Args:
            timeout_s: Readiness budget.

        Returns:
            Seconds until ready.

        Raises:
            RuntimeError: When the process exits or never becomes ready.
        """
        self.log_path.parent.mkdir(parents=True, exist_ok=True)
        _STARTED.append(self)
        env = {**os.environ, **self.env}
        begin = time.monotonic()
        with self.log_path.open("ab") as log_file:
            log_file.write(f"\n=== start {time.ctime()} ===\n".encode())
            self.proc = subprocess.Popen(  # noqa: S603 - rehearsal commands.
                self.argv,
                cwd=self.cwd,
                env=env,
                stdout=log_file,
                stderr=subprocess.STDOUT,
                start_new_session=True,
            )
        deadline = begin + timeout_s
        while time.monotonic() < deadline:
            if self.proc.poll() is not None:
                raise RuntimeError(
                    f"{self.name} exited with {self.proc.returncode}; "
                    f"see {self.log_path}"
                )
            try:
                response = httpx.get(self.ready_url, timeout=2.0)
                if response.status_code < 500:
                    self.started_s = time.monotonic() - begin
                    _LOG.info(
                        "%s ready in %.1fs (pid %d)",
                        self.name,
                        self.started_s,
                        self.proc.pid,
                    )
                    return self.started_s
            except httpx.HTTPError:
                pass
            time.sleep(0.25)
        self.kill()
        raise RuntimeError(f"{self.name} not ready after {timeout_s}s")

    def stop(self, timeout_s: float = 60.0) -> float:
        """Stops the process with SIGTERM (SIGKILL after the timeout).

        Args:
            timeout_s: Grace period.

        Returns:
            Seconds until the process exited.
        """
        if self.proc is None:
            return 0.0
        begin = time.monotonic()
        self.proc.send_signal(signal.SIGTERM)
        try:
            self.proc.wait(timeout_s)
        except subprocess.TimeoutExpired:
            _LOG.warning("%s ignored SIGTERM; killing", self.name)
            self.proc.kill()
            self.proc.wait()
        elapsed = time.monotonic() - begin
        _LOG.info(
            "%s stopped in %.1fs (exit %s)",
            self.name,
            elapsed,
            self.proc.returncode,
        )
        self.proc = None
        return elapsed

    def kill(self) -> None:
        """Kills the process with SIGKILL, as a crash would."""
        if self.proc is None:
            return
        self.proc.kill()
        self.proc.wait()
        _LOG.info("%s killed (SIGKILL)", self.name)
        self.proc = None


_STARTED: list[Service] = []
"""Services started by this process, stopped by ``stop_all``."""


def stop_all() -> None:
    """Stops every service this process started that still runs."""
    for service in _STARTED:
        if service.proc is not None:
            service.stop(timeout_s=60.0)


def python_market(
    port: int,
    db: Database,
    tenants: Sequence[Tenant],
    log_path: pathlib.Path,
    extra: Mapping[str, str] | None = None,
) -> Service:
    """Returns the Python Market service on the keyless crypto venues.

    Args:
        port: Listen port.
        db: Market database.
        tenants: Tenants whose tokens are accepted.
        log_path: Log file.
        extra: Environment overrides.

    Returns:
        The service, not started.
    """
    if db.backend == "postgres":
        ensure_psycopg(MARKET_DIR)
    env = {
        "JOSEPH_ENV": "development",
        "JOSEPH_DEV_TOKENS": dev_tokens(tenants),
        "JOSEPH_SERVICE_TOKEN": SERVICE_TOKEN,
        "JOSEPH_DATABASE_URL": db.url,
        "JOSEPH_ENABLED_VENUES": ",".join(VENUES),
        "JOSEPH_SCRIPT_PROCESSES": "2",
        "JOSEPH_BINANCE_ARCHIVE": "false",
        "JOSEPH_BITGET_ARCHIVE": "false",
        "JOSEPH_LIGHTER_ARCHIVE": "false",
        "JOSEPH_FORWARD_SIGNALS": "false",
        "JOSEPH_EXECUTION_URL": "http://127.0.0.1:9",
        "JOSEPH_MCP_SIGNING_KEY": "rh-mcp-signing-key-not-secret-0001",
        "JOSEPH_YAHOO_ENABLED": "false",
        "JOSEPH_WEBHOOK_SECRET": "rh-webhook-secret-not-used-0001",
        "JOSEPH_MARKET_ENV_FILE": "/dev/null",
    }
    env.update(extra or {})
    return Service(
        name=f"python-market:{port}",
        argv=[
            str(MARKET_DIR / ".venv" / "bin" / "python"),
            "-m",
            "uvicorn",
            "joseph.bootstrap:create_application",
            "--factory",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--log-level",
            "warning",
        ],
        cwd=MARKET_DIR,
        env=env,
        log_path=log_path,
        ready_url=f"http://127.0.0.1:{port}/health",
    )


def rust_market(  # noqa: PLR0917 - rehearsal helper; arguments mirror the API call.
    port: int,
    db: Database,
    tenants: Sequence[Tenant],
    log_path: pathlib.Path,
    instruments_file: pathlib.Path | None,
    extra: Mapping[str, str] | None = None,
) -> Service:
    """Returns the Rust Market service on the keyless crypto venues.

    Args:
        port: Listen port.
        db: Market database.
        tenants: Tenants whose tokens are accepted.
        log_path: Log file.
        instruments_file: Saved Market ``InstrumentList`` for the catalog.
        extra: Environment overrides.

    Returns:
        The service, not started.
    """
    env = {
        "JOSEPH_RUST_BIND": f"127.0.0.1:{port}",
        "JOSEPH_RUST_SOURCE": "live",
        "JOSEPH_RUST_VENUES": ",".join(VENUES),
        "JOSEPH_RUST_DATABASE_URL": db.url,
        "JOSEPH_RUST_DEV_TOKENS": dev_tokens(tenants),
        "JOSEPH_YAHOO_ENABLED": "false",
    }
    if instruments_file is not None:
        env["JOSEPH_RUST_INSTRUMENTS_FILE"] = str(instruments_file)
    env.update(extra or {})
    return Service(
        name=f"rust-market:{port}",
        argv=[str(RUST_MARKET_BIN)],
        cwd=REPO,
        env=env,
        log_path=log_path,
        ready_url=f"http://127.0.0.1:{port}/v1/instruments?limit=1",
    )


def execution_env(
    db: Database,
    tenants: Sequence[Tenant],
    secrets: Mapping[str, str],
    market_url: str | None,
) -> dict[str, str]:
    """Returns the environment both Execution services read.

    Args:
        db: Execution database.
        tenants: Tenants whose tokens are accepted.
        secrets: ``vault_master_key`` and ``preview_secret``.
        market_url: Market service for the HTTP gateway; ``None`` selects
            the static DEMO gateway.

    Returns:
        ``JOSEPH_*`` variables. LIVE trading and private streams are off.
    """
    env = {
        "JOSEPH_ENV": "development",
        "JOSEPH_DEV_TOKENS": dev_tokens(tenants),
        "JOSEPH_SERVICE_TOKEN": SERVICE_TOKEN,
        "JOSEPH_DATABASE_URL": db.url,
        "JOSEPH_VAULT_MASTER_KEY": secrets["vault_master_key"],
        "JOSEPH_PREVIEW_SECRET": secrets["preview_secret"],
        "JOSEPH_LIVE_TRADING_ENABLED": "false",
        "JOSEPH_LIVE_STREAMS": "false",
        "JOSEPH_IBKR_ENABLED": "false",
        "JOSEPH_SINOPAC_ENABLED": "false",
        "JOSEPH_MARKET_GATEWAY": "static",
    }
    if market_url is not None:
        env["JOSEPH_MARKET_GATEWAY"] = "http"
        env["JOSEPH_MARKET_URL"] = market_url
    return env


def python_execution(
    port: int,
    env: Mapping[str, str],
    log_path: pathlib.Path,
    backend: str,
) -> Service:
    """Returns the Python Execution service.

    Args:
        port: Listen port.
        env: Environment from ``execution_env``.
        log_path: Log file.
        backend: Database backend, ``sqlite`` or ``postgres``.

    Returns:
        The service, not started.
    """
    if backend == "postgres":
        ensure_psycopg(EXECUTION_DIR)
    return Service(
        name=f"python-execution:{port}",
        argv=[
            str(EXECUTION_DIR / ".venv" / "bin" / "python"),
            "-m",
            "uvicorn",
            "joseph_execution.bootstrap:create_application",
            "--factory",
            "--host",
            "127.0.0.1",
            "--port",
            str(port),
            "--log-level",
            "warning",
        ],
        cwd=EXECUTION_DIR,
        env=dict(env),
        log_path=log_path,
        ready_url=f"http://127.0.0.1:{port}/health",
    )


def rust_execution(
    port: int, env: Mapping[str, str], log_path: pathlib.Path
) -> Service:
    """Returns the Rust Execution service.

    Args:
        port: Listen port.
        env: Environment from ``execution_env`` (static gateway).
        log_path: Log file.

    Returns:
        The service, not started.
    """
    return Service(
        name=f"rust-execution:{port}",
        argv=[str(RUST_EXECUTION_BIN), "serve"],
        cwd=REPO,
        env={**env, "JOSEPH_EXECUTION_BIND": f"127.0.0.1:{port}"},
        log_path=log_path,
        ready_url=f"http://127.0.0.1:{port}/health",
    )


def handover_report(env: Mapping[str, str]) -> dict[str, Any]:
    """Runs the read-only Rust ``handover-report`` on a database.

    Args:
        env: Environment from ``execution_env``.

    Returns:
        The report.
    """
    out = subprocess.run(  # noqa: S603 - fixed binary.
        [str(RUST_EXECUTION_BIN), "handover-report"],
        env={**os.environ, **env},
        check=True,
        capture_output=True,
        timeout=600,
    )
    return dict(json.loads(out.stdout))


def process_stats(pid: int) -> tuple[int, float]:
    """Reads the resident memory and CPU time of a process tree.

    Args:
        pid: Root process.

    Returns:
        Resident bytes and CPU seconds of the process and its children.
    """
    tick = os.sysconf("SC_CLK_TCK")
    page = os.sysconf("SC_PAGE_SIZE")
    pids = [pid]
    children = pathlib.Path(f"/proc/{pid}/task/{pid}/children")
    if children.exists():
        pids += [int(p) for p in children.read_text().split()]
    rss = 0
    cpu = 0.0
    for one in pids:
        try:
            stat = pathlib.Path(f"/proc/{one}/stat").read_text()
            fields = stat.rsplit(")", 1)[1].split()
            cpu += (int(fields[11]) + int(fields[12])) / tick
            statm = pathlib.Path(f"/proc/{one}/statm").read_text().split()
            rss += int(statm[1]) * page
        except (FileNotFoundError, ProcessLookupError):
            continue
    return rss, cpu


_REQUEST_LINE = re.compile(
    r'HTTP Request: \w+ https://([^/\s]+)\S* "HTTP/[\d.]+ (\d+)'
)


def venue_requests(log_path: pathlib.Path) -> dict[str, dict[str, int]]:
    """Counts the venue requests a Python service logged.

    Args:
        log_path: Service log (httpx logs each request at INFO).

    Returns:
        Requests by host and HTTP status.
    """
    counts: dict[str, dict[str, int]] = {}
    if not log_path.exists():
        return counts
    with log_path.open(errors="replace") as log:
        for line in log:
            match = _REQUEST_LINE.search(line)
            if match:
                host = counts.setdefault(match.group(1), {})
                host[match.group(2)] = host.get(match.group(2), 0) + 1
    return counts


# --- Statistics --------------------------------------------------------------


def percentiles(values: Sequence[float]) -> dict[str, float]:
    """Summarizes latencies.

    Args:
        values: Samples.

    Returns:
        ``n``, ``mean``, ``p50``, ``p95``, ``p99`` and ``max``; empty
        samples give zeros.
    """
    if not values:
        return {"n": 0, "mean": 0.0, "p50": 0.0, "p95": 0.0, "p99": 0.0}
    ordered = sorted(values)

    def at(q: float) -> float:
        """Returns the nearest-rank quantile ``q``."""
        index = min(len(ordered) - 1, max(0, round(q * len(ordered)) - 1))
        return ordered[index]

    return {
        "n": len(ordered),
        "mean": statistics.fmean(ordered),
        "p50": at(0.50),
        "p95": at(0.95),
        "p99": at(0.99),
        "max": ordered[-1],
    }
