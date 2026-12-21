# Synthetic Deriv fixtures

These files are synthetic. They follow Deriv's published API reference with
made-up prices and times and are not recordings of real market data. No
Joseph capture or third-party code was used to write them.

| File | Interface | Format reference |
| --- | --- | --- |
| `active_symbols.json` | An `active_symbols` brief reply: six entries across forex, crypto, commodities, indices and the synthetic-index skip, with the `pip`/`pip_size` and `symbol`/`underlying_symbol` fallbacks | [Active symbols](https://developers.deriv.com/llms/active-symbols.md), [response schema](https://developers.deriv.com/schemas/active_symbols_response.schema.json) |
| `candles_1m.json` | `ticks_history` reply with `style: "candles"` | [Ticks history](https://developers.deriv.com/docs/data/ticks-history/), [response schema](https://developers.deriv.com/schemas/ticks_history_response.schema.json) |
| `rate_limited.json`, `invalid_symbol.json` | WebSocket `error` objects with the `RateLimit` and `InputValidationFailed` codes | [Error handling](https://developers.deriv.com/llms/errors.md), [Limits](https://developers.deriv.com/docs/limits/) |
| `trading_times.json` | `trading_times` reply for one day: a Friday early close, a closed day (`--`), two sessions, a 24-hour symbol and two symbols with unreadable times | [Trading times](https://developers.deriv.com/llms/trading-times.md), [response schema](https://developers.deriv.com/schemas/trading_times_response.schema.json) |
| `ws_ohlc_1m.json` | A `ticks_history` subscription: the first `candles` reply, `ohlc` pushes, a `ping` reply and a push for another symbol | [Ticks history](https://developers.deriv.com/docs/data/ticks-history/), [Ping](https://developers.deriv.com/docs/system/ping/) |

The current response schema lists `ohlc` as a `msg_type` of subscribed
candle requests but does not describe the pushed object. The fixtures use
the fields of Deriv's earlier API reference (`open_time`, `epoch`,
`granularity`, `symbol`, `id`, `pip_size` and string prices); the parser
also accepts JSON-number prices. WebSocket fixtures are JSON arrays of raw
text frames in arrival order.
