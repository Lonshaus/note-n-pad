// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What the list keys, typing and buttons of a sticky note do, on the editor
// state. Each gives the transaction to dispatch, or null to leave it alone.

import {
  ChangeSet,
  EditorSelection,
  type EditorState,
  type Line,
  type SelectionRange,
  type Text,
  type TransactionSpec,
} from '@codemirror/state';
import { indentUnit } from '@codemirror/language';
import { isolateHistory } from '@codemirror/commands';
import { indentWidth, parseMarker, type ListKind, type Marker } from './marker';
import { mapSelection } from './selection';
/** Every line a selection range touches, each once. A range that ends at a
 *  line start does not touch that line. */
function touchedLines(state: EditorState): Line[] {
  const lines: Line[] = [];
  let next = 1;
  for (const range of state.selection.ranges) {
    const first = state.doc.lineAt(range.from);
    let last = state.doc.lineAt(range.to);
    if (!range.empty && range.to === last.from) {
      last = state.doc.lineAt(range.to - 1);
    }
    for (let n = Math.max(first.number, next); n <= last.number; n += 1) {
      lines.push(state.doc.line(n));
    }
    next = Math.max(next, last.number + 1);
  }
  return lines;
}
/** The lines a list button acts on: the touched ones but the blank ones. */
function buttonLines(state: EditorState): Line[] {
  return touchedLines(state).filter((line) => line.text.trim() !== '');
}
function nextMarker(marker: Marker): string {
  if (marker.kind === 'number') {
    return `${marker.value + 1}${marker.delimiter} `;
  }
  return marker.kind === 'check' ? '- [ ] ' : '- ';
}
/** Enter in or after an item's text starts the next item; on an item without
 *  text it removes the marker. */
export function enterInList(state: EditorState): TransactionSpec | null {
  if (state.readOnly) {
    return null;
  }
  const inText = (range: SelectionRange): boolean => {
    const line = state.doc.lineAt(range.from);
    const marker = parseMarker(line.text);
    return marker !== null && range.from >= line.from + marker.length;
  };
  if (!state.selection.ranges.every(inText)) {
    return null;
  }
  const changed = state.changeByRange((range) => {
    const line = state.doc.lineAt(range.from);
    const marker = parseMarker(line.text) as Marker;
    if (range.empty && line.text.slice(marker.length).trim() === '') {
      const from = line.from + marker.indent;
      return {
        changes: { from, to: line.to },
        range: EditorSelection.cursor(from),
      };
    }
    const insert = `\n${line.text.slice(0, marker.indent)}${nextMarker(marker)}`;
    return {
      changes: { from: range.from, to: range.to, insert },
      range: EditorSelection.cursor(range.from + insert.length),
    };
  });
  return { ...changed, scrollIntoView: true, userEvent: 'input' };
}
/** Backspace right after a marker removes the marker. */
export function backspaceInList(state: EditorState): TransactionSpec | null {
  if (state.readOnly) {
    return null;
  }
  const changes: { from: number; to: number }[] = [];
  for (const range of state.selection.ranges) {
    const line = state.doc.lineAt(range.head);
    const marker = parseMarker(line.text);
    if (
      !range.empty ||
      marker === null ||
      range.head !== line.from + marker.length
    ) {
      return null;
    }
    changes.push({ from: line.from + marker.indent, to: range.head });
  }
  return { changes, scrollIntoView: true, userEvent: 'delete.backward' };
}
/** Whether the numbered line `n` has no item of its indent to follow on. */
function startsList(doc: Text, n: number, tabSize: number): boolean {
  const width = indentWidth(doc.line(n).text, tabSize);
  for (let k = n - 1; k >= 1; k -= 1) {
    const { text } = doc.line(k);
    if (text.trim() === '') {
      return true;
    }
    const above = indentWidth(text, tabSize);
    if (above <= width) {
      return above !== width || parseMarker(text)?.kind !== 'number';
    }
  }
  return true;
}
/** The leading characters that make up one step of indent. */
function outdentLength(text: string, step: number, tabSize: number): number {
  let length = 0;
  let width = 0;
  while (width < step && (text[length] === ' ' || text[length] === '\t')) {
    width += text[length] === '\t' ? tabSize : 1;
    length += 1;
  }
  return length;
}
/** Tab and Shift-Tab with every touched line a list line. A number that starts
 *  a deeper list becomes 1. */
