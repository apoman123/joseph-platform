# SPDX-License-Identifier: MIT

"""Writes the Python side of the Rust/Python language-matrix test.

Runs the Python twins of the Rust example guests through the Python
runner's own worker (``joseph.scripts.worker.evaluate``, the code the
isolated container executes) in process, on fixed synthetic bars, and
writes ``expected.json`` next to this file. The Rust test
``crates/script-runner/tests/guests.rs`` runs the Rust guests in the Wasm
runner on the same bars and compares the outputs, strategies' order records
(``backtest``) included; ``tests/strategy_parity.rs`` also runs the Pine
twin ``strategy_orders.pine`` and checks that all three get the same fills
and Strategy Report.

Regenerate after changing a ``.py`` twin, from ``joseph-market-engine``::

    uv run python ../crates/script-runner/tests/parity/generate.py
"""

import hashlib
import json
import math
import pathlib
import sys

from joseph.scripts import worker

HERE = pathlib.Path(__file__).resolve().parent
START_MS = 1_767_225_600_000
HOUR_MS = 3_600_000


def make_bars(count, start, drift):
    """Builds deterministic oscillating hourly bars.

    Args:
        count: Number of bars.
        start: First close.
        drift: Close change per bar before the oscillation.

    Returns:
        Bar dictionaries in time order, rounded to fixed decimals.
    """
    bars = []
    previous = start
    for index in range(count):
        close = round(
            start
            + drift * index
            + 6 * math.sin(index / 7)
            + 2.5 * math.sin(index / 2.3),
            4,
        )
        bars.append(
            {
                "time_ms": START_MS + index * HOUR_MS,
                "end_ms": START_MS + (index + 1) * HOUR_MS,
                "open": previous,
                "high": round(
                    max(previous, close) + 0.6 + 0.4 * abs(math.sin(index)), 4
                ),
                "low": round(
                    min(previous, close) - 0.6 - 0.4 * abs(math.cos(index)), 4
                ),
                "close": close,
                "volume": round(1000 + 400 * math.sin(index / 5), 3),
                "is_final": True,
            }
        )
        previous = close
    return bars


SERIES = {
    "main": make_bars(240, 100.0, 0.05),
    "rising": make_bars(60, 50.0, 0.8),
    "falling": make_bars(60, 80.0, -0.8),
    "short": make_bars(8, 20.0, 0.0),
}


def _close_bucket(group, time_ms, bucket_ms):
    """Closes one aggregated bucket into a bar dictionary.

    Args:
        group: Hourly bars of the bucket, in time order.
        time_ms: Start time of the aggregated bar.
        bucket_ms: Length of the aggregated bar, in milliseconds.

    Returns:
        Aggregated bar dictionary with ``end_ms`` set.
    """
    return {
        "time_ms": time_ms,
        "end_ms": time_ms + bucket_ms,
        "open": group[0]["open"],
        "high": round(max(bar["high"] for bar in group), 4),
        "low": round(min(bar["low"] for bar in group), 4),
        "close": group[-1]["close"],
        "volume": round(sum(bar["volume"] for bar in group), 3),
        "is_final": True,
    }


def aggregate_htf(bars, bucket_ms):
    """Aggregates hourly bars into epoch-aligned higher-timeframe bars.

    Args:
        bars: Hourly bar dictionaries in time order.
        bucket_ms: Length of one higher-timeframe bar, in milliseconds.

    Returns:
        Aggregated bar dictionaries with ``end_ms`` set, in time order.
    """
    out = []
    group = []
    bucket = None
    for bar in bars:
        index = bar["time_ms"] // bucket_ms
        if bucket is not None and index != bucket:
            out.append(_close_bucket(group, bucket * bucket_ms, bucket_ms))
            group = []
        bucket = index
        group.append(bar)
    if group:
        out.append(_close_bucket(group, bucket * bucket_ms, bucket_ms))
    return out


SERIES["htf4h"] = aggregate_htf(SERIES["main"], 4 * HOUR_MS)

