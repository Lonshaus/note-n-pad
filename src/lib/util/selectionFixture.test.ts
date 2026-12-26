// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
/// <reference types="node" />
import { describe, expect, it } from 'vitest';
import { readFileSync, writeFileSync } from 'node:fs';
import {
  ChangeSet,
  EditorSelection,
  type SelectionRange,
} from '@codemirror/state';
// What CodeMirror's `EditorSelection` does with a set of ranges, for the Rust
// tests of the core's selection set to compare with: `EditorSelection.create`
// (sorting, merging, the main index), and `EditorSelection.map` through a change
// with either association. Every range is recorded with the fields the core
// keeps: ends, association, bidi level, undirectional flag and goal column.
type Spec =
  | {
      kind: 'range';
      anchor: number;
      head: number;
      goal?: number;
      bidi?: number;
      assoc?: number;
    }
  | { kind: 'undirectional'; from: number; to: number };
interface Change {
  from: number;
  to: number;
  insert: string;
}
interface Out {
  from: number;
  to: number;
  anchor: number;
  head: number;
  assoc: number;
  bidi: number | null;
  undirectional: boolean;
  goal: number | null;
}
interface Case {
  name: string;
  ranges: Spec[];
  main: number;
  docLength: number;
  changes: Change[];
  assoc: number;
}
interface Recorded extends Case {
  out: { ranges: Out[]; main: number };
}
interface Fixture {
  create: Recorded[];
  map: Recorded[];
}
const FIXTURE = new URL('./__fixtures__/cm-selection.json', import.meta.url);

type Flags = Pick<Extract<Spec, { kind: 'range' }>, 'goal' | 'bidi' | 'assoc'>;
const r = (anchor: number, head: number, extra: Flags = {}): Spec => ({
  kind: 'range',
  anchor,
  head,
  ...extra,
});
const c = (at: number): Spec => r(at, at);
const U = (from: number, to: number): Spec => ({
  kind: 'undirectional',
  from,
  to,
});

function build(spec: Spec): SelectionRange {
  if (spec.kind === 'undirectional') {
    return EditorSelection.undirectionalRange(spec.from, spec.to);
  }
  return EditorSelection.range(
    spec.anchor,
    spec.head,
    spec.goal,
    spec.bidi,
    spec.assoc,
  );
}
function outOf(range: SelectionRange): Out {
  return {
    from: range.from,
    to: range.to,
    anchor: range.anchor,
    head: range.head,
    assoc: range.assoc,
    bidi: range.bidiLevel,
    undirectional: range.undirectional,
    goal: range.goalColumn ?? null,
  };
}
function made(selection: EditorSelection): Recorded['out'] {
  return { ranges: selection.ranges.map(outOf), main: selection.mainIndex };
}
function createOf(name: string, ranges: Spec[], main: number): Recorded {
  const selection = EditorSelection.create(ranges.map(build), main);
  return {
    name,
    ranges,
    main,
    docLength: 0,
    changes: [],
    assoc: 0,
    out: made(selection),
  };
}
function mapOf(
  name: string,
  ranges: Spec[],
  main: number,
  docLength: number,
  changes: Change[],
  assoc: number,
): Recorded {
  const selection = EditorSelection.create(ranges.map(build), main);
  const change = ChangeSet.of(changes, docLength);
  return {
    name,
    ranges,
    main,
    docLength,
    changes,
    assoc,
    out: made(selection.map(change, assoc)),
  };
}
const ins = (at: number, insert: string): Change => ({
  from: at,
  to: at,
  insert,
});
const del = (from: number, to: number): Change => ({ from, to, insert: '' });
const sub = (from: number, to: number, insert: string): Change => ({
  from,
  to,
  insert,
});

