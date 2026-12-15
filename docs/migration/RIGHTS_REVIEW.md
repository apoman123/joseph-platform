# Rights review: TradeX-derived files and the MIT release

This is the stage 0 file-level review that the [migration proposal](OPENTERN_RUST_MIGRATION_PROPOSAL.md#tradex-替換清單)
requires before Joseph can be released under MIT. It records, for every path that the TradeX
integration commit `f446765` added or changed, where its content comes from, how much
upstream-derived content remains, and what was done about it. It also lists the remaining
[MIT release](OPENTERN_RUST_MIGRATION_PROPOSAL.md#mit-發布條件) items: licence files, package
metadata, SPDX headers, OCI labels and report contradictions.

This is evidence for a decision, not legal advice. The maintainer gives the final rights
approval; it was given on 2026-12-05 (see the note below on the MIT relicence).

**Note (2026-12-05): TradeX credit and notices removed.** After this review, the maintainer
decided to drop the TradeX credit. The "Based on TradeX by Saifullah Shafin" credit was removed
from the terminal status bar and `/notices`; the TradeX notices were removed from the root
`NOTICE`, `joseph-terminal/NOTICE`, `joseph-market-engine/NOTICE` and
`joseph-terminal/docs/THIRD_PARTY_NOTICES.md`; `joseph-terminal/licenses/tradex/` was deleted
after its `MIT-lightweight-charts-drawing.txt` moved to `joseph-terminal/licenses/`; and
`scripts/license-check.mjs` no longer requires them (it now requires the moved MIT text). That
step left the licence and the SPDX headers unchanged. The gitleaks history allowlists stay,
because the full-history scan still reads the retired snapshot. Earlier releases keep their
original notices and source. The rest of this review is kept unchanged as the record of the state
it examined; the [MIT release checklist](#mit-release-checklist) marks the items this decision
completed.

**Note (2026-12-05): the maintainer approved this review's rights chain and the repository is
MIT licensed.** Every "change on approval" item of the
[MIT release checklist](#mit-release-checklist) was carried out and is marked **Done 2026-12-05,
approved by the maintainer**. Releases up to the last AGPL tag keep AGPL-3.0-only. Elsewhere this
review keeps describing the state it examined, so its statements about AGPL files, headers and
labels are history, not the current state.

- [Summary](#summary)
- [Method](#method)
- [Clean-room replacement of the market adapters](#clean-room-replacement-of-the-market-adapters)
- [Drawing bridge and shell files](#drawing-bridge-and-shell-files)
- [File-level rights table](#file-level-rights-table)
- [Yahoo and index constituent data](#yahoo-and-index-constituent-data)
- [MIT release checklist](#mit-release-checklist)
- [Proposed MIT licence text](#proposed-mit-licence-text)
- [SPDX header inventory](#spdx-header-inventory)

## Summary

| Question | Answer |
| --- | --- |
| Paths `f446765` added or changed outside the snapshot | 177; 170 still existed at `6440237`; none was renamed later |
| Upstream revision compared | TradeX `f8532c31`, the tree under `joseph-terminal/third_party/tradex/` at `528c9ca` (byte-identical to what `f446765` added) |
| Files with substantial TradeX text at `6440237` | One: `joseph-market-engine/NOTICE`, a verbatim copy of the upstream `NOTICE` (legal text, not code). Replaced on this branch |
| Files with TradeX attribution in code | `public_sources.py` and `deriv.py` (AGPL headers, TradeX attribution). Textual analysis found no upstream code in them; both were still replaced by clean-room modules, as the proposal requires |
| Drawing bridge and shell | Joseph's own code on the MIT `lightweight-charts-drawing` API; no TradeX text. Kept, with reasons below |
| Fixtures added by `f446765` | Only the inline fixtures of `test_public_sources.py` (upstream has no fixture files). Replaced by synthetic fixtures written from the venues' documentation |
| Upstream text still in the tree | Only the preserved notices under `joseph-terminal/licenses/tradex/` (`LICENSE`, `NOTICE`, `TRADEMARK.md`, `THIRD_PARTY_NOTICES.md`, `licenses/*`) |
| Contributors | 110 commits by apoman123 (92 co-authored with Claude), 5 Dependabot dependency bumps; no other human contributor |

## Method

Every number below comes from the scripts listed here, run from this worktree against
commit `6440237`. They read git objects only.

1. **Inventory.** `python3 tools/source_inventory.py --ref HEAD` and `--ref 528c9ca` list each
   tracked file with its blob before and at `f446765`, its last change and its SPDX notice. The
   tool previously failed at any commit after the snapshot was retired, because it read
   `UPSTREAM.json` from the reviewed commit; it now falls back to the inventory of `528c9ca`.
2. **Scope.** `git show --name-status --format= f446765`, minus `joseph-terminal/third_party/tradex/**`.
   Renames: `git log --diff-filter=R -M --name-status f446765..HEAD` and `git log --follow` per path.
3. **Blame.** `git blame -C -C -w --line-porcelain HEAD -- <path>`: lines still attributed to
   `f446765`, and lines whose origin path lies under `third_party/tradex` (zero for every file).
4. **Verbatim comparison.** Each file's lines, with whitespace removed and lines shorter than 25
   or longer than 400 characters, import lines, pure punctuation and licence headers dropped, are
   looked up in the upstream tree (`git archive 528c9ca joseph-terminal/third_party/tradex`). A
   match is "novel" only if the line is in neither the pre-`f446765` repository nor the MIT
   `lightweight-charts-drawing@0.6.2` package.
5. **Cross-language similarity.** Identifier tokens (camelCase and snake_case split) give a Jaccard
   similarity against every upstream file; the best ones are compared again with a token-stream
   sequence ratio and 4- and 6-token shingles from which shared MIT-package and pre-existing tokens
   are removed. On 832 unrelated files the best Jaccard has median 0.113 and maximum 0.218, so
   values near 0.2 are noise.
6. **Catalog data.** The upstream `hub/web/data/symbols.json` and `instruments.json` (one-line JSON)
   were parsed and every string compared with each file's literals.
7. **Classification.** *none*: at most 2 verbatim lines and Jaccard below 0.25. *substantial*: 10 or
   more novel verbatim lines, 10 or more lines blamed to an upstream path, or Jaccard 0.45 or more
   with a sequence ratio 0.4 or more. *generic*: the rest (licence templates, attribution lines,
   generic CSS).

**Limitation.** This finds copied text and structure. It cannot prove that code which shares
neither was not written by following upstream logic. That is why the two files that carried
TradeX attribution were rewritten under a clean-room procedure rather than only measured.

## Clean-room replacement of the market adapters

`public_sources.py` (Bybit, OKX, Coinbase Exchange, Kraken) and `deriv.py` (Deriv) were deleted
and replaced by new modules with new names, so history shows a clean break:

| New module | Venue | Written from |
| --- | --- | --- |
| [`public_venue.py`](../../joseph-market-engine/src/joseph/market_data/adapters/public_venue.py) | shared rules | Joseph's `BaseVenueAdapter`, `MarketDataPort`, `FeedState` and `VenueCapabilities` contracts |
| [`bybit.py`](../../joseph-market-engine/src/joseph/market_data/adapters/bybit.py) | Bybit spot, linear, inverse | [Bybit v5 API](https://bybit-exchange.github.io/docs/v5/intro): `market/instruments-info`, `market/kline`, `market/tickers`, public `kline.{interval}.{symbol}` stream |
| [`okx.py`](../../joseph-market-engine/src/joseph/market_data/adapters/okx.py) | OKX spot | [OKX v5 API](https://www.okx.com/docs-v5/en/): `public/instruments`, `market/candles`, `market/history-candles`, `market/ticker` |
| [`coinbase.py`](../../joseph-market-engine/src/joseph/market_data/adapters/coinbase.py) | Coinbase Exchange spot | [Coinbase Exchange REST](https://docs.cdp.coinbase.com/exchange/introduction/welcome): `products`, `products/{id}/candles`, `products/{id}/ticker` |
| [`kraken.py`](../../joseph-market-engine/src/joseph/market_data/adapters/kraken.py) | Kraken spot | [Kraken Spot REST](https://docs.kraken.com/api/docs/rest-api/get-ohlc-data): `AssetPairs`, `OHLC`, `Ticker` |
| [`deriv_ws.py`](../../joseph-market-engine/src/joseph/market_data/adapters/deriv_ws.py) | Deriv reference quotes | [Deriv API](https://developers.deriv.com/): public WebSocket `wss://api.derivws.com/trading/v1/options/ws/public`, [`active_symbols`](https://developers.deriv.com/llms/active-symbols.md), [`ticks_history`](https://developers.deriv.com/llms/ticks-history.md) |

Wiring: [`factory.py`](../../joseph-market-engine/src/joseph/market_data/adapters/factory.py)
maps each public venue to its adapter class and REST origin (`PUBLIC_VENUES`) with the same
`(3.0 requests/s, burst 5)` pace as before, and builds `deriv_ws.DerivAdapter`.
`bootstrap.py` needs no change: it only calls `factory.build_adapters`.

### Procedure

1. **No reading of the old implementation.** The author of the new modules did not open, print or
   diff `public_sources.py` or `deriv.py`. The file-level similarity analysis of those two files
   was delegated to a separate agent whose instructions forbade passing back any line, identifier,
   URL or constant from them; it reported numbers only.
2. **Allowed inputs.** (a) Joseph's own contracts and code: `MarketDataPort`, `SparseBarsPort`,
   `BaseVenueAdapter`, `ws.stream_with_recovery`, `VenueHttp`, the feed router and registry, the
   instrument-ID contract in `domain/instruments.py`, and the Market-service ID conventions that the
   Rust `crates/market-feeds` documents (`bybit:spot:S_BTCUSDT`, `bybit:perp:I_BTCUSD`,
   `kraken:spot:XBTUSD`); (b) the tests that exercise the adapters, found with
   `code-review-graph query importers_of` and `grep` (`test_public_sources.py`, the integration
   `conftest.py`); (c) the user documentation (`TRADEX_INTEGRATION.md`, `MARKET_DATA_SCOPE.md`,
   `README.md`); (d) the venues' official API documentation linked above.
3. **Black-box acceptance check.** After the new modules passed the tests, a script in the
   session scratchpad ran the old and the new adapters on the same synthetic responses and
   compared only their observable outputs: instrument IDs, source labels, feed states,
   capabilities and the request endpoints. It never printed the old source. Instrument IDs,
   candle and snapshot source labels, feed states, endpoints and the Deriv WebSocket URL matched.
   The two observed differences that changed behaviour were then aligned: Coinbase products with
   status `delisted` are not listed, and Deriv instrument metadata is labelled `deriv.ws`.
4. **Tests.** `test_public_sources.py` was replaced by
   [`test_public_venues.py`](../../joseph-market-engine/tests/unit/market_data/test_public_venues.py).
   Every behavioural assertion of the old file is kept: one RWA listing per venue with USDT or USD
   quotes, bounded and ordered history, `POLL` history, snapshot prices, no 24-hour change on
   Kraken, native WebSocket candles only on Bybit and Deriv, `NotFoundError` for a wrong market
   type, at most three pooled Deriv connections for six requests, zero Deriv volume, the
   `deriv.history` label, progressive search with a slow provider, live subscription frames and
   connection cleanup. Only the module and class names changed. New assertions pin the canonical
   IDs, the documented REST origins, Bybit category prefixes and inverse volume, Kraken's `XBT`
   mapping, Deriv's exclusion of synthetic indices and answered-window coverage.
5. **Fixtures.** All response bodies in the new test are synthetic, follow the shapes in the
   venues' documentation and use made-up values (the module docstring says so).

### Intentional differences from the replaced adapters

| Area | Before | Now | Reason |
| --- | --- | --- | --- |
| Display symbols | `BASE/QUOTE` everywhere | Native symbol (`BTCUSDT`, `BTC-USD`), Kraken `wsname`, Deriv display name | Joseph's other native adapters show native symbols; Bybit spot and perpetual no longer share one label |
| Timeframes | Bybit and OKX 1m–1d (7); Coinbase without 6h | Every documented UTC-grid interval: Bybit and OKX add 3m, 2h, 6h, 12h, 1w, 1M; Coinbase adds 6h | Native bars replace engine aggregation where the venue publishes them |
| Candle quote turnover | Not filled | Filled where the venue publishes it | More data, no change to base volume |
| Bybit snapshot | No mark or index price | `markPrice`, `indexPrice` | Published by the same ticker call |
| Metadata details | Lot and minimum size from precision only | Venue minimum sizes (`minOrderQty`, `minSz`, `ordermin`) and Bybit funding interval | Published by the same metadata call |
| Deriv quote of non-pair indices | `REFERENCE` | `PTS` (index points) | Documented in the module; not part of any ID |
| Deriv history request | `count` equal to the bars wanted | Windows of up to 5,000 bars with explicit `start` | An answered window is never truncated, so it can prove coverage |

## Drawing bridge and shell files

No file in `joseph-terminal` contains TradeX source text, so none needed a rewrite:

- **`packages/drawing-tools/src/reference/`.** The bridge imports 13 names, all public exports of
  the MIT `lightweight-charts-drawing@0.6.2` package, and builds its catalog at run time from the
  package's `OVERLAY_SPECS`. The upstream's `hub/vendor/lightweight-charts-drawing.umd.js` is
  byte-identical to that package's published UMD build, so resemblance to it is resemblance to the
  MIT package. Against the TradeX glue that drives the package (`hub/lightweight.html`) the bridge
  has 0 verbatim lines, a sequence ratio of 0.043 and a longest common token run of 4. After
  removing identifiers that exist in the MIT package or in Joseph before `f446765`, the only word
  shared with TradeX was "TradeX" in a doc comment, now corrected to name the MIT package. The
  package still ships, so its MIT licence text stays in
  `joseph-terminal/licenses/tradex/licenses/MIT-lightweight-charts-drawing.txt` and is credited on
  `/notices`.
- **`drawing-favorites.tsx`** implements the same feature idea as upstream `hub/drawing_favbar.js`
  (a floating favourites bar with a drag grip and an orientation toggle) in independent React code:
  0 verbatim lines, sequence ratio 0.091, no shared novel shingles, state in Joseph's workspace
  document instead of `localStorage`. A feature idea is not source text; the reviewer may still
  wish to note where the idea came from.
- **`drawing-toolbar.tsx`, `reference-settings.tsx`, `drawing-style-bar.tsx`, `instrument-selector.tsx`,
  `markets.ts`, `top-bar.tsx`, `icons.tsx`, `chart-tabs.tsx`, `chart-pane.tsx`** carry Joseph-specific
  additions (favourite stars, `reference.*` filtering, Joseph group order, settings forms, venue badges,
  the `rwa` market group, a heatmap/candles conditional). None shares a non-generic line with upstream.
- **`chrome.tsx`** was not touched by `f446765`; it was created in the initial commit. A later commit
  (`14f00bb`) added the status-bar credit "TradeX · Saifullah Shafin", which stays until approval.
- **`stock-heatmap.tsx`** was deleted at `abfce75`; upstream has no heatmap feature.
- **e2e `charting.spec.ts` and `extended-drawings.spec.ts`**: `f446765` only renamed tool IDs to
  `reference.*` and changed the ellipse placement to three clicks.

## File-level rights table

One row per path that `f446765` added or modified (outside the retired snapshot) and that still
existed at `6440237`. "f446765 lines at HEAD" counts lines `git blame -C -C -w` still attributes
to `f446765`. "TradeX lines" counts normalized lines found verbatim in the upstream tree; the
number in brackets excludes lines that also exist in the MIT drawing package or in Joseph before
`f446765`. "Closest upstream" is the upstream file with the highest identifier Jaccard.

Paths changed by `f446765` that no longer exist at `6440237`: `.gitattributes`,
`joseph-market-engine/src/joseph/api/routers/indicators.py`,
`joseph-market-engine/src/joseph/strategy/domain/ast.py`,
`joseph-market-engine/tests/integration/screening/test_qualification_service.py`,
`joseph-terminal/packages/contracts/schemas/strategy.schema.json`,
`joseph-terminal/scripts/upstream-check.mjs` (deleted in `e143830`) and
`joseph-terminal/apps/web/src/shell/stock-heatmap.tsx` (deleted in `abfce75`).

| Path | f446765 | f446765 lines at HEAD / total | TradeX lines (novel) | Closest upstream (Jaccard) | Overlap | Evidence | Disposition |
| --- | --- | --- | --- | --- | --- | --- | --- |
| [`.github/workflows/ci-cd.yml`](../../.github/workflows/ci-cd.yml) | M | 12 / 442 | 0 (0) | `AGENTS.md` (0.176) | none |  | keep as original Joseph |
| [`.github/workflows/security.yml`](../../.github/workflows/security.yml) | M | 3 / 93 | 0 (0) | `setup/install.ps1` (0.097) | none |  | keep as original Joseph |
| [`.gitleaks.toml`](../../.gitleaks.toml) | M | 37 / 73 | 0 (0) | `hub/web/auth_config.json` (0.116) | none |  | keep as original Joseph |
| [`LICENSE`](../../LICENSE) | M | 661 / 661 | 343 (0) | `LICENSE` (1.0) | generic | Verbatim GNU AGPL-3.0 text (FSF text, not TradeX authorship). | keep until approval; replace with the proposed MIT text |
| [`Makefile`](../../Makefile) | M | 3 / 189 | 0 (0) | `AGENTS.md` (0.176) | none |  | keep as original Joseph |
| [`NOTICE`](../../NOTICE) | A | 10 / 13 | 1 (1) | `NOTICE` (0.261) | generic | TradeX attribution line only. | keep as original Joseph; TradeX credit stays until approval (updated) |
| [`README.md`](../../README.md) | M | 29 / 384 | 0 (0) | `README.md` (0.21) | none |  | keep as original Joseph |
| [`deploy/.env.example`](../../deploy/.env.example) | M | 12 / 189 | 0 (0) | `AGENTS.md` (0.186) | none |  | keep as original Joseph |
| [`deploy/docker-compose.scripts.yml`](../../deploy/docker-compose.scripts.yml) | A | 15 / 16 | 0 (0) | `setup/install.sh` (0.056) | none |  | keep as original Joseph |
| [`deploy/docker-compose.yml`](../../deploy/docker-compose.yml) | M | 5 / 198 | 0 (0) | `AGENTS.md` (0.168) | none |  | keep as original Joseph |
| [`docs/CI_CD.md`](../../docs/CI_CD.md) | M | 2 / 86 | 0 (0) | `README.md` (0.179) | none |  | keep as original Joseph |
| [`docs/MARKET_DATA_SCOPE.md`](../../docs/MARKET_DATA_SCOPE.md) | M | 20 / 229 | 0 (0) | `hub/server.py` (0.184) | none |  | keep as original Joseph |
| [`docs/PYTHON_SCRIPTS_AND_MCP.md`](../../docs/PYTHON_SCRIPTS_AND_MCP.md) | A | 216 / 535 | 0 (0) | `hub/server.py` (0.208) | none |  | keep as original Joseph |
| [`docs/TRADEX_INTEGRATION.md`](../../docs/TRADEX_INTEGRATION.md) | A | 116 / 161 | 0 (0) | `README.md` (0.214) | none |  | keep as original Joseph |
| [`joseph-execution-engine/scripts/export_openapi.py`](../../joseph-execution-engine/scripts/export_openapi.py) | M | 16 / 70 | 0 (0) | `hub/tests/pine_convert_harness.js` (0.112) | none |  | keep as original Joseph |
| [`joseph-execution-engine/src/joseph_execution/api/schemas.py`](../../joseph-execution-engine/src/joseph_execution/api/schemas.py) | M | 1 / 247 | 0 (0) | `AGENTS.md` (0.104) | none |  | keep as original Joseph |
| [`joseph-execution-engine/src/joseph_execution/domain/enums.py`](../../joseph-execution-engine/src/joseph_execution/domain/enums.py) | M | 5 / 367 | 0 (0) | `hub/orderflow_api.py` (0.105) | none |  | keep as original Joseph |
| [`joseph-market-engine/COPYING-MIT`](../../joseph-market-engine/NOTICE) (historical path; the file was removed and the engine's licence notice lives in `NOTICE`) | A | 0 / 21 | 10 (0) | `licenses/MIT-lightweight-charts-drawing.txt` (0.973) | generic | Copy of Joseph's original MIT licence. | keep as original Joseph |
| [`joseph-market-engine/Dockerfile`](../../joseph-market-engine/Dockerfile) | M | 3 / 77 | 0 (0) | `setup/install.ps1` (0.149) | none |  | keep as original Joseph |
| [`joseph-market-engine/LICENSE`](../../joseph-market-engine/LICENSE) | M | 661 / 661 | 343 (0) | `LICENSE` (1.0) | generic | Verbatim GNU AGPL-3.0 text. | keep until approval; replace with the proposed MIT text |
| [`joseph-market-engine/NOTICE`](../../joseph-market-engine/NOTICE) | A | 34 / 34 | 10 (10) | `NOTICE` (1.0) | **substantial** | Whole file was a verbatim copy of upstream `NOTICE` (AGPL section 7 terms). | **replaced**: upstream NOTICE copy replaced by the engine's own notice (the engine ships no TradeX material now); the upstream NOTICE stays in `joseph-terminal/licenses/tradex/NOTICE` |
| [`joseph-market-engine/README.md`](../../joseph-market-engine/README.md) | M | 19 / 105 | 0 (0) | `hub/orderflow_api.py` (0.166) | none |  | keep as original Joseph |
| [`joseph-market-engine/pyproject.toml`](../../joseph-market-engine/pyproject.toml) | M | 6 / 152 | 0 (0) | `README.md` (0.11) | none |  | keep as original Joseph |
| [`joseph-market-engine/script-runner/Dockerfile`](../../joseph-market-engine/script-runner/Dockerfile) | A | 9 / 11 | 0 (0) | `build/package.json` (0.094) | none |  | keep as original Joseph |
| [`joseph-market-engine/scripts/export_openapi.py`](../../joseph-market-engine/scripts/export_openapi.py) | M | 49 / 387 | 0 (0) | `scripts/build_web.py` (0.137) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/alerts/domain/model.py`](../../joseph-market-engine/src/joseph/alerts/domain/model.py) | M | 9 / 469 | 0 (0) | `bridge/mt5_bridge.py` (0.131) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/api/app.py`](../../joseph-market-engine/src/joseph/api/app.py) | M | 17 / 169 | 0 (0) | `bridge/mt5_bridge.py` (0.111) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/api/routers/heatmap.py`](../../joseph-market-engine/src/joseph/api/routers/heatmap.py) | A | 29 / 74 | 0 (0) | `hub/orderflow_trades.py` (0.077) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/api/routers/market.py`](../../joseph-market-engine/src/joseph/api/routers/market.py) | M | 1 / 233 | 0 (0) | `bridge/mt5_bridge.py` (0.127) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/api/routers/script_jobs.py`](../../joseph-market-engine/src/joseph/api/routers/script_jobs.py) | A | 131 / 161 | 0 (0) | `hub/web/api_shim.js` (0.086) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/api/routers/scripts.py`](../../joseph-market-engine/src/joseph/api/routers/scripts.py) | A | 247 / 493 | 0 (0) | `hub/ind_dialog.js` (0.143) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/bootstrap.py`](../../joseph-market-engine/src/joseph/bootstrap.py) | M | 69 / 908 | 0 (0) | `hub/server.py` (0.14) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/domain/instruments.py`](../../joseph-market-engine/src/joseph/domain/instruments.py) | M | 6 / 346 | 0 (0) | `hub/orderflow_api.py` (0.102) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/domain/market.py`](../../joseph-market-engine/src/joseph/domain/market.py) | M | 13 / 508 | 0 (0) | `hub/orderflow_api.py` (0.156) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/adapters/alpaca.py`](../../joseph-market-engine/src/joseph/market_data/adapters/alpaca/) (the file is now the `alpaca/` package) | M | 55 / 3471 | 0 (0) | `hub/server.py` (0.228) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/adapters/base.py`](../../joseph-market-engine/src/joseph/market_data/adapters/base.py) | M | 63 / 1130 | 0 (0) | `hub/orderflow_api.py` (0.162) | none |  | keep as original Joseph |
| `joseph-market-engine/src/joseph/market_data/adapters/deriv.py` | A | 443 / 531 | 0 (0) | `hub/web/feeds_web.js` (0.184) | none | Carried AGPL header and TradeX attribution. 0 verbatim lines; Jaccard 0.184. Replaced anyway. | **replaced** (clean-room): [`deriv_ws.py`](../../joseph-market-engine/src/joseph/market_data/adapters/deriv_ws.py); file deleted |
| [`joseph-market-engine/src/joseph/market_data/adapters/factory.py`](../../joseph-market-engine/src/joseph/market_data/adapters/factory.py) | M | 16 / 344 | 0 (0) | `hub/web/feeds_web.js` (0.145) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/adapters/fugle.py`](../../joseph-market-engine/src/joseph/market_data/adapters/fugle.py) | M | 57 / 582 | 0 (0) | `hub/orderflow_api.py` (0.171) | none |  | keep as original Joseph |
| `joseph-market-engine/src/joseph/market_data/adapters/public_sources.py` | A | 642 / 718 | 0 (0) | `hub/web/feeds_web.js` (0.188) | none | Carried AGPL header and TradeX attribution. 0 verbatim lines vs upstream `hub/feeds/*.py`; identifier Jaccard 0.188 (baseline noise). Replaced anyway as the proposal requires. | **replaced** (clean-room): [`bybit.py`](../../joseph-market-engine/src/joseph/market_data/adapters/bybit.py), [`okx.py`](../../joseph-market-engine/src/joseph/market_data/adapters/okx.py), [`coinbase.py`](../../joseph-market-engine/src/joseph/market_data/adapters/coinbase.py), [`kraken.py`](../../joseph-market-engine/src/joseph/market_data/adapters/kraken.py), [`public_venue.py`](../../joseph-market-engine/src/joseph/market_data/adapters/public_venue.py); file deleted |
| [`joseph-market-engine/src/joseph/market_data/adapters/twse.py`](../../joseph-market-engine/src/joseph/market_data/adapters/twse/) (the file is now the `twse/` package) | M | 16 / 3560 | 0 (0) | `hub/server.py` (0.226) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/candle_store.py`](../../joseph-market-engine/src/joseph/market_data/app/candle_store.py) | M | 14 / 323 | 0 (0) | `hub/orderflow_trades.py` (0.164) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/derived_bars.py`](../../joseph-market-engine/src/joseph/market_data/app/derived_bars.py) | M | 37 / 648 | 0 (0) | `hub/orderflow_api.py` (0.178) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/heatmap.py`](../../joseph-market-engine/src/joseph/market_data/app/heatmap.py) | A | 30 / 390 | 0 (0) | `hub/orderflow_trades.py` (0.115) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/ports.py`](../../joseph-market-engine/src/joseph/market_data/app/ports.py) | M | 44 / 448 | 0 (0) | `hub/orderflow_api.py` (0.147) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/registry.py`](../../joseph-market-engine/src/joseph/market_data/app/registry.py) | M | 71 / 298 | 0 (0) | `hub/feedlog.py` (0.15) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/service.py`](../../joseph-market-engine/src/joseph/market_data/app/service.py) | M | 93 / 1305 | 1 (1) | `hub/feedlog.py` (0.188) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/market_data/app/universe.py`](../../joseph-market-engine/src/joseph/market_data/app/universe.py) | A | 209 / 221 | 0 (0) | `hub/orderflow_trades.py` (0.116) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/__init__.py`](../../joseph-market-engine/src/joseph/mcp/__init__.py) | A | 1 / 4 | 0 (0) | `licenses/NOTICE-klinecharts.txt` (0.04) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/__main__.py`](../../joseph-market-engine/src/joseph/mcp/__main__.py) | A | 93 / 103 | 0 (0) | `hub/logbus.py` (0.105) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/application.py`](../../joseph-market-engine/src/joseph/mcp/application.py) | A | 211 / 221 | 0 (0) | `bridge/mt5_bridge.py` (0.104) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/auth.py`](../../joseph-market-engine/src/joseph/mcp/auth.py) | A | 368 / 377 | 0 (0) | `hub/web/supabase_accounts.sql` (0.132) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/catalog.py`](../../joseph-market-engine/src/joseph/mcp/catalog.py) | A | 241 / 253 | 0 (0) | `bridge/mt5_bridge.py` (0.118) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/contracts/execution.json`](../../joseph-market-engine/src/joseph/mcp/contracts/execution.json) | A | 2 / 2071 | 0 (0) | `hub/web/api_shim.js` (0.128) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/gateway.py`](../../joseph-market-engine/src/joseph/mcp/gateway.py) | A | 215 / 222 | 0 (0) | `bridge/mt5_bridge.py` (0.139) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/protocol.py`](../../joseph-market-engine/src/joseph/mcp/protocol.py) | A | 409 / 421 | 0 (0) | `bridge/mt5_bridge.py` (0.126) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/mcp/terminal.py`](../../joseph-market-engine/src/joseph/mcp/terminal.py) | A | 322 / 338 | 0 (0) | `bridge/mt5_bridge.py` (0.112) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/platform/config.py`](../../joseph-market-engine/src/joseph/platform/config.py) | M | 48 / 865 | 0 (0) | `hub/server.py` (0.162) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/__init__.py`](../../joseph-market-engine/src/joseph/scripts/__init__.py) | A | 1 / 4 | 0 (0) | `licenses/NOTICE-klinecharts.txt` (0.04) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/accounting.py`](../../joseph-market-engine/src/joseph/scripts/accounting.py) | A | 106 / 257 | 0 (0) | `hub/orderflow_api.py` (0.099) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/jobs.py`](../../joseph-market-engine/src/joseph/scripts/jobs.py) | A | 580 / 1050 | 0 (0) | `hub/server.py` (0.157) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/models.py`](../../joseph-market-engine/src/joseph/scripts/models.py) | A | 556 / 1018 | 0 (0) | `hub/vela.html` (0.185) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/repository.py`](../../joseph-market-engine/src/joseph/scripts/repository.py) | A | 221 / 260 | 0 (0) | `hub/web/supabase_accounts.sql` (0.121) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/runner.py`](../../joseph-market-engine/src/joseph/scripts/runner.py) | A | 119 / 373 | 0 (0) | `setup/tradex_setup.py` (0.131) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/service.py`](../../joseph-market-engine/src/joseph/scripts/service.py) | A | 330 / 1428 | 0 (0) | `hub/server.py` (0.187) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/scripts/worker.py`](../../joseph-market-engine/src/joseph/scripts/worker.py) | A | 1259 / 1950 | 0 (0) | `hub/vela.html` (0.185) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph/signals/domain/signal.py`](../../joseph-market-engine/src/joseph/signals/domain/signal.py) | M | 1 / 258 | 0 (0) | `bridge/mt5_bridge.py` (0.107) | none |  | keep as original Joseph |
| [`joseph-market-engine/src/joseph_script/__init__.py`](../../joseph-market-engine/src/joseph_script/__init__.py) | A | 103 / 367 | 0 (0) | `hub/vela.html` (0.141) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/architecture/test_code_standards.py`](../../joseph-market-engine/tests/architecture/test_code_standards.py) | M | 3 / 2069 | 0 (0) | `hub/server.py` (0.164) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/api/conftest.py`](../../joseph-market-engine/tests/integration/api/conftest.py) | M | 7 / 156 | 0 (0) | `hub/web/feeds_web.js` (0.071) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/api/test_market_api.py`](../../joseph-market-engine/tests/integration/api/test_market_api.py) | M | 4 / 777 | 0 (0) | `bridge/mt5_bridge.py` (0.163) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/api/test_session_api.py`](../../joseph-market-engine/tests/integration/api/test_session_api.py) | M | 2 / 198 | 0 (0) | `bridge/mt5_bridge.py` (0.112) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/api/test_trade_recording_wiring.py`](../../joseph-market-engine/tests/integration/api/test_trade_recording_wiring.py) | M | 7 / 147 | 0 (0) | `hub/web/orderflow_web.js` (0.095) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/mcp/test_api.py`](../../joseph-market-engine/tests/integration/mcp/test_api.py) | A | 317 / 330 | 0 (0) | `bridge/mt5_bridge.py` (0.134) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/mcp/test_protocol.py`](../../joseph-market-engine/tests/integration/mcp/test_protocol.py) | A | 227 / 242 | 0 (0) | `bridge/mt5_bridge.py` (0.108) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/scripts/test_api.py`](../../joseph-market-engine/tests/integration/scripts/test_api.py) | A | 409 / 480 | 0 (0) | `bridge/mt5_bridge.py` (0.136) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/integration/scripts/test_isolation.py`](../../joseph-market-engine/tests/integration/scripts/test_isolation.py) | A | 101 / 189 | 0 (0) | `hub/tests/pine_convert_harness.js` (0.103) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/unit/market_data/test_ccxt.py`](../../joseph-market-engine/tests/unit/market_data/test_ccxt.py) | M | 11 / 437 | 0 (0) | `hub/server.py` (0.135) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/unit/market_data/test_fugle.py`](../../joseph-market-engine/tests/unit/market_data/test_fugle.py) | M | 84 / 402 | 0 (0) | `hub/orderflow_api.py` (0.137) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/unit/market_data/test_mock_and_service.py`](../../joseph-market-engine/tests/unit/market_data/test_mock_and_service.py) | M | 56 / 400 | 0 (0) | `hub/web/feeds_web.js` (0.132) | none |  | keep as original Joseph |
| `joseph-market-engine/tests/unit/market_data/test_public_sources.py` | A | 592 / 613 | 0 (0) | `hub/web/feeds_web.js` (0.196) | none | Inline fixtures: 4 generic public strings coincide with upstream catalog data, 0 upstream-specific tickers. | **replaced**: [`test_public_venues.py`](../../joseph-market-engine/tests/unit/market_data/test_public_venues.py) with synthetic fixtures written from the venues' docs; behavioural assertions kept; file deleted |
| [`joseph-market-engine/tests/unit/scripts/test_accounting.py`](../../joseph-market-engine/tests/unit/scripts/test_accounting.py) | A | 97 / 151 | 0 (0) | `hub/orderflow_delta.js` (0.087) | none |  | keep as original Joseph |
| [`joseph-market-engine/tests/unit/scripts/test_models.py`](../../joseph-market-engine/tests/unit/scripts/test_models.py) | A | 177 / 181 | 0 (0) | `hub/tests/pine_convert_harness.js` (0.11) | none |  | keep as original Joseph |
| [`joseph-market-engine/uv.lock`](../../joseph-market-engine/uv.lock) | M | 133 / 2994 | 0 (0) | `UPSTREAM.json` (0.062) | none |  | keep as original Joseph |
| [`joseph-terminal/.dependency-cruiser.cjs`](../../joseph-terminal/.dependency-cruiser.cjs) | M | 3 / 135 | 0 (0) | `AGENTS.md` (0.109) | none |  | keep as original Joseph |
| [`joseph-terminal/.prettierignore`](../../joseph-terminal/.prettierignore) | M | 0 / 22 | 0 (0) | `docs/WEB_BETA.md` (0.06) | none |  | keep as original Joseph |
| [`joseph-terminal/Dockerfile`](../../joseph-terminal/Dockerfile) | M | 2 / 63 | 0 (0) | `setup/install.sh` (0.112) | none |  | keep as original Joseph |
| [`joseph-terminal/LICENSE`](../../joseph-terminal/LICENSE) | M | 661 / 661 | 343 (0) | `LICENSE` (1.0) | generic | Verbatim GNU AGPL-3.0 text. | keep until approval; replace with the proposed MIT text |
| [`joseph-terminal/NOTICE`](../../joseph-terminal/NOTICE) | M | 8 / 23 | 1 (1) | `NOTICE` (0.242) | generic | TradeX attribution line and AGPL statement only. | keep as original Joseph; TradeX credit stays until approval (updated) |
| [`joseph-terminal/README.md`](../../joseph-terminal/README.md) | M | 1 / 62 | 0 (0) | `README.md` (0.171) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e-fullstack/chart-recovery.spec.ts`](../../joseph-terminal/apps/web/e2e-fullstack/chart-recovery.spec.ts) | M | 40 / 235 | 0 (0) | `hub/lab.js` (0.14) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e-fullstack/python-and-mcp.spec.ts`](../../joseph-terminal/apps/web/e2e-fullstack/python-and-mcp.spec.ts) | A | 188 / 355 | 0 (0) | `hub/web/api_shim.js` (0.176) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/chart-tabs.spec.ts`](../../joseph-terminal/apps/web/e2e/chart-tabs.spec.ts) | M | 1 / 87 | 0 (0) | `hub/lightweight.html` (0.098) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/charting.spec.ts`](../../joseph-terminal/apps/web/e2e/charting.spec.ts) | M | 12 / 397 | 0 (0) | `hub/layouts.js` (0.179) | none | Only tool-id renames to `reference.*` (12 lines). | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/extended-drawings.spec.ts`](../../joseph-terminal/apps/web/e2e/extended-drawings.spec.ts) | M | 11 / 196 | 0 (0) | `hub/log_panel.js` (0.136) | none | Tool-id renames and 3-click ellipse placement (11 lines). | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/support.ts`](../../joseph-terminal/apps/web/e2e/support.ts) | M | 9 / 210 | 0 (0) | `hub/layouts.js` (0.147) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/terminal.spec.ts`](../../joseph-terminal/apps/web/e2e/terminal.spec.ts) | M | 12 / 175 | 0 (0) | `hub/layouts.js` (0.138) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/e2e/workspace-export.spec.ts`](../../joseph-terminal/apps/web/e2e/workspace-export.spec.ts) | M | 12 / 151 | 0 (0) | `hub/drawing_favbar.js` (0.123) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/package.json`](../../joseph-terminal/apps/web/package.json) | M | 1 / 30 | 0 (0) | `build/package.json` (0.141) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/playwright.fullstack.config.ts`](../../joseph-terminal/apps/web/playwright.fullstack.config.ts) | M | 3 / 129 | 0 (0) | `AGENTS.md` (0.096) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/app/notices/page.tsx`](../../joseph-terminal/apps/web/src/app/notices/page.tsx) | M | 20 / 70 | 1 (1) | `NOTICE` (0.198) | generic | Attribution section ("Based on TradeX by Saifullah Shafin", AGPL source link); no TradeX code. | keep as original Joseph; TradeX credit stays until approval (updated) |
| [`joseph-terminal/apps/web/src/composition/features.test.ts`](../../joseph-terminal/apps/web/src/composition/features.test.ts) | M | 1 / 68 | 0 (0) | `hub/feeds/__init__.py` (0.07) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/composition/features.ts`](../../joseph-terminal/apps/web/src/composition/features.ts) | M | 4 / 85 | 0 (0) | `THIRD_PARTY_NOTICES.md` (0.084) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/features/alerts/alerts-panel.tsx`](../../joseph-terminal/apps/web/src/features/alerts/alerts-panel.tsx) | M | 7 / 437 | 0 (0) | `hub/log_panel.js` (0.169) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/features/alerts/notifications-panel.tsx`](../../joseph-terminal/apps/web/src/features/alerts/notifications-panel.tsx) | M | 0 / 554 | 0 (0) | `hub/ind_dialog.js` (0.19) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/features/data-health/data-health-feature.tsx`](../../joseph-terminal/apps/web/src/features/data-health/data-health-feature.tsx) | M | 14 / 405 | 0 (0) | `hub/orderflow_delta.js` (0.144) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/features/drawing/drawing-feature.ts`](../../joseph-terminal/apps/web/src/features/drawing/drawing-feature.ts) | M | 4 / 189 | 0 (0) | `hub/orderflow_autofit.js` (0.108) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/features/trading/ui/primitives.tsx`](../../joseph-terminal/apps/web/src/features/trading/ui/primitives.tsx) | M | 5 / 324 | 0 (0) | `hub/ind_dialog.js` (0.117) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/chart-grid.tsx`](../../joseph-terminal/apps/web/src/shell/chart-grid.tsx) | M | 3 / 313 | 0 (0) | `hub/drawing_favbar.js` (0.184) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/chart-pane.tsx`](../../joseph-terminal/apps/web/src/shell/chart-pane.tsx) | M | 51 / 1382 | 0 (0) | `hub/vela.html` (0.242) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/chart-tabs.test.tsx`](../../joseph-terminal/apps/web/src/shell/chart-tabs.test.tsx) | M | 2 / 167 | 0 (0) | `hub/layouts.js` (0.118) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/chart-tabs.tsx`](../../joseph-terminal/apps/web/src/shell/chart-tabs.tsx) | M | 23 / 165 | 0 (0) | `hub/drawing_favbar.js` (0.145) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/charting.test.tsx`](../../joseph-terminal/apps/web/src/shell/charting.test.tsx) | M | 10 / 515 | 0 (0) | `hub/vela.html` (0.175) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/drawing-favorites.module.css`](../../joseph-terminal/apps/web/src/shell/drawing-favorites.module.css) | A | 12 / 20 | 0 (0) | `hub/drawing_favbar.js` (0.095) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/drawing-favorites.tsx`](../../joseph-terminal/apps/web/src/shell/drawing-favorites.tsx) | A | 199 / 209 | 0 (0) | `hub/drawing_favbar.js` (0.208) | none | Same feature idea as upstream `hub/drawing_favbar.js` (floating favourites bar), independent React code: 0 verbatim, sequence ratio 0.091, state in the workspace document. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/drawing-style-bar.tsx`](../../joseph-terminal/apps/web/src/shell/drawing-style-bar.tsx) | M | 28 / 396 | 0 (0) | `hub/log_panel.js` (0.163) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/drawing-toolbar.tsx`](../../joseph-terminal/apps/web/src/shell/drawing-toolbar.tsx) | M | 104 / 466 | 0 (0) | `hub/web/auth_web.js` (0.184) | none | f446765 added favourite stars, `reference.*` filtering, Joseph group order; 0 verbatim. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/icons.tsx`](../../joseph-terminal/apps/web/src/shell/icons.tsx) | M | 6 / 136 | 0 (0) | `hub/drawing_favbar.js` (0.076) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/indicator-library.tsx`](../../joseph-terminal/apps/web/src/shell/indicator-library.tsx) | M | 94 / 843 | 1 (0) | `docs/architecture/tradex-architecture.html` (0.195) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/instrument-selector.tsx`](../../joseph-terminal/apps/web/src/shell/instrument-selector.tsx) | M | 39 / 566 | 0 (0) | `hub/symbol_search.js` (0.199) | none | Venue badges and parallel search; 3 badge abbreviations (OKX/CB/KRK) coincide with trivial exchange abbreviations. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/markets.ts`](../../joseph-terminal/apps/web/src/shell/markets.ts) | M | 28 / 232 | 0 (0) | `hub/ind_dialog.js` (0.116) | none | `rwa` group and venue-order arrays (venue ids); 0 verbatim. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/mcp-control.tsx`](../../joseph-terminal/apps/web/src/shell/mcp-control.tsx) | A | 669 / 696 | 0 (0) | `hub/web/api_shim.js` (0.177) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/python-editor.tsx`](../../joseph-terminal/apps/web/src/shell/python-editor.tsx) | A | 820 / 911 | 0 (0) | `hub/ind_dialog.js` (0.183) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/python-painter.ts`](../../joseph-terminal/apps/web/src/shell/python-painter.ts) | A | 526 / 540 | 0 (0) | `hub/orderflow_profile.js` (0.186) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/python-state.ts`](../../joseph-terminal/apps/web/src/shell/python-state.ts) | A | 76 / 107 | 0 (0) | `hub/ind_dialog.js` (0.082) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/python-studies.tsx`](../../joseph-terminal/apps/web/src/shell/python-studies.tsx) | A | 145 / 613 | 0 (0) | `hub/layouts.js` (0.214) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/python-ui.test.tsx`](../../joseph-terminal/apps/web/src/shell/python-ui.test.tsx) | A | 178 / 257 | 0 (0) | `hub/ind_dialog.js` (0.139) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/reference-settings.tsx`](../../joseph-terminal/apps/web/src/shell/reference-settings.tsx) | A | 354 / 363 | 0 (0) | `hub/layouts.js` (0.163) | none | Settings dialog for `reference.*` drawings; 0 verbatim vs `hub/lightweight.html`. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/script-dialog.tsx`](../../joseph-terminal/apps/web/src/shell/script-dialog.tsx) | A | 63 / 92 | 1 (0) | `docs/architecture/tradex-architecture.html` (0.104) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/script-ui.module.css`](../../joseph-terminal/apps/web/src/shell/script-ui.module.css) | A | 97 / 116 | 2 (0) | `docs/architecture/tradex-architecture.html` (0.127) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/shell.test.tsx`](../../joseph-terminal/apps/web/src/shell/shell.test.tsx) | M | 71 / 397 | 0 (0) | `hub/ind_dialog.js` (0.171) | none |  | keep as original Joseph |
| [`joseph-terminal/apps/web/src/shell/top-bar.tsx`](../../joseph-terminal/apps/web/src/shell/top-bar.tsx) | M | 7 / 374 | 0 (0) | `hub/ind_dialog.js` (0.148) | none | Only a heatmap/candles conditional (7 blamed lines after `-w`). | keep as original Joseph |
| [`joseph-terminal/apps/web/src/styles/shell.css`](../../joseph-terminal/apps/web/src/styles/shell.css) | M | 10 / 2219 | 18 (0) | `hub/hub.html` (0.25) | generic | 18 generic CSS declarations that predate f446765. | keep as original Joseph |
| [`joseph-terminal/apps/web/src/styles/tokens.css`](../../joseph-terminal/apps/web/src/styles/tokens.css) | M | 13 / 133 | 1 (0) | `docs/architecture/tradex-architecture.html` (0.096) | none |  | keep as original Joseph |
| [`joseph-terminal/docs/THIRD_PARTY_NOTICES.md`](../../joseph-terminal/docs/THIRD_PARTY_NOTICES.md) | M | 18 / 50 | 0 (0) | `NOTICE` (0.182) | none |  | keep as original Joseph |
| [`joseph-terminal/eslint.config.mjs`](../../joseph-terminal/eslint.config.mjs) | M | 0 / 633 | 0 (0) | `hub/pine_convert.js` (0.133) | none |  | keep as original Joseph |
| [`joseph-terminal/licenses/MIT-joseph-original.txt`](../../joseph-terminal/licenses/MIT-joseph-original.txt) | A | 0 / 21 | 10 (0) | `licenses/MIT-lightweight-charts-drawing.txt` (0.948) | generic | Copy of Joseph's original MIT licence. | keep as original Joseph |
| [`joseph-terminal/package.json`](../../joseph-terminal/package.json) | M | 1 / 69 | 0 (0) | `build/package.json` (0.101) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/chart-core/src/adapters/lwc/lwc-chart-port.ts`](../../joseph-terminal/packages/chart-core/src/adapters/lwc/lwc-chart-port.ts) | M | 37 / 1664 | 1 (0) | `hub/vendor/lightweight-charts.standalone.production.js` (0.272) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/chart-core/src/chart-port.ts`](../../joseph-terminal/packages/chart-core/src/chart-port.ts) | M | 6 / 433 | 0 (0) | `hub/vela.html` (0.193) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/openapi/execution-engine.openapi.json`](../../joseph-terminal/packages/contracts/openapi/execution-engine.openapi.json) | M | 2 / 2071 | 0 (0) | `hub/web/api_shim.js` (0.128) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/openapi/market-engine.openapi.json`](../../joseph-terminal/packages/contracts/openapi/market-engine.openapi.json) | M | 1778 / 5708 | 0 (0) | `hub/server.py` (0.207) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/package.json`](../../joseph-terminal/packages/contracts/package.json) | M | 3 / 18 | 0 (0) | `build/package.json` (0.109) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/schemas/common.schema.json`](../../joseph-terminal/packages/contracts/schemas/common.schema.json) | M | 140 / 339 | 0 (0) | `hub/orderflow_api.py` (0.14) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/schemas/market.schema.json`](../../joseph-terminal/packages/contracts/schemas/market.schema.json) | M | 65 / 1139 | 0 (0) | `hub/orderflow_api.py` (0.168) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/schemas/python-scripts.schema.json`](../../joseph-terminal/packages/contracts/schemas/python-scripts.schema.json) | A | 1696 / 3155 | 0 (0) | `hub/vela.html` (0.192) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/schemas/signal.schema.json`](../../joseph-terminal/packages/contracts/schemas/signal.schema.json) | M | 7 / 417 | 0 (0) | `hub/orderflow_delta.js` (0.119) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/schemas/workspace.schema.json`](../../joseph-terminal/packages/contracts/schemas/workspace.schema.json) | M | 354 / 548 | 0 (0) | `hub/vela.html` (0.133) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/scripts/generate-types.mjs`](../../joseph-terminal/packages/contracts/scripts/generate-types.mjs) | M | 29 / 177 | 0 (0) | `hub/tests/pine_convert_harness.js` (0.142) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/client/python.ts`](../../joseph-terminal/packages/contracts/src/client/python.ts) | A | 192 / 417 | 0 (0) | `hub/lab.js` (0.146) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/generated/contracts.ts`](../../joseph-terminal/packages/contracts/src/generated/contracts.ts) | M | 586 / 4073 | 0 (0) | `hub/server.py` (0.2) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/generated/validators.cjs`](../../joseph-terminal/packages/contracts/src/generated/validators.cjs) | A | 0 / 13 | 0 (0) | `hub/vela.html` (0.15) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/generated/validators.d.cts`](../../joseph-terminal/packages/contracts/src/generated/validators.d.cts) | A | 12 / 19 | 0 (0) | `vercel.json` (0.051) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/identity.ts`](../../joseph-terminal/packages/contracts/src/identity.ts) | M | 11 / 271 | 0 (0) | `hub/orderflow_api.py` (0.127) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/index.ts`](../../joseph-terminal/packages/contracts/src/index.ts) | M | 2 / 21 | 0 (0) | `requirements.txt` (0.075) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/contracts/src/validation.ts`](../../joseph-terminal/packages/contracts/src/validation.ts) | A | 24 / 30 | 0 (0) | `build/package.json` (0.051) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-core/src/controller.ts`](../../joseph-terminal/packages/drawing-core/src/controller.ts) | M | 24 / 772 | 0 (0) | `hub/vela.html` (0.183) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-core/src/persistence.test.ts`](../../joseph-terminal/packages/drawing-core/src/persistence.test.ts) | M | 1 / 287 | 0 (0) | `hub/vela.html` (0.109) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-core/src/persistence.ts`](../../joseph-terminal/packages/drawing-core/src/persistence.ts) | M | 1 / 468 | 0 (0) | `hub/layouts.js` (0.149) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-core/src/surface.ts`](../../joseph-terminal/packages/drawing-core/src/surface.ts) | M | 4 / 156 | 0 (0) | `hub/vendor/lightweight-charts.standalone.production.js` (0.111) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-core/src/tool.ts`](../../joseph-terminal/packages/drawing-core/src/tool.ts) | M | 55 / 671 | 2 (0) | `docs/architecture/tradex-architecture.html` (0.198) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-tools/package.json`](../../joseph-terminal/packages/drawing-tools/package.json) | M | 2 / 20 | 0 (0) | `build/package.json` (0.138) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-tools/src/index.ts`](../../joseph-terminal/packages/drawing-tools/src/index.ts) | M | 6 / 144 | 0 (0) | `hub/lightweight.html` (0.085) | none |  | keep as original Joseph |
| [`joseph-terminal/packages/drawing-tools/src/reference/index.ts`](../../joseph-terminal/packages/drawing-tools/src/reference/index.ts) | A | 522 / 536 | 0 (0) | `hub/vendor/lightweight-charts-drawing.umd.js` (0.249) | none | Imports 13 names, all public exports of MIT `lightweight-charts-drawing@0.6.2`; catalog built from the package's `OVERLAY_SPECS` at runtime. vs TradeX glue `hub/lightweight.html`: 0 verbatim, sequence ratio 0.043. | keep as original Joseph |
| [`joseph-terminal/packages/drawing-tools/src/reference/reference.test.ts`](../../joseph-terminal/packages/drawing-tools/src/reference/reference.test.ts) | A | 168 / 180 | 0 (0) | `hub/lightweight.html` (0.127) | none | Tests of the MIT-API bridge; 0 verbatim. | keep as original Joseph |
| [`joseph-terminal/packages/terminal-shell/src/workspace.ts`](../../joseph-terminal/packages/terminal-shell/src/workspace.ts) | M | 8 / 653 | 0 (0) | `hub/ind_dialog.js` (0.174) | none |  | keep as original Joseph |
| [`joseph-terminal/pnpm-lock.yaml`](../../joseph-terminal/pnpm-lock.yaml) | M | 14 / 4171 | 0 (0) | `docs/architecture/tradex-architecture.html` (0.053) | none |  | keep as original Joseph |
| [`joseph-terminal/scripts/license-check.mjs`](../../joseph-terminal/scripts/license-check.mjs) | M | 21 / 155 | 0 (0) | `THIRD_PARTY_NOTICES.md` (0.135) | none |  | keep as original Joseph |
| [`joseph-terminal/stylelint.config.mjs`](../../joseph-terminal/stylelint.config.mjs) | M | 0 / 175 | 0 (0) | `hub/web/api_shim.js` (0.086) | none |  | keep as original Joseph |
| [`licenses/MIT-joseph-original.txt`](../../licenses/MIT-joseph-original.txt) | A | 0 / 21 | 10 (0) | `licenses/MIT-lightweight-charts-drawing.txt` (0.973) | generic | Copy of Joseph's original MIT licence. | keep as original Joseph |

## Yahoo and index constituent data

Added 2026-12-05 with the opt-in Yahoo source that the maintainer chose that day. This is
evidence for a decision, not legal advice.

| Path | Origin | Rights note |
| --- | --- | --- |
| `crates/market-feeds/src/yahoo/` | New Joseph source. The pinned OpenTern v0.3.15 (`12741375`, MIT, Copyright (c) 2026 Ahaan Shah) `crates/data/src/{yahoo,overview,provider,fundamentals}.rs` was read as a specification; no code was copied. | MIT. Test fixtures are synthetic shape samples, not Yahoo data. |
| Yahoo Finance endpoints | Called at run time only when `JOSEPH_YAHOO_ENABLED=true` (default off). | Yahoo's API terms allow personal, non-commercial use only; the switch, `deploy/.env.example` and the docs say so, and the data is labelled delayed. A commercial or hosted deployment must not enable it. |
| `crates/market-feeds/data/yahoo/sp500.csv` | `datasets/s-and-p-500-companies` constituents (Symbol, Security, GICS Sector, GICS Sub-Industry) with an Exchange column from the Nasdaq Trader symbol directory, written by `tools/refresh_overview_fallbacks.py`. | Open Data Commons PDDL 1.0. S&P 500 and GICS are trademarks of their owners and are used only to name the list. |
| `crates/market-feeds/data/yahoo/nifty500.csv` | NSE Indices' published NIFTY 500 constituent CSV, unchanged. | Shipped as a fallback, as OpenTern ships it. NSE Indices' terms for redistributing the file were not confirmed in this review; the maintainer should confirm or replace it with a run-time fetch only. The board stays behind the tenant entitlement. NIFTY 500 is a trademark of NSE Indices. |
| `crates/market-core/calendar_data/xnse.json` | Dates of observed NSE sessions, derived by `tools/generate_xnse_calendar.py` from daily bars of five liquid listings; no prices are stored. | Facts (trading dates); generated under the personal-use terms above. |

## OpenTern backtest port

Added 2026-12-07 with the Pine Script and OpenTern parity decision. This is evidence for a
decision, not legal advice.

| Path | Origin | Rights note |
| --- | --- | --- |
| `crates/backtest/src/` | Ported from OpenTern `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (MIT, Copyright (c) 2026 Ahaan Shah): `crates/engine/src/{broker,report}.rs`, `docs/metrics.md`, parts of `crates/pine/src/natives/strategy.rs`, `crates/pine/src/run.rs` (the fill loop), `crates/app/src/strategy.rs` (`trades_csv`) and `crates/engine/src/quant/export.rs` (`cell`). `bar.rs`, `run.rs` and `time.rs` are new Joseph source. | MIT. Ported files carry OpenTern's copyright line, Joseph's port line and `SPDX-License-Identifier: MIT`, and their module docs list the changes. `NOTICE` and `licenses/MIT-opentern.txt` carry the attribution. |
| `crates/backtest/tests/{opentern_engine,order_fills,oracles,live_bars}.rs` | OpenTern's engine tests, `crates/pine/tests/{order_fills,oracles,pending_across_updates}.rs`, with each Pine script re-expressed as a Rust closure and the expected values unchanged. | MIT, as above. The Replay snapshot prices are TradingView observations of BYBIT:SOLUSDT, used as facts. |
| `crates/backtest/tests/oracles/order_fills/*.pine` | OpenTern's TradingView oracle scripts, unchanged, with SHA-256 hashes in the folder's README. | MIT (OpenTern's repository licence; the scripts have no header of their own). Order mechanics only, no trading strategy. |
| `crates/backtest/tests/{emulator,report}.rs` | New Joseph tests. | MIT. |
| `crates/pine/src/` (except `libs.rs`, `host.rs`, `natives/strategy.rs`) | Ported from OpenTern `3b1e4d7c026f587837fbf769f6d52d188d778bd6` (MIT, Copyright (c) 2026 Ahaan Shah): `crates/pine/src/*` and `natives/*` except `natives/strategy.rs`, plus `crates/series/src/{study,ta,drawings,color}.rs` and `crates/core/src/{model,bartime}.rs` and the parts of `calendar.rs` the engine calls. `src/tests.rs` and `src/hunt.rs` are OpenTern's in-crate tests with their inline scripts. | MIT. Same headers and module-doc provenance as the backtest port; `NOTICE` lists the crate. No OpenTern corpus or `tests/scripts` file was copied (they carry no licence); the strategy and broker tests were left out. |
| `crates/pine/src/{host,natives/strategy}.rs`, `crates/pine/tests/` | New Joseph source and tests; the conformance fixtures are Joseph's own generic built-in-style scripts. | MIT. |
| `crates/pine/src/libs.rs`, `crates/pine/libs/TradingView/{ta-9,RelativeValue-3}.pine` | TradingView's published `ta` v9 and `RelativeValue` v3 Pine libraries, unchanged with their MPL-2.0 headers, and OpenTern's file that embeds them. | MPL-2.0, file by file; the crate declares `MIT AND MPL-2.0`. `NOTICE` and `licenses/MPL-2.0-tradingview-pine.txt` carry the notice. Any binary built from the crate contains these sources, which are available in this repository as MPL-2.0 requires. |

## MIT release checklist

"Current state" is the state this review examined. Each "change on approval" item is the exact
edit to make once the maintainer approves this review. Items marked **Done 2026-12-05, approved
by the maintainer** were carried out after that approval.

| Item | Current state | Change on approval |
| --- | --- | --- |
| Root [`LICENSE`](../../LICENSE) | GNU AGPL-3.0 (since `f446765`) | **Done 2026-12-05, approved by the maintainer:** replaced with the [proposed MIT text](#proposed-mit-licence-text), byte-identical to `licenses/MIT-joseph-original.txt` |
| [`joseph-market-engine/LICENSE`](../../joseph-market-engine/LICENSE), [`joseph-terminal/LICENSE`](../../joseph-terminal/LICENSE) | GNU AGPL-3.0 copies | **Done 2026-12-05, approved by the maintainer:** same MIT text; `joseph-market-engine/COPYING-MIT` removed with its `COPY` lines in `joseph-market-engine/Dockerfile` |
| [`joseph-execution-engine/LICENSE`](../../joseph-execution-engine/LICENSE) | MIT | None |
| Root [`NOTICE`](../../NOTICE) | AGPL statement; **Done 2026-12-05:** TradeX credit and review status removed | **Done 2026-12-05, approved by the maintainer:** states MIT; the TradeX line stays removed by maintainer decision |
| [`joseph-terminal/NOTICE`](../../joseph-terminal/NOTICE) | AGPL statement, TradingView, `lightweight-charts-drawing`; **Done 2026-12-05:** TradeX credit removed | **Done 2026-12-05, approved by the maintainer:** states MIT; TradingView and `lightweight-charts-drawing` kept |
| [`joseph-market-engine/NOTICE`](../../joseph-market-engine/NOTICE) | Engine notice; TradeX `NOTICE` copy removed on this branch | **Done 2026-12-05, approved by the maintainer:** states MIT; the `COPYING-MIT` reference removed |
| `joseph-terminal/licenses/tradex/` | **Done 2026-12-05:** `MIT-lightweight-charts-drawing.txt` moved to `joseph-terminal/licenses/` (the terminal `Dockerfile` copies the whole `licenses/` directory, so it needed no change); the rest removed | Move `MIT-lightweight-charts-drawing.txt` to `joseph-terminal/licenses/`; remove the rest (they describe material that no longer ships). Update `joseph-terminal/Dockerfile` if the path changes |
| Terminal UI credit | **Done 2026-12-05:** TradeX credit removed from the status bar (`apps/web/src/shell/chrome.tsx`) and `/notices` (`apps/web/src/app/notices/page.tsx`); `/notices` keeps the AGPL text and corresponding-source link; `shell.test.tsx` and e2e `charting.spec.ts` now assert the `Licenses` link | **Done 2026-12-05, approved by the maintainer:** `/notices` shows the MIT text, TradingView and `lightweight-charts-drawing` credits; the AGPL statement and corresponding-source link removed; the TradeX credit stays removed. New `apps/web/src/app/notices/page.test.tsx` checks the page text against `LICENSE`; `shell.test.tsx` and e2e `charting.spec.ts` assert only the `Licenses` link and needed no change |
| `joseph-terminal/scripts/license-check.mjs` | Requires an AGPL `LICENSE` and `licenses/MIT-lightweight-charts-drawing.txt`; **Done 2026-12-05:** TradeX checks dropped | **Done 2026-12-05, approved by the maintainer:** requires the MIT `LICENSE`; `AGPL-3.0-only` removed from `ALLOWED` |
| Package metadata | `AGPL-3.0-only`: [`Cargo.toml`](../../Cargo.toml) workspace (all crates use `license.workspace`), [`joseph-market-engine/pyproject.toml`](../../joseph-market-engine/pyproject.toml), [`joseph-terminal/package.json`](../../joseph-terminal/package.json), [`joseph-terminal/apps/web/package.json`](../../joseph-terminal/apps/web/package.json). `MIT`: execution engine, `joseph-candles`, terminal `packages/*` | **Done 2026-12-05, approved by the maintainer:** the four values set to `MIT`, and two more found since: `crates/indicators-py/pyproject.toml` and `crates/script-sdk/guests/Cargo.toml` (its own workspace). The lockfiles carry no licence field |
| OCI labels | `AGPL-3.0-only`: `joseph-terminal/Dockerfile`, `ARG IMAGE_LICENSES` in `joseph-market-engine/Dockerfile`, `crates/market-engine/Dockerfile`, and the `org.opencontainers.image.licenses` expression in `.github/workflows/ci-cd.yml` (market: `AGPL-3.0-only AND (MARKET_IMAGE_LICENSES or MIT)`, terminal: `AGPL-3.0-only`). Execution engine: `MIT` | **Done 2026-12-05, approved by the maintainer:** `MIT` for terminal and Rust images; `IMAGE_LICENSES` defaults to `MIT`; the CI market label is `MIT`, or `MIT AND (MARKET_IMAGE_LICENSES)` when that variable is set |
| CI licence gates | `security.yml` dependency review accepts AGPL ("integrated application"); `ci-cd.yml` excludes `joseph-market-engine` from `pip-licenses --fail-on="GPL;AGPL"` | **Done 2026-12-05, approved by the maintainer:** dependency review denies `AGPL-3.0`, `AGPL-3.0-only` and `AGPL-3.0-or-later` besides GPL; `--ignore-packages joseph-market-engine` dropped |
| SPDX headers | 908 MIT, 65 `AGPL-3.0-only` ([inventory](#spdx-header-inventory)) | **Done 2026-12-05, approved by the maintainer:** all 311 `AGPL-3.0-only` headers now in the tree changed to MIT (the 65 listed below plus the files added since, see the note under the list); `crates/market-engine/web/app.css` and `web/index.html` got MIT headers; GPY010 in the market engine's `test_code_standards.py` accepts only MIT, like the execution engine and `system-tests` |
| Docs | `README.md`, `joseph-terminal/README.md`, `docs/CI_CD.md`, `docs/TRADEX_INTEGRATION.md`, `docs/reports/LICENSING_REPORT.md`, `joseph-terminal/docs/THIRD_PARTY_NOTICES.md` describe the AGPL release | **Done 2026-12-05, approved by the maintainer:** licence sections of `README.md`, `joseph-terminal/README.md`, `docs/CI_CD.md`, `docs/reports/LICENSING_REPORT.md` and `joseph-terminal/docs/THIRD_PARTY_NOTICES.md` rewritten for MIT; `TRADEX_INTEGRATION.md` and this review kept as history, marked as applying to the AGPL releases |
| Earlier releases | AGPL releases and images from `f446765` to the last AGPL tag | Keep their source and notices available as released (proposal, MIT condition 4) |
| Other conditions in the proposal | Opentern MIT ports, MPL-2.0 scripts, fonts, icons, SBOM of images and Wasm/JS output | Not covered by this review; no Opentern code has been ported yet (`git grep -i "ahaan"` finds nothing) |

### Contradictions fixed in `LICENSING_REPORT.md`

[`docs/reports/LICENSING_REPORT.md`](../reports/LICENSING_REPORT.md) said the root `LICENSE` is MIT and
covers the whole repository, that the engines ship identical MIT copies, that the terminal keeps
its own MIT `LICENSE`, that built-in indicators are "MIT like the rest of the repository", that
`MARKET_IMAGE_LICENSES` sets the market image's licence label, and that "derived code" remains in
the drawing bridge, shell and the public-source and Deriv adapters. All six statements were stale
and are corrected on this branch; the report also gained a row for `lightweight-charts-drawing`
and a description of what `licenses:check` enforces.

## Proposed MIT licence text

For the root `LICENSE`, `joseph-market-engine/LICENSE` and `joseph-terminal/LICENSE`, identical to
the original Joseph licence preserved in `licenses/MIT-joseph-original.txt`:

```text
MIT License

Copyright (c) 2026 apoman123

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

If Opentern MIT modules are ported before the release, the proposal also requires shipping
Opentern's MIT text with `Copyright (c) 2026 Ahaan Shah`.

## SPDX header inventory

Counted on this branch over tracked and new files (first 2 KiB, any comment style; binary files
skipped). `tools/source_inventory.py` only recognises a header whose comment marker starts the
line, so it misses the ` * SPDX-...` form of TypeScript files and reports fewer MIT headers.

| Area | MIT | AGPL-3.0-only | No header |
| --- | --- | --- | --- |
| `crates/` | 0 | 64 | 35 |
| `joseph-market-engine/` | 318 | 0 | 160 |
| `joseph-execution-engine/` | 146 | 0 | 17 |
| `joseph-terminal/` | 426 | 0 | 76 |
| `joseph-candles/` | 2 | 0 | 4 |
| `system-tests/` | 16 | 0 | 3 |
| `tools/` | 0 | 1 | 0 |
| Root files, `docs/`, `deploy/`, `.github/`, `licenses/` and other configuration | 0 | 0 | 74 |
| **Total** | **908** | **65** | **369** |

Files without a header are documentation, data, lockfiles, configuration and generated files.
Two code files among them: `joseph-terminal/apps/web/next-env.d.ts` (generated, exempt by the
standards) and `crates/market-engine/web/app.css`, which should get an MIT header on approval.

### Headers to change on approval

Each of these 65 files carried `SPDX-License-Identifier: AGPL-3.0-only` and changes to
`SPDX-License-Identifier: MIT`. All were written for Joseph after `f446765`; none contains TradeX
text.

- `crates/candles-client/src/lib.rs`, `src/main.rs`, `tests/history.rs`
- `crates/chart-core/src/lib.rs`
- `crates/contracts/src/instrument.rs`, `src/lib.rs`, `src/source.rs`, `src/timeframe.rs`
- `crates/execution-core/src/lib.rs`
- `crates/indicators/src/bar.rs`, `src/lib.rs`, `src/params.rs`, `src/spec.rs`, `src/study.rs`,
  `src/ta.rs`, `src/families/{bands,charted,drawn,ma,mod,osc,testing,trend,volume}.rs`,
  `src/families/wave2/{averages,calendar,mod,oscillators,trend,volatility,volume}.rs`,
  `tests/registry.rs`
- `crates/indicators-py/src/lib.rs`
- `crates/market-core/src/lib.rs`, `src/overview.rs`, `src/router.rs`
- `crates/market-engine/src/fixture.rs`, `src/lib.rs`, `src/main.rs`, `tests/binance_slice.rs`,
  `tests/crypto_venues.rs`, `web/app.js`
- `crates/market-feeds/src/{binance,bybit,coinbase,http,kraken,lib,normalize,okx,overview,upstox,ws}.rs`
- `crates/market-store/src/lib.rs`
- `crates/script-runner/src/lib.rs`
- `crates/script-sdk/src/lib.rs`
- `crates/terminal-keymap/src/{action,chord,context,key,keymap,lib}.rs`
- `crates/terminal-web/src/heatmap.rs`, `src/lib.rs`
- `tools/source_inventory.py`

**Done 2026-12-05, approved by the maintainer:** By then the tree held
311 `AGPL-3.0-only` headers: these 65 and 246 more in files added after the count (mostly the
Rust crates `drawing-core`, `execution-core`, `execution-engine`, `market-mcp`, `system-tests` and
`terminal-app`, and the `tools/*` golden and compatibility scripts). All were written for Joseph
after `f446765` and all now carry `SPDX-License-Identifier: MIT`, with each file's existing
copyright line kept.

The two removed adapters (`public_sources.py`, `deriv.py`) were the only engine sources with an
AGPL header; their replacements carry the MIT header that the coding standards require for new
Python files.