export function indentList(
  state: EditorState,
  outdent: boolean,
): TransactionSpec | null {
  const lines = touchedLines(state);
  if (state.readOnly || lines.some((line) => parseMarker(line.text) === null)) {
    return null;
  }
  const unit = state.facet(indentUnit);
  const step = indentWidth(unit, state.tabSize);
  const indents = lines.flatMap((line) => {
    if (!outdent) {
      return [{ from: line.from, to: line.from, insert: unit }];
    }
    const length = outdentLength(line.text, step, state.tabSize);
    return length === 0
      ? []
      : [{ from: line.from, to: line.from + length, insert: '' }];
  });
  if (indents.length === 0) {
    return null;
  }
  let changes = state.changes(indents);
  if (!outdent) {
    const doc = changes.apply(state.doc);
    const numbers = lines.flatMap(({ number }) => {
      const line = doc.line(number);
      const marker = parseMarker(line.text);
      if (
        marker?.kind !== 'number' ||
        marker.value === 1 ||
        !startsList(doc, number, state.tabSize)
      ) {
        return [];
      }
      const from = line.from + marker.indent;
      return [{ from, to: from + marker.digits, insert: '1' }];
    });
    changes = changes.compose(ChangeSet.of(numbers, doc.length));
  }
  return {
    changes,
    selection: mapSelection(state.selection, changes, 1),
    scrollIntoView: true,
    userEvent: outdent ? 'delete.dedent' : 'input.indent',
  };
}
/** Home on a list line: to the start of the visual row, then to the text after
 *  the marker, then to the line start. `rowStart` is where the row starts, or
 *  the line for a key that ignores wrapping; `own` is what CodeMirror's command
 *  does with a range on any other line. With
 *  `returns`, the key goes back from the line start to the text; a key that
 *  points at the line start must not. Null when no caret is on a list line. */
export function homeInList(
  state: EditorState,
  rowStart: (range: SelectionRange) => SelectionRange,
  extend: boolean,
  own: (range: SelectionRange) => SelectionRange,
  returns = true,
): TransactionSpec | null {
  const { ranges, mainIndex } = state.selection;
  const markerOf = (pos: number): Marker | null =>
    parseMarker(state.doc.lineAt(pos).text);
  // As in CodeMirror's commands: a selection made by clicking has no direction,
  // and extending it makes the end it moves towards the head.
  const isTurned = (range: SelectionRange): boolean =>
    extend && range.undirectional && range.head > range.anchor;
  const headOf = (range: SelectionRange): number =>
    isTurned(range) ? range.anchor : range.head;
  if (!ranges.some((range) => markerOf(headOf(range)) !== null)) {
    return null;
  }
  const moved = ranges.map((given) => {
    const line = state.doc.lineAt(headOf(given));
    const marker = markerOf(headOf(given));
    // A clicked selection that starts before the item's text is CodeMirror's,
    // so that none of what it keeps selected is dropped.
    if (
      marker === null ||
      (isTurned(given) && given.from < line.from + marker.length)
    ) {
      return own(given);
    }
    const range = isTurned(given)
      ? EditorSelection.range(given.head, given.anchor)
      : given;
    const row = rowStart(range);
    let target = row.head;
    // Which row a caret at a wrap is on.
    let assoc = row.assoc;
    const text = line.from + marker.length;
    if (target <= text) {
      const toText = range.head !== text && (returns || range.head > text);
      target = toText ? text : line.from;
      assoc = 0;
    } else if (range.head === target) {
      // A lower row's start, reached already.
      target = text;
      assoc = 0;
    }
    return extend
      ? EditorSelection.range(range.anchor, target, undefined, undefined, assoc)
      : EditorSelection.cursor(target, assoc);
  });
  return {
    selection: EditorSelection.create(moved, mainIndex),
    scrollIntoView: true,
    userEvent: 'select',
  };
}
const TYPED = /^([ \t]*)(?:- )?(\[ ?\]|\[x\])$/;
/** What follows a typed blank that completes a checkbox marker, at every caret
 *  where it does, in the document that has the blank. An undo step of its own. */
