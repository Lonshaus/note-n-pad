// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The fonts, sizes, bold and italic of a sticky note: the note's own, and runs
// over parts of its text. Runs are sorted, never overlap or are empty, and count UTF-16 units
// of the content. Free of the DOM and Tauri.

import type { ChangeDesc, Text } from '@codemirror/state';

export const DEFAULT_FONT_SIZE = 13;
export const MIN_FONT_SIZE = 9;
export const MAX_FONT_SIZE = 32;
/** The sizes the sticky's own size list offers. */
export const STICKY_SIZES: readonly number[] = [
  9, 10, 11, 12, 13, 14, 16, 18, 20, 24, 28, 32,
];
/** What one run changes; `''` is the system font. `false` is plain text in a
 *  note that is bold or italic as a whole. */
export interface FormatAttrs {
  font?: string;
  size?: number;
  bold?: boolean;
  italic?: boolean;
}
const ATTRS = ['font', 'size', 'bold', 'italic'] as const;
type Attr = (typeof ATTRS)[number];
export interface FormatRun extends FormatAttrs {
  from: number;
  to: number;
}
export interface StickyFormat {
  font: string;
  size: number;
  bold: boolean;
  italic: boolean;
  runs: FormatRun[];
}
/** A range of the text, as a selection range gives it. */
export interface Span {
  from: number;
  to: number;
}
/** Runs written or searched so far, by which the tests see how work grows. */
export const work = { steps: 0 };

export function defaultFormat(): StickyFormat {
  return {
    font: '',
    size: DEFAULT_FONT_SIZE,
    bold: false,
    italic: false,
    runs: [],
  };
}
/** What a note record holds: null when the format is the default one. */
export function storedFormat(format: StickyFormat): StickyFormat | null {
  const plain = defaultFormat();
  return format.runs.length === 0 &&
    ATTRS.every((name) => format[name] === plain[name])
    ? null
    : format;
}
export function clampSize(size: number): number {
  return Math.min(MAX_FONT_SIZE, Math.max(MIN_FONT_SIZE, Math.round(size)));
}
function copyAttr<K extends Attr>(
  into: FormatAttrs,
  from: FormatAttrs,
  name: K,
): void {
  const value = from[name];
  if (value !== undefined) {
    into[name] = value;
  }
}
function makeRun(from: number, to: number, attrs: FormatAttrs): FormatRun {
  const run: FormatRun = { from, to };
  for (const name of ATTRS) {
    copyAttr(run, attrs, name);
  }
  return run;
}
/** `run` over `from`..`to`; itself when that changes nothing. */
function within(run: FormatRun, from: number, to: number): FormatRun {
  return from === run.from && to === run.to ? run : makeRun(from, to, run);
}
/** `run` moved by `offset`. */
export function shiftRun(run: FormatRun, offset: number): FormatRun {
  return within(run, run.from + offset, run.to + offset);
}
/** `run` is appended to sorted `runs`: empty and attribute-less runs are
 *  dropped, and it is joined to an equal neighbour. */
function append(runs: FormatRun[], run: FormatRun): void {
  work.steps += 1;
  if (run.from >= run.to || ATTRS.every((name) => run[name] === undefined)) {
    return;
  }
  const last = runs[runs.length - 1];
  if (
    last !== undefined &&
    last.to === run.from &&
    ATTRS.every((name) => last[name] === run[name])
  ) {
    runs[runs.length - 1] = { ...last, to: run.to };
  } else {
    runs.push(run);
  }
}
/** The format with its runs in the stored form: sorted, without overlaps, and
 *  without attributes equal to the note's own. */
export function normalize(format: StickyFormat): StickyFormat {
  const runs: FormatRun[] = [];
  let end = 0;
  for (const run of [...format.runs].sort((a, b) => a.from - b.from)) {
    const from = Math.max(run.from, end);
    if (from >= run.to) {
      continue;
    }
    end = run.to;
    const own = makeRun(from, run.to, run);
    for (const name of ATTRS) {
      if (own[name] === format[name]) {
        delete own[name];
      }
    }
    append(runs, own);
  }
  return { ...format, runs };
}
function isObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}
/** A stored `bold` or `italic`: absent, or a boolean. */
function isFlag(value: unknown): value is boolean | null | undefined {
  return value === undefined || value === null || typeof value === 'boolean';
}
/** The runs of stored data: clipped to `length`, sizes held to the range,
 *  broken runs dropped. */
