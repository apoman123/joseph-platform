# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Writes the Pine v6 built-in signature table for the joseph-pine checker.

TradingView's Pine Script v6 reference page is a JavaScript app; its data is
one webpack chunk holding an object literal with the sections ``functions``,
``methods``, ``variables`` and ``constants`` (see
``docs/migration/opentern-study/02-builtins-coverage.md``, "How the reference
list was obtained"). This script reads that chunk without running any
JavaScript, keeps only names, parameter names, the qualified types each
parameter accepts and the returned types, and writes the compact table
``crates/pine/src/check/v6.sigs`` that ``crates/pine/src/check`` embeds.
Descriptions, remarks and examples are dropped.

Download the chunk, then run the script from the repository root::

    curl -sSL --compressed -o /tmp/pine-ref.js \
        https://static.tradingview.com/static/bundles/11967.f052e1615089996eccf6.js
    python3 tools/pine_reference_signatures.py /tmp/pine-ref.js \
        crates/pine/src/check/v6.sigs

Line format (fields separated by a tab):

- ``f <name> <returns> <params>``: one function overload. ``<params>`` is a
  ``;``-separated list of ``<name>[?]=<types>``; ``?`` marks an optional
  parameter and ``<types>`` is a ``,``-separated list of ``<type>@<q>``,
  where ``<q>`` is the strongest qualifier accepted (``c`` const, ``i``
  input, ``s`` simple, ``S`` series; weaker ones are implied) or ``-`` for
  reference types. Generic placeholders keep TradingView's display text in
  angle brackets (``<elem>``, ``<value>``, ``<key>``, ``<any>``).
- ``m <name> <function> <this type>``: a method and the function it calls.
- ``v <name> <type>`` and ``k <name> <type>``: a variable and a constant.
"""

from __future__ import annotations

import re
import sys
from typing import Any

QUALS = ["const", "input", "simple", "series"]
LETTER = {"const": "c", "input": "i", "simple": "s", "series": "S"}
IDENT = re.compile(r"[A-Za-z_$][\w$.]*")
NUM = re.compile(r"-?\d+(\.\d+)?")


class Reader:
    """Reads a JavaScript object literal into Python values."""

    def __init__(self, src: str, pos: int) -> None:
        """Starts reading ``src`` at ``pos``.

        Args:
            src: The JavaScript source.
            pos: Where the literal starts.
        """
        self.src = src
        self.pos = pos

    def ws(self) -> None:
        """Skips white space."""
        while self.pos < len(self.src) and self.src[self.pos] in " \n\t\r":
            self.pos += 1

    def string(self) -> str:
        """Reads a quoted string or template literal.

        Returns:
            The string's text.
        """
        src = self.src
        q = src[self.pos]
        self.pos += 1
        out = []
        while True:
            c = src[self.pos]
            if c == "\\":
                n = src[self.pos + 1]
                if n == "u":
                    out.append(chr(int(src[self.pos + 2 : self.pos + 6], 16)))
                    self.pos += 6
                    continue
                out.append({"n": "\n", "t": "\t"}.get(n, n))
                self.pos += 2
            elif c == q:
                self.pos += 1
                return "".join(out)
            elif q == "`" and c == "$" and src[self.pos + 1] == "{":
                depth = 0
                while True:
                    if src[self.pos] == "{":
                        depth += 1
                    elif src[self.pos] == "}":
                        depth -= 1
                        if depth == 0:
                            self.pos += 1
                            break
                    self.pos += 1
            else:
                out.append(c)
                self.pos += 1

    def value(self) -> Any:
        """Reads one value; calls and identifiers become ``None``.

        Returns:
            The value.
        """
        self.ws()
        c = self.src[self.pos]
        if c == "{":
            return self.obj()
        if c == "[":
            return self.arr()
        if c in "\"'`":
            return self.string()
        if c == "!":
            self.pos += 2
            return self.src[self.pos - 1] == "0"
        m = NUM.match(self.src, self.pos)
        if m:
            self.pos = m.end()
            return float(m.group(0))
        if self.src.startswith("void 0", self.pos):
            self.pos += 6
        else:
            self.skip_name()
        return None

    def obj(self) -> dict[str, Any]:
        """Reads an object literal.

        Returns:
            The object.
        """
        self.pos += 1
        out = {}
        while True:
            self.ws()
            if self.src[self.pos] == "}":
                self.pos += 1
                return out
            if self.src[self.pos] in "\"'":
                key = self.string()
            else:
                m = IDENT.match(self.src, self.pos)
                key = m.group(0)
                self.pos = m.end()
            self.ws()
            self.pos += 1  # ':'
            out[key] = self.value()
            self.ws()
            if self.src[self.pos] == ",":
                self.pos += 1

    def arr(self) -> list[Any]:
        """Reads an array literal.

        Returns:
            The array.
        """
        self.pos += 1
        out = []
        while True:
            self.ws()
            if self.src[self.pos] == "]":
                self.pos += 1
                return out
            out.append(self.value())
            self.ws()
            if self.src[self.pos] == ",":
                self.pos += 1

    def skip_name(self) -> None:
        """Skips an identifier and, when it is called, its arguments."""
        src = self.src
        m = IDENT.match(src, self.pos)
        self.pos = m.end()
        self.ws()
        if self.pos >= len(src) or src[self.pos] != "(":
            return
        depth = 0
        while True:
            ch = src[self.pos]
            if ch in "\"'`":
                self.string()
                continue
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
                if depth == 0:
                    self.pos += 1
                    return
            self.pos += 1


def compact(types: list[str], display: str) -> str:
    """Returns the accepted types of a parameter in the table's notation.

    Args:
        types: TradingView's ``allowedTypeIDs``.
        display: TradingView's ``displayType``, used for generic parameters.

    Returns:
        A ``,``-separated list of ``type@qualifier``.
    """
    if not types:
        if "array's elements" in display or "matrix's elements" in display:
            return "<elem>@S"
        if "map's elements" in display:
            return "<mapitem>@S"
        if display in ("<array_type>", "<matrix_type>"):
            return "<elem>@S"
        if "enum" in display:
            q = display.split(maxsplit=1)[0]
            return f"enum@{LETTER.get(q, 'S')}"
        return "<any>@S"
    strongest: dict[str, str] = {}
    order: list[str] = []
    for t in types:
        parts = t.split(" ", 1)
        if len(parts) == 2 and parts[0] in QUALS:
            q, base = parts
        else:
            q, base = "", t
        if base not in strongest:
            order.append(base)
            strongest[base] = q
        elif q and (
            not strongest[base] or QUALS.index(q) > QUALS.index(strongest[base])
        ):
            strongest[base] = q
    return ",".join(
        f"{b.replace(' ', '')}@{LETTER.get(strongest[b], '-')}" for b in order
    )


def returned(entry: dict[str, Any]) -> str:
    """Returns an overload's returned type in the table's notation.

    Args:
        entry: The function or method entry.

    Returns:
        The type, ``<elem>``-style placeholders for generics.
    """
    rt = entry.get("returnedTypes") or []
    text = rt[0] if rt else entry["syntax"][0].split("→")[-1].strip()
    text = text.replace("<type>", "<elem>").replace("<value_type>", "<value>")
    text = text.replace("<matrix_type>", "<elem>").replace(
        "<keyType, valueType>", "<key,value>"
    )
    text = text.replace("array<>", "array<elem>").replace(
        "matrix<>", "matrix<elem>"
    )
    if text.startswith("["):
        return (
            "["
            + ",".join(
                x.strip().replace(" ", "@") for x in text[1:-1].split(",")
            )
            + "]"
        )
    return text.replace(" ", "@")


def main(src_path: str, out_path: str) -> None:
    """Reads the chunk at ``src_path`` and writes the table to ``out_path``.

    Args:
        src_path: The downloaded reference chunk.
        out_path: The signature table to write.
    """
    with open(src_path, encoding="utf-8") as f:
        src = f.read()
    data = Reader(src, src.find("const s={") + len("const s=")).value()
    lines = [
        "# Pine Script v6 built-in signatures: names, parameters and types",
        "# only, generated from TradingView's reference by",
        "# tools/pine_reference_signatures.py.",
    ]
    for f in data["functions"]:
        params = []
        for a in f.get("args", []):
            opt = "" if a.get("required") else "?"
            name = a["name"].replace(" ", "")
            types = compact(
                a.get("allowedTypeIDs") or [], a.get("displayType", "")
            )
            params.append(f"{name}{opt}={types}")
        lines.append(f"f\t{f['name']}\t{returned(f)}\t{';'.join(params)}")
    for m in data["methods"]:
        this = ",".join(t.replace(" ", "@") for t in (m.get("thisType") or []))
        lines.append(f"m\t{m['name']}\t{m['originalName']}\t{this}")
    for prefix, section, default in (
        ("v", "variables", "series float"),
        ("k", "constants", "const string"),
    ):
        for v in data[section]:
            ty = (v.get("type") or default).replace(" ", "@")
            lines.append(f"{prefix}\t{v['name']}\t{ty}")
    seen = set()
    unique = []
    for line in lines:
        if line not in seen:
            seen.add(line)
            unique.append(line)
    with open(out_path, "w", encoding="utf-8") as f:
        f.write("\n".join(unique) + "\n")


if __name__ == "__main__":
    main(sys.argv[1], sys.argv[2])
