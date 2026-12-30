// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The format the markers of bullets and boxes are drawn in, and when the caret
// is set anew after that.

import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  EditorSelection,
  EditorState,
  type TransactionSpec,
} from '@codemirror/state';
import { Decoration, EditorView, type DecorationSet } from '@codemirror/view';
import type { FormatRun } from './format';
import { formatField, setFormat } from './formatField';
import { listExtension, ListMarks } from './listExtension';
import { renewCaret } from './redraw';
import { TestEditor } from './testEditor';

vi.mock('./redraw', () => ({ renewCaret: vi.fn() }));

const made = (marked: string, ...runs: FormatRun[]): TestEditor =>
  new TestEditor(marked, { format: { runs } });
const viewOf = (editor: TestEditor) =>
  ({
    state: editor.state,
    compositionStarted: editor.composing,
    visibleRanges: [{ from: 0, to: editor.state.doc.length }],
  }) as unknown as EditorView;
const marksOf = (editor: TestEditor): ListMarks =>
  new ListMarks(viewOf(editor));
/** As a view does: the plugin's update, then the one after the drawing. */
function update(
  marks: ListMarks,
  editor: TestEditor,
  spec: TransactionSpec,
  drawn = true,
): void {
  const tr = editor.state.update(spec);
  editor.state = tr.state;
  marks.update({
    view: viewOf(editor),
    docChanged: tr.docChanged,
    viewportChanged: false,
    changes: tr.changes,
    startState: tr.startState,
    state: tr.state,
  } as never);
  if (drawn) {
    marks.docViewUpdate(viewOf(editor));
  }
}
function ranges(set: DecorationSet): [number, number, string][] {
  const out: [number, number, string][] = [];
  set.between(0, 1000, (from, to, value) => {
    const attributes = value.spec.attributes as { style?: string } | undefined;
    out.push([from, to, attributes?.style ?? '']);
  });
  return out;
}
/** The drawn runs. */
const runs = (marks: ListMarks) => ranges(marks.runs);
/** The sizes of the list marks. */
const sizes = (marks: ListMarks) => ranges(marks.decorations);
const px = (size: number): string => `font-size: ${size}px;`;
const BOLD = 'font-weight: bold;';
/** The format with `runs` as a change of it. */
const reformat = (editor: TestEditor, ...next: FormatRun[]) => ({
  effects: setFormat.of({ ...editor.format, runs: next }),
});

