# Joseph platform task runner. `make help` lists targets.
# Requires: uv (Python 3.12+), Node 20.11+ with corepack (pnpm 10), and a
# Rust toolchain for the market engine's `rust` extra (the built-in indicators).

SHELL := /bin/bash
# Each uv project owns its .venv; do not inherit a sibling's activated one.
unexport VIRTUAL_ENV
# Shell startup hooks may reactivate a venv after make filters its environment.
UV := env -u VIRTUAL_ENV uv
# corepack fetches the pnpm pinned in package.json without a prompt.
export COREPACK_ENABLE_DOWNLOAD_PROMPT := 0
ME := joseph-market-engine
EE := joseph-execution-engine
TERM_DIR := joseph-terminal
# Local-only tokens, equal to the execution engine's development defaults;
# override them on the command line, e.g. `make dev DEV_TOKEN=...`.
DEV_TOKEN ?= dev-local-token
SERVICE_TOKEN ?= dev-service-token
# Market-data settings only; execution credentials stay in the execution service.
MARKET_ENV_FILE ?= $(if $(wildcard deploy/.env),$(abspath deploy/.env),)

.PHONY: help setup dev dev-market dev-execution dev-web lint typecheck \
        test test-python test-terminal test-system test-e2e test-network \
        test-sandbox \
        contracts openapi ci plugins script-runner images compose-up \
        compose-up-rust compose-down clean

help: ## Show targets
	@grep -E '^[a-z-]+:.*## ' $(MAKEFILE_LIST) | awk -F':.*## ' '{printf "  %-16s %s\n", $$1, $$2}'

setup: ## Install every dependency (locked versions)
	cd $(ME) && $(UV) sync --frozen --extra rust
	cd $(EE) && $(UV) sync --frozen
	cd system-tests && $(UV) sync --frozen
	cd $(TERM_DIR) && pnpm install --frozen-lockfile

dev-market: ## Run the market engine on :8000 (selected real data feeds)
	cd $(ME) && mkdir -p var && \
	JOSEPH_DEV_TOKENS=$(DEV_TOKEN):tenant-01:user-01 \
	JOSEPH_SERVICE_TOKEN=$(SERVICE_TOKEN) \
	JOSEPH_MARKET_ENV_FILE="$(MARKET_ENV_FILE)" \
	$(UV) run uvicorn joseph.bootstrap:create_application --factory --port 8000

dev-execution: ## Run the execution engine on :8100 (paper trading; LIVE off)
	cd $(EE) && mkdir -p var && \
	JOSEPH_DEV_TOKENS=$(DEV_TOKEN):tenant-01:user-01 \
	JOSEPH_SERVICE_TOKEN=$(SERVICE_TOKEN) JOSEPH_MARKET_GATEWAY=http \
	JOSEPH_MARKET_URL=http://localhost:8000 \
	$(UV) run uvicorn joseph_execution.bootstrap:create_application --factory --port 8100

dev-web: ## Run the terminal on :3000 against the local engines
	cd $(TERM_DIR) && \
	NEXT_PUBLIC_MARKET_API_URL=http://localhost:8000 \
	NEXT_PUBLIC_MARKET_WS_URL=ws://localhost:8000 \
	NEXT_PUBLIC_EXECUTION_API_URL=http://localhost:8100 \
	NEXT_PUBLIC_EXECUTION_WS_URL=ws://localhost:8100 \
	NEXT_PUBLIC_DEV_TOKEN=$(DEV_TOKEN) pnpm dev

# Job control gives each service its own process group, including descendants
# such as uvicorn and Next.js. Reap every group on failure or interruption.
dev: ## Run all three services (Ctrl-C stops them)
	@set -m; \
	pids=(); \
	trap 'trap "" INT TERM; kill -TERM -- "$${pids[@]/#/-}" 2>/dev/null || true; wait || true' EXIT; \
	trap 'trap "" INT TERM; exit 130' INT; \
	trap 'trap "" INT TERM; exit 143' TERM; \
	$(MAKE) --no-print-directory dev-market & pids+=($$!); \
	$(MAKE) --no-print-directory dev-execution & pids+=($$!); \
	$(MAKE) --no-print-directory dev-web & pids+=($$!); \
	wait -n "$${pids[@]}"; exit $$?