function creates(): Recorded[] {
  const out: Recorded[] = [];
  const withEveryMain = (name: string, ranges: Spec[]): void => {
    for (let main = 0; main < ranges.length; main++) {
      out.push(createOf(`${name}, main ${main}`, ranges, main));
    }
  };
  withEveryMain('ordered carets', [c(2), c(5), c(9)]);
  withEveryMain('ordered ranges', [r(1, 3), r(5, 8), r(10, 12)]);
  withEveryMain('unordered carets', [c(9), c(2), c(5)]);
  withEveryMain('unordered ranges', [r(10, 12), r(1, 3), r(5, 8)]);
  withEveryMain('two carets at one place', [c(4), c(4), c(7)]);
  withEveryMain('a caret at the end of a range', [r(2, 5), c(5), c(9)]);
  withEveryMain('a caret at the start of a range', [c(2), r(2, 5), c(9)]);
  withEveryMain('a caret inside a range', [r(2, 8), c(5), c(9)]);
  withEveryMain('touching ranges', [r(2, 5), r(5, 8), r(8, 10)]);
  withEveryMain('overlapping ranges', [r(2, 6), r(4, 9), r(12, 14)]);
  withEveryMain('a range nested in another', [r(2, 12), r(4, 6), c(14)]);
  withEveryMain('nested ranges out of order', [r(4, 6), r(2, 12), c(14)]);
  withEveryMain('inverted ranges apart', [r(8, 3), r(14, 10)]);
  withEveryMain('inverted ranges that overlap', [r(8, 3), r(10, 5)]);
  withEveryMain('an inverted range merged into a forward one', [
    r(2, 6),
    r(9, 4),
  ]);
  withEveryMain('a forward range merged into an inverted one', [
    r(6, 2),
    r(4, 9),
  ]);
  withEveryMain('a chain of overlaps', [r(1, 4), r(3, 7), r(6, 9), c(20)]);
  // A merged range takes its association from its direction, whatever either
  // range held.
  withEveryMain('a caret with assoc 1 merged into a forward range', [
    r(2, 6),
    r(4, 4, { assoc: 1 }),
  ]);
  withEveryMain('a forward range with assoc 1 merged with a later range', [
    r(2, 6, { assoc: 1 }),
    r(4, 9),
  ]);
  withEveryMain('an inverted range with assoc -1 merged into a forward one', [
    r(2, 6),
    r(9, 4, { assoc: -1 }),
  ]);
  withEveryMain('a forward range with assoc -1 merged with an inverted one', [
    r(2, 6, { assoc: -1 }),
    r(9, 4),
  ]);
  withEveryMain('two carets with assoc 1 at one place', [
    r(3, 3, { assoc: 1 }),
    r(3, 3, { assoc: 1 }),
  ]);
  withEveryMain('a caret first at 0', [c(0), c(3), r(5, 8)]);
  withEveryMain('a range first at 0', [r(0, 3), c(3), r(5, 8)]);
  out.push(
    createOf(
      'flags kept by ranges that do not merge',
      [
        r(1, 3, { assoc: 1, goal: 12.5, bidi: 2 }),
        r(8, 5, { goal: 3 }),
        U(10, 14),
        { kind: 'range', anchor: 20, head: 20, assoc: -1, bidi: 0, goal: 0 },
      ],
      1,
    ),
    createOf(
      'flags lost by ranges that merge',
      [
        r(1, 6, { assoc: 1, goal: 12.5, bidi: 2 }),
        r(8, 4, { goal: 3, bidi: 1 }),
        U(20, 24),
        U(22, 30),
      ],
      0,
    ),
    createOf('an undirectional range merged into a caret', [c(5), U(5, 9)], 1),
    createOf(
      'a bidi level above 6 and an association on a caret',
      [
        { kind: 'range', anchor: 3, head: 3, assoc: 1, bidi: 9 },
        { kind: 'range', anchor: 7, head: 7, assoc: -1 },
      ],
      1,
    ),
    createOf('one caret', [c(0)], 0),
    createOf('one range with a goal column', [r(2, 9, { goal: 41.25 })], 0),
  );
  return out;
}
function maps(): Recorded[] {
  const out: Recorded[] = [];
  const through = (
    name: string,
    ranges: Spec[],
    main: number,
    docLength: number,
    changes: Change[],
  ): void => {
    for (const assoc of [-1, 1]) {
      out.push(
        mapOf(
          `${name}, assoc ${assoc}`,
          ranges,
          main,
          docLength,
          changes,
          assoc,
        ),
      );
    }
  };
  const carets = [c(2), c(6), c(10)];
  through('an insertion before every caret', carets, 1, 14, [ins(0, 'ab')]);
  through('an insertion at a caret', carets, 1, 14, [ins(6, 'xyz')]);
  through('an insertion at every caret', carets, 2, 14, [
    ins(2, '-'),
    ins(6, '-'),
    ins(10, '-'),
  ]);
  through('an insertion after every caret', carets, 0, 14, [ins(12, 'q')]);
  const ranges = [r(2, 5), r(8, 11), r(14, 16)];
  through('an insertion at the start of a range', ranges, 1, 20, [
    ins(8, 'ab'),
  ]);
  through('an insertion at the end of a range', ranges, 1, 20, [ins(11, 'ab')]);
  through('an insertion inside a range', ranges, 0, 20, [ins(3, 'ab')]);
  through('an insertion between two ranges', ranges, 2, 20, [ins(6, 'ab')]);
  through('a deletion inside a range', ranges, 1, 20, [del(9, 10)]);
  through('a deletion across the start of a range', ranges, 1, 20, [del(6, 9)]);
  through('a deletion across the end of a range', ranges, 1, 20, [del(10, 13)]);
  through('a deletion across a whole range', ranges, 1, 20, [del(7, 12)]);
  through('a deletion between two ranges', ranges, 2, 20, [del(5, 8)]);
  through('a deletion that brings two ranges together', ranges, 2, 20, [
    del(5, 8),
    del(11, 14),
  ]);
  through('a deletion that makes two carets one', carets, 2, 14, [del(3, 10)]);
  through('a deletion around a caret', carets, 1, 14, [del(4, 8)]);
  through('a replacement at a range', ranges, 1, 20, [sub(8, 11, 'xy')]);
  through('a replacement of a longer range by less', ranges, 1, 20, [
    sub(2, 5, 'x'),
  ]);
  through('a replacement across two ranges', ranges, 2, 20, [
    sub(4, 9, 'wxyz'),
  ]);
  through('a replacement at a caret', carets, 1, 14, [sub(5, 7, 'longer')]);
  through('a replacement that holds a range', [r(3, 5), c(14)], 1, 20, [
    sub(2, 7, 'xy'),
  ]);
  through(
    'a replacement that holds a range and a caret',
    [r(3, 5), c(6)],
    1,
    20,
    [sub(2, 7, 'xy')],
  );
  through('a replacement that holds a caret', [c(4), c(12)], 1, 20, [
    sub(2, 7, 'xy'),
  ]);
  through(
    'a replacement that holds two ranges and a caret',
    [r(3, 4), r(4, 5), c(6)],
    1,
    20,
    [sub(2, 7, 'xy')],
  );
  through('a deletion that holds a range', [r(3, 5), c(14)], 0, 20, [
    del(2, 7),
  ]);
  through('a change at the start of the text', [c(0), r(0, 4)], 1, 10, [
    ins(0, 'zz'),
  ]);
  through('a change at the end of the text', [c(10), r(6, 10)], 0, 10, [
    ins(10, 'zz'),
  ]);
  through(
    'ranges that keep their flags',
    [
      r(2, 5, { goal: 7, bidi: 1 }),
      U(8, 11),
      r(14, 12, { goal: 2.5, assoc: 1 }),
      { kind: 'range', anchor: 18, head: 18, assoc: 1, bidi: 3, goal: 9 },
    ],
    1,
    20,
    [ins(0, 'abc'), del(9, 10)],
  );
  through(
    'ranges that merge lose their flags',
    [r(2, 5, { goal: 7, bidi: 1 }), U(8, 11), r(12, 14, { goal: 2.5 })],
    1,
    20,
    [del(5, 8), del(11, 12)],
  );
  through('a change that does not touch the ranges', ranges, 0, 20, [
    ins(19, 'ab'),
  ]);
  through('changes both sides of a range', [r(6, 9)], 0, 20, [
    ins(2, 'ab'),
    del(12, 14),
  ]);
  // More ranges that cross over in one replaced text than any block holds: a
  // caret and a range alternate, all inside the text that is replaced, so they
  // map to two starts, the carets after the ranges, and CodeMirror's sort must
  // put them in order.
  const inside: Spec[] = [c(1)];
  for (let i = 0; i < 2050; i++) {
    inside.push(c(10 + 6 * i), r(12 + 6 * i, 14 + 6 * i));
  }
  inside.push(c(10 + 6 * 2050 + 20));
  out.push(
    mapOf(
      'a replacement that holds more crossed ranges than a block, assoc -1',
      inside,
      2002,
      10 + 6 * 2050 + 40,
      [sub(5, 10 + 6 * 2050, 'xy')],
      -1,
    ),
  );
  return out;
}

