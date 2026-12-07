# syntax=docker/dockerfile:1.7
# Rust Execution service (joseph-execution-engine) with the Python Shioaji
# sidecar of its SinoPac adapter. Non-root, no build tools. Build from the
# repository root:
#   docker build -f crates/execution-engine/Dockerfile .
# deploy/docker-compose.rust-execution.yml swaps it in for the Python
# Execution service.
ARG PYTHON_VERSION=3.13

FROM rust:1.94-slim-bookworm AS build
# Optional cap on parallel rustc jobs, for shared build hosts.
ARG CARGO_BUILD_JOBS
WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
# The versioned migrations, shared with the Python service, are embedded.
COPY joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/ joseph-execution-engine/src/joseph_execution/adapters/persistence/migrations/
RUN cargo build --locked --release -p joseph-execution-engine

# The sidecar imports only the standard library and `shioaji`. SinoPac's
# SDK is proprietary and carries no redistribution grant, so it is
# installed at build time only when asked for, with the version and hashes
# of joseph-execution-engine/uv.lock: UV_EXTRAS="--extra sinopac" (the
# same switch as the Python image's EXECUTION_UV_EXTRAS). Without it the
# image still holds the Python runtime and the sidecar, and a SinoPac
# account fails closed when the sidecar cannot import the SDK.
FROM python:${PYTHON_VERSION}-slim-bookworm AS sidecar
COPY --from=ghcr.io/astral-sh/uv:0.12.15 /uv /bin/uv
ENV UV_LINK_MODE=copy UV_PYTHON_DOWNLOADS=never UV_COMPILE_BYTECODE=1
ARG UV_EXTRAS=""
WORKDIR /lock
COPY joseph-execution-engine/pyproject.toml joseph-execution-engine/uv.lock ./
RUN --mount=type=cache,target=/root/.cache/uv \
    set -eu; \
    uv venv --python /usr/local/bin/python3 /opt/joseph/sidecar; \
    case " ${UV_EXTRAS} " in \
      *sinopac*) \
        uv export --frozen --no-dev --no-emit-project --extra sinopac \
          --format requirements.txt -o all.txt; \
        awk '/^shioaji==/ {keep = 1} keep {print} keep && !/\\$/ {exit}' \
          all.txt > shioaji.txt; \
        test -s shioaji.txt; \
        uv pip install --python /opt/joseph/sidecar/bin/python \
          --require-hashes --no-deps -r shioaji.txt; \
        /opt/joseph/sidecar/bin/python -c "import shioaji";; \
    esac

FROM python:${PYTHON_VERSION}-slim-bookworm
ARG UV_EXTRAS=""
LABEL org.opencontainers.image.title="joseph-rust-execution-engine" \
      org.opencontainers.image.description="Joseph Rust Execution service: risk gateway, OMS, paper/shadow/live trading, audit and kill switch" \
      org.opencontainers.image.licenses="MIT"
# The same non-root UID as the Python image, so both can own the
# /app/var volume (SQLite files of an opt-in SQLite deployment).
RUN useradd --system --uid 10001 --create-home --home-dir /home/joseph joseph \
 && mkdir -p /app/var && chown joseph:joseph /app/var
WORKDIR /app
COPY --from=build /source/target/release/joseph-execution-engine /usr/local/bin/
COPY --from=sidecar /opt/joseph/sidecar /opt/joseph/sidecar
COPY joseph-execution-engine/src/joseph_execution/adapters/brokers/shioaji_sidecar.py /opt/joseph/
COPY joseph-execution-engine/LICENSE /app/LICENSE
# JOSEPH_DATABASE_URL: Compose points it at PostgreSQL; the SQLite default
# matches the Python image (four slashes: an absolute path on the volume).
# SJ_LOG_PATH: the SDK's log file, on the writable volume.
ENV JOSEPH_EXECUTION_BIND=0.0.0.0:8100 \
    JOSEPH_DATABASE_URL=sqlite:////app/var/execution.db \
    JOSEPH_SINOPAC_SIDECAR="/opt/joseph/sidecar/bin/python /opt/joseph/shioaji_sidecar.py" \
    SJ_LOG_PATH=/app/var/shioaji.log
USER joseph
EXPOSE 8100
VOLUME ["/app/var"]
# The same probe as the Python image (the image has no curl).
HEALTHCHECK --interval=15s --timeout=3s --start-period=30s --retries=5 \
  CMD ["python", "-c", "import sys, urllib.request; sys.exit(0 if urllib.request.urlopen('http://127.0.0.1:8100/health', timeout=2).status == 200 else 1)"]
# Commands: serve (default), migrate, handover-report.
ENTRYPOINT ["joseph-execution-engine"]
CMD ["serve"]
