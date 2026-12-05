# Licensing report

The licences that cover this repository and its dependencies, and the obligations they create. For anyone who uses, redistributes or hosts Joseph.

## This repository

- **MIT (since 2026-12-05):** the root [`LICENSE`](../../LICENSE) is the MIT licence and covers the whole repository. Identical MIT copies sit in [`joseph-market-engine/LICENSE`](../../joseph-market-engine/LICENSE), [`joseph-terminal/LICENSE`](../../joseph-terminal/LICENSE) and [`joseph-execution-engine/LICENSE`](../../joseph-execution-engine/LICENSE) and ship in those images. Package metadata matches: the Cargo workspace, both engines' `pyproject.toml`, `joseph-candles`, the terminal root, `apps/web` and `packages/*` all say `MIT`.
- **MIT files:** every source file carries `SPDX-License-Identifier: MIT`, including the Rust crates and the repository tools. The original Joseph MIT text is preserved in [`licenses/MIT-joseph-original.txt`](../../licenses/MIT-joseph-original.txt) and [`joseph-terminal/licenses/MIT-joseph-original.txt`](../../joseph-terminal/licenses/MIT-joseph-original.txt); `joseph-market-engine/COPYING-MIT` was removed because it duplicated the engine's `LICENSE`.
- **Rights review:** the [rights review](../migration/RIGHTS_REVIEW.md) found no remaining upstream-derived source text from the `f446765` integration and replaced the two attributed market adapters with clean-room modules. Its [MIT release checklist](../migration/RIGHTS_REVIEW.md#mit-release-checklist) records what changed after the maintainer approved that review on 2026-12-05.
- **Earlier releases:** releases and images from `f446765` up to the last AGPL tag were published under AGPL-3.0-only and keep their licence, notices and source as released.
- **Terminal:** `joseph-terminal` keeps its own MIT [`LICENSE`](../../joseph-terminal/LICENSE) and [`NOTICE`](../../joseph-terminal/NOTICE) so it can be split into its own repository.
- **Built-in indicators:** MIT like the rest of the repository. They implement the published definitions of TradingView's built-in functions without copying TradingView or Pine code, and their public source is readable through `GET /v1/scripts/catalog/builtin:<id>`.
- **Not covered:** optional third-party indicator plugin packages, installed by operators at build time through `PLUGIN_REQUIREMENTS`, are not part of this repository and keep their own licences. A market image that contains one is subject to that licence; CI publishes engine images only as private packages (either may also contain SinoPac's SDK), and `MARKET_IMAGE_LICENSES` is combined with `MIT` in the market image's licence label (`MIT AND (<expression>)`).
- **Checks:** on every push, `ci-cd.yml` runs `pnpm secrets:scan`, `pnpm licenses:check` (which also fails if the terminal `LICENSE` is not the MIT licence, if `NOTICE` drops the TradingView credit, if `licenses/MIT-lightweight-charts-drawing.txt` is missing, or if `THIRD_PARTY_NOTICES.md` stops crediting Lightweight Charts), `pip-licenses --fail-on="GPL;AGPL"` for both engines without exemptions, and dependency-cruiser (no browser code imports engine paths). On pull requests, dependency review denies GPL and AGPL licences. Run them again before splitting the terminal out.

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
| `lightweight-charts-drawing` 0.6.2 (terminal drawing geometry) | MIT | Keep its licence text (`joseph-terminal/licenses/MIT-lightweight-charts-drawing.txt`) and the credit on `/notices` |
| Upstream project integrated at `f446765` (revision `f8532c31`) | AGPL-3.0-only | Not shipped. The 2026-12-04 [rights review](../migration/RIGHTS_REVIEW.md) found none of its source text left, and the market engine's public-source and Deriv adapters were replaced by clean-room modules. On 2026-12-05 the maintainer removed its credit (status bar, `/notices`) and its preserved notices (the `NOTICE` files, `joseph-terminal/docs/THIRD_PARTY_NOTICES.md` and the upstream licence copies in `joseph-terminal/licenses/`). Its source snapshot remains in git history at `528c9ca`; earlier releases keep their original notices and source |
| TradingView Advanced Charts / Trading Platform | Proprietary | **Not used.** No code, assets or styles copied |
| Indicator plugin packages (optional) | Their own | Not distributed by this repository |
| Exchange and data-provider market data | Venue and provider terms (including Alpaca, SinoPac) | Redistributing data through a hosted public terminal needs a per-source terms review |
