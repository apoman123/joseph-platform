/**
 * @license
 * Copyright 2026 Joseph Terminal contributors
 * SPDX-License-Identifier: MIT
 */

/**
 * @fileoverview A minimal XLSX writer with no dependencies: a ZIP of
 * stored (uncompressed) parts holding SpreadsheetML sheets with inline
 * strings — the smallest package Excel and LibreOffice accept. Numbers
 * stay numbers, everything else is text; sheet names are sanitised to
 * Excel's limits.
 */

/** One cell of an XLSX row: a number or text; an empty cell is `null`. */
export type XlsxCell = number | string;

/** One sheet (tab) of an XLSX workbook. */
export interface XlsxSheet {
  /** Tab name, sanitised to Excel's limits on write. */
  name: string;
  /** Rows of cells; row 1 is usually the header. */
  rows: ReadonlyArray<ReadonlyArray<XlsxCell | null>>;
}

/** The CRC-32 table (reflected polynomial 0xEDB88320), built once. */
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
 * Returns the CRC-32 checksum of the bytes.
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
 * Appends bytes to the output without spreading (a spread of a large
 * array overflows the call stack).
 * @param chunks Output chunks.
 * @param bytes Bytes.
 */
function append(chunks: number[], bytes: Uint8Array): void {
  for (const b of bytes) {
    chunks.push(b);
  }
}

/**
 * Returns the DOS time and date words of a moment, as ZIP stores them.
 * @param date Date.
 * @return `[time, date]`.
 */
function dosWords(date: Date): [number, number] {
  const year = Math.max(1980, date.getFullYear());
  const time =
    (date.getHours() << 11) |
    (date.getMinutes() << 5) |
    (date.getSeconds() >> 1);
  const day =
    ((year - 1980) << 9) | ((date.getMonth() + 1) << 5) | date.getDate();
  return [time, day];
}

/**
 * Escapes text for an XML text node and drops the control characters
 * Excel forbids in cells.
 * @param text Text.
 * @return Safe text.
 */
function xmlText(text: string): string {
  return (
    text
      // eslint-disable-next-line no-control-regex -- Excel forbids these control characters in cells
      .replace(/[\u0000-\u0008\u000b\u000c\u000e-\u001f]/g, '')
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;')
  );
}

/**
 * Sanitises a sheet name to Excel's limits (at most 31 characters, none
 * of `[ ] : * ? / \`) and keeps the names of one workbook unique.
 * @param name Name.
 * @param taken Names already used.
 * @return Safe, unique name; `Sheet` when the name is empty.
 */
function sheetName(name: string, taken: Set<string>): string {
  const base =
    name
      .replace(/[[\]:*?/\\]/g, '_')
      .trim()
      .slice(0, 31) || 'Sheet';
  let candidate = base;
  let n = 2;
  while (taken.has(candidate)) {
    const suffix = `-${n}`;
    candidate = base.slice(0, 31 - suffix.length) + suffix;
    n += 1;
  }
  taken.add(candidate);
  return candidate;
}

/**
 * Returns the column letters of a zero-based index (0 `A`, 26 `AA`).
 * @param index Index.
 * @return Letters.
 */
function columnRef(index: number): string {
  let n = index;
  let out = '';
  do {
    out = String.fromCharCode(65 + (n % 26)) + out;
    n = Math.floor(n / 26) - 1;
  } while (n >= 0);
  return out;
}

/**
 * Writes one sheet as SpreadsheetML: numbers stay numeric cells, text
 * becomes inline strings, empty cells are left out.
 * @param sheet Sheet.
 * @return XML text.
 */
function sheetXml(sheet: XlsxSheet): string {
  const rows = sheet.rows.map((row, r) => {
    const cells = row
      .map((cell, c) => {
        const ref = `${columnRef(c)}${r + 1}`;
        if (typeof cell === 'number' && Number.isFinite(cell)) {
          return `<c r="${ref}"><v>${cell}</v></c>`;
        }
        if (typeof cell === 'string' && cell !== '') {
          return (
            `<c r="${ref}" t="inlineStr"><is><t xml:space="preserve">` +
            `${xmlText(cell)}</t></is></c>`
          );
        }
        return '';
      })
      .join('');
    return `<row r="${r + 1}">${cells}</row>`;
  });
  return (
    '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' +
    '<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">' +
    `<sheetData>${rows.join('')}</sheetData></worksheet>`
  );
}

/** One ZIP entry on its way to the archive. */
interface ZipEntry {
  /** Entry name bytes. */
  name: Uint8Array;
  /** Entry bytes. */
  data: Uint8Array;
  /** Offset of the local header. */
  offset: number;
}

