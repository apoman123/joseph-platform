# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

r"""Opens every vault envelope of an Execution database with Python's vault.

Run it with the Execution service's interpreter so it uses that service's
vault (``joseph_execution.adapters.vault``)::

    JOSEPH_VAULT_MASTER_KEY=... joseph-execution-engine/.venv/bin/python \\
        tools/rehearsal/vault_check.py sqlite:////path/execution.db

It prints JSON: envelopes opened and refused, and a digest of every opened
credential (field names and a hash of the values), so two runs can be
compared without printing a secret.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
import sys

import sqlalchemy as sa
from joseph_execution.adapters import vault


def main() -> int:
    """Opens the envelopes of the database named on the command line.

    Returns:
        Process exit code: 0 when every envelope opened.
    """
    engine = sa.create_engine(sys.argv[1])
    key = base64.b64decode(os.environ["JOSEPH_VAULT_MASTER_KEY"])
    box = vault.AesGcmVault(key)
    opened = 0
    refused = []
    digests = {}
    with engine.connect() as conn:
        rows = conn.execute(
            sa.text("SELECT credential_id, envelope FROM credentials")
        ).all()
    for credential_id, envelope in rows:
        try:
            fields = box.open(json.loads(str(envelope)))
        except Exception:  # noqa: BLE001 - every refusal is reported.
            refused.append(credential_id)
            continue
        opened += 1
        canonical = json.dumps(fields, sort_keys=True).encode()
        digests[credential_id] = {
            "fields": sorted(fields),
            "sha256": hashlib.sha256(canonical).hexdigest(),
        }
    sys.stdout.write(
        json.dumps(
            {"opened": opened, "refused": refused, "digests": digests},
            sort_keys=True,
        )
        + "\n"
    )
    return 0 if not refused else 1


if __name__ == "__main__":
    sys.exit(main())
