// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The format of copied text goes on the clipboard under our own type, beside
// the text. The two belong together: any other copy replaces both.

import type { ChangeDesc, EditorState, Text } from '@codemirror/state';
import { copiedRange } from '../util/replayKeys';
import {
  cleanRuns,
  mapRuns,
  normalize,
  replaceRuns,
  shiftRun,
  sliceRuns,
  type FormatAttrs,
  type RunSpan,
  type StickyFormat,
} from './format';
import { formatField } from './formatField';

export const CLIP_FORMAT_TYPE = 'application/x-note-n-pad-format';
export interface ClipRun {
  from: number;
  to: number;
  font: string;
  size: number;
  bold: boolean;
  italic: boolean;
}
export interface ClipFormat {
  /** UTF-16 length of the copied text. */
  length: number;
  runs: ClipRun[];
}
/** The parts of a copy or cut event used. */
export interface CopyEvent {
  type: string;
  clipboardData: {
    clearData: () => void;
    setData: (type: string, data: string) => void;
  } | null;
}
export interface CopyView {
  state: EditorState;
  dispatch: (spec: {
    changes: { from: number; to: number }[];
    scrollIntoView: boolean;
    userEvent: string;
  }) => void;
}
/** Appends to `runs` those of `from`..`to`, every one with all its values,
 *  counted as if the range started at `offset`. */
function walkRange(
  format: StickyFormat,
  from: number,
  to: number,
  offset: number,
  runs: ClipRun[],
): void {
  let at = from;
  const add = (end: number, attrs: FormatAttrs): void => {
    if (end > at) {
      runs.push({
        from: offset + at - from,
        to: offset + end - from,
        font: attrs.font ?? format.font,
        size: attrs.size ?? format.size,
        bold: attrs.bold ?? format.bold,
        italic: attrs.italic ?? format.italic,
      });
      at = end;
    }
  };
  for (const run of sliceRuns(format.runs, from, to)) {
    add(run.from, {});
    add(run.to, run);
  }
  add(to, {});
}
/** The format of the text `from`..`to`, as a drag takes it. */
export function rangeFormat(
  state: EditorState,
  from: number,
  to: number,
): ClipFormat {
  const runs: ClipRun[] = [];
  walkRange(state.field(formatField), from, to, 0, runs);
  return { length: to - from, runs };
}
/** The format of the text a copy takes, every run with all its values. */
export function copiedFormat(state: EditorState): ClipFormat {
  const format = state.field(formatField);
  const { text, ranges, linewise } = copiedRange(state);
  const runs: ClipRun[] = [];
  let offset = 0;
  for (const range of ranges) {
    // A caret line is taken without its line break.
    const to = linewise ? state.doc.lineAt(range.from).to : range.to;
    walkRange(format, range.from, to, offset, runs);
    offset += to - range.from + state.lineBreak.length;
  }
  return { length: text.length, runs };
}
/** What CodeMirror's copy and cut do, and `format` under our type if given. */
function copy(
  view: CopyView,
  event: CopyEvent,
  format: ((state: EditorState) => ClipFormat) | null,
): boolean {
  const { text, ranges, linewise } = copiedRange(view.state);
  const data = event.clipboardData;
  if ((text === '' && !linewise) || data === null) {
    return false;
  }
  // Read before a cut takes the text away.
  const ours = format?.(view.state);
  if (event.type === 'cut' && !view.state.readOnly) {
    view.dispatch({
      changes: ranges,
      scrollIntoView: true,
      userEvent: 'delete.cut',
    });
  }
  data.clearData();
  data.setData('text/plain', text);
  if (ours !== undefined) {
    data.setData(CLIP_FORMAT_TYPE, JSON.stringify(ours));
  }
  return true;
}
/** The editor's copy and cut: what CodeMirror does, plus our type. False leaves
 *  the event to it. */
export function copyWithFormat(view: CopyView, event: CopyEvent): boolean {
  return copy(view, event, copiedFormat);
}
/** As CodeMirror's own, for an event its handler does not hear. */
export function copyPlain(view: CopyView, event: CopyEvent): boolean {
  return copy(view, event, null);
}
/** The value of our clipboard type, checked like a loaded format. */
export function parseClipFormat(raw: string): ClipFormat | null {
  if (raw === '') {
    return null;
  }
  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch {
    return null;
  }
  if (typeof value !== 'object' || value === null) {
    return null;
  }
  const { length, runs } = value as Record<string, unknown>;
  if (
    typeof length !== 'number' ||
    !Number.isInteger(length) ||
    length < 0 ||
    !Array.isArray(runs)
  ) {
    return null;
  }
  // In order and without overlaps, as a search of them expects.
  let end = 0;
  return {
    length,
    runs: cleanRuns(runs, length)
      .sort((a, b) => a.from - b.from)
      .flatMap((run) => {
        const { from, to, font, size, bold = false, italic = false } = run;
        if (
          from < end ||
          from >= to ||
          font === undefined ||
          size === undefined
        ) {
          return [];
        }
        end = to;
        return [{ from, to, font, size, bold, italic }];
      }),
  };
}
/** The note's format after a paste of `pasted`, copied with `clip`, made by
 *  `changes` at `places` (the places of the paste, in the old text). */
export function pastedFormat(
  format: StickyFormat,
  changes: ChangeDesc,
  places: readonly { from: number; to: number; line: number | null }[],
  linewise: boolean,
  pasted: Text,
  clip: ClipFormat,
): StickyFormat {
  const spans: RunSpan[] = [];
  // How far the places before have moved the text. A position cannot be asked
  // of `changes`, which joins places that touch.
  let shift = 0;
  for (const place of places) {
    const line = place.line === null ? null : pasted.line(place.line);
    const offset = line?.from ?? 0;
    const length = line?.length ?? pasted.length;
    const start = place.from + shift;
    const inserted = length + (linewise ? 1 : 0);
    shift += inserted - (place.to - place.from);
    spans.push({
      from: start,
      to: start + inserted,
      runs: sliceRuns(clip.runs, offset, offset + length).map((run) =>
        shiftRun(run, start - offset),
      ),
    });
  }
  return normalize({
    ...format,
    runs: replaceRuns(mapRuns(format.runs, changes), spans),
  });
}
