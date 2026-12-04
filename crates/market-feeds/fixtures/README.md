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
| `bybit/orderbook_*`, `bybit/ws_orderbook_200.json` | v5 `GET /v5/market/orderbook` and the public `orderbook.{depth}.{symbol}` topic | [Bybit order book](https://bybit-exchange.github.io/docs/v5/market/orderbook), [Bybit order book stream](https://bybit-exchange.github.io/docs/v5/websocket/public/orderbook) |
| `binance/` | Spot `GET /api/v3/depth` and spot and USDⓈ-M `depthUpdate` diff streams | [Spot depth stream](https://developers.binance.com/docs/binance-spot-api-docs/web-socket-streams#diff-depth-stream), [USD-M depth stream](https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/Diff-Book-Depth-Streams) |
| `hyperliquid/` | WebSocket `l2Book` subscription | [Hyperliquid subscriptions](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions) |
| `kraken/` | `GET /0/public/OHLC`, `GET /0/public/AssetPairs` and the WebSocket v2 `ohlc` channel | [Kraken OHLC](https://docs.kraken.com/api/docs/rest-api/get-ohlc-data), [Kraken asset pairs](https://docs.kraken.com/api/docs/rest-api/get-tradable-asset-pairs), [Kraken WebSocket v2 OHLC](https://docs.kraken.com/api/docs/websocket-v2/ohlc) |

WebSocket fixtures are JSON arrays of raw text frames in arrival order.
Hyperliquid REST candles, `l2Book` and `metaAndAssetCtxs`, the Hyperliquid
candle stream and the Binance USDⓈ-M depth snapshot are real Joseph
captures in `joseph-market-engine/fixtures/venues/`, which the parser tests
read directly.
