// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The work on the runs grows with their number plus the number of places, not
// with the two multiplied. It is counted, not timed.

import { describe, expect, it } from 'vitest';
import { ChangeSet, EditorSelection, Text } from '@codemirror/state';
import { copyLineDown, transposeChars } from '@codemirror/commands';
import { pastedFormat, parseClipFormat } from './clip';
import { setDrag } from './editFilter';
import {
  applyToSelection,
  defaultFormat,
  mapRuns,
  work,
  type FormatRun,
} from './format';
import { TestEditor } from './testEditor';

const N = 2000;
/** One run on every other character. */
const runs = (size: number): FormatRun[] =>
  Array.from({ length: N }, (_, i) => ({ from: i * 2, to: i * 2 + 1, size }));
/** Steps taken by `act`. */
function steps(act: () => void): number {
  const before = work.steps;
  act();
  return work.steps - before;
}
// Room for a search of each place and a few walks over all runs.
const LIMIT = N * 60;

describe('the work on many runs', () => {
  it('pastes many runs at many places', () => {
    const length = N * 2;
    const clip = parseClipFormat(
      JSON.stringify({
        length,
        runs: runs(20).map((r) => ({ ...r, font: '' })),
      }),
    );
    expect(clip?.runs).toHaveLength(N);
    const format = { ...defaultFormat(), runs: runs(24) };
    const places = Array.from({ length: N }, (_, i) => ({
      from: length + i,
      to: length + i,
      line: i + 1,
    }));
    const pasted = Text.of(new Array<string>(N).fill('x'));
    const changes = ChangeSet.of(
      places.map((p) => ({ from: p.from, insert: 'x' })),
      length + N,
    );
    const taken = steps(() => {
      pastedFormat(format, changes, places, false, pasted, clip!);
    });
    expect(taken).toBeLessThan(LIMIT);
  });

  it('sets a font over many ranges', () => {
    const format = { ...defaultFormat(), runs: runs(24) };
    const ranges = Array.from({ length: N }, (_, i) => ({
      from: i * 2 + 1,
      to: i * 2 + 2,
    }));
    let length = 0;
    const taken = steps(() => {
      length = applyToSelection(format, ranges, { font: 'A' }, N * 2 + 1).runs
        .length;
    });
    expect(length).toBe(N * 2);
    expect(taken).toBeLessThan(LIMIT);
  });

  it('maps runs through many changes in one walk', () => {
    const changes = ChangeSet.of(
      Array.from({ length: N }, (_, i) => ({ from: i * 2 + 1, insert: 'x' })),
      N * 2,
    );
    const plain = runs(24);
    let asked = 0;
    const counted = {
      iterChangedRanges: changes.iterChangedRanges.bind(changes),
      mapPos: (pos: number, assoc?: number): number => {
        asked += 1;
        return changes.mapPos(pos, assoc);
      },
    } as unknown as ChangeSet;
    const mapped = mapRuns(plain, counted);
    expect(asked).toBe(0);
    expect(mapped.map((r) => [r.from, r.to])).toEqual(
      plain.map((r) => [changes.mapPos(r.from, 1), changes.mapPos(r.to, 1)]),
    );
  });

  it('maps as CodeMirror maps a position that stays after what is typed', () => {
    let state = 7;
    const pick = (n: number): number => {
      state = (state * 1103515245 + 12345) % 2147483648;
      return Math.floor((state / 2147483648) * n);
    };
    for (let round = 0; round < 500; round += 1) {
      const changes = ChangeSet.of(
        Array.from({ length: 1 + pick(5) }, () => {
          const from = pick(21);
          return {
            from,
            to: Math.min(20, from + pick(4)),
            insert: 'x'.repeat(pick(3)),
          };
        }),
        20,
      );
      const one = Array.from({ length: 20 }, (_, i) => ({
        from: i,
        to: i + 1,
        // Names that differ, so no two runs are joined.
        font: String(i),
      }));
      const expected = one
        .map((r) => [changes.mapPos(r.from, 1), changes.mapPos(r.to, 1)])
        .filter(([from, to]) => from! < to!);
      expect(mapRuns(one, changes).map((r) => [r.from, r.to])).toEqual(
        expected,
      );
    }
  });
  /** Lines `a`, every other one with a run. */
  const lines = (): TestEditor => {
    const doc = new Array<string>(N * 2).fill('ab').join('\n');
    return new TestEditor(doc, {
      format: {
        runs: Array.from({ length: N }, (_, i) => ({
          from: i * 6,
          to: i * 6 + 1,
          size: 24,
        })),
      },
    });
  };
  const carets = (editor: TestEditor, at: (i: number) => number): void => {
    editor.dispatch({
      selection: EditorSelection.create(
        Array.from({ length: N }, (_, i) => EditorSelection.cursor(at(i))),
      ),
    });
  };

  it('copies many blocks of lines', () => {
    const editor = lines();
    carets(editor, (i) => i * 6);
    const taken = steps(() => editor.run(copyLineDown));
    expect(editor.format.runs).toHaveLength(N * 2);
    expect(taken).toBeLessThan(LIMIT);
  });

  it('transposes at many carets', () => {
    const editor = lines();
    carets(editor, (i) => i * 6 + 1);
    const taken = steps(() => editor.run(transposeChars));
    expect(editor.format.runs[0]).toEqual({ from: 1, to: 2, size: 24 });
    expect(taken).toBeLessThan(LIMIT);
  });

  it('drags text of many runs', () => {
    const editor = lines();
    const { length } = editor.state.doc;
    editor.dispatch({ effects: setDrag.of({ from: 0, to: length }) });
    const taken = steps(() => {
      editor.dispatch({
        changes: { from: length, insert: editor.doc },
        userEvent: 'input.drop',
      });
    });
    expect(editor.format.runs).toHaveLength(N * 2);
    expect(taken).toBeLessThan(LIMIT);
  });

  it('renumbers many lines under many runs', () => {
    const doc = Array.from({ length: N }, (_, i) => `${i + 1}. a`).join('\n');
    const editor = new TestEditor(doc, {
      format: {
        runs: Array.from({ length: N }, (_, i) => ({
          from: i,
          to: i + 1,
          size: 9 + (i % 2),
        })),
      },
    });
    const taken = steps(() => {
      editor.dispatch({
        changes: { from: 4, insert: '\n2. b' },
        userEvent: 'input',
      });
    });
    expect(taken).toBeLessThan(LIMIT);
  });
});
