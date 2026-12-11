#!/usr/bin/env bash
# Runs every gate the coordinator runs before pushing main: Rust format,
# clippy on the MSRV and stable, the workspace tests on PostgreSQL, the
# goldens and OpenAPI checks, both Python projects, the Terminal gates
# with Playwright, all four system-test mixes on PostgreSQL and gitleaks.
#
# Needs a scratch PostgreSQL server, for example:
#   docker run -d --rm --name joseph-pg-test -p 127.0.0.1:55471:5432 \
#     --tmpfs /var/lib/postgresql/data -e POSTGRES_USER=joseph \
#     -e POSTGRES_PASSWORD=joseph -e POSTGRES_DB=joseph postgres:17-alpine
# and `uv sync --all-extras` in joseph-market-engine (add
# `--reinstall-package joseph-indicators --reinstall-package joseph-pine
# --reinstall-package joseph-backtest` after Rust changes, or the goldens
# check uses stale extensions).
#
# Usage: tools/verify-all.sh > verify.log 2>&1
# Set JOSEPH_VERIFY_PG_URL and JOSEPH_VERIFY_PG_CONTAINER to use another
# server. Each line of output is one gate's result; details go to $OUT.
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
cd "$ROOT"
PG=${JOSEPH_VERIFY_PG_URL:-postgres://joseph:joseph@127.0.0.1:55471/joseph}
PG_CONTAINER=${JOSEPH_VERIFY_PG_CONTAINER:-joseph-pg-test}
OUT=${JOSEPH_VERIFY_OUT:-${TMPDIR:-/tmp}/joseph-verify}
mkdir -p "$OUT"
export JOSEPH_REQUIRE_PYTHON_COMPAT=1 JOSEPH_TEST_POSTGRES_URL=$PG \
  CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=line-tables-only \
  CARGO_PROFILE_TEST_DEBUG=line-tables-only \
  CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS:-4}

cargo +1.94.1 fmt --all --check >/dev/null 2>&1 && echo fmt-ok || echo fmt-FAIL
cargo +1.94.1 clippy --workspace --all-targets --locked -- -D warnings \
  >"$OUT/clippy.out" 2>&1 && echo clippy-ok || echo clippy-FAIL
cargo +stable clippy --workspace --all-targets --locked -- -D warnings \
  >"$OUT/clippy-stable.out" 2>&1 && echo clippy-stable-ok || echo clippy-stable-FAIL
cargo +1.94.1 test --workspace --locked --no-fail-fast >"$OUT/test.out" 2>&1
echo "workspace exit $?"
grep -E '^test result' "$OUT/test.out" |
  awk '{p+=$4; f+=$6; i+=$8} END {print "workspace passed",p,"failed",f,"ignored",i}'
grep -E '^test .* FAILED|panicked at' "$OUT/test.out" | head -5

uv run --project joseph-market-engine --extra rust python tools/market_v1_goldens.py --check \
  >/dev/null 2>&1 && echo v1-ok || echo v1-FAIL
uv run --project joseph-market-engine --extra rust python tools/market_snapshot_goldens.py --check \
  >/dev/null 2>&1 && echo snap-ok || echo snap-FAIL
uv run --project joseph-market-engine python joseph-market-engine/scripts/export_openapi.py --check \
  >/dev/null 2>&1 && echo openapi-ok || echo openapi-FAIL

for proj in joseph-execution-engine joseph-market-engine; do
  cd "$ROOT/$proj"
  for c in "ruff format --check src tests scripts" "ruff check src tests scripts" \
    "pydoclint -q src tests scripts" "mypy" "lint-imports"; do
    uv run $c >/dev/null 2>&1 || echo "FAIL $proj $c"
  done
  uv run --all-extras pytest -p no:cacheprovider -q >"$OUT/py-$proj.out" 2>&1
  echo "$proj sqlite exit $?: $(tail -1 "$OUT/py-$proj.out")"
  grep -E '^(FAILED|ERROR) ' "$OUT/py-$proj.out" | head -5
done

cd "$ROOT/joseph-terminal"
corepack pnpm install --frozen-lockfile >"$OUT/pnpm.out" 2>&1 &&
  echo pnpm-install-ok || echo pnpm-install-FAIL
node packages/contracts/scripts/generate-types.mjs --check >/dev/null 2>&1 &&
  echo contracts-ok || echo contracts-FAIL
for t in typecheck lint arch:check format:check test; do
  corepack pnpm $t >"$OUT/term-$t.out" 2>&1 && echo "term-$t-ok" || echo "term-$t-FAIL"
done
corepack pnpm test:e2e >"$OUT/e2e.out" 2>&1 &&
  echo "e2e-ok $(grep -E ' passed' "$OUT/e2e.out" | tail -1)" ||
  echo "e2e-FAIL $(grep -E ' (passed|failed)' "$OUT/e2e.out" | tail -2)"
# Playwright rewrites these on every run.
git -C "$ROOT" checkout -- joseph-terminal/apps/web/e2e/screenshots \
  joseph-terminal/apps/web/next-env.d.ts 2>/dev/null

cd "$ROOT"
cargo +1.94.1 build --locked --release --bins -p joseph-market-engine \
  -p joseph-execution-engine -p joseph-system-tests >"$OUT/release.out" 2>&1 &&
  echo release-ok || echo release-FAIL
for mix in "rust rust" "python python" "rust python" "python rust"; do
  set -- $mix
  docker exec "$PG_CONTAINER" psql -U joseph -d joseph -qc \
    "DROP SCHEMA public CASCADE; CREATE SCHEMA public;" >/dev/null 2>&1
  JOSEPH_SYSTEM_TESTS=1 JOSEPH_SYSTEM_MARKET_ENGINE=$1 JOSEPH_SYSTEM_EXECUTION_ENGINE=$2 \
    JOSEPH_SYSTEM_POSTGRES_URL=$PG JOSEPH_SYSTEM_RUST_BIN_DIR="$ROOT/target/release" \
    cargo +1.94.1 test --locked -p joseph-system-tests --test system -- --ignored \
    --test-threads=1 >"$OUT/sys-$1-$2.out" 2>&1
  echo "m=$1 e=$2 pg: $(grep -E '^test result' "$OUT/sys-$1-$2.out" | tail -1)"
done
docker run --rm -v "$ROOT":/repo -w /repo zricethezav/gitleaks:v8.24.3 git \
  --config .gitleaks.toml --redact --no-banner . 2>&1 | tail -1
echo done
