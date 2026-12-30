// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Text dragged from one sticky note into another takes its format along.

import { describe, expect, it } from 'vitest';
import { EditorSelection, EditorState } from '@codemirror/state';
import { CLIP_FORMAT_TYPE, copiedFormat, rangeFormat } from './clip';
import { dragHandlers, dragTracking, dropField } from './editFilter';
import { TestEditor, type TestOptions } from './testEditor';

const editor = (marked: string, options: TestOptions = {}): TestEditor =>
  new TestEditor(marked, { ...options, extensions: dragTracking });
interface Carried {
  data: Record<string, string>;
  event: DragEvent;
}
function transfer(data: Record<string, string> = {}): Carried {
  const event = {
    dataTransfer: {
      setData: (type: string, value: string) => (data[type] = value),
      getData: (type: string) => data[type] ?? '',
    },
  } as unknown as DragEvent;
  return { data, event };
}
/** What a drag of the selection carries; the text is CodeMirror's part. */
function drag(source: TestEditor): Carried {
  const carried = transfer();
  expect(dragHandlers.dragstart(carried.event, source.view)).toBe(false);
  const { from, to } = source.state.selection.main;
  carried.data['text/plain'] = source.state.sliceDoc(from, to);
  return carried;
}
/** The handler, then the change CodeMirror makes in the same event. */
function drop(target: TestEditor, carried: Carried, at: number): void {
  expect(dragHandlers.drop(carried.event, target.view)).toBe(false);
  const text = carried.data['text/plain'] ?? '';
  target.dispatch({
    changes: { from: at, insert: text },
    selection: EditorSelection.range(at, at + text.length),
    userEvent: 'input.drop',
  });
}
/** Drops, and checks that one undo gives everything back. */
function dropped(
  target: TestEditor,
  carried: Carried,
  at: number,
): TestEditor['lines'] {
  const before = { doc: target.doc, format: target.format };
  drop(target, carried, at);
  const after = target.lines;
  target.undo();
  expect({ doc: target.doc, format: target.format }).toEqual(before);
  target.redo();
  expect(target.lines).toEqual(after);
  return after;
}
const big = (): TestEditor =>
  editor('a|cd|e', {
    format: {
      runs: [{ from: 1, to: 3, font: 'A', size: 20, bold: true }],
    },
  });

describe('the format a drag carries', () => {
  it('is that of a copy of the same range', () => {
    const source = editor('ab\nc|d\nef|g', {
      format: {
        font: 'N',
        runs: [
          { from: 3, to: 5, size: 20 },
          { from: 7, to: 9, italic: true },
        ],
      },
    });
    const { from, to } = source.state.selection.main;
    expect(rangeFormat(source.state, from, to)).toEqual(
      copiedFormat(source.state),
    );
    expect(JSON.parse(drag(source).data[CLIP_FORMAT_TYPE]!)).toEqual(
      copiedFormat(source.state),
    );
  });
});

