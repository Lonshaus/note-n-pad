// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What makes a line a list item: after leading blanks `- `, `- [ ] `,
// `- [x] `, or 1-9 digits with `.` or `)` and a blank.

export type ListKind = 'bullet' | 'number' | 'check';
export interface Marker {
  kind: ListKind;
  /** Characters of the leading blanks. */
  indent: number;
  /** Characters from the line start to the text after the marker. */
  length: number;
  checked: boolean;
  /** Of a numbered item: its number, how many digits, and what follows them. */
  value: number;
  digits: number;
  delimiter: string;
}
const MARKER = /^([ \t]*)(?:- \[([ xX])\] |(- )|(\d{1,9})([.)])[ \t])/;

export function parseMarker(text: string): Marker | null {
  const found = MARKER.exec(text);
  if (found === null) {
    return null;
  }
  const [all, blanks = '', box, dash, digits, delimiter = ''] = found;
  const number = digits !== undefined;
  return {
    kind: number ? 'number' : dash !== undefined ? 'bullet' : 'check',
    indent: blanks.length,
    length: all.length,
    checked: box !== undefined && box !== ' ',
    value: number ? Number(digits) : 0,
    digits: digits?.length ?? 0,
    delimiter,
  };
}
/** The column width of a line's leading blanks. */
export function indentWidth(text: string, tabSize: number): number {
  let width = 0;
  for (const char of text) {
    if (char === ' ') {
      width += 1;
    } else if (char === '\t') {
      width += tabSize - (width % tabSize);
    } else {
      break;
    }
  }
  return width;
}
