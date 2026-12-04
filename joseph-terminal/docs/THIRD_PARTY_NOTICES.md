# Third-party notices

The third-party software and assets that Joseph Terminal ships, with their licences. For anyone who redistributes the terminal; the integrated terminal is AGPL-3.0-only licensed (`LICENSE`, `NOTICE`).

| Component | License | Notes |
|---|---|---|
| `lightweight-charts` (TradingView Lightweight Charts™) | Apache-2.0 | Copyright (c) 2025 TradingView, Inc. Attribution shown in the status bar, on `/notices` and in `NOTICE`. Only the public API is used, from `packages/chart-core/src/adapters/lwc`. |
| `react`, `react-dom` | MIT | |
| `next` | MIT | |
| `lucide-react` | ISC | Icons. |
| Archivo font (Google Fonts, self-hosted by `next/font`) | SIL OFL 1.1 | Font files are downloaded at build time. |
| `@img/sharp-libvips-*` (optional, through Next.js) | LGPL-3.0-or-later | Server-side image optimizer for `next/image`, dynamically linked; never in the browser bundle. Reviewed exception in `scripts/license-check.mjs`. |

`pnpm licenses:check` fails the build if any other production dependency falls outside the allowlist (MIT, ISC, Apache-2.0, BSD-2/3-Clause, 0BSD, CC0-1.0, BlueOak-1.0.0, Unlicense, Python-2.0, CC-BY-4.0), or if this file or `NOTICE` stops crediting Lightweight Charts.

Not included, by policy: TradingView Advanced Charts / Trading Platform code or assets, and the sources of third-party indicator plugin packages.

## TradeX integration

Modified from [TradeX by Saifullah Shafin](https://github.com/saifullahshafin/open-source-tradingview),
commit `f8532c31af5060ee4dbafcce11fef0ea8f984aeb` (AGPL-3.0-only with the additional
attribution terms in `licenses/tradex/NOTICE`). The upstream's original `NOTICE`,
`LICENSE`, `TRADEMARK.md`, `THIRD_PARTY_NOTICES.md` and `licenses/` texts are kept
unchanged in `licenses/tradex/`; they apply to the TradeX-derived code that remains
(the drawing bridge in `packages/drawing-tools/src/reference/`, parts of the shell,
and the market engine's public-source and Deriv adapters).
The modified application uses Joseph branding; upstream trademarks are not granted.

The full upstream source snapshot (`third_party/tradex/`) was retired from the tree
on 2026-12-04. It was never imported, served or executed. Its file list and SHA-256
inventory (`UPSTREAM.json`) remain in git history, last at commit
`528c9ca2944ad93af50dccd249ec689f00fc328c`. Earlier releases, which shipped the
snapshot, keep their own source and notices. The upstream `THIRD_PARTY_NOTICES.md`
lists bundles (Vela, PineTS, KLineChart and others) that were only in that snapshot
and are not part of this release.

The drawing bridge uses `lightweight-charts-drawing@0.6.2` (MIT, license text in
`licenses/tradex/licenses/MIT-lightweight-charts-drawing.txt`), the same version
pinned by the upstream release. Its renderer-neutral scene, placement, drag and
hit-test core supplies 86 tools. Joseph owns documents, command history, locking,
visibility, persistence, permissions and the Python-authoritative trading pipeline.

No upstream Pine source or bundles ship with Joseph. No Pine editor, PineTS runtime,
TradingView script scraping, Supabase account service, upstream installer or SSH
restart endpoint is enabled. Python remains the only user script language.

Original MIT-licensed Joseph files retain their individual notices. Their prior
license is preserved in `licenses/MIT-joseph-original.txt`. Distribution of this
integrated application follows the root AGPL license. Source and build instructions
are available at https://github.com/apoman123/joseph-platform.
