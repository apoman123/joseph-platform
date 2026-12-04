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

## lightweight-charts-drawing

The `reference.*` drawing tools use `lightweight-charts-drawing@0.6.2` (MIT, copyright
its contributors; license text in `licenses/tradex/licenses/MIT-lightweight-charts-drawing.txt`).
Its renderer-neutral scene, placement, drag and hit-test core supplies 86 tools through
the bridge in `packages/drawing-tools/src/reference/`, which calls only the package's
public API. Joseph owns documents, command history, locking, visibility, persistence,
permissions and the Python-authoritative trading pipeline.

## TradeX notices

Releases from commit `f446765` integrated work from
[TradeX by Saifullah Shafin](https://github.com/saifullahshafin/open-source-tradingview),
commit `f8532c31af5060ee4dbafcce11fef0ea8f984aeb` (AGPL-3.0-only with the additional
attribution terms in `licenses/tradex/NOTICE`). The file-level review of 2026-12-04
([`docs/migration/RIGHTS_REVIEW.md`](../../docs/migration/RIGHTS_REVIEW.md)) found no
TradeX source text left in the terminal: the drawing bridge, drawing toolbar, drawing
favourites, reference settings, instrument selector, market groups and end-to-end tests
are Joseph's own code on top of the MIT package above. The market engine's adapters that
carried TradeX attribution were replaced by independently written modules.

Until the maintainer approves that review, the upstream `NOTICE`, `LICENSE`,
`TRADEMARK.md`, `THIRD_PARTY_NOTICES.md` and `licenses/` texts stay unchanged in
`licenses/tradex/`, and the status bar and `/notices` keep the "Based on TradeX by
Saifullah Shafin" credit. Upstream trademarks are not used as Joseph branding.

The full upstream source snapshot (`third_party/tradex/`) was retired from the tree on
2026-12-04. It was never imported, served or executed. Its file list and SHA-256
inventory (`UPSTREAM.json`) remain in git history, last at commit
`528c9ca2944ad93af50dccd249ec689f00fc328c`. Earlier releases, which shipped the snapshot,
keep their own source and notices. The upstream `THIRD_PARTY_NOTICES.md` and the
Apache-2.0, KLineChart and Vela texts in `licenses/tradex/licenses/` describe bundles
(Vela, PineTS, KLineChart and others) that were only in that snapshot and are not part
of this release.

No upstream Pine source or bundles ship with Joseph. No Pine editor, PineTS runtime,
TradingView script scraping, Supabase account service, upstream installer or SSH
restart endpoint is enabled. Python remains the only user script language.

Original MIT-licensed Joseph files retain their individual notices. Their prior
license is preserved in `licenses/MIT-joseph-original.txt`. Distribution of this
integrated application follows the root AGPL license until the maintainer approves
the MIT relicensing prepared in `docs/migration/RIGHTS_REVIEW.md`. Source and build
instructions are available at https://github.com/apoman123/joseph-platform.
