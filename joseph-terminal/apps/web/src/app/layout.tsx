/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Root layout: fonts, global stylesheets, page metadata in
 * the visitor's locale and the inline scripts that apply the saved theme
 * and locale before first paint.
 */

import type {Metadata, Viewport} from 'next';
import {cookies, headers} from 'next/headers';
import {Archivo} from 'next/font/google';
import {
  DEFAULT_NAMESPACE,
  LOCALE_COOKIE_KEY,
  SHIPPED_LOCALE_IDS,
  isLocaleId,
  resolveSystemLocale,
  translateFor,
} from '@joseph/i18n';
import type {ReactNode, ReactElement} from 'react';
import '../styles/tokens.css';
import '../styles/components.css';
import '../styles/shell.css';
import '../styles/panes.css';

/** Archivo variable font with the width axis (semi-condensed numerals). */
const archivo = Archivo({
  subsets: ['latin'],
  axes: ['wdth'],
  variable: '--font-archivo',
  display: 'swap',
});

/**
 * Splits an `Accept-Language` header into language tags, most preferred
 * first; quality values are dropped.
 * @param header Header value, or null.
 * @return Language tags.
 */
function parseAcceptLanguage(header: string | null): readonly string[] {
  if (!header) return [];
  return header
    .split(',')
    .map(part => part.split(';')[0]?.trim() ?? '')
    .filter(tag => tag.length > 0);
}

/**
 * Builds the document metadata in the visitor's locale: the cookie the
 * picker (or the locale boot script) wrote wins, else the
 * `Accept-Language` header, else the source locale. The title is the
 * brand and stays; the description is translatable copy. Reading cookies
 * makes every route dynamic, which a client-rendered terminal accepts.
 * @return Metadata for this request.
 */
export async function generateMetadata(): Promise<Metadata> {
  const cookieStore = await cookies();
  const headerList = await headers();
  const saved = cookieStore.get(LOCALE_COOKIE_KEY)?.value ?? null;
  const locale =
    saved !== null && isLocaleId(saved)
      ? saved
      : resolveSystemLocale(
          parseAcceptLanguage(headerList.get('accept-language'))
        );
  return {
    title: 'Joseph Terminal',
    description: translateFor(
      locale,
      DEFAULT_NAMESPACE,
      'Open-source multi-venue perpetuals charting terminal.'
    ),
    manifest: '/manifest.webmanifest',
    icons: {icon: '/icon.svg', apple: '/icon-192.png'},
    appleWebApp: {
      capable: true,
      title: 'Joseph',
      statusBarStyle: 'black-translucent',
    },
  };
}

/** Viewport and browser theme colour (matches the dark background). */
export const viewport: Viewport = {
  themeColor: '#0c1820',
  width: 'device-width',
  initialScale: 1,
};

/**
 * Inline script that applies the saved light theme before first paint, so a
 * light-theme user never sees a dark flash. It must stay a string: it runs
 * before React hydrates. Storage access can throw (private mode, blocked
 * storage), in which case the dark default stays.
 */
const THEME_BOOT = `try{var t=localStorage.getItem('joseph.theme');if(t==='light'){document.documentElement.dataset.theme='light'}}catch(e){}`;

/**
 * The `THEME_BOOT` analogue for language: applies the saved locale (or
 * the system match) before first paint, so a zh-TW visitor never sees an
 * English document, and mirrors the resolved locale into the cookie page
 * metadata reads. It must stay a string: it runs before React hydrates.
 * Storage access can throw (private mode, blocked storage), in which case
 * the server-rendered `en` stays. The matching rules mirror
 * `resolveSystemLocale` in `@joseph/i18n` (exact tag, then primary
 * subtag), over the locale ids that ship resources.
 */
const LOCALE_BOOT = `try{var k='joseph.locale',s=${JSON.stringify([...SHIPPED_LOCALE_IDS])},l=null,p=localStorage.getItem(k);if(p&&s.indexOf(p)>=0){l=p}else{var n=(navigator.languages&&navigator.languages.length?navigator.languages:[navigator.language||'']).map(function(t){return String(t).toLowerCase()});for(var i=0;i<n.length&&!l;i++){for(var j=0;j<s.length;j++){if(n[i]===s[j].toLowerCase()||n[i].split('-')[0]===s[j].split('-')[0]){l=s[j];break}}}}if(l){document.documentElement.lang=l;document.cookie=k+'='+l+';path=/;max-age=31536000;samesite=lax'}}catch(e){}`;

/**
 * Renders the HTML document around every page. The `<html>` element starts
 * dark and in the source locale; `suppressHydrationWarning` tolerates the
 * boot scripts switching `data-theme` and `lang` before React hydrates.
 * @param props Page content.
 * @return Document.
 */
export default function RootLayout({
  children,
}: {
  children: ReactNode;
}): ReactElement {
  return (
    <html
      lang="en"
      data-theme="dark"
      className={archivo.variable}
      suppressHydrationWarning
    >
      <head>
        {/* eslint-disable-next-line no-restricted-syntax -- THEME_BOOT is a constant, not user input, and must run before hydration to avoid a theme flash. */}
        <script dangerouslySetInnerHTML={{__html: THEME_BOOT}} />
        {/* eslint-disable-next-line no-restricted-syntax -- LOCALE_BOOT is a constant, not user input, and must run before hydration to avoid a locale flash. */}
        <script dangerouslySetInnerHTML={{__html: LOCALE_BOOT}} />
      </head>
      <body>{children}</body>
    </html>
  );
}