export function cleanRuns(value: unknown, length: number): FormatRun[] {
  if (!Array.isArray(value)) {
    return [];
  }
  const runs: FormatRun[] = [];
  for (const item of value as unknown[]) {
    if (!isObject(item)) {
      continue;
    }
    const { from, to, font, size, bold, italic } = item;
    if (
      typeof from !== 'number' ||
      typeof to !== 'number' ||
      !Number.isInteger(from) ||
      !Number.isInteger(to) ||
      (font !== undefined && font !== null && typeof font !== 'string') ||
      (size !== undefined && size !== null && !Number.isFinite(size)) ||
      !isFlag(bold) ||
      !isFlag(italic)
    ) {
      continue;
    }
    const attrs: FormatAttrs = {};
    if (typeof font === 'string') {
      attrs.font = font;
    }
    if (typeof size === 'number') {
      attrs.size = clampSize(size);
    }
    if (typeof bold === 'boolean') {
      attrs.bold = bold;
    }
    if (typeof italic === 'boolean') {
      attrs.italic = italic;
    }
    runs.push(makeRun(Math.max(from, 0), Math.min(to, length), attrs));
  }
  return runs;
}
/** A stored format of any shape, made usable for a text of `length`. */
export function cleanFormat(value: unknown, length: number): StickyFormat {
  if (!isObject(value)) {
    return defaultFormat();
  }
  const { font, size, bold, italic, runs } = value;
  return normalize({
    font: typeof font === 'string' ? font : '',
    size:
      typeof size === 'number' && Number.isFinite(size)
        ? clampSize(size)
        : DEFAULT_FONT_SIZE,
    bold: bold === true,
    italic: italic === true,
    runs: cleanRuns(runs, length),
  });
}
/** `changes.mapPos(pos, 1)` for positions asked in rising order, with one walk
 *  over the changes for all of them. */
function risingMapper(changes: ChangeDesc): (pos: number) => number {
  const edits: { from: number; to: number; start: number; end: number }[] = [];
  changes.iterChangedRanges((from, to, start, end) => {
    edits.push({ from, to, start, end });
  }, true);
  let next = 0;
  let offset = 0;
  return (pos) => {
    let edit = edits[next];
    while (edit !== undefined && edit.to <= pos) {
      offset = edit.end - edit.to;
      next += 1;
      edit = edits[next];
    }
    if (edit === undefined || pos < edit.from) {
      return pos + offset;
    }
    return pos === edit.from ? edit.start : edit.end;
  };
}
/** The runs after a text change. A run takes in text typed at its end, not at
 *  its start, and replaced text stays in the run it started in. */
export function mapRuns(
  runs: readonly FormatRun[],
  changes: ChangeDesc,
): FormatRun[] {
  const at = risingMapper(changes);
  const mapped: FormatRun[] = [];
  for (const run of runs) {
    append(mapped, within(run, at(run.from), at(run.to)));
  }
  return mapped;
}
/** Where the first run that ends after `pos` is. */
function firstAfter(runs: readonly FormatRun[], pos: number): number {
  let low = 0;
  let high = runs.length;
  while (low < high) {
    const middle = (low + high) >> 1;
    work.steps += 1;
    if ((runs[middle] as FormatRun).to <= pos) {
      low = middle + 1;
    } else {
      high = middle;
    }
  }
  return low;
}
/** The parts of the runs inside `from`..`to`. */
export function sliceRuns(
  runs: readonly FormatRun[],
  from: number,
  to: number,
): FormatRun[] {
  const out: FormatRun[] = [];
  for (let i = firstAfter(runs, from); i < runs.length; i += 1) {
    const run = runs[i] as FormatRun;
    if (run.from >= to) {
      break;
    }
    append(out, within(run, Math.max(run.from, from), Math.min(run.to, to)));
  }
  return out;
}
/** A stretch of text whose runs are replaced. */
export interface RunSpan extends Span {
  runs: readonly FormatRun[];
}
/** The runs with each span's in place of what was there, in one walk. The spans
 *  are in order and do not overlap. */
export function replaceRuns(
  runs: readonly FormatRun[],
  spans: readonly RunSpan[],
): FormatRun[] {
  const out: FormatRun[] = [];
  let next = 0;
  // Where the last span ended.
  let done = 0;
  for (const span of spans) {
    for (let run = runs[next]; run !== undefined && run.from < span.from;) {
      append(
        out,
        within(run, Math.max(run.from, done), Math.min(run.to, span.from)),
      );
      if (run.to > span.from) {
        break;
      }
      next += 1;
      run = runs[next];
    }
    for (const run of span.runs) {
      append(out, run);
    }
    done = span.to;
    for (let run = runs[next]; run !== undefined && run.to <= done;) {
      next += 1;
      run = runs[next];
    }
  }
  for (let run = runs[next]; run !== undefined;) {
    append(out, within(run, Math.max(run.from, done), run.to));
    next += 1;
    run = runs[next];
  }
  return out;
}
/** Attributes set on the selection. With the whole text selected they are the
 *  note's own, so text typed later has them too. */
