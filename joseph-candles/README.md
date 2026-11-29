# joseph-candles

Candles from the Joseph market engine as NumPy arrays, for machine-learning
code. It is a small client of the engine's public HTTP API
(`GET /v1/candles`). It does not import the platform, and its only
dependency is NumPy, so it can be installed wherever a model is trained or
served.

## Install

```bash
pip install ./joseph-candles          # from a platform checkout
# or, with uv:  uv add ./joseph-candles
```

## Use

```python
import joseph_candles

client = joseph_candles.Client("http://127.0.0.1:8000", token="<bearer token>")
bars = client.candles("binance:perp:BTCUSDT", "1h", 1000)

bars.time_ms      # int64 (n,): bar open time, UTC epoch milliseconds
bars.ohlcv        # float64 (n, 5): open, high, low, close, volume (base units)
bars.array()      # float64 (n, 6): time_ms, open, high, low, close, volume
bars.datetimes()  # datetime64[ms] (n,), UTC
bars.column("close")
bars.is_final     # bool (n,): all True unless include_open=True
```

One call without a client object:

```python
bars = joseph_candles.candles("nasdaq:stock:AAPL", "1d", 500, base_url="http://127.0.0.1:8000")
```

| Argument | Meaning |
| --- | --- |
| `instrument_id` | Canonical id `venue:market:symbol`, e.g. `binance:perp:BTCUSDT`, `twse:stock:2330`, `nasdaq:stock:AAPL` (the terminal's symbol search shows them) |
| `timeframe` | `1s` … `1M`, e.g. `1m`, `15m`, `1h`, `4h`, `1d`, `1w` |
| `count` | Number of bars; above the engine's 5,000 per request the client pages backwards and joins the pages |
| `end_ms` | Optional exclusive end (UTC ms): the `count` bars opening before it, for reproducible training windows |
| `include_open` | Keep the still-forming last bar (default `False`, so rows never change after they are returned) |

Rows are oldest first, one per bar, without duplicates. When the venue has
less history than `count`, fewer rows come back. Bars the engine could not
fill are not invented: `bars.gaps` lists the missing `(from_ms, to_ms)`
spans the engine reported. Prices are exact decimals on the engine, and are
converted to float64 here. Engine refusals (unknown instrument, venue not
enabled, bad timeframe) raise `joseph_candles.CandlesError` with the HTTP
`status` and the engine's error `code`.

## Example: features and labels

```python
import numpy as np
import joseph_candles

bars = joseph_candles.candles("binance:perp:BTCUSDT", "1h", 5000)
close = bars.column("close")
returns = np.diff(np.log(close))
window = 24
X = np.lib.stride_tricks.sliding_window_view(returns[:-1], window)  # past 24 returns
y = returns[window:]                                                   # next return
```

## Develop

```bash
cd joseph-candles
uv sync
uv run ruff format --check src tests && uv run ruff check src tests
uv run mypy
uv run pytest
```
