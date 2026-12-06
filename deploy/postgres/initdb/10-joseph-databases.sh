#!/bin/sh
# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT
#
# Creates the Market and Execution databases on the first start of the
# postgres-data volume (docker-entrypoint-initdb.d; later starts skip it).
# Each engine gets its own login role owning its own database, and neither
# role can connect to the other's database: the Execution database holds
# the vault envelopes and the audit chains. Passwords come from deploy/.env
# through the postgres service's environment. To change one later:
#   docker compose exec postgres psql -U postgres \
#     -c "ALTER ROLE joseph_market PASSWORD '<new>'"
set -eu

for name in JOSEPH_MARKET_DB_PASSWORD JOSEPH_EXECUTION_DB_PASSWORD; do
  eval "value=\${${name}:-}"
  if [ -z "${value}" ]; then
    echo "${name} is empty: set it in deploy/.env" >&2
    exit 1
  fi
done

psql --no-psqlrc --set ON_ERROR_STOP=1 --username "${POSTGRES_USER:-postgres}" \
  --dbname postgres \
  --set market_password="${JOSEPH_MARKET_DB_PASSWORD}" \
  --set execution_password="${JOSEPH_EXECUTION_DB_PASSWORD}" <<'SQL'
CREATE ROLE joseph_market LOGIN PASSWORD :'market_password';
CREATE ROLE joseph_execution LOGIN PASSWORD :'execution_password';
CREATE DATABASE joseph_market OWNER joseph_market;
CREATE DATABASE joseph_execution OWNER joseph_execution;
REVOKE ALL ON DATABASE joseph_market FROM PUBLIC;
REVOKE ALL ON DATABASE joseph_execution FROM PUBLIC;
GRANT CONNECT, TEMPORARY ON DATABASE joseph_market TO joseph_market;
GRANT CONNECT, TEMPORARY ON DATABASE joseph_execution TO joseph_execution;
SQL