describe('the characters of a marker', () => {
  it('are drawn in the format of the text, smaller or larger', () => {
    for (const size of [9, 24]) {
      const marks = marksOf(made('- a', { from: 2, to: 3, size }));
      expect(runs(marks)).toEqual([
        [0, 1, px(size)],
        [2, 3, px(size)],
      ]);
      expect(sizes(marks)).toEqual([[0, 1, px(size)]]);
    }
    expect(
      runs(marksOf(made('  - [x] a', { from: 8, to: 9, size: 9 }))),
    ).toEqual([
      [2, 7, px(9)],
      [8, 9, px(9)],
    ]);
  });

  it('are drawn as the blank is in an item without text', () => {
    const marks = marksOf(
      made('- \nx', { from: 0, to: 1, size: 9 }, { from: 1, to: 2, size: 24 }),
    );
    expect(runs(marks)).toEqual([[0, 2, px(24)]]);
    expect(sizes(marks)).toEqual([[0, 1, px(24)]]);
    const plain = marksOf(made('- ', { from: 0, to: 1, size: 9 }));
    expect(runs(plain)).toEqual([]);
    expect(sizes(plain)).toEqual([[0, 1, '']]);
  });

  it('are drawn in one format however they are stored', () => {
    const marks = marksOf(
      made(
        '- [ ] a',
        { from: 0, to: 2, size: 9 },
        { from: 2, to: 5, font: 'A', bold: true },
        { from: 6, to: 7, size: 20 },
      ),
    );
    expect(runs(marks)).toEqual([
      [0, 5, px(20)],
      [6, 7, px(20)],
    ]);
  });

  it('are drawn as stored in a number', () => {
    const marks = marksOf(
      made('1. a', { from: 0, to: 2, size: 9 }, { from: 3, to: 4, size: 20 }),
    );
    expect(runs(marks)).toEqual([
      [0, 2, px(9)],
      [3, 4, px(20)],
    ]);
    expect(sizes(marks)).toEqual([]);
  });

  it('leave the blank as stored', () => {
    expect(runs(marksOf(made('- a', { from: 2, to: 3, bold: true })))).toEqual([
      [0, 1, BOLD],
      [2, 3, BOLD],
    ]);
    const sized = marksOf(made('- a', { from: 0, to: 2, size: 24 }));
    expect(runs(sized)).toEqual([[1, 2, px(24)]]);
    expect(sizes(sized)).toEqual([[0, 1, '']]);
  });

  it('are what the plugin draws, with the runs of the format', () => {
    const state = EditorState.create({
      doc: '- a',
      extensions: [formatField, listExtension],
    });
    const sources = state.facet(EditorView.decorations);
    expect(sources).toHaveLength(1);
    const source = sources[0] as (view: EditorView) => DecorationSet;
    const drawn = Decoration.set([Decoration.mark({}).range(0, 1)]);
    expect(source({ plugin: () => ({ runs: drawn }) } as never)).toBe(drawn);
    expect(source({ plugin: () => null } as never)).toBe(Decoration.none);
  });
});

describe('the markers while composing', () => {
  it('leave the blank as stored, with text put in after it', () => {
    // Blank plain before sized text: what is put in is plain too.
    const editor = made('- a', { from: 2, to: 3, size: 24 });
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, { changes: { from: 2, insert: 'x' } });
    expect(runs(marks)).toEqual([
      [0, 1, px(24)],
      [3, 4, px(24)],
    ]);
    // A sized blank takes it in, with no edge between them.
    const blank = made('- a', { from: 1, to: 2, size: 18 });
    const beside = marksOf(blank);
    blank.composing = true;
    update(beside, blank, { changes: { from: 2, insert: 'x' } });
    expect(runs(beside)).toEqual([[1, 3, px(18)]]);
  });

  it('leave the blank of a sized marker as stored, before plain text', () => {
    const editor = made('- a', { from: 0, to: 1, size: 24 });
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, { changes: { from: 2, insert: 'x' } });
    expect(runs(marks)).toEqual([]);
    expect(sizes(marks)).toEqual([[0, 1, '']]);
  });

  it('leave the blank of an item without text as stored', () => {
    const editor = made(
      '- ',
      { from: 0, to: 1, size: 9 },
      { from: 1, to: 2, size: 24 },
    );
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, { changes: { from: 2, insert: 'x' } });
    // One run over the blank and what is put in, the marker as it was.
    expect(runs(marks)).toEqual([[0, 3, px(24)]]);
    expect(sizes(marks)).toEqual([[0, 1, px(24)]]);
  });

  it('only move, and are read anew with the next update after it', () => {
    const editor = made('- a', { from: 2, to: 3, size: 24 });
    const marks = marksOf(editor);
    editor.composing = true;
    update(
      marks,
      editor,
      reformat(editor, { from: 2, to: 3, size: 9, bold: true }),
    );
    // The text is drawn from the format, the marker as it was.
    expect(runs(marks)).toEqual([
      [0, 1, px(24)],
      [2, 3, `${px(9)} ${BOLD}`],
    ]);
    update(marks, editor, { changes: { from: 0, insert: 'x\n' } });
    expect(runs(marks)[0]).toEqual([2, 3, px(24)]);
    expect(sizes(marks)).toEqual([[2, 3, px(24)]]);
    editor.composing = false;
    // The empty transaction.
    update(marks, editor, {});
    expect(runs(marks)).toEqual([
      [2, 3, `${px(9)} ${BOLD}`],
      [4, 5, `${px(9)} ${BOLD}`],
    ]);
  });

  it('do not grow over what is put in at their end', () => {
    const editor = made('- a', { from: 2, to: 3, size: 24 });
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, { changes: { from: 1, insert: 'x' } });
    expect(sizes(marks)).toEqual([[0, 1, px(24)]]);
    expect(runs(marks)).toEqual([
      [0, 1, px(24)],
      [3, 4, px(24)],
    ]);
  });

  it('are built once after it, not with every update from then on', () => {
    // With a run, as two empty sets of runs are one object.
    const editor = made('- a|', { from: 2, to: 3, size: 24 });
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, { changes: { from: 3, insert: 'x' } });
    editor.composing = false;
    update(marks, editor, {});
    const built = marks.runs;
    update(marks, editor, { selection: { anchor: 0 } });
    expect(marks.runs).toBe(built);
  });
});

