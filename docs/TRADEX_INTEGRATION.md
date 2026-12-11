# TradeX integration

Commit `f446765` brought the public-source and drawing functionality of
[open-source-tradingview](https://github.com/saifullahshafin/open-source-tradingview)
("TradeX") into Joseph without adopting its standalone HTTP server, account
system or execution path. The reviewed upstream revision is
`f8532c31af5060ee4dbafcce11fef0ea8f984aeb`.

**Status (2026-12-04).** The file-level [rights review](migration/RIGHTS_REVIEW.md)
found no TradeX source text left in the tree. The market adapters that carried
TradeX attribution (`public_sources.py`, `deriv.py`) were replaced by clean-room
modules (`bybit.py`, `okx.py`, `coinbase.py`, `kraken.py`, `deriv_ws.py`) written
from Joseph's ports and tests and the venues' official documentation. What ships
today is Joseph's own code, the MIT `lightweight-charts-drawing` package and the
preserved upstream notices described under [License and source](#license-and-source).

**Credit and notices removed (2026-12-05).** After the rights review, the
maintainer decided to drop the TradeX credit. The "Based on TradeX by Saifullah
Shafin" credit was removed from the terminal status bar and `/notices`, together
with the TradeX notices in the root `NOTICE`, `joseph-terminal/NOTICE`,
`joseph-market-engine/NOTICE` and `joseph-terminal/docs/THIRD_PARTY_NOTICES.md`,
the preserved upstream texts in `joseph-terminal/licenses/tradex/` and the
`pnpm licenses:check` rules that required them. The MIT licence text of
`lightweight-charts-drawing` moved to
`joseph-terminal/licenses/MIT-lightweight-charts-drawing.txt`. Earlier releases
keep their original notices and source. This document is kept as a historical
record; the sections below describe the integration as it stood before that
decision, and the provider and drawing descriptions still apply.

**MIT relicence (2026-12-05).** The maintainer approved the
[rights review](migration/RIGHTS_REVIEW.md#mit-release-checklist) and the
repository is now MIT licensed.
The [License and source](#license-and-source) section below applies to the AGPL
releases from `f446765` up to the last AGPL tag.

## Architecture

- Next.js remains the terminal. `ChartPort` remains the chart boundary.
- Drawing plugins call the renderer-neutral core of
  `lightweight-charts-drawing@0.6.2`, the version pinned by upstream. All
  86 kinds use its placement, geometry, hit testing and drag rules.
- Joseph retains canonical drawing identities, instrument ownership, decimal
  prices, locking, visibility, import/export, persistence and command history.
  Existing drawings retain their original tool IDs and geometry.
- Python remains the only user script language. Indicator, strategy, library,
  filter and alert scripts retain their separate abstract classes and isolated
  server-side runtime. No Pine editor, PineTS engine or script scraping is enabled.
  *(2026-12-07: this describes the TradeX integration as released. `main`
  now also accepts Pine Script, run by Joseph's own Rust engine in the Market
  services; see [Pine scripts](scripting/PINE_SCRIPTS.md). PineTS and script
  scraping remain excluded.)*
- Market sources are Joseph adapters that implement the existing `MarketDataPort`. Candle stores, source
  provenance, session calendars, aggregation, recovery and the existing market
  WebSocket stay in the market engine. The browser does not connect to exchanges.
- Trading remains in the execution engine. Adding a data provider does not add
  a trading account, broker mapping or permission to place orders there.

The upstream's original `LICENSE`, `NOTICE`, `TRADEMARK.md`,
`THIRD_PARTY_NOTICES.md` and component license texts are kept unchanged in
`joseph-terminal/licenses/tradex/`, which the terminal image ships, until the
maintainer approves the rights review. Changes belong in Joseph adapters and
features. Upstream installers, remote restart commands and sign-in services are
not part of Joseph.

### Upstream snapshot retired (2026-12-04)

Until 2026-12-04 the complete upstream source tree was kept, byte for byte, as an
unserved reference under `joseph-terminal/third_party/tradex/`, checked against
the SHA-256 inventory in its `UPSTREAM.json` by `pnpm upstream:check`. Nothing
imported, served or executed it, so it was removed together with that check and
the scanner exceptions that only existed for it. Provenance now lives in git
history: the last tree with the snapshot and its `UPSTREAM.json` is the
migration baseline commit `528c9ca2944ad93af50dccd249ec689f00fc328c`
(`git show 528c9ca:joseph-terminal/third_party/tradex/UPSTREAM.json`), and
`tools/source_inventory.py --ref 528c9ca` still compares the tree against it.
Earlier releases keep their own source and notices. The gitleaks allowlists for
the snapshot's paths stay because the full-history secret scan still reads them.

## Native data providers

| Provider | Markets | Current prices | History | Credentials |
| --- | --- | --- | --- | --- |
| Binance | USDⓈ-M perpetuals and listed RWA contracts; spot pairs (minute and longer bars from `data-api.binance.vision`) | Native WebSocket | Native REST, paged history and optional archive | None for public data |
| Bybit | Spot, linear/inverse perpetuals and dated futures | Native candle WebSocket | Native REST, backward pagination | None for public data |
| OKX | Listed spot markets, including available tokenized gold, and USDT-margined perpetual swaps (sizes in the base currency) | Explicit REST polling | Native REST pages | None |
| Coinbase Exchange | Listed spot markets | Explicit REST polling | Native REST pages; sparse trading intervals may have no candle | None |
| Kraken | Listed spot markets | Explicit REST polling | Newest 720 native candles per timeframe; older history is unavailable | None |
| Deriv | FX, commodities, indices and crypto reference quotes | Native OHLC WebSocket | Bounded reusable WebSocket request pool | None |
| Alpaca IEX | Nasdaq, NYSE and Cboe stock/ETF listings | Existing Alpaca WebSocket | Existing Alpaca history | `JOSEPH_ALPACA_KEY_ID`, `JOSEPH_ALPACA_SECRET_KEY` |
| Fugle | TWSE and TPEx stocks/ETFs | Paced REST polling | Existing native history and recorded minutes | `JOSEPH_TW_DATA_SOURCE=fugle`, `JOSEPH_FUGLE_API_KEY` |
| U.S. Treasury | Published yield curves | Daily publication | Official daily series | None |
| FRED | Additional rate and spread series | Daily publication | Official daily observations | Optional `JOSEPH_FRED_API_KEY` |

The OKX, Coinbase and Kraken adapters use explicit REST polling; they do not
subscribe to exchange WebSockets. Joseph reports that distinction in Data health.
An idle source has no active price subscription. Successful discovery alone does
not prove that live quotes are flowing. Discovery errors appear in Data health,
and failed providers retry in the background.

Unfiltered interactive symbol search returns metadata already received within
one second while slow sources continue loading. Requested-provider searches and
authoritative filter universes retain exact provider identity and completeness
requirements. Metadata loading has a twenty-second source deadline; one failed
provider does not remove symbols from providers that answered.

Bybit inverse candle volume is converted from the native turnover field to base
units. USD and USDT markets remain distinct. PAXG is a gold token, not spot gold.
Deriv reference quotes retain their own identities and do not substitute for
Alpaca stock prices. Deriv supplies no exchange volume: the canonical volume is
zero and its capabilities disclose the omission. Quiet/closed Deriv intervals
are sparse; answered history windows provide coverage without synthetic candles.

Extra timeframes continue to aggregate in Python from native intervals that tile
the target interval. Unsupported seconds histories are rejected rather than
relabeled from minute candles. Source history limits remain visible as missing
history and never trigger a switch to another provider.

## Migrating a deployment

Update an existing `JOSEPH_ENABLED_VENUES` override to select the new sources:

```dotenv
JOSEPH_ENABLED_VENUES=binance,bybit,okx,coinbase,kraken,deriv,twse,tpex,nasdaq,nyse,cboe,treasury
JOSEPH_ALPACA_FEED=iex
JOSEPH_ALPACA_KEY_ID=your-alpaca-key-id
JOSEPH_ALPACA_SECRET_KEY=your-alpaca-secret-key
JOSEPH_TW_DATA_SOURCE=fugle
JOSEPH_FUGLE_API_KEY=your-fugle-market-data-key
JOSEPH_FUGLE_ADJUSTED_DAILY=true
# Optional additional daily series:
JOSEPH_FRED_API_KEY=your-fred-api-key
```

Leave optional keys empty to omit those key-backed sources. Keep provider keys
on the backend; none belongs in a `NEXT_PUBLIC_*` variable. Restart the market
engine after changing source configuration. No crypto public-source key is
required. CCXT remains available to explicit adapter-factory compatibility
callers; the running application selects native adapters.

Hyperliquid, Lighter, Bitget and MEXC native adapters remain available for explicit
configurations and regression coverage. They are absent from the new default
data-provider selection. Their existing trading adapters remain supported.

## Drawing settings

Click a left-hand group icon to choose a drawing; there is no separate arrow
target. The toolbar shows the upstream drawing catalog while legacy drawing
plugins remain registered to read existing workspaces. Select a drawing to edit
its basic style, lock, visibility, order or text. Its settings button opens
source-specific style properties, exact UTC/price coordinates and content.

Table drawings have editable cells and bounded row/column controls. Image
drawings accept embedded PNG, JPEG or WebP files up to 2 MB and 2000 pixels per
side. Embedded images travel with the drawing; the image loader rejects remote
URLs and file paths. Geometry and content changes use the same canonical undo
history as every other drawing operation.

## License and source

*Historical: this section describes the notices of the AGPL releases from
`f446765` up to the last AGPL tag, before 2026-12-05; see the notes at the top.*

The integrated application is AGPL-3.0-only, as approved for this integration;
that stays so until the maintainer approves the MIT relicensing prepared in the
[rights review](migration/RIGHTS_REVIEW.md#mit-release-checklist). Original MIT
file notices remain intact, and original Joseph license texts are preserved.
The status bar and the license page link visibly to TradeX by Saifullah Shafin.
The license page also credits [lightweight-charts-drawing by deepentropy](https://github.com/deepentropy/lightweight-charts-drawing)
(MIT) for drawing geometry and retains the TradingView Lightweight Charts
attribution. The license page includes:

> Based on TradeX by Saifullah Shafin - https://github.com/saifullahshafin/open-source-tradingview

Joseph uses its own branding. Upstream trademarks and logos are not used as
Joseph branding. The source and build instructions are available in
[the Joseph repository](https://github.com/apoman123/joseph-platform).
Container images preserve the applicable license and notice files. CI verifies
the approved aggregate license and notices, including the preserved upstream
notices in `joseph-terminal/licenses/tradex/`, and rejects the JavaScript Pine
runtimes (`pinets`, `@luxalgo/vela-pinets`) in production dependencies; Pine
Script runs on Joseph's Rust engine instead.

Historical Taiwan price adjustment, intraday limits and cache behavior are
documented in [Market data scope](MARKET_DATA_SCOPE.md#corporate-action-price-basis).

## Security analysis boundary

The upstream Python server, setup helpers, browser pages and prebuilt
alternative engines are not part of Joseph; since 2026-12-04 they are not in
the tree either. Runtime drawing behavior comes through the Joseph bridge and
the installed MIT drawing package; provider behavior runs through Joseph's
market adapters and ports.

CodeQL analyzes every tracked source; no directory is excluded. Secret scanning
and license checks cover the whole tree. The full-history gitleaks scan keeps
exact-path allowlists for the retired snapshot's published values (checksums,
public symbols and an upstream anon key) because older commits still contain
them.