/**
 * Writes sheets as an XLSX workbook: a ZIP of stored (uncompressed)
 * parts — content types, relationships, the workbook and one sheet per
 * tab — with inline strings. The smallest package Excel accepts, with
 * no compression library.
 * @param sheets Sheets in tab order.
 * @return The .xlsx bytes.
 */
export function xlsxWorkbook(sheets: readonly XlsxSheet[]): Uint8Array {
  const encoder = new TextEncoder();
  const [time, date] = dosWords(new Date());
  const taken = new Set<string>();
  const names = sheets.map(sheet => sheetName(sheet.name, taken));
  const part = (text: string): Uint8Array => encoder.encode(text);
  const parts: Array<[Uint8Array, Uint8Array]> = [
    [
      part('[Content_Types].xml'),
      part(
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' +
          '<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">' +
          '<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>' +
          '<Default Extension="xml" ContentType="application/xml"/>' +
          '<Override PartName="/xl/workbook.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"/>' +
          names
            .map(
              (_, i) =>
                `<Override PartName="/xl/worksheets/sheet${i + 1}.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml"/>`
            )
            .join('') +
          '</Types>'
      ),
    ],
    [
      part('_rels/.rels'),
      part(
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' +
          '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
          '<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="xl/workbook.xml"/>' +
          '</Relationships>'
      ),
    ],
    [
      part('xl/workbook.xml'),
      part(
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' +
          '<workbook xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main" ' +
          'xmlns:r="http://schemas.openxmlformats.org/officeDocument/2006/relationships">' +
          `<sheets>${names
            .map(
              (name, i) =>
                `<sheet name="${xmlText(name)}" sheetId="${i + 1}" r:id="rId${i + 1}"/>`
            )
            .join('')}</sheets></workbook>`
      ),
    ],
    [
      part('xl/_rels/workbook.xml.rels'),
      part(
        '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n' +
          '<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">' +
          names
            .map(
              (_, i) =>
                `<Relationship Id="rId${i + 1}" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet" Target="worksheets/sheet${i + 1}.xml"/>`
            )
            .join('') +
          '</Relationships>'
      ),
    ],
    ...sheets.map((sheet, i): [Uint8Array, Uint8Array] => [
      part(`xl/worksheets/sheet${i + 1}.xml`),
      part(sheetXml(sheet)),
    ]),
  ];
  const chunks: number[] = [];
  const entries: ZipEntry[] = [];
  let offset = 0;
  for (const [name, data] of parts) {
    entries.push({name, data, offset});
    const header = new DataView(new ArrayBuffer(30));
    header.setUint32(0, 0x04034b50, true);
    header.setUint16(4, 20, true); // version needed
    header.setUint16(6, 0, true); // flags
    header.setUint16(8, 0, true); // method: store
    header.setUint16(10, time, true);
    header.setUint16(12, date, true);
    header.setUint32(14, crc32(data), true);
    header.setUint32(18, data.length, true);
    header.setUint32(22, data.length, true);
    header.setUint16(26, name.length, true);
    header.setUint16(28, 0, true); // extra length
    append(chunks, new Uint8Array(header.buffer));
    append(chunks, name);
    append(chunks, data);
    offset += 30 + name.length + data.length;
  }
  const cdOffset = offset;
  for (const entry of entries) {
    const header = new DataView(new ArrayBuffer(46));
    header.setUint32(0, 0x02014b50, true);
    header.setUint16(4, 20, true); // version made by
    header.setUint16(6, 20, true); // version needed
    header.setUint16(8, 0, true); // flags
    header.setUint16(10, 0, true); // method: store
    header.setUint16(12, time, true);
    header.setUint16(14, date, true);
    header.setUint32(16, crc32(entry.data), true);
    header.setUint32(20, entry.data.length, true);
    header.setUint32(24, entry.data.length, true);
    header.setUint16(28, entry.name.length, true);
    header.setUint16(30, 0, true); // extra length
    header.setUint16(32, 0, true); // comment length
    header.setUint16(34, 0, true); // disk number
    header.setUint16(36, 0, true); // internal attributes
    header.setUint32(38, 0, true); // external attributes
    header.setUint32(42, entry.offset, true);
    append(chunks, new Uint8Array(header.buffer));
    append(chunks, entry.name);
    offset += 46 + entry.name.length;
  }
  const eocd = new DataView(new ArrayBuffer(22));
  eocd.setUint32(0, 0x06054b50, true);
  eocd.setUint16(4, 0, true); // disk number
  eocd.setUint16(6, 0, true); // disk with central directory
  eocd.setUint16(8, entries.length, true);
  eocd.setUint16(10, entries.length, true);
  eocd.setUint32(12, offset - cdOffset, true);
  eocd.setUint32(16, cdOffset, true);
  eocd.setUint16(20, 0, true); // comment length
  append(chunks, new Uint8Array(eocd.buffer));
  return Uint8Array.from(chunks);
}
