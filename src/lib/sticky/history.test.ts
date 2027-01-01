// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What the history holds of the format does not grow with what is typed.

import { describe, expect, it } from 'vitest';
import {
  historyField,
  isolateHistory,
  redo,
  redoDepth,
  undo,
} from '@codemirror/commands';
import { StateEffect, Transaction } from '@codemirror/state';
import type { FormatRun, StickyFormat } from './format';
import { formatCommand } from './formatField';
import { TestEditor } from './testEditor';

const RUNS = 500;
function note(): TestEditor {
  const runs: FormatRun[] = Array.from({ length: RUNS }, (_, i) => ({
    from: i * 2,
    to: i * 2 + 1,
    size: 24,
  }));
  return new TestEditor('ab'.repeat(RUNS), { format: { runs } });
}
/** The run lists the history holds, in both directions. */
function held(editor: TestEditor): number {
  const history = editor.state.field(historyField) as {
    done: { effects: readonly StateEffect<StickyFormat>[] }[];
    undone: { effects: readonly StateEffect<StickyFormat>[] }[];
  };
  const lists = new Set(
    [...history.done, ...history.undone].flatMap((event) =>
      event.effects.map((effect) => effect.value.runs),
    ),
  );
  return lists.size;
}
/** Types `count` characters at the end, `apart` milliseconds from each other. */
function type(
  editor: TestEditor,
  count: number,
  apart = 1,
  userEvent = 'input.type',
): void {
  for (let i = 0; i < count; i += 1) {
    const at = editor.state.doc.length;
    clock += apart;
    editor.dispatch({
      changes: { from: at, insert: 'x' },
      selection: { anchor: at + 1 },
      userEvent,
      annotations: Transaction.time.of(clock),
    });
  }
}
let clock = 1000;

describe('the run lists held by the history', () => {
  it('is one for typing joined into a step, however long', () => {
    const editor = note();
    type(editor, 2000);
    expect(held(editor)).toBe(1);
    editor.run(undo);
    expect(editor.doc).toHaveLength(RUNS * 2);
    expect(editor.format.runs).toHaveLength(RUNS);
    editor.run(redo);
    expect(editor.doc).toHaveLength(RUNS * 2 + 2000);
  });

  it('is one a step with other edits between, not one a character', () => {
    const editor = note();
    const other = (): void => {
      editor.dispatch({ selection: { anchor: 0, head: 3 } });
      editor.dispatch(formatCommand(editor.state, { font: 'A' }) ?? {});
      editor.dispatch(formatCommand(editor.state, { font: 'B' }) ?? {});
      editor.dispatch({
        changes: { from: 0, to: 2 },
        userEvent: 'delete',
        annotations: isolateHistory.of('full'),
      });
    };
    for (let i = 0; i < 4; i += 1) {
      type(editor, 500);
      other();
    }
    // Four blocks of typing, three edits after each.
    expect(held(editor)).toBeLessThanOrEqual(16);
    while (editor.run(undo)) {
      // Back to the start.
    }
    expect(editor.format).toEqual(note().format);
  });

  it('is bounded by the history depth when every character is a step', () => {
    const editor = note();
    type(editor, 2000, 10_000);
    expect(held(editor)).toBeLessThanOrEqual(130);
  });

  it('is one for a long composition with pauses', () => {
    const editor = note();
    type(editor, 1, 1, 'input.type.compose.start');
    type(editor, 2000, 10_000, 'input.type.compose');
    expect(held(editor)).toBe(1);
    editor.run(undo);
    expect(editor.doc).toHaveLength(RUNS * 2);
    expect(editor.format.runs).toHaveLength(RUNS);
  });
});

describe('a step that joins edits the field cannot map back', () => {
  it('is undone exactly', () => {
    // A run ends where the typing starts, and starts where the deleting does.
    const format = {
      runs: [
        { from: 0, to: 2, size: 20 },
        { from: 3, to: 5, size: 24 },
      ],
    };
    const editor = new TestEditor('abcde|', { format });
    const steps = [
      { changes: { from: 5, insert: 'x' }, userEvent: 'input.type' },
      { changes: { from: 5, to: 6 }, userEvent: 'delete.backward' },
      { changes: { from: 4, to: 5 }, userEvent: 'delete.backward' },
      { changes: { from: 3, to: 4 }, userEvent: 'delete.backward' },
      { changes: { from: 2, to: 3 }, userEvent: 'delete.backward' },
      { changes: { from: 1, to: 2 }, userEvent: 'delete.backward' },
    ];
    for (const step of steps) {
      editor.dispatch({
        ...step,
        annotations: Transaction.time.of((clock += 1)),
      });
    }
    const after = { doc: editor.doc, format: editor.format };
    editor.run(undo);
    expect(editor.doc).toBe('abcde');
    expect(editor.format.runs).toEqual(format.runs);
    editor.run(redo);
    expect({ doc: editor.doc, format: editor.format }).toEqual(after);
    editor.run(undo);
    expect(editor.format.runs).toEqual(format.runs);
  });
});

describe('a change outside the history', () => {
  it('moves the format an undo puts back', () => {
    const format = { runs: [{ from: 0, to: 2, size: 24 }] };
    const editor = new TestEditor('|abc|', { format });
    editor.dispatch(formatCommand(editor.state, { font: 'A' }) ?? {});
    editor.dispatch({
      changes: { from: 0, insert: 'zz' },
      annotations: Transaction.addToHistory.of(false),
    });
    editor.run(undo);
    expect(editor.doc).toBe('zzabc');
    expect(editor.format.font).toBe('');
    expect(editor.format.runs).toEqual([{ from: 2, to: 4, size: 24 }]);
  });
});

describe('a step whose changes cancel out', () => {
  it('leaves nothing to redo, with runs or without', () => {
    for (const runs of [[], [{ from: 0, to: 2, size: 24 }]]) {
      const editor = new TestEditor('abc|', { format: { runs } });
      type(editor, 1);
      editor.dispatch({
        changes: { from: 3, to: 4 },
        userEvent: 'delete.backward',
        annotations: Transaction.time.of((clock += 1)),
      });
      editor.run(undo);
      expect(redoDepth(editor.state), `${runs.length} runs`).toBe(0);
      expect(editor.doc).toBe('abc');
      expect(editor.format.runs).toEqual(runs);
    }
  });
});
