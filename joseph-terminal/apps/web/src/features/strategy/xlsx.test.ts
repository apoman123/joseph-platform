/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview Tests for the minimal XLSX writer: the archive is a ZIP
 * of stored parts, so the tests read it back with a small ZIP parser and
 * check the parts, the CRC-32s, the sheet XML, the name sanitising and
 * the column references.
 */

import {describe, expect, it} from 'vitest';
import {xlsxWorkbook, type XlsxSheet} from './xlsx';

/** The CRC-32 table (reflected polynomial 0xEDB88320). */
const CRC_TABLE: Uint32Array = (() => {
  const table = new Uint32Array(256);
  for (let i = 0; i < 256; i += 1) {
    let c = i;
    for (let k = 0; k < 8; k += 1) {
      c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    }
    table[i] = c;
  }
  return table;
})();

/**
 * Returns the CRC-32 checksum of the bytes, as the ZIP stores it.
 * @param data Bytes.
 * @return Checksum.
 */
function crc32(data: Uint8Array): number {
  let c = 0xffffffff;
  for (const b of data) {
    c = (CRC_TABLE[(c ^ b) & 0xff] ?? 0) ^ (c >>> 8);
  }
  return (c ^ 0xffffffff) >>> 0;
}

/**
 * Reads a stored-entry ZIP back: walks the local file headers and
 * returns each part's name, bytes and stored CRC-32.
 * @param bytes Archive.
 * @return Parts keyed by name, with their stored CRCs.
 */
function readZip(bytes: Uint8Array): {
  parts: Map<string, Uint8Array>;
  crcs: Map<string, number>;
} {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const parts = new Map<string, Uint8Array>();
  const crcs = new Map<string, number>();
  let offset = 0;
  while (offset + 30 <= bytes.length) {
    if (view.getUint32(offset, true) !== 0x04034b50) {
      break;
    }
    const crc = view.getUint32(offset + 14, true);
    const size = view.getUint32(offset + 18, true);
    const nameLen = view.getUint16(offset + 26, true);
    const extraLen = view.getUint16(offset + 28, true);
    const name = new TextDecoder().decode(
      bytes.subarray(offset + 30, offset + 30 + nameLen)
    );
    const start = offset + 30 + nameLen + extraLen;
    parts.set(name, bytes.subarray(start, start + size));
    crcs.set(name, crc);
    offset = start + size;
  }
  return {parts, crcs};
}

/**
 * Decodes a part's bytes as text.
 * @param bytes Part bytes.
 * @return Text.
 */
function text(bytes: Uint8Array | undefined): string {
  return bytes === undefined ? '' : new TextDecoder().decode(bytes);
}

/** A sheet with one header row, one number, one text and one empty cell. */
const SAMPLE: XlsxSheet = {
  name: 'Metrics',
  rows: [
    ['Tab', 'Metric', 'Unit'],
    ['Returns', 'Net profit', null],
  ],
};

describe('xlsxWorkbook', () => {
  it('writes a ZIP of stored parts with correct CRCs', () => {
    const bytes = xlsxWorkbook([SAMPLE]);
    const {parts, crcs} = readZip(bytes);
    expect([...parts.keys()]).toEqual([
      '[Content_Types].xml',
      '_rels/.rels',
      'xl/workbook.xml',
      'xl/_rels/workbook.xml.rels',
      'xl/worksheets/sheet1.xml',
    ]);
    for (const [name, crc] of crcs) {
      expect(crc32(parts.get(name) ?? new Uint8Array())).toBe(crc);
    }
    // The end-of-central-directory record closes the archive.
    const eocd = new DataView(
      bytes.buffer,
      bytes.byteOffset + bytes.length - 22,
      22
    );
    expect(eocd.getUint32(0, true)).toBe(0x06054b50);
    expect(eocd.getUint16(8, true)).toBe(5);
    expect(eocd.getUint16(10, true)).toBe(5);
  });

  it('names the sheets, keeps numbers numeric and escapes text', () => {
    const bytes = xlsxWorkbook([
      {
        name: 'P&L <daily>',
        rows: [
          ['a&b', 42, null, ''],
          ['x', -1.5],
        ],
      },
    ]);
    const {parts} = readZip(bytes);
    const workbook = text(parts.get('xl/workbook.xml'));
    expect(workbook).toContain('name="P&amp;L &lt;daily&gt;"');
    const sheet = text(parts.get('xl/worksheets/sheet1.xml'));
    expect(sheet).toContain('<t xml:space="preserve">a&amp;b</t>');
    expect(sheet).toContain('<c r="B1"><v>42</v></c>');
    // Empty cells are left out entirely.
    expect(sheet).not.toContain('r="C1"');
    expect(sheet).not.toContain('r="D1"');
    expect(sheet).toContain('<c r="B2"><v>-1.5</v></c>');
    // The content types list every sheet part.
    expect(text(parts.get('[Content_Types].xml'))).toContain(
      'PartName="/xl/worksheets/sheet1.xml"'
    );
    expect(text(parts.get('xl/_rels/workbook.xml.rels'))).toContain(
      'Target="worksheets/sheet1.xml"'
    );
  });

  it('sanitises sheet names to Excel limits and keeps them unique', () => {
    const bytes = xlsxWorkbook([
      {name: '[bad]*name?/\\', rows: []},
      {name: 'x'.repeat(40), rows: []},
      {name: '[bad]*name?/\\', rows: []},
    ]);
    const {parts} = readZip(bytes);
    const workbook = text(parts.get('xl/workbook.xml'));
    const names = [...workbook.matchAll(/name="([^"]*)"/g)].map(
      m => m[1] ?? ''
    );
    expect(names).toHaveLength(3);
    for (const name of names) {
      expect(name.length).toBeLessThanOrEqual(31);
      expect(name).not.toMatch(/[[\]:*?/\\]/);
    }
    // The duplicate (third sheet) gets a numeric suffix.
    expect(names[2]).toBe((names[0] ?? '') + '-2');
    // Three sheets means three sheet parts and three rels.
    expect(parts.has('xl/worksheets/sheet3.xml')).toBe(true);
  });

  it('keeps empty sheets valid and continues column letters past Z', () => {
    const wide: XlsxSheet = {
      name: 'Wide',
      rows: [[...Array.from({length: 27}, (_, i) => i), null]],
    };
    const bytes = xlsxWorkbook([{name: 'Empty', rows: []}, wide]);
    const {parts} = readZip(bytes);
    expect(text(parts.get('xl/worksheets/sheet1.xml'))).toContain(
      '<sheetData></sheetData>'
    );
    const sheet2 = text(parts.get('xl/worksheets/sheet2.xml'));
    expect(sheet2).toContain('r="AA1"');
    expect(sheet2).toContain('<v>26</v>');
    // The trailing empty cell is left out.
    expect(sheet2).not.toContain('r="AB1"');
  });
});