# Google Python style per project: formatter, ruff, pydoclint and the GPY
# checks of test_code_standards.py (docs/standards/CODING_STANDARDS.md).
PY_STYLE = $(UV) run ruff format --check $(1) && $(UV) run ruff check $(1) && \
	$(UV) run pydoclint -q $(1) && \
	$(UV) run pytest -q -p no:cacheprovider $(2)

lint: ## Format checks and Google-style linters on every project
	cd $(ME) && $(call PY_STYLE,src tests scripts,tests/architecture/test_code_standards.py)
	cd $(EE) && $(call PY_STYLE,src tests scripts,tests/architecture/test_code_standards.py)
	cd system-tests && $(call PY_STYLE,tests launchers,tests/test_code_standards.py)
	cd $(TERM_DIR) && pnpm format:check && pnpm lint

typecheck: ## mypy --strict and tsc
	cd $(ME) && $(UV) run mypy
	cd $(EE) && $(UV) run mypy
	cd system-tests && $(UV) run mypy
	cd $(TERM_DIR) && pnpm typecheck

test-python: ## Unit/integration/contract/architecture/security/chaos/property (both engines)
	cd $(ME) && $(UV) run pytest
	cd $(EE) && $(UV) run pytest
	cd joseph-candles && $(UV) run pytest -q -p no:cacheprovider

test-terminal: ## Vitest (unit, component, contract, architecture) + boundary/secret/license scans
	cd $(TERM_DIR) && pnpm contracts:check && pnpm test && pnpm arch:check && pnpm secrets:scan && pnpm licenses:check

test-system: ## Cross-service system tests (boots both engines)
	cd system-tests && $(UV) run pytest

test-e2e: ## Browser system tests + accessibility (DEMO mode)
	cd $(TERM_DIR) && pnpm build && pnpm test:e2e

test-network: ## Opt-in live venue tests against real public APIs
	cd $(ME) && JOSEPH_NETWORK_TESTS=1 $(UV) run pytest tests/network

test-sandbox: ## Opt-in testnet order round trips (needs JOSEPH_SANDBOX_<VENUE>_* keys)
	cd $(EE) && JOSEPH_SANDBOX_TESTS=1 $(UV) run pytest -m sandbox tests/sandbox -s

test: test-python test-terminal test-system test-e2e ## Every offline test tier

contracts: ## Regenerate TypeScript types from JSON Schemas
	cd $(TERM_DIR) && pnpm contracts:gen

openapi: ## Regenerate OpenAPI documents from both engines
	cd $(ME) && $(UV) run python scripts/export_openapi.py
	cd $(EE) && $(UV) run python scripts/export_openapi.py

ci: lint typecheck test ## Everything CI runs
	cd $(ME) && $(UV) run python scripts/export_openapi.py --check
	cd $(EE) && $(UV) run python scripts/export_openapi.py --check

# Optional script plugin packages (joseph.scripts entry points):
# space-separated pip requirements,
# installed without their dependencies (list every package a plugin
# needs). Local paths are relative to this directory, e.g.
#   make plugins PLUGIN_REQUIREMENTS="-e ../my-scripts"
# `uv sync` (and so `make setup`) removes them again; `uv run` keeps them.
PLUGIN_REQUIREMENTS ?=

plugins: ## Install script plugin packages (joseph.scripts entry points) into the market engine (PLUGIN_REQUIREMENTS="...")
	@test -n '$(PLUGIN_REQUIREMENTS)' || { \
	  echo 'Set PLUGIN_REQUIREMENTS, e.g. make plugins PLUGIN_REQUIREMENTS="-e ../my-scripts"' >&2; \
	  exit 2; }
	$(UV) pip install --python $(ME)/.venv/bin/python --no-deps $(PLUGIN_REQUIREMENTS)
	$(ME)/.venv/bin/python -m joseph.scripts.catalog --check

