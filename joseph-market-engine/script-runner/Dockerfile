# syntax=docker/dockerfile:1.7
# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT
# The isolated Python script runner. Build from the repository root, so the
# broker emulator strategies run on (crates/backtest-py) compiles into it:
#   docker build -f joseph-market-engine/script-runner/Dockerfile \
#     -t joseph-python-runner:1 .
# Dockerfile.dockerignore next to this file limits the context to the Cargo
# workspace and the two Python sources the runner needs.

# joseph_backtest, the TradingView-style broker emulator every strategy runs
# on, as a stable-ABI wheel. Only the wheel leaves this stage; the Rust
# toolchain and compiler stay behind.
FROM python:3.12-slim-bookworm AS backtest
COPY --from=ghcr.io/astral-sh/uv:0.12.15 /uv /bin/uv
COPY --from=rust:1.94-slim-bookworm /usr/local/rustup /usr/local/rustup
COPY --from=rust:1.94-slim-bookworm /usr/local/cargo /usr/local/cargo
ENV RUSTUP_HOME=/usr/local/rustup \
    CARGO_HOME=/usr/local/cargo \
    PATH=/usr/local/cargo/bin:$PATH \
    UV_PYTHON_DOWNLOADS=never \
    MATURIN_PEP517_ARGS=--locked
RUN apt-get update \
 && apt-get install -y --no-install-recommends gcc libc6-dev \
 && rm -rf /var/lib/apt/lists/*
# Optional cap on parallel rustc jobs, for shared build hosts.
ARG CARGO_BUILD_JOBS
WORKDIR /source
COPY Cargo.toml Cargo.lock ./
COPY crates/ crates/
RUN --mount=type=cache,target=/root/.cache/uv \
    uv build --wheel --out-dir /wheels crates/backtest-py

FROM python:3.12-slim-bookworm
WORKDIR /runner
COPY joseph-market-engine/src/joseph/scripts/worker.py /runner/worker.py
COPY joseph-market-engine/src/joseph_script /usr/local/lib/python3.12/site-packages/joseph_script
RUN --mount=type=bind,from=backtest,source=/wheels,target=/wheels \
    pip install --no-cache-dir --no-deps --no-compile /wheels/*.whl \
 && python -I -c "import joseph_backtest"
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
USER 65534:65534
ENTRYPOINT ["python", "-I", "/runner/worker.py"]