DAY_MS = 24 * HOUR_MS


def risk_bars():
    """Builds the five daily bars of the risk-halts vector.

    Every bar is a session on a daily timeframe, so the two big down
    bars are two losing sessions: the first trips the intraday loss
    rule, the second the consecutive-loss-days rule.

    Returns:
        Bar dictionaries in time order.
    """
    prices = [
        (100.0, 100.5, 99.5, 100.0),
        (100.0, 100.2, 93.0, 93.5),
        (93.5, 93.8, 93.0, 93.5),
        (93.5, 93.6, 86.0, 87.0),
        (87.0, 87.2, 86.8, 87.0),
    ]
    return [
        {
            "time_ms": START_MS + index * DAY_MS,
            "end_ms": START_MS + (index + 1) * DAY_MS,
            "open": open_,
            "high": high,
            "low": low,
            "close": close,
            "volume": 1000.0,
            "is_final": True,
        }
        for index, (open_, high, low, close) in enumerate(prices)
    ]


SERIES["daily"] = risk_bars()


def drawdown_bars():
    """Builds the four daily bars of the drawdown-halt vector.

    The third bar's crash takes equity far below the running peak, so
    ``max_drawdown`` halts trading for good mid-bar.

    Returns:
        Bar dictionaries in time order.
    """
    prices = [
        (100.0, 100.0, 100.0, 100.0),
        (100.0, 100.2, 99.8, 100.0),
        (100.0, 100.2, 90.0, 91.0),
        (91.0, 91.2, 90.8, 91.0),
    ]
    return [
        {
            "time_ms": START_MS + index * DAY_MS,
            "end_ms": START_MS + (index + 1) * DAY_MS,
            "open": open_,
            "high": high,
            "low": low,
            "close": close,
            "volume": 1000.0,
            "is_final": True,
        }
        for index, (open_, high, low, close) in enumerate(prices)
    ]


SERIES["drawdown"] = drawdown_bars()

