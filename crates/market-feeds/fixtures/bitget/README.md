# Bitget fixtures

| File | Origin |
| --- | --- |
| `candles_5m.json`, `history_candles_1Mutc.json`, `ws_kline_1m.json` | Joseph captures of the public v2 USDT-FUTURES interface, copied unchanged from `joseph-market-engine/fixtures/venues/bitget/` |
| `spot_candles_1min.json`, `ws_spot_candle_1m.json` | Synthetic. Spot REST rows are `[ts, open, high, low, close, baseVolume, usdtVolume, quoteVolume]`; spot channel rows end `baseVolume, quoteVolume, usdtVolume` |
| `rate_limited.json`, `symbol_missing.json` | Synthetic v2 error envelopes (code `429`, and code `40034` for an unknown parameter value) |

Prices, volumes and times in synthetic files are made up. Shapes follow the
[Bitget v2 API](https://www.bitget.com/api-doc/common/intro) and the Joseph
Python adapter, whose futures behavior was verified live.
