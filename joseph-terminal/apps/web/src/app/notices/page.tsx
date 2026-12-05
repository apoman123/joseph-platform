/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Licenses and notices page: the MIT license of Joseph Terminal
 * and the third-party credits (Apache-2.0 attribution for Lightweight Charts
 * and the MIT drawing package).
 */

import type {ReactElement} from 'react';
import Link from 'next/link';

/** The MIT license text, identical to joseph-terminal/LICENSE. */
const MIT_LICENSE = `MIT License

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
`;

/**
 * Renders the licenses and notices page.
 * @return Page.
 */
export default function NoticesPage(): ReactElement {
  return (
    <main className="static-page">
      <h1>Licenses and notices</h1>
      <p>
        Joseph Terminal is open-source software released under the MIT License.
        It is not affiliated with or endorsed by TradingView or any exchange.
      </p>
      <h2>MIT License</h2>
      <pre aria-label="MIT License text">{MIT_LICENSE}</pre>
      <h2>TradingView Lightweight Charts™</h2>
      <p>
        Charts are rendered with TradingView Lightweight Charts™, Copyright (c)
        2025 TradingView, Inc., licensed under the Apache License, Version 2.0.{' '}
        <a href="https://www.tradingview.com/" target="_blank" rel="noreferrer">
          https://www.tradingview.com/
        </a>
      </p>
      <p>
        Drawing geometry uses{' '}
        <a href="https://github.com/deepentropy/lightweight-charts-drawing">
          lightweight-charts-drawing by deepentropy
        </a>{' '}
        (MIT, version 0.6.2). No TradingView Advanced Charts or Trading Platform
        code or assets are included.
      </p>
      <h2>Other components</h2>
      <p>
        React, Next.js and lucide-react are MIT or ISC licensed. The full list
        ships in docs/THIRD_PARTY_NOTICES.md.
      </p>
      <Link className="j-btn" href="/">
        Back to the terminal
      </Link>
    </main>
  );
}