export function applyToSelection(
  format: StickyFormat,
  ranges: readonly Span[],
  attr: FormatAttrs,
  length: number,
): StickyFormat {
  const selected = ranges.filter((r) => r.from < r.to);
  if (selected.length === 0) {
    return format;
  }
  if (selected.some((r) => r.from === 0 && r.to === length)) {
    const set = ATTRS.filter((name) => attr[name] !== undefined);
    return normalize({
      ...format,
      ...attr,
      runs: format.runs.map((run) => {
        const kept = { ...run };
        for (const name of set) {
          delete kept[name];
        }
        return kept;
      }),
    });
  }
  const spans = selected.map(({ from, to }): RunSpan => {
    const runs: FormatRun[] = [];
    let at = from;
    for (const run of sliceRuns(format.runs, from, to)) {
      if (run.from > at) {
        runs.push(makeRun(at, run.from, attr));
      }
      runs.push(makeRun(run.from, run.to, { ...run, ...attr }));
      at = run.to;
    }
    if (at < to) {
      runs.push(makeRun(at, to, attr));
    }
    return { from, to, runs };
  });
  return normalize({ ...format, runs: replaceRuns(format.runs, spans) });
}
export function sameFormat(a: StickyFormat, b: StickyFormat): boolean {
  return (
    ATTRS.every((name) => a[name] === b[name]) &&
    a.runs.length === b.runs.length &&
    a.runs.every((run, i) => {
      const other = b.runs[i];
      return (
        run.from === other?.from &&
        run.to === other.to &&
        ATTRS.every((name) => run[name] === other[name])
      );
    })
  );
}
/** What the selected characters have; null where they differ. Line breaks show
 *  nothing, so they do not count. */
export function selectionValues(
  format: StickyFormat,
  ranges: readonly Span[],
  doc: Text,
): {
  font: string | null;
  size: number | null;
  bold: boolean | null;
  italic: boolean | null;
} {
  const fonts = new Set<string>();
  const sizes = new Set<number>();
  const bolds = new Set<boolean>();
  const italics = new Set<boolean>();
  const add = (attrs: FormatAttrs): void => {
    fonts.add(attrs.font ?? format.font);
    sizes.add(attrs.size ?? format.size);
    bolds.add(attrs.bold ?? format.bold);
    italics.add(attrs.italic ?? format.italic);
  };
  for (const range of ranges) {
    let at = range.from;
    // Stretches without a line break, each split at the run boundaries.
    for (const line of doc.sliceString(range.from, range.to).split('\n')) {
      const end = at + line.length;
      let pos = at;
      for (const run of sliceRuns(format.runs, at, end)) {
        if (run.from > pos) {
          add({});
        }
        add(run);
        pos = run.to;
      }
      if (pos < end) {
        add({});
      }
      at = end + 1;
    }
  }
  const only = <T>(set: Set<T>, own: T): T | null => {
    if (set.size === 0) {
      return own;
    }
    return set.size === 1 ? ([...set][0] ?? own) : null;
  };
  return {
    font: only(fonts, format.font),
    size: only(sizes, format.size),
    bold: only(bolds, format.bold),
    italic: only(italics, format.italic),
  };
}
/** What a press on bold or italic sets: off only when all the selection has it.
 */
export function toggledAttr(
  name: 'bold' | 'italic',
  value: boolean | null,
): FormatAttrs {
  return name === 'bold'
    ? { bold: value !== true }
    : { italic: value !== true };
}
/** The CSS family of a font: a font this computer lacks shows as the system
 *  font. */
export function fontFamilyCss(name: string): string {
  if (name === '') {
    return 'system-ui, sans-serif';
  }
  const quoted = name
    .replace(/\\/g, '\\\\')
    .replace(/'/g, "\\'")
    .replace(/[\n\r\f]/g, ' ');
  return `'${quoted}', system-ui, sans-serif`;
}
export function runStyle(run: FormatAttrs): string {
  const rules: string[] = [];
  if (run.font !== undefined) {
    rules.push(`font-family: ${fontFamilyCss(run.font)};`);
  }
  if (run.size !== undefined) {
    rules.push(`font-size: ${run.size}px;`);
  }
  if (run.bold !== undefined) {
    rules.push(`font-weight: ${run.bold ? 'bold' : 'normal'};`);
  }
  if (run.italic !== undefined) {
    rules.push(`font-style: ${run.italic ? 'italic' : 'normal'};`);
  }
  return rules.join(' ');
}
/** The note's own values as a style; empty for the default look. */
export function noteStyle(format: StickyFormat): string {
  const own: FormatAttrs = {};
  if (format.font !== '') {
    own.font = format.font;
  }
  if (format.size !== DEFAULT_FONT_SIZE) {
    own.size = format.size;
  }
  if (format.bold) {
    own.bold = true;
  }
  if (format.italic) {
    own.italic = true;
  }
  return runStyle(own);
}
/** The installed families, then each font in use that is not among them. */
export function fontChoices(
  installed: readonly string[],
  used: readonly string[],
): string[] {
  return [...new Set([...installed, ...used.filter((name) => name !== '')])];
}
