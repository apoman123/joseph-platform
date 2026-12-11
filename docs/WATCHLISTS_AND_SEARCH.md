# Watchlists and symbol search

Both Market services (Python and Rust) serve the same watchlist API and
rank symbol search the same way. The Terminal uses both: the watchlist
panel saves its lists on the server, and the symbol search box shows prices,
a watchlist star and your recent picks. Shared goldens keep the two
services identical (see [Tests](#tests)).

## Watchlists

A user keeps up to 50 named watchlists. They are saved by the Market
service per tenant and user, so they follow the user from one browser or
desktop app to the next. Screens, portfolio backtests and custom indices
take a watchlist's instruments as their universe.

A list holds 1 to 50 **sections** in order. The first section may be
untitled (empty `title`): it holds the rows above the first heading, as on
TradingView. Each section holds instrument ids in order, and an instrument
appears at most once per list (1000 at most). The same instrument can be in
several lists. Every change raises the list's `revision` by one.

### API

Every route needs a bearer token (`Authorization: Bearer <token>`); a list
belongs to the token's tenant and user. Bodies and responses are the
contracts in `joseph-terminal/packages/contracts/schemas/watchlist.schema.json`.

| Route | Does |
|---|---|
| `GET /v1/watchlists` | `WatchlistList`: the caller's lists, oldest first. |
| `POST /v1/watchlists` | Creates a list from a `WatchlistInput` (201). Without `sections` it starts with one empty untitled section. |
| `GET /v1/watchlists/{watchlist_id}` | One `Watchlist`. |
| `PUT /v1/watchlists/{watchlist_id}` | Renames a list and, with `sections`, replaces its sections (reorder, move between sections, fold, rename a section). A `revision` that is not the stored one answers 409. |
| `DELETE /v1/watchlists/{watchlist_id}` | Deletes a list (204). |
| `POST /v1/watchlists/{watchlist_id}/items` | Appends `instrument_id` to `section_id` (default the last section). An instrument already in the list changes nothing. |
| `DELETE /v1/watchlists/{watchlist_id}/items?instrument_id=...` | Removes an instrument. One the list does not hold changes nothing. |

A section saved without a `section_id` gets `s1`, `s2`, ...: the smallest
number not yet used in the list. Names and titles are stripped of
surrounding spaces and have at most 64 characters (a name at least one).

Refusals (`ErrorResponse`), checked in this order:

| Status, code | Message |
|---|---|
| 422 `VALIDATION_FAILED` | `name must have 1 to 64 characters` |
| 422 | `a watchlist has 1 to 50 sections` |
| 422 | `sections[i].section_id must be 1 to 32 letters, digits, _ or -` |
| 422 | `section id <id> is used twice` |
| 422 | `sections[i].title must have at most 64 characters` |
| 422 | `sections[i].title is empty; only the first section may be untitled` |
| 422 | `sections[i].instrument_ids[j] is not an instrument id such as binance:perp:BTCUSDT` |
| 422 | `<id> is listed twice` |
| 422 | `a watchlist holds at most 1000 instruments` |
| 422 | `instrument_id is not an instrument id such as binance:perp:BTCUSDT` (adding an item) |
| 404 `NOT_FOUND` | `unknown watchlist <id>`, `watchlist <id> has no section <section_id>` |
| 409 `CONFLICT` | `a user keeps at most 50 watchlists`, `watchlist <id> is at revision <n>, not <m>`, `watchlist <id> changed meanwhile; reload it` |

On `PUT` the revision is checked before the body's rules. Sections are
checked one by one in the order of the table, then the total. A request
body with an unknown field or a value of the wrong JSON type answers 422
with the request-validation message of the service's framework.

### MCP

The MCP server derives one tool per route (`market_get_watchlists`,
`market_post_watchlists`, `market_put_watchlists_watchlist_id`,
`market_post_watchlists_watchlist_id_items`, ...). Changing tools need a
write-enabled MCP connection. Agents use them to build a list and then pass
its instruments to a screen or a backtest.

### Storage

The `watchlists` table (Market migration 5, `0005_watchlists.sql`) keeps
one row per list: `tenant_id`, `user_id`, `watchlist_id`, `revision`,
`created_at_ms`, `updated_at_ms` and `body_json`, the contract `Watchlist`
as compact JSON. A write succeeds only on the revision it read, so two
writers (two tabs, or both services on one database) never overwrite each
other silently.

### In the Terminal

The watchlist panel shows a strip of list names; the list menu creates,
renames, clears and deletes lists and adds sections. Sections fold. Rows
drag to reorder or to another section. Each row has a menu: open the chart,
move to a section, add an alert and remove. Columns are last price, change,
change % and volume (and the earlier mark, turnover, spread, funding, open
interest and data columns), and a column header sorts. Without a Market
service (DEMO mode) the lists are kept in the browser.

## Symbol search

`GET /v1/instruments?q=...` ranks exact-venue instruments. It also takes
`venue`, `market_type`, `limit` (1 to 5000, default 500) and `prefer`, a
comma-separated list of the caller's own instrument ids (its watchlists and
recent picks; the first 500 count).

### Matching

The query and every field are **folded** before they are compared: letters
are upper-cased and Latin accents dropped (`ITAUSA` finds "Itaúsa"), and
separators are ignored. A separator is any ASCII character other than a
letter or digit, or one of a short list of non-ASCII spaces and
punctuation (`，、。：；／（）－·・–—‘’“”«»`, no-break and ideographic
spaces). So `btc/usdt`, `BTC-USDT` and `btcusdt` read the same, and so do
`SP 500` and `S&P500`.

An **`EXCHANGE:` prefix** keeps one venue: `binance:btc`, `OKX:eth`. A
market type may follow it (`binance:perp:btc`), so a canonical id finds
itself. A prefix alone (`binance:`) lists that venue's instruments, biggest
coins first. Text before a colon that is not a venue is ordinary search
text. `HYPERLIQUID:{dex}:{COIN}` still names one HIP-3 market.

A row matches in the first of these **tiers** that applies (best first):

| Tier | Match | Example |
|---|---|---|
| 0 | The query is a ticker: native id, display symbol, or the coin of a builder-dex market | `btcusdt`, `TSLA` for `xyz/TSLA` |
| 1 | The query is the base asset | `eth` finds every ETH pair |
| 2 | The query is a coin's name | `bitcoin` |
| 3 | A ticker (native id, display symbol, base, builder-dex coin) starts with the query | `bt` |
| 4 | A coin's name starts with the query (3+ characters) | `bitc` |
| 5 | A name, or a word of it onwards, starts with the query | `mahindra bank` |
| 6 | The native id or display symbol contains the query | `dom` |
| 7 | A name contains the query, or a coin's name does (3+ characters) | `unibanco` |
| 8 | Every word of a query of two or more words is found: in a ticker, a name, a coin name, or it is the venue (or its first 3+ letters), the market type or the listing exchange | `usdt btc`, `binance eth`, `apple nasdaq` |
| 9 | A typo of a ticker or coin name | `bitcon` |
| 10 | A typo of a word of a name (4+ characters) | `relainse` |

A **typo** is one edit for a query of 4 to 6 letters and two from 7 letters
(insert, delete, change or swap two neighbours); only queries of ASCII
letters qualify. The start of a longer word counts too, so a typo matches
while you are still typing (`relain`).

Coin names apply to crypto instruments (asset class `CRYPTO`) only.

### Order

Within the results, rows sort by, in turn:

1. the caller's own symbols (`prefer`) first, when they match at tier 8 or
   better;
2. tier;
3. status: trading, pre-launch, halted, unknown, delisted;
4. coin size: the coin table's `size_order`, crypto only, others after;
5. how close the base asset's length is to the query's;
6. quote: USDT, USDC, USD, FDUSD, EUR, BTC, ETH, then others;
7. the configured venue order;
8. native id, then instrument id.

### Highlights

With query text the answer has `highlights`: for each listed instrument
whose display symbol, name or local name matched, the matched spans as
half-open `[start, end)` code-point ranges. The whole folded query is
looked for first; when it is not found, each query word is. The first
occurrence counts, separators inside a match are covered, and spans are
merged.

### Coin names

`joseph-market-engine/src/joseph/market_data/domain/coin_names.json` maps
tickers to names. The names come from a venue's own listing metadata:
Coinbase Exchange's public `GET /currencies` (crypto assets, `id` and
`name`). A few common names Coinbase spells otherwise (Ethereum for
"Ether") or does not list are project-authored, as is `size_order`, a
coarse market-capitalisation order of the largest coins without
stablecoins. `tools/coin_names.py --fetch` rebuilds the file (one request,
no key); `--check` tells whether the project-authored lists changed without
a rebuild. The Rust service embeds the same file.

