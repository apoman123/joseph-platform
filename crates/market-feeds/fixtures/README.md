# Venue fixtures

The Bybit, OKX, Coinbase Exchange, Kraken and Deriv files are synthetic.
Joseph has no captured responses for those venues. Each file follows the
response format that the venue documents publicly, with made-up prices,
volumes and times. The MEXC, Lighter and Bitget directories mostly hold
responses that Joseph captured from the public venue APIs, copied from
`joseph-market-engine/fixtures/venues/`; the table marks the synthetic
exceptions. Use all of them only for parser tests.

| Directory | Venue interface | Format reference |
| --- | --- | --- |
| `bybit/` | v5 `GET /v5/market/kline` and the public `kline.{interval}.{symbol}` topic | [Bybit kline](https://bybit-exchange.github.io/docs/v5/market/kline), [Bybit kline stream](https://bybit-exchange.github.io/docs/v5/websocket/public/kline), [Bybit rate limits](https://bybit-exchange.github.io/docs/v5/rate-limit) |
| `okx/` | v5 `GET /api/v5/market/candles` and the business `candle{bar}` channel | [OKX candlesticks](https://www.okx.com/docs-v5/en/#public-data-rest-api-get-candlesticks), [OKX candlestick channel](https://www.okx.com/docs-v5/en/#public-data-websocket-candlesticks-channel), [OKX error codes](https://www.okx.com/docs-v5/en/#error-code) |
| `coinbase/` | Exchange `GET /products/{product_id}/candles` | [Coinbase product candles](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproductcandles) |
| `bybit/orderbook_*`, `bybit/ws_orderbook_200.json` | v5 `GET /v5/market/orderbook` and the public `orderbook.{depth}.{symbol}` topic | [Bybit order book](https://bybit-exchange.github.io/docs/v5/market/orderbook), [Bybit order book stream](https://bybit-exchange.github.io/docs/v5/websocket/public/orderbook) |
| `binance/` | Spot `GET /api/v3/depth` and spot and USDⓈ-M `depthUpdate` diff streams | [Spot depth stream](https://developers.binance.com/docs/binance-spot-api-docs/web-socket-streams#diff-depth-stream), [USD-M depth stream](https://developers.binance.com/docs/derivatives/usds-margined-futures/websocket-market-streams/Diff-Book-Depth-Streams) |
| `hyperliquid/` | WebSocket `l2Book` subscription | [Hyperliquid subscriptions](https://hyperliquid.gitbook.io/hyperliquid-docs/for-developers/api/websocket/subscriptions) |
| `kraken/` | `GET /0/public/OHLC`, `GET /0/public/AssetPairs` and the WebSocket v2 `ohlc` channel | [Kraken OHLC](https://docs.kraken.com/api/docs/rest-api/get-ohlc-data), [Kraken asset pairs](https://docs.kraken.com/api/docs/rest-api/get-tradable-asset-pairs), [Kraken WebSocket v2 OHLC](https://docs.kraken.com/api/docs/websocket-v2/ohlc) |
| `mexc/` | Futures `GET /api/v1/contract/kline/{symbol}`, `GET /api/v1/contract/detail` and the Protobuf `sub.kline` push. `kline_min5.json`, `kline_month1.json` and `ws_kline_1m.json` (legacy JSON stream) are Joseph captures; `ws_kline_1m_push{1,2}.bin` are the base64-decoded binary frames of Joseph's `ws_kline_1m_protobuf.json` capture; `detail_btc_usdt.json` is the BTC_USDT row of Joseph's `detail.json` capture in the single-symbol envelope | [MEXC candlesticks](https://www.mexc.com/api-docs/futures/market-endpoints/get-candlestick-data), [MEXC contract info](https://www.mexc.com/api-docs/futures/market-endpoints/get-contract-info), [MEXC Protobuf integration](https://www.mexc.com/api-docs/futures/websocket-api/protocol-buffers-integration), [MEXC error codes](https://www.mexc.com/api-docs/futures/error-code), official `.proto` files vendored in [`../proto/mexc`](../proto/mexc/NOTICE) |
| `lighter/` | `GET /api/v1/orderBooks` and `GET /api/v1/candles`. `order_books`, `candles_5m` and `candles_1d` are Joseph captures; `invalid_param.json` is synthetic | [Lighter candles](https://docs.lighter.xyz/api/candlesticks/candles.md), [Lighter rate limits](https://docs.lighter.xyz/developers/reference/rate-limits.md) |
| `bitget/` | v2 `GET /api/v2/{mix,spot}/market/candles`, `history-candles` and the public `candle{granularity}` channel. `candles_5m`, `history_candles_1Mutc` and `ws_kline_1m` are Joseph captures; spot and error files are synthetic ([details](bitget/README.md)) | [Bitget API](https://www.bitget.com/api-doc/common/intro) |
| `bybit/instruments_*.json`, `okx/instruments_spot.json`, `okx/instruments_swap.json`, `binance/spot_exchange_info.json`, `coinbase/products.json`, `kraken/asset_pairs_all.json` | Instrument listings: Bybit v5 `GET /v5/market/instruments-info` (spot, two linear pages, inverse), OKX `GET /api/v5/public/instruments` (`SPOT`, and `SWAP` with linear USDT, inverse and USDC swaps), Binance spot `GET /api/v3/exchangeInfo` (trading, halted, `BREAK`, pre-trading and auction states, `NOTIONAL` and `MIN_NOTIONAL` filters), Coinbase Exchange `GET /products` and Kraken `GET /0/public/AssetPairs`, all synthetic, with edge cases (empty or zero fields, delisted and halted states, a Chinese-named symbol) | [Bybit instruments](https://bybit-exchange.github.io/docs/v5/market/instrument), [OKX instruments](https://www.okx.com/docs-v5/en/#public-data-rest-api-get-instruments), [Coinbase products](https://docs.cdp.coinbase.com/exchange/reference/exchangerestapi_getproducts), [Kraken asset pairs](https://docs.kraken.com/api/docs/rest-api/get-tradable-asset-pairs) |
| `listings/` | The Python adapters' `list_instruments` output (contract `Instrument` bodies) for those samples and the Binance and Hyperliquid captures, written by `tools/market_listing_goldens.py`; never edit by hand | — |
| `deriv/` | `ticks_history` candle replies, error objects and `ohlc` subscription frames, all synthetic and written from Deriv's reference without Joseph captures ([details](deriv/README.md)) | [Ticks history](https://developers.deriv.com/docs/data/ticks-history/), [Errors](https://developers.deriv.com/llms/errors.md) |

Synthetic WebSocket fixtures are JSON arrays of raw text frames in arrival
order. Captured ones keep Joseph's capture envelope, whose `frames` list is in
arrival order, and binary frames are stored as `.bin` files. Hyperliquid REST
candles, `l2Book` and `metaAndAssetCtxs`, the Hyperliquid candle stream and
the Binance USDⓈ-M depth snapshot are real Joseph captures in
`joseph-market-engine/fixtures/venues/`, which the parser tests read directly.