CASES = [
    {
        "name": "indicator-ema-close",
        "role": "indicator",
        "script": "indicator_ema.py",
        "guest": "guest_indicator_ema",
        "params": {"length": 9, "source": "close", "color": "#2962ff"},
        "series": ["main"],
    },
    {
        "name": "indicator-ema-hl2",
        "role": "indicator",
        "script": "indicator_ema.py",
        "guest": "guest_indicator_ema",
        "params": {"length": 21, "source": "hl2", "color": "#ff9800"},
        "series": ["main"],
    },
    {
        "name": "indicator-visuals",
        "role": "indicator",
        "script": "indicator_visuals.py",
        "guest": "guest_indicator_visuals",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "indicator-inputs",
        "role": "indicator",
        "script": "indicator_inputs.py",
        "guest": "guest_indicator_inputs",
        "params": {
            "length": 20,
            "factor": 1.5,
            "use_filter": True,
            "label": "parity",
            "color": "#F23645FF",
            "source": "close",
            "symbol": "BINANCE:BTCUSDT",
            "resolution": "60",
            "session": "0930-1600",
            "time": 1767225600000,
            "price": 100.5,
            "notes": "hello",
            "mode": "Fast",
            "active_length": 10,
        },
        "series": ["main"],
    },
    {
        "name": "alert-cross",
        "role": "alert",
        "script": "alert_cross.py",
        "guest": "guest_alert_cross",
        "params": {"length": 10},
        "series": ["main"],
    },
    {
        "name": "strategy-cross",
        "role": "strategy",
        "script": "strategy_cross.py",
        "guest": "guest_strategy_cross",
        "params": {"fast": 5, "slow": 20, "quantity": 2.0, "stop_pct": 1.5},
        "simulation": {
            "initial_equity": 10000.0,
            "commission_bps": 5.0,
            "slippage_bps": 2.0,
        },
        "series": ["main"],
    },
    {
        "name": "strategy-cross-sized",
        "role": "strategy",
        "script": "strategy_cross.py",
        "guest": "guest_strategy_cross",
        "params": {"fast": 3, "slow": 12, "quantity": 96.0, "stop_pct": 3.0},
        "simulation": {
            "initial_equity": 10000.0,
            "commission_bps": 0.0,
            "slippage_bps": 0.0,
        },
        "series": ["main"],
    },
    {
        "name": "strategy-orders",
        "role": "strategy",
        "script": "strategy_orders.py",
        "guest": "guest_strategy_orders",
        "params": {"fast": 5, "slow": 20},
        "series": ["main"],
    },
    {
        "name": "strategy-order-types",
        "role": "strategy",
        "script": "strategy_order_types.py",
        "guest": "guest_strategy_order_types",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-risk-direction",
        "role": "strategy",
        "script": "strategy_risk_direction.py",
        "guest": "guest_strategy_risk_direction",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-risk-halts",
        "role": "strategy",
        "script": "strategy_risk_halts.py",
        "guest": "guest_strategy_risk_halts",
        "params": {},
        "simulation": {"timeframe": "1d"},
        "series": ["daily"],
    },
    {
        "name": "strategy-risk-drawdown",
        "role": "strategy",
        "script": "strategy_risk_drawdown.py",
        "guest": "guest_strategy_risk_drawdown",
        "params": {},
        "simulation": {"timeframe": "1d"},
        "series": ["drawdown"],
    },
    {
        "name": "strategy-netting",
        "role": "strategy",
        "script": "strategy_netting.py",
        "guest": "guest_strategy_netting",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-reversal",
        "role": "strategy",
        "script": "strategy_reversal.py",
        "guest": "guest_strategy_reversal",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-close-fifo",
        "role": "strategy",
        "script": "strategy_close_fifo.py",
        "guest": "guest_strategy_close_fifo",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-close-any",
        "role": "strategy",
        "script": "strategy_close_any.py",
        "guest": "guest_strategy_close_any",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-commission-per-contract",
        "role": "strategy",
        "script": "strategy_commission_per_contract.py",
        "guest": "guest_strategy_commission_per_contract",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-commission-per-order",
        "role": "strategy",
        "script": "strategy_commission_per_order.py",
        "guest": "guest_strategy_commission_per_order",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-sizing-fixed",
        "role": "strategy",
        "script": "strategy_sizing_fixed.py",
        "guest": "guest_strategy_sizing_fixed",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-sizing-cash",
        "role": "strategy",
        "script": "strategy_sizing_cash.py",
        "guest": "guest_strategy_sizing_cash",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-sizing-percent",
        "role": "strategy",
        "script": "strategy_sizing_percent.py",
        "guest": "guest_strategy_sizing_percent",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-calc-on-fills",
        "role": "strategy",
        "script": "strategy_calc_on_fills.py",
        "guest": "guest_strategy_calc_on_fills",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-readers",
        "role": "strategy",
        "script": "strategy_readers.py",
        "guest": "guest_strategy_readers",
        "params": {},
        "simulation": {
            "initial_equity": 10000.0,
            "commission_bps": 0.0,
            "slippage_bps": 0.0,
        },
        "series": ["main"],
    },
    {
        "name": "strategy-order-alerts",
        "role": "strategy",
        "script": "strategy_order_alerts.py",
        "guest": "guest_order_alerts",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-cancel",
        "role": "strategy",
        "script": "strategy_cancel.py",
        "guest": "guest_strategy_cancel",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-session",
        "role": "strategy",
        "script": "strategy_session.py",
        "guest": "guest_strategy_session",
        "params": {},
        "series": ["main"],
    },
    {
        "name": "strategy-htf",
        "role": "strategy",
        "script": "strategy_htf.py",
        "guest": "guest_strategy_htf",
        "params": {},
        "series": ["main"],
        "extra": {"htf": "htf4h"},
    },
    {
        "name": "filter-trend",
        "role": "filter",
        "script": "filter_trend.py",
        "guest": "guest_filter_trend",
        "params": {"length": 20, "min_gap_pct": 0.5},
        "series": ["rising", "falling", "short"],
    },
]