### Prices in search

`GET /v1/market/snapshots?instrument_ids=a,b,c` returns the snapshots of up
to 50 instruments in one request (`MarketSnapshotList`), in request order.
Repeats are dropped. An instrument that has no snapshot is listed under
`failures` with the status, code and message `GET /v1/market/snapshot`
would answer. No ids, or more than 50, answer 422.

### In the Terminal

The search box ranks with the service. Arrow keys move through the
results, Enter opens the highlighted one and Escape closes. With an empty
box it lists your recent picks. Each result shows its last price and
today's change, fetched in one batch for the rows on screen. The star
adds the result to (or removes it from) the current watchlist without
leaving the search; Shift+Enter does the same for the highlighted row.
Typing a letter anywhere on the chart opens the search with that letter.

## Tests

- Ranking: `tests/unit/market_data/test_search_ranking.py` (Python) and
  `crates/market-core/src/search.rs` (Rust) test the tiers and order on a
  fixture catalogue.
- Parity: `tools/market_search_goldens.py` records the Python ranking of a
  catalogue and query set into
  `crates/market-engine/fixtures/v1/search-cases.json`; the Rust test
  `crates/market-core/tests/search_goldens.rs` must reproduce every result
  and highlight. `tools/market_v1_goldens.py` records `/v1/instruments`,
  `/v1/market/snapshots` and the watchlist API (`watchlists-cases.json`),
  which `crates/market-engine/tests/v1_api.rs` and
  `crates/market-engine/tests/watchlists_api.rs` replay.
- Watchlist API: `tests/integration/api/test_watchlists_api.py` on SQLite
  and, with `JOSEPH_TEST_POSTGRES_URL`, PostgreSQL; the Rust replay runs on
  both too.
- Terminal: unit tests next to the watchlist feature and the search box,
  and `apps/web/e2e/watchlists.spec.ts` (Playwright).
