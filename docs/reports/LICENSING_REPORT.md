# Licensing report

The licences that cover this repository and its dependencies, and the obligations they create. For anyone who uses, redistributes or hosts Joseph.

## This repository

- **AGPL-3.0-only (current):** since the TradeX integration (commit `f446765`) the root [`LICENSE`](../../LICENSE) is the GNU AGPL-3.0 and covers the integrated application. Identical AGPL copies sit in [`joseph-market-engine/LICENSE`](../../joseph-market-engine/LICENSE) and [`joseph-terminal/LICENSE`](../../joseph-terminal/LICENSE) and ship in those images; [`joseph-execution-engine/LICENSE`](../../joseph-execution-engine/LICENSE) is still MIT. Package metadata matches: the market engine `pyproject.toml`, the terminal root and `apps/web` `package.json` and the Cargo workspace say `AGPL-3.0-only`; the execution engine, `joseph-candles` and the terminal's `packages/*` say `MIT`.
- **MIT files:** files written for Joseph keep their `SPDX-License-Identifier: MIT` header; the original MIT text is preserved in [`licenses/MIT-joseph-original.txt`](../../licenses/MIT-joseph-original.txt), [`joseph-terminal/licenses/MIT-joseph-original.txt`](../../joseph-terminal/licenses/MIT-joseph-original.txt) and `joseph-market-engine/COPYING-MIT`. The Rust crates and `tools/source_inventory.py` carry `AGPL-3.0-only` headers. Counts and the exact list are in the [rights review](../migration/RIGHTS_REVIEW.md#spdx-header-inventory).
- **MIT release:** the [rights review](../migration/RIGHTS_REVIEW.md) found no remaining TradeX source text and replaced the two attributed market adapters with clean-room modules. Relicensing to MIT waits for the maintainer's approval of that review; the proposed `LICENSE` text and the header changes are listed there. Until then this report describes the AGPL release.
- **Terminal:** `joseph-terminal` keeps its own AGPL [`LICENSE`](../../joseph-terminal/LICENSE) and [`NOTICE`](../../joseph-terminal/NOTICE) so it can be split into its own repository.
- **Built-in indicators:** their files carry MIT headers and ship inside the AGPL application. They implement the published definitions of TradingView's built-in functions without copying TradingView or Pine code, and their public source is readable through `GET /v1/scripts/catalog/builtin:<id>`.
- **Not covered:** optional third-party indicator plugin packages, installed by operators at build time through `PLUGIN_REQUIREMENTS`, are not part of this repository and keep their own licences. A market image that contains one is subject to that licence; CI publishes engine images only as private packages (either may also contain SinoPac's SDK), and `MARKET_IMAGE_LICENSES` adds to the market image's `AGPL-3.0-only` licence label.
- **Checks:** on every push, `ci-cd.yml` runs `pnpm secrets:scan`, `pnpm licenses:check` (which also fails if the terminal `LICENSE` is not the AGPL, if `NOTICE` drops the TradeX or TradingView credit, if `licenses/tradex/` loses the upstream `NOTICE`, `TRADEMARK.md` or `LICENSE`, or if `THIRD_PARTY_NOTICES.md` stops crediting Lightweight Charts) and dependency-cruiser (no browser code imports engine paths). Run them again before splitting the terminal out.

## Dependencies and data

| Component | Licence | Obligation / status |
|---|---|---|
| Lightweight Charts 5.3.0 | Apache-2.0 | Keep `NOTICE` and the tradingview.com attribution link in the status bar; ship the licence text |
| Next.js, React, lucide-react and transitive npm dependencies | MIT / ISC / Apache-2.0 / BSD | `pnpm licenses:check` allowlist; CI fails on anything else |
| Python dependencies (FastAPI, Pydantic, httpx, websockets, SQLAlchemy, uvicorn, cryptography) | MIT / BSD / Apache-2.0 | Server-side services; list with `uv run pip-licenses` |
| `protobuf` (both engines) · `types-protobuf` (development only) | BSD-3-Clause · Apache-2.0 | MEXC Protobuf decoding; no generated code |
| MEXC `.proto` files, vendored in `mexc_proto/` of each engine | Apache-2.0 (`mexcdevelop/websocket-future-proto`) | Unmodified copies with LICENSE and `NOTICE` (commit and hashes); keep both when updating |
| `pyarrow` (market engine) | Apache-2.0 | Reads Lighter's public Parquet archive |
| Execution `venues` extra: eth-account, eth-utils/keys/abi, msgpack, lighter-sdk (+ aiohttp, requests, pycryptodome, ckzg, regex …) | MIT / Apache-2.0 / BSD / PSF. lighter-sdk metadata says UNKNOWN but ships Apache-2.0 (`dist-info/licenses/LICENSE`); its signer is built from lighter-go (Apache-2.0) | Hyperliquid EIP-712 and Lighter signing; `pip-licenses --fail-on="GPL;AGPL" --partial-match` passes |
| `ib_async` 2.1 (execution extra `ibkr`) | BSD-2-Clause (LICENSE file; the PyPI classifier wrongly says "Other/Proprietary") | Pure Python; depends on `aeventkit`, `nest_asyncio`, `tzdata` |
| `shioaji` 1.7 (extra `sinopac` in both engines) | SinoPac proprietary SDK (binary abi3 wheels, no licence file) | Not installed by default; governed by SinoPac's API agreement; never redistribute the wheel outside the private images |
| IB Gateway image `ghcr.io/gnzsnz/ib-gateway` (compose profile `ibkr`) | Image scripts MIT; IB Gateway proprietary (IBKR); IBC GPL-3.0 | Runs unmodified in its own container, not linked with Joseph; IBKR terms apply |
| `lightweight-charts-drawing` 0.6.2 (terminal drawing geometry) | MIT | Keep its licence text (`joseph-terminal/licenses/tradex/licenses/MIT-lightweight-charts-drawing.txt`) and the credit on `/notices` |
| TradeX by Saifullah Shafin (upstream `f8532c31`), integrated from `f446765` | AGPL-3.0-only with section 7 attribution and no-trademark terms | The 2026-12-04 [rights review](../migration/RIGHTS_REVIEW.md) found no TradeX source text left; the market engine's public-source and Deriv adapters were replaced by clean-room modules. Until the maintainer approves the review, the upstream `NOTICE`, `TRADEMARK.md` and licence texts stay unchanged in `joseph-terminal/licenses/tradex/` (shipped in the terminal image) with the "Based on TradeX by Saifullah Shafin" credit in the status bar and on `/notices`. The upstream source snapshot left the tree on 2026-12-04 and remains in git history at `528c9ca`; earlier releases keep their own notices |
| TradingView Advanced Charts / Trading Platform | Proprietary | **Not used.** No code, assets or styles copied |
| Indicator plugin packages (optional) | Their own | Not distributed by this repository |
| Exchange and data-provider market data | Venue and provider terms (including Alpaca, SinoPac) | Redistributing data through a hosted public terminal needs a per-source terms review |