export function typedMarker(state: EditorState): TransactionSpec | null {
  if (state.readOnly) {
    return null;
  }
  const changes = state.selection.ranges.flatMap((range) => {
    if (!range.empty) {
      return [];
    }
    const line = state.doc.lineAt(range.head);
    const before = line.text.slice(0, range.head - line.from);
    const found = before.endsWith(' ') ? TYPED.exec(before.slice(0, -1)) : null;
    if (found === null) {
      return [];
    }
    const marker = `${found[1]}- [${found[2] === '[x]' ? 'x' : ' '}] `;
    return marker === before
      ? []
      : [{ from: line.from, to: range.head, insert: marker }];
  });
  if (changes.length === 0) {
    return null;
  }
  return {
    changes,
    annotations: isolateHistory.of('full'),
    userEvent: 'input',
  };
}
/** Whether every line a list button acts on is of this kind. */
export function isListKind(state: EditorState, kind: ListKind): boolean {
  const lines = buttonLines(state);
  return (
    lines.length > 0 &&
    lines.every((line) => parseMarker(line.text)?.kind === kind)
  );
}
/** A list button: takes the markers off when all lines are of its kind, else
 *  puts that marker on each in place of another one. */
export function toggleList(
  state: EditorState,
  kind: ListKind,
): TransactionSpec | null {
  const lines = buttonLines(state);
  if (state.readOnly || lines.length === 0) {
    return null;
  }
  const remove = isListKind(state, kind);
  const assigned = new Map<number, { value: number; delimiter: string }>();
  // The item the numbering of line `n` goes on from.
  const above = (
    n: number,
    width: number,
  ): { value: number; delimiter: string } | null => {
    for (let k = n - 1; k >= 1; k -= 1) {
      const { text } = state.doc.line(k);
      if (text.trim() === '') {
        return null;
      }
      const other = indentWidth(text, state.tabSize);
      if (other < width) {
        return null;
      }
      if (other === width) {
        const marker = parseMarker(text);
        return assigned.get(k) ?? (marker?.kind === 'number' ? marker : null);
      }
    }
    return null;
  };
  const changes = lines.flatMap((line) => {
    const marker = parseMarker(line.text);
    const indent = marker?.indent ?? /^[ \t]*/.exec(line.text)?.[0].length ?? 0;
    const from = line.from + indent;
    const to = line.from + (marker?.length ?? indent);
    if (remove) {
      return [{ from, to, insert: '' }];
    }
    let insert = kind === 'bullet' ? '- ' : '- [ ] ';
    if (kind === 'number') {
      const previous = above(
        line.number,
        indentWidth(line.text, state.tabSize),
      );
      const value = previous === null ? 1 : previous.value + 1;
      const delimiter = previous?.delimiter ?? '.';
      assigned.set(line.number, { value, delimiter });
      insert = `${value}${delimiter} `;
    } else if (marker?.kind === kind) {
      return [];
    }
    return state.sliceDoc(from, to) === insert ? [] : [{ from, to, insert }];
  });
  if (changes.length === 0) {
    return null;
  }
  const set = state.changes(changes);
  return {
    changes: set,
    annotations: isolateHistory.of('full'),
    scrollIntoView: true,
    userEvent: 'input.list',
  };
}
/** Ticks or unticks the checkbox of line `number`. */
export function toggleCheck(
  state: EditorState,
  number: number,
): TransactionSpec | null {
  if (state.readOnly || number > state.doc.lines) {
    return null;
  }
  const line = state.doc.line(number);
  const marker = parseMarker(line.text);
  if (marker?.kind !== 'check') {
    return null;
  }
  const at = line.from + marker.indent + 3;
  return {
    changes: { from: at, to: at + 1, insert: marker.checked ? ' ' : 'x' },
    userEvent: 'input',
  };
}