def declaration_of(case):
    """Reads the JSON declaration of a parity script's class.

    Args:
        case: Case dictionary with ``name`` and ``script``.

    Returns:
        The class's declaration as JSON (``joseph_script.declarations``).

    Raises:
        RuntimeError: If the script does not declare exactly one class.
    """
    import importlib.util

    import joseph_script

    module_name = f"parity_{case['name'].replace('-', '_')}"
    spec = importlib.util.spec_from_file_location(module_name, HERE / case["script"])
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    found = [
        obj
        for obj in vars(module).values()
        if isinstance(obj, type)
        and issubclass(obj, joseph_script.Script)
        and obj is not joseph_script.Script
    ]
    if len(found) != 1:
        raise RuntimeError(
            f"{case['name']}: expected one Script class, found {len(found)}"
        )
    return joseph_script.declarations(found[0])


def normalize(result, role):
    """Keeps the worker result fields the Rust runner also reports.

    Args:
        result: ``worker.evaluate`` result mapping.
        role: Script role.

    Returns:
        Mapping in the shape of ``joseph_script_sdk::wire::RunResult``.
    """
    return {
        "plots": result["plots"],
        "plot_styles": result["plot_styles"],
        "alerts": result["alerts"],
        "visuals": result.get("visuals", []),
        "bar_visuals": result.get("bar_visuals", []),
        "orders": result["orders"],
        "fills": result["fills"],
        "position_size": result["position_size"],
        "equity_curve": result["equity_curve"],
        "metrics": result["metrics"],
        "matched": result["matched"] if role == "filter" else None,
        "unavailable": None,
        "backtest": result.get("backtest"),
    }


def run_case(case):
    """Runs one case through the Python worker.

    Args:
        case: Entry of CASES.

    Returns:
        The case with its source digest and per-series expected outputs.
    """
    source = (HERE / case["script"]).read_text(encoding="utf-8")
    simulation = case.get("simulation", {})
    bundle = {
        "kind": case["role"],
        "script_id": case["name"],
        "source": source,
        "source_hash": hashlib.sha256(source.encode()).hexdigest(),
        "inputs": case["params"],
        "timeframe": "1h",
        **simulation,
    }
    expected = {}
    if case["role"] == "filter":
        bundle["symbols"] = [
            {"instrument_id": f"parity:spot:{name}", "bars": SERIES[name]}
            for name in case["series"]
        ]
        for name, outcome in zip(
            case["series"], worker.evaluate(bundle)["results"], strict=True
        ):
            if outcome["error"] and not outcome.get("unavailable"):
                raise RuntimeError(f"{case['name']}/{name}: {outcome['error']}")
            expected[name] = {
                "matched": outcome["matched"],
                "unavailable": outcome["error"]
                if outcome.get("unavailable")
                else None,
            }
    else:
        extra = {
            alias: SERIES[series] for alias, series in case.get("extra", {}).items()
        }
        for name in case["series"]:
            result = worker.evaluate(
                {
                    **bundle,
                    "instrument_id": f"parity:spot:{name}",
                    "bars": SERIES[name],
                    "extra_series": extra,
                }
            )
            expected[name] = normalize(result, case["role"])
    return {
        **{key: value for key, value in case.items() if key != "series"},
        "script_sha256": hashlib.sha256(source.encode()).hexdigest(),
        "declaration": declaration_of(case),
        "expected": expected,
    }


def main():
    """Writes expected.json.

    Returns:
        Process exit status.
    """
    document = {
        "generated_by": "crates/script-runner/tests/parity/generate.py",
        "runner": "joseph.scripts.worker.evaluate (in process)",
        "series": SERIES,
        "cases": [run_case(case) for case in CASES],
    }
    (HERE / "expected.json").write_text(
        json.dumps(document, indent=1, allow_nan=False) + "\n",
        encoding="utf-8",
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