describe('a drag into another note', () => {
  it('brings the format into plain text, as one undo step', () => {
    expect(dropped(editor('xy'), drag(big()), 1)).toEqual(['x{A 20 b|cd}y']);
  });

  it('replaces the format of the place it lands in', () => {
    const target = editor('xy', {
      format: { runs: [{ from: 0, to: 2, size: 24 }] },
    });
    expect(dropped(target, drag(editor('|cd|')), 1)).toEqual([
      '{24|x}cd{24|y}',
    ]);
  });

  it('keeps to its own text at both edges of a run', () => {
    const format = { runs: [{ from: 1, to: 3, font: 'B' }] };
    expect(dropped(editor('wxyz', { format }), drag(big()), 1)).toEqual([
      'w{A 20 b|cd}{B|xy}z',
    ]);
    expect(dropped(editor('wxyz', { format }), drag(big()), 3)).toEqual([
      'w{B|xy}{A 20 b|cd}z',
    ]);
    expect(
      dropped(editor('wxyz', { format }), drag(editor('|cd|')), 3),
    ).toEqual(['w{B|xy}cdz']);
  });

  it('brings several lines', () => {
    const source = editor('a|b\ncd|e', {
      format: {
        runs: [
          { from: 1, to: 2, size: 20 },
          { from: 3, to: 4, size: 24 },
        ],
      },
    });
    expect(dropped(editor('xy'), drag(source), 1)).toEqual([
      'x{20|b}',
      '{24|c}dy',
    ]);
  });

  it('keeps the look it had in a note with another format', () => {
    const own = { format: { font: 'N', size: 18 } };
    expect(dropped(editor('xy'), drag(editor('|cd|', own)), 1)).toEqual([
      'x{N 18|cd}y',
    ]);
    expect(dropped(editor('xy', own), drag(editor('|cd|', own)), 1)).toEqual([
      'xcdy',
    ]);
  });

  it('keeps every run on its text where numbers change', () => {
    const source = editor('|\n9. p|', {
      format: { runs: [{ from: 0, to: 5, size: 24 }] },
    });
    expect(dropped(editor('8. a\n9. z'), drag(source), 4)).toEqual([
      '8. a',
      '{24|9. p}',
      '10. z',
    ]);
  });

  it('takes the format of its place with no usable value', () => {
    const format = { runs: [{ from: 0, to: 2, size: 24 }] };
    const other = JSON.parse(drag(big()).data[CLIP_FORMAT_TYPE]!) as object;
    for (const value of [
      JSON.stringify({ ...other, length: 3 }),
      '{',
      undefined,
    ]) {
      const carried = transfer({
        'text/plain': 'cd',
        ...(value === undefined ? {} : { [CLIP_FORMAT_TYPE]: value }),
      });
      expect(
        dropped(editor('xy', { format }), carried, 1),
        String(value),
      ).toEqual(['{24|xcdy}']);
    }
  });

  it('gives its runs to one inserted piece only', () => {
    const target = editor('xy');
    dragHandlers.drop(drag(big()).event, target.view);
    target.dispatch({
      changes: [
        { from: 0, insert: 'cd' },
        { from: 2, insert: 'cd' },
      ],
      userEvent: 'input.drop',
    });
    expect(target.lines).toEqual(['cdxycd']);
  });

  it('gives its runs to the change of a drop only', () => {
    const target = editor('xy');
    dragHandlers.drop(drag(big()).event, target.view);
    target.dispatch({
      changes: { from: 1, insert: 'cd' },
      userEvent: 'input.type',
    });
    expect(target.lines).toEqual(['xcdy']);
    expect(target.state.field(dropField)).toBeNull();
  });

  it('leaves nothing behind when the drop is refused', () => {
    const target = editor('xy');
    // No change follows, as in a locked note.
    dragHandlers.drop(drag(big()).event, target.view);
    expect(target.lines).toEqual(['xy']);
    drop(target, transfer({ 'text/plain': 'cd' }), 1);
    expect(target.lines).toEqual(['xcdy']);
  });

  it('is left to the range of the note for a drag inside it', () => {
    const source = big();
    const carried = drag(source);
    dragHandlers.drop(carried.event, source.view);
    expect(source.state.field(dropField)).toBeNull();
    source.dispatch({
      changes: { from: 0, insert: 'cd' },
      userEvent: 'input.drop',
    });
    expect(source.lines).toEqual(['{A 20 b|cd}a{A 20 b|cd}e']);
  });

  it('forgets the range of the note at the end of the drag', () => {
    const source = big();
    const carried = drag(source);
    expect(dragHandlers.dragend(carried.event, source.view)).toBe(false);
    dragHandlers.drop(carried.event, source.view);
    expect(source.state.field(dropField)).not.toBeNull();
  });
});

describe('a drag in the free edition', () => {
  const runs = { runs: [{ from: 0, to: 2, size: 24 }] };

  it('takes no format along', () => {
    const source = editor('|cd|', { full: false, format: runs });
    expect(drag(source).data).toEqual({ 'text/plain': 'cd' });
  });

  it('takes none in', () => {
    const target = editor('xy', { full: false });
    expect(dropped(target, drag(big()), 1)).toEqual(['xcdy']);
  });
});

describe('what a sticky tracks of a drag', () => {
  it('has both fields', () => {
    const state = EditorState.create({ extensions: dragTracking });
    expect(state.field(dropField)).toBeNull();
  });
});