# The market image takes PLUGIN_REQUIREMENTS too (git URLs or index
# names: local paths lie outside the build context). An exported
# PLUGIN_GIT_TOKEN reaches the build as a BuildKit secret and a running
# ssh-agent through --ssh (git+ssh:// URLs); IMAGE_LICENSES sets the
# licence label. Make splits function arguments at commas, so the comma
# inside --secret comes from $(comma).
comma := ,
MARKET_BUILD_ARGS = \
	$(if $(PLUGIN_REQUIREMENTS),--build-arg PLUGIN_REQUIREMENTS='$(PLUGIN_REQUIREMENTS)') \
	$(if $(PLUGIN_GIT_TOKEN),--secret id=plugin_git_token$(comma)env=PLUGIN_GIT_TOKEN) \
	$(if $(and $(PLUGIN_REQUIREMENTS),$(SSH_AUTH_SOCK)),--ssh default) \
	$(if $(IMAGE_LICENSES),--build-arg IMAGE_LICENSES='$(IMAGE_LICENSES)')

SCRIPT_RUNNER_IMAGE ?= joseph-python-runner:1

script-runner: ## Build the isolated Python script executor with the broker emulator and the Rust built-ins (requires Docker)
	docker build -f $(ME)/script-runner/Dockerfile -t $(SCRIPT_RUNNER_IMAGE) .

images: ## Build the three production container images (PLUGIN_REQUIREMENTS for the market image)
	docker build $(strip $(MARKET_BUILD_ARGS) -f $(ME)/Dockerfile -t joseph-market-engine:local .)
	docker build -t joseph-execution-engine:local $(EE)
	docker build -t joseph-terminal:local $(TERM_DIR)

# Extra compose files of compose-up (-f deploy/<overlay>.yml ...).
COMPOSE_OVERLAYS ?=
# The Rust Market and Rust Execution services in place of the Python ones.
RUST_STACK_OVERLAYS := -f deploy/docker-compose.rust-market-service.yml \
	-f deploy/docker-compose.rust-execution.yml

compose-up: ## Build and run the full stack with PostgreSQL in containers (needs deploy/.env)
	@set -euo pipefail; \
	compose=(docker compose -f deploy/docker-compose.yml $(COMPOSE_OVERLAYS) --env-file deploy/.env); \
	settings="$$("$${compose[@]}" config --environment | \
	  sed -n -e '/^JOSEPH_SCRIPT_RUNTIME=/p' -e '/^JOSEPH_DOCKER_SOCKET=/p' \
	  -e '/^DOCKER_GID=/p' -e '/^JOSEPH_SCRIPT_RUNNER_IMAGE=/p')"; \
	runtime=disabled; socket=/var/run/docker.sock; group=; image=joseph-python-runner:1; \
	while IFS='=' read -r key value; do \
	  case "$$key" in \
	    JOSEPH_SCRIPT_RUNTIME) runtime="$${value:-disabled}" ;; \
	    JOSEPH_DOCKER_SOCKET) socket="$${value:-/var/run/docker.sock}" ;; \
	    DOCKER_GID) group="$$value" ;; \
	    JOSEPH_SCRIPT_RUNNER_IMAGE) image="$${value:-joseph-python-runner:1}" ;; \
	  esac; \
	done <<< "$$settings"; \
	case "$$runtime" in \
	  docker) \
	    if [ -z "$$group" ]; then group="$$(stat -c '%g' "$$socket")"; fi; \
	    export DOCKER_GID="$$group"; \
	    $(MAKE) --no-print-directory script-runner SCRIPT_RUNNER_IMAGE="$$image"; \
	    compose+=(-f deploy/docker-compose.scripts.yml) ;; \
	  disabled) ;; \
	  *) echo 'JOSEPH_SCRIPT_RUNTIME must be disabled or docker' >&2; exit 2 ;; \
	esac; \
	"$${compose[@]}" up -d --build --wait

# The scripts overlay (JOSEPH_SCRIPT_RUNTIME=docker) wires the Rust Market
# service to the runner exactly as the Python one.
# Back to Python: make compose-up (recreates market and execution).
compose-up-rust: ## Build and run the full Rust stack (Rust Market + Rust Execution + web + PostgreSQL)
	$(MAKE) --no-print-directory compose-up COMPOSE_OVERLAYS="$(RUST_STACK_OVERLAYS)"

compose-down: ## Stop the container stack (volumes kept)
	docker compose -f deploy/docker-compose.yml --env-file deploy/.env down

clean: ## Remove local databases and build output
	rm -rf $(ME)/var $(EE)/var $(TERM_DIR)/apps/web/.next