function record(): Fixture {
  return { create: creates(), map: maps() };
}

describe('cm-selection fixture', () => {
  it('holds what CodeMirror does for every case', () => {
    const fixture = record();
    if (process.env['UPDATE_FIXTURE'] === '1') {
      writeFileSync(FIXTURE, `${JSON.stringify(fixture, null, 2)}\n`);
    }
    // Parsed values are compared, never the formatting.
    const stored: unknown = JSON.parse(readFileSync(FIXTURE, 'utf8'));
    expect(stored).toEqual(fixture);
  });
  it('has the cases the slice names, with names that are unique', () => {
    const { create, map } = record();
    expect(create.length).toBeGreaterThanOrEqual(30);
    expect(map.length).toBeGreaterThanOrEqual(30);
    expect(new Set(create.map((x) => x.name)).size).toBe(create.length);
    expect(new Set(map.map((x) => x.name)).size).toBe(map.length);
    const names = [...create, ...map].map((x) => x.name);
    for (const needle of [
      'unordered',
      'touching',
      'overlapping',
      'nested',
      'inverted',
      'flags kept',
      'flags lost',
      'insertion',
      'deletion',
      'replacement',
    ]) {
      expect(
        names.some((n) => n.includes(needle)),
        needle,
      ).toBe(true);
    }
  });
  it('merges as CodeMirror does: an empty range that touches, a non-empty one that does not', () => {
    const touchingEmpty = EditorSelection.create(
      [EditorSelection.range(2, 5), EditorSelection.cursor(5)],
      0,
    );
    expect(touchingEmpty.ranges.length).toBe(1);
    const touchingRange = EditorSelection.create(
      [EditorSelection.range(2, 5), EditorSelection.range(5, 8)],
      0,
    );
    expect(touchingRange.ranges.length).toBe(2);
  });
  it('maps a range inside a replaced text to ends that cross', () => {
    // The ends map to the two sides of the new text, `from` after it.
    const selection = EditorSelection.create([EditorSelection.range(3, 5)], 0);
    const mapped = selection.map(ChangeSet.of([sub(2, 7, 'xy')], 20), -1);
    expect([mapped.main.from, mapped.main.to]).toEqual([4, 2]);
  });
});