describe('the caret after a marker was drawn anew', () => {
  beforeEach(() => vi.mocked(renewCaret).mockClear());
  const calls = () => vi.mocked(renewCaret).mock.calls.length;

  it("is set when the caret line's marker takes another format", () => {
    const editor = made('- a|');
    const marks = marksOf(editor);
    update(marks, editor, reformat(editor, { from: 2, to: 3, size: 24 }));
    expect(calls()).toBe(1);
    marks.docViewUpdate(viewOf(editor));
    expect(calls()).toBe(1);
  });

  it('is left for another line, and for an edit that keeps the format', () => {
    const editor = made('- a|\n- b');
    const marks = marksOf(editor);
    update(marks, editor, reformat(editor, { from: 6, to: 7, size: 24 }));
    update(marks, editor, {
      changes: { from: 3, insert: 'x' },
      selection: { anchor: 4 },
    });
    update(marks, editor, {
      changes: { from: 0, insert: 'y\n' },
      selection: { anchor: 6 },
    });
    expect(calls()).toBe(0);
  });

  it('is left for a marker that an edit above has only moved', () => {
    const editor = made('- a|', { from: 2, to: 3, size: 24 });
    const marks = marksOf(editor);
    update(marks, editor, {
      changes: { from: 0, insert: 'y\n' },
      selection: { anchor: 5 },
    });
    expect(calls()).toBe(0);
  });

  it('is set for a new marker drawn otherwise than stored', () => {
    const editor = made('|a', { from: 0, to: 1, size: 24 });
    const marks = marksOf(editor);
    update(marks, editor, {
      changes: { from: 0, insert: '- ' },
      selection: { anchor: 2 },
    });
    expect(calls()).toBe(1);
  });

  it('is left for a new marker drawn as stored', () => {
    const editor = made('|a', { from: 0, to: 1, size: 24 });
    const marks = marksOf(editor);
    update(marks, editor, {
      changes: { from: 0, insert: '- ' },
      selection: { anchor: 2 },
      ...reformat(editor, { from: 0, to: 3, size: 24 }),
    });
    expect(calls()).toBe(0);
  });

  it('waits for the end of a composition', () => {
    const editor = made('- a|');
    const marks = marksOf(editor);
    editor.composing = true;
    update(marks, editor, reformat(editor, { from: 2, to: 3, size: 24 }));
    expect(calls()).toBe(0);
    editor.composing = false;
    update(marks, editor, {});
    expect(calls()).toBe(1);
  });

  it('is not set by a later drawing for one that never came', () => {
    const editor = made('- a|\nb');
    const marks = marksOf(editor);
    update(
      marks,
      editor,
      reformat(editor, { from: 2, to: 3, size: 24 }),
      false,
    );
    update(marks, editor, { selection: EditorSelection.cursor(5) });
    expect(calls()).toBe(0);
  });
});
