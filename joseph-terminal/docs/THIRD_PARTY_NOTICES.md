# Third-party notices

The third-party software and assets that Joseph Terminal ships, with their licences. For anyone who redistributes the terminal; the terminal itself is MIT licensed (`LICENSE`, `NOTICE`).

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
its contributors; license text in `licenses/MIT-lightweight-charts-drawing.txt`).
Its renderer-neutral scene, placement, drag and hit-test core supplies 86 tools through
the bridge in `packages/drawing-tools/src/reference/`, which calls only the package's
public API. Joseph owns documents, command history, locking, visibility, persistence,
permissions and the Python-authoritative trading pipeline.

## Script runtime and source

Joseph runs Pine Script v5/v6 on its own Rust engine (`crates/pine`, ported
from OpenTern under MIT; its bundled TradingView libraries are MPL-2.0, see the
repository `NOTICE`) inside the Market services, next to Python scripts. No
PineTS or other JavaScript Pine runtime ships in the Terminal, and no
TradingView script scraping, external account service, remote installer or SSH
restart endpoint is enabled.

Joseph Terminal is distributed under the MIT license in `LICENSE`; the original
Joseph MIT text is preserved in `licenses/MIT-joseph-original.txt`. Releases from
`f446765` up to the last AGPL tag were distributed under AGPL-3.0-only and keep
that license; `docs/migration/RIGHTS_REVIEW.md` records the change. Source and build
instructions are available at https://github.com/apoman123/joseph-platform.
