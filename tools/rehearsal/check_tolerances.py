# Copyright 2026 apoman123
# SPDX-License-Identifier: MIT

"""Checks benchmark results against the migration's performance tolerances.

Each rule in ``tolerances.json`` names a metric of one benchmark target, a
path into a run of ``perf.py`` (``typical_ms.p95``), and one or more
limits on the median over the runs:

* ``max_ratio``: Rust against Python on the same data and hardware. For
  ``"better": "lower"`` the Rust median must not exceed the Python median
  times the ratio; for ``"higher"`` it must reach at least the Python
  median divided by it. ``min_slack`` widens a "lower" bound to at least
  the Python median plus that many units, for metrics measured in whole
  milliseconds.
* ``max_value`` / ``min_value``: an absolute bound on the Rust median.
* ``baseline_slack``: with ``--baseline``, the Rust median against the
  Rust median of an earlier results file, as a fraction (0.25 allows 25 %
  worse).

Run it with one or more results files::

    python3 tools/rehearsal/check_tolerances.py \
        $JOSEPH_REHEARSAL_DATA/perf/*/results.json

It prints a table and exits 1 when a rule fails.
"""

from __future__ import annotations

import argparse
import json
import pathlib
import statistics
import sys
from collections.abc import Mapping
from collections.abc import Sequence
from typing import Any

TOLERANCES = pathlib.Path(__file__).with_name("tolerances.json")
"""Default rules."""


def metric(run: Mapping[str, Any], path: str) -> float | None:
    """Reads a dotted path from a run.

    Args:
        run: One run of ``perf.py``.
        path: Dotted path such as ``typical_ms.p95``.

    Returns:
        The value, or ``None`` when missing.
    """
    value: Any = run
    for part in path.split("."):
        if not isinstance(value, Mapping) or part not in value:
            return None
        value = value[part]
    return float(value)


def summary(runs: Sequence[Mapping[str, Any]], path: str) -> dict[str, float]:
    """Summarizes a metric over runs.

    Args:
        runs: Runs of one service.
        path: Metric path.

    Returns:
        Median, coefficient of variation and the number of runs.
    """
    values = [v for v in (metric(r, path) for r in runs) if v is not None]
    if not values:
        return {"median": float("nan"), "cv": float("nan"), "n": 0}
    mean = statistics.fmean(values)
    spread = statistics.stdev(values) if len(values) > 1 else 0.0
    return {
        "median": statistics.median(values),
        "cv": spread / mean if mean else 0.0,
        "n": len(values),
    }


def evaluate(
    rule: Mapping[str, Any],
    runs: Mapping[str, Sequence[Mapping[str, Any]]],
    baseline: Mapping[str, Sequence[Mapping[str, Any]]] | None,
) -> dict[str, Any]:
    """Evaluates one rule.

    Args:
        rule: Rule from ``tolerances.json``.
        runs: Runs by service.
        baseline: Runs by service of the baseline results, if any.

    Returns:
        The medians, the limits applied and whether the rule passed.
    """
    path = rule["metric"]
    rust = summary(runs.get("rust", []), path)
    python = summary(runs.get("python", []), path)
    lower = rule.get("better", "lower") == "lower"
    failures = []
    if "max_ratio" in rule and python["n"]:
        bound = max(
            python["median"] * rule["max_ratio"],
            python["median"] + rule.get("min_slack", 0.0),
        )
        if not lower:
            bound = python["median"] / rule["max_ratio"]
        if (rust["median"] > bound) if lower else (rust["median"] < bound):
            failures.append(f"ratio bound {bound:.3f}")
    if "max_value" in rule and rust["median"] > rule["max_value"]:
        failures.append(f"max {rule['max_value']}")
    if "min_value" in rule and rust["median"] < rule["min_value"]:
        failures.append(f"min {rule['min_value']}")
    if baseline is not None and "baseline_slack" in rule:
        base = summary(baseline.get("rust", []), path)
        if base["n"]:
            factor = 1 + rule["baseline_slack"]
            bound = (
                base["median"] * factor if lower else base["median"] / factor
            )
            if (rust["median"] > bound) if lower else (rust["median"] < bound):
                failures.append(f"baseline bound {bound:.3f}")
    return {
        "metric": path,
        "rust": rust,
        "python": python,
        "passed": not failures and rust["n"] > 0,
        "failures": failures or ([] if rust["n"] else ["no data"]),
    }


def main() -> int:
    """Checks every results file named on the command line.

    Returns:
        Process exit code: 1 when a rule fails.
    """
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("results", nargs="+", type=pathlib.Path)
    parser.add_argument("--tolerances", type=pathlib.Path, default=TOLERANCES)
    parser.add_argument(
        "--baseline",
        type=pathlib.Path,
        action="append",
        default=[],
        help="earlier results.json files for the regression bounds",
    )
    parser.add_argument("--json", action="store_true", help="print JSON")
    args = parser.parse_args()
    rules = json.loads(args.tolerances.read_text())
    baselines = {}
    for path in args.baseline:
        data = json.loads(path.read_text())
        baselines[(data["target"], data["backend"])] = data["runs"]
    report = []
    for path in args.results:
        data = json.loads(path.read_text())
        key = (data["target"], data["backend"])
        for rule in rules[data["target"]]:
            outcome = evaluate(rule, data["runs"], baselines.get(key))
            report.append({"target": key[0], "backend": key[1], **outcome})
    if args.json:
        sys.stdout.write(json.dumps(report, indent=1) + "\n")
    else:
        for row in report:
            sys.stdout.write(
                f"{'PASS' if row['passed'] else 'FAIL'} {row['target']:9} "
                f"{row['backend']:8} {row['metric']:34} "
                f"rust {row['rust']['median']:10.2f} "
                f"(cv {row['rust']['cv']:.2f}) "
                f"python {row['python']['median']:10.2f} "
                f"{' '.join(row['failures'])}\n"
            )
    return 0 if all(row["passed"] for row in report) else 1


if __name__ == "__main__":
    sys.exit(main())
