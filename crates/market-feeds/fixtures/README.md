# Synthetic venue fixtures

These files are synthetic. Joseph has no captured responses for Bybit, OKX,
Coinbase Exchange or Kraken. Each file follows the response format that the
venue documents publicly, with made-up prices, volumes and times. Use them only
for parser tests; they are not recordings of real market data.

| Directory | Venue interface | Format reference |
| --- | --- | --- |
| `bybit/` | v5 `GET /v5/market/kline` and the public `kline.{interval}.{symbol}` topic | [Bybit kline](https://bybit-exchange.github.io/docs/v5/market/kline), [Bybit kline stream](https://bybit-exchange.github.io/docs/v5/websocket/public/kline), [Bybit rate limits](https://bybit-exchange.github.io/docs/v5/rate-limit) |
| `okx/` | v5 `GET /api/v5/market/candles` and the business `candle{bar}` channel | [OKX candlesticks](https://www.okx.com/docs-v5/en/#public-data-rest-api-get-candlesticks), [OKX candlestick channel](https://www.okx.com/docs-v5/en/#public-data-websocket-candlesticks-channel), [OKX error codes](https://www.okx.com/docs-v5/en/#error-code) |
| `coinbase/` | Exchange `GET /products/{product_id}/candles` | [Coinbase product candles](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductcandles) |
| `kraken/` | `GET /0/public/OHLC`, `GET /0/public/AssetPairs` and the WebSocket v2 `ohlc` channel | [Kraken OHLC](https://docs.kraken.com/api/docs/rest-api/get-ohlc-data), [Kraken asset pairs](https://docs.kraken.com/api/docs/rest-api/get-tradable-asset-pairs), [Kraken WebSocket v2 OHLC](https://docs.kraken.com/api/docs/websocket-v2/ohlc) |

WebSocket fixtures are JSON arrays of raw text frames in arrival order.
