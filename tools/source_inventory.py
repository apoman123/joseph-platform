# Copyright 2026 Joseph Platform contributors
# SPDX-License-Identifier: AGPL-3.0-only

"""Generates file-level source evidence for the OpenTern migration review."""

from __future__ import annotations

import argparse
import csv
import hashlib
import json
import pathlib
import re
import subprocess
import sys
from collections.abc import Iterator

_ROOT = pathlib.Path(__file__).resolve().parents[1]
_TRADEX_CHANGE = "f446765f48aa30cf739be96344022085e63011de"
_TRADEX_DIR = "joseph-terminal/third_party/tradex/"
_SPDX = re.compile(
    r"^(?:#|//|\*|<!--|/\*)[ \t]*SPDX-License-Identifier:[ \t]*([^\r\n]+)",
    re.MULTILINE,
)


def _git(*args: str) -> bytes:
    """Runs a read-only Git command in the project checkout.

    Args:
        *args: One Git subcommand and its arguments, as strings.

    Returns:
        The unmodified stdout bytes from Git.

    Raises:
        subprocess.CalledProcessError: If Git rejects the command.
    """
    # Git commands are selected here. The caller's ref is passed after
    # --end-of-options and tracked paths are passed after --.
    return subprocess.check_output(  # noqa: S603
        ["git", "--literal-pathspecs", *args],  # noqa: S607
        cwd=_ROOT,
    )


def _tree(ref: str) -> dict[str, tuple[str, str, str]]:
    """Lists the contents of a pinned commit without reading working files.

    Args:
        ref: A Git commit hash or resolved revision.

    Returns:
        A mapping from tracked path to Git mode, object type and object hash.

    Raises:
        subprocess.CalledProcessError: If the revision is unavailable.
    """
    objects = {}
    for entry in _git("ls-tree", "-rz", ref).split(b"\x00"):
        if entry:
            header, name = entry.split(b"\t", 1)
            mode, kind, sha = header.decode("ascii").split()
            objects[name.decode("utf-8", errors="surrogateescape")] = (
                mode,
                kind,
                sha,
            )
    return objects


def _inventory(ref: str) -> Iterator[tuple[str, ...]]:
    """Yields one source review row per file in a chosen Joseph commit.

    Args:
        ref: Git commit hash at or after the recorded TradeX integration.

    Yields:
        Path, mode, hash, parent hash, integration hash, snapshot match,
        latest path change and SPDX notice. Empty fields mean evidence absent.

    Raises:
        subprocess.CalledProcessError: If a required Git object is missing.
        ValueError: If the saved TradeX inventory is malformed.
    """
    before = _tree(f"{_TRADEX_CHANGE}^")
    integration = _tree(_TRADEX_CHANGE)
    manifest = json.loads(_git("show", f"{ref}:{_TRADEX_DIR}UPSTREAM.json"))
    for path, (mode, kind, sha) in _tree(ref).items():
        before_sha = before.get(path, ("", "", ""))[2]
        integration_sha = integration.get(path, ("", "", ""))[2]
        expected = manifest["files"].get(path.removeprefix(_TRADEX_DIR))
        match = ""
        spdx = ""
        if kind == "blob" and mode != "120000":
            data = _git("cat-file", "blob", sha)
            if path.startswith(_TRADEX_DIR) and expected:
                if hashlib.sha256(data).hexdigest() == expected:
                    match = "exact"
                else:
                    attr = _git(
                        "check-attr", f"--source={ref}", "-z", "eol", "--", path
                    )
                    crlf = data.replace(b"\r\n", b"\n").replace(b"\n", b"\r\n")
                    match = (
                        "checkout-crlf"
                        if attr.endswith(b"\x00crlf\x00")
                        and hashlib.sha256(crlf).hexdigest() == expected
                        else "changed"
                    )
            head = data[:2048]
            if b"\x00" not in head:
                notice = _SPDX.search(head.decode("utf-8", errors="replace"))
                if notice:
                    spdx = (
                        notice.group(1)
                        .removesuffix("*/")
                        .removesuffix("-->")
                        .strip()
                    )
        change = _git("log", "-1", "--format=%H", ref, "--", path)
        latest = change.decode("ascii").strip()
        yield path, mode, sha, before_sha, integration_sha, match, latest, spdx


def main() -> None:
    """Writes a deterministic CSV of committed source evidence to stdout.

    Returns:
        None. Streams CSV rows for the supplied Git revision or HEAD.

    Raises:
        subprocess.CalledProcessError: If required Git objects are missing.
        ValueError: If the pinned TradeX manifest cannot be decoded.
    """
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ref", default="HEAD", help="Joseph commit to review")
    options = parser.parse_args()
    revision = _git(
        "rev-parse", "--verify", "--end-of-options", f"{options.ref}^{{commit}}"
    )
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        (
            "path",
            "git_mode",
            "blob_at_ref",
            "blob_before_tradex",
            "blob_at_tradex",
            "tradex_snapshot_sha256",
            "latest_path_change",
            "spdx_notice",
        )
    )
    writer.writerows(_inventory(revision.decode("ascii").strip()))


if __name__ == "__main__":
    main()
