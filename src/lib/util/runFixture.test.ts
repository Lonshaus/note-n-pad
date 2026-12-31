// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
/// <reference types="node" />
import { describe, expect, it } from 'vitest';
import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { format, resolveConfig } from 'prettier';
import {
  EditorSelection,
  EditorState,
  Transaction,
  type SelectionRange,
  type Text,
} from '@codemirror/state';
import {
  history,
  redo,
  redoDepth,
  undo,
  undoDepth,
} from '@codemirror/commands';
import { COALESCE_MS, junctionRewrites, type RawChange } from './windowedEdit';
// What CodeMirror does when a command replaces every range of a selection
// (`EditorState.replaceSelection`), with its history: the text, every range with
// its association, the main index and the undo and redo counts after each
// transaction, for the Rust tests of the core's `windowed_run` to compare with.
// The breaks of `input` are `\n`; the Rust tests write them as `\n`, `\r\n` and
// `\r`, and insert either separator. A case that names its `breaks` has them
// written as given, with the bytes the front end's `junctionRewrites` leaves for
// each insert separator recorded after every transaction.
interface At {
  line: number;
  col: number;
}
interface Spec {
  anchor: number;
  head: number;
}
type Step =
  | { kind: 'replace'; text: string; t: number; userEvent: string }
  | { kind: 'select'; ranges: Spec[]; main: number; t: number }
  | { kind: 'undo' | 'redo'; t: number };
interface Case {
  name: string;
  input: string;
  // The break each `\n` of `input` is written with: `\n`, `\r\n` or a lone `\r`.
  breaks?: string[];
  ranges: Spec[];
  main: number;
  steps: Step[];
}
// A value for each insert separator, `\n` and `\r\n`.
interface PerSep<T> {
  lf: T;
  crlf: T;
}
interface Out {
  anchor: At;
  head: At;
  assoc: number;
}
interface Sel {
  ranges: Out[];
  main: number;
}
interface Row {
  kind: Step['kind'];
  t: number;
  text: string | null;
  userEvent: string;
  // What the editor tells the core of a change: a new step, and a composition
  // after its first.
  newGroup: boolean | null;
  compose: boolean | null;
  // The transaction changed the text.
  changed: boolean;
  before: Sel;
  after: Sel;
  lines: string[];
  // The bytes of the text after the transaction, and how many lone `\r` the
  // front end rewrites in it, per insert separator.
  raw: PerSep<string> | null;
  rewrites: PerSep<number> | null;
  undos: number;
  redos: number;
}
interface Fixture {
  name: string;
  input: string;
  breaks: string[] | null;
  start: Sel;
  rows: Row[];
}
const FIXTURE = new URL('./__fixtures__/cm-run.json', import.meta.url);

function whereIn(doc: Text, offset: number): At {
  const line = doc.lineAt(offset);
  return { line: line.number - 1, col: offset - line.from };
}
function outOf(doc: Text, range: SelectionRange): Out {
  return {
    anchor: whereIn(doc, range.anchor),
    head: whereIn(doc, range.head),
    assoc: range.assoc,
  };
}
function selOf(state: EditorState): Sel {
  return {
    ranges: state.selection.ranges.map((r) => outOf(state.doc, r)),
    main: state.selection.mainIndex,
  };
}
function selection(ranges: Spec[], main: number): EditorSelection {
  return EditorSelection.create(
    ranges.map((r) => EditorSelection.range(r.anchor, r.head)),
    main,
  );
}

const SEPS: PerSep<string> = { lf: '\n', crlf: '\r\n' };
const KEYS = ['lf', 'crlf'] as const;
// The text of `lines` with the breaks between them written as `breaks`.
function rawOf(lines: string[], breaks: string[]): string {
  if (breaks.length !== lines.length - 1) {
    throw new Error(`${breaks.length} breaks between ${lines.length} lines`);
  }
  return lines.map((line, i) => line + (breaks[i] ?? '')).join('');
}

function record(c: Case): Fixture {
  let state = EditorState.create({
    doc: c.input,
    selection: selection(c.ranges, c.main),
    extensions: [
      EditorState.allowMultipleSelections.of(true),
      history({ newGroupDelay: COALESCE_MS }),
    ],
  });
  const start = selOf(state);
  const rows: Row[] = [];
  // For a case with named breaks: the breaks now, for each insert separator, and
  // the ones at each undo depth, which an undo or a redo puts back.
  const named = c.breaks ?? null;
  if (named !== null && named.length !== state.doc.lines - 1) {
    throw new Error(
      `${c.name}: ${named.length} breaks for ${state.doc.lines} lines`,
    );
  }
  const now: PerSep<string[]> = {
    lf: [...(named ?? [])],
    crlf: [...(named ?? [])],
  };
  const held: PerSep<string[][]> = { lf: [[...now.lf]], crlf: [[...now.crlf]] };
  // The time of the last change, as the editor groups by it.
  let prev: number | null = null;
  for (const step of c.steps) {
    const before = state;
    let tx: Transaction | null = null;
    let text: string | null = null;
    let userEvent = '';
    let newGroup: boolean | null = null;
    let compose: boolean | null = null;
    if (step.kind === 'replace') {
      text = step.text;
      userEvent = step.userEvent;
      tx = before.update(before.replaceSelection(step.text), {
        userEvent,
        annotations: Transaction.time.of(step.t),
      });
      // One rule, which ignores what CodeMirror's history makes of the change:
      // a composition after its first joins whatever the time, and any other
      // change opens a step after a pause longer than the join delay.
      compose =
        userEvent.startsWith('input.type.compose') &&
        userEvent !== 'input.type.compose.start';
      newGroup = compose ? false : prev === null || step.t - prev > COALESCE_MS;
      if (!tx.changes.empty) {
        prev = step.t;
      }
    } else if (step.kind === 'select') {
      userEvent = 'select';
      tx = before.update({
        selection: selection(step.ranges, step.main),
        userEvent,
        annotations: Transaction.time.of(step.t),
      });
    } else {
      const run = step.kind === 'undo' ? undo : redo;
      const ran = run({
        state: before,
        dispatch: (made) => {
          tx = made;
        },
      });
      expect(ran, `${c.name}: ${step.kind}`).toBe(true);
    }
    const done = tx as Transaction | null;
    if (done === null) {
      throw new Error(`${step.kind} made no transaction`);
    }
    state = done.state;
    const lines = state.doc.toJSON();
    const rewrites: PerSep<number> = { lf: 0, crlf: 0 };
    if (named !== null) {
      if (step.kind === 'replace' && !done.changes.empty) {
        // What the front end does with the change: the rewrites of the lone
        // `\r` it would join to a `\n`, and the breaks after them.
        const changes: RawChange[] = [];
        done.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
          changes.push({ fromA, toA, inserted: inserted.toString() });
        });
        for (const key of KEYS) {
          const made = junctionRewrites(
            before.doc.toString(),
            now[key],
            changes,
            SEPS[key],
            false,
            false,
          );
          now[key] = made.breaksAfter;
          rewrites[key] = made.rewrites.length;
        }
      } else if (step.kind === 'undo' || step.kind === 'redo') {
        for (const key of KEYS) {
          const back = held[key][undoDepth(state)];
          if (back === undefined) {
            throw new Error(
              `${c.name}: no breaks at depth ${undoDepth(state)}`,
            );
          }
          now[key] = [...back];
        }
      }
      for (const key of KEYS) {
        held[key][undoDepth(state)] = [...now[key]];
      }
    }
    rows.push({
      kind: step.kind,
      t: step.t,
      text,
      userEvent,
      newGroup,
      compose,
      changed: !done.changes.empty,
      before: selOf(before),
      after: selOf(state),
      lines,
      raw:
        named === null
          ? null
          : { lf: rawOf(lines, now.lf), crlf: rawOf(lines, now.crlf) },
      rewrites: named === null ? null : rewrites,
      undos: undoDepth(state),
      redos: redoDepth(state),
    });
  }
  return { name: c.name, input: c.input, breaks: named, start, rows };
}
// Every case is followed by an undo, a redo and an undo.
const TAIL: Step[] = [
  { kind: 'undo', t: 9000 },
  { kind: 'redo', t: 9100 },
  { kind: 'undo', t: 9200 },
];
// 35 characters: `hello world` ends at 11, `second line` spans 12-23, `third`
// 24-29, an empty line is 30, `last` is 31-35.
const DOC = 'hello world\nsecond line\nthird\n\nlast';
const TEXTS: [string, string][] = [
  ['nothing', ''],
  ['one character', 'x'],
  ['a line break inside', 'p\nq'],
];
const car = (...at: number[]): Spec[] =>
  at.map((n) => ({ anchor: n, head: n }));
const span = (anchor: number, head: number): Spec => ({ anchor, head });
const type = (text: string, t: number): Step => ({
  kind: 'replace',
  text,
  t,
  userEvent: 'input.type',
});
const remove = (t: number): Step => ({
  kind: 'replace',
  text: '',
  t,
  userEvent: 'delete.selection',
});
// The ranges of the first group of cases, each replaced by each of the texts.
const SETS: { name: string; input: string; ranges: Spec[]; main: number }[] = [
  { name: 'adjacent carets', input: DOC, ranges: car(3, 4), main: 0 },
  {
    name: 'touching ranges',
    input: DOC,
    ranges: [span(2, 5), span(5, 8)],
    main: 1,
  },
  {
    name: "a caret at a non-empty range's offset",
    input: DOC,
    ranges: [span(14, 14), span(14, 17)],
    main: 1,
  },
  {
    name: 'ranges whose carets meet after mapping',
    input: DOC,
    ranges: [span(3, 5), span(5, 7)],
    main: 0,
  },
  { name: 'carets at both text ends', input: DOC, ranges: car(0, 35), main: 1 },
  {
    name: 'carets around a break',
    input: DOC,
    ranges: car(11, 12, 30, 31),
    main: 2,
  },
  {
    name: 'a range across a break and a caret',
    input: DOC,
    ranges: [span(8, 14), span(20, 20)],
    main: 0,
  },
  {
    name: 'a backward range and a caret',
    input: DOC,
    ranges: [span(9, 4), span(12, 12)],
    main: 0,
  },
  // The Rust tests write all the breaks of these alike, so no change here leaves a
  // lone `\r` before a `\n`: the cases with named breaks below do.
  {
    name: 'a range deleted between two breaks',
    input: 'a\nx\nb',
    ranges: [span(2, 3)],
    main: 0,
  },
  {
    name: 'touching ranges deleted between two breaks',
    input: 'a\nxy\nb',
    ranges: [span(2, 3), span(3, 4)],
    main: 1,
  },
  {
    name: 'carets between consecutive breaks',
    input: 'a\n\n\nb',
    ranges: car(2, 3),
    main: 0,
  },
  {
    name: 'a caret just after a break and the range after it',
    input: 'a\nx\nb',
    ranges: [span(2, 2), span(2, 3)],
    main: 1,
  },
  {
    name: 'a run of breaks before a deleted range',
    input: 'a\n\n\nx\nb',
    ranges: [span(4, 5)],
    main: 0,
  },
  {
    name: 'breaks before and after deleted ranges apart',
    input: 'a\nx\nb\ny\nc',
    ranges: [span(2, 3), span(6, 7)],
    main: 1,
  },
];
// Nothing over carets changes nothing, so there is no step to undo; the grouping
// cases below do that.
const worth = (set: { ranges: Spec[] }, text: string): boolean =>
  text !== '' || set.ranges.some((r) => r.anchor !== r.head);
const BASE: Case[] = SETS.flatMap((set) =>
  TEXTS.filter(([, text]) => worth(set, text)).map(([label, text]): Case => ({
    name: `${set.name} replaced by ${label}`,
    input: set.input,
    ranges: set.ranges,
    main: set.main,
    steps: [type(text, 1000)],
  })),
);
const GROUPING: Case[] = [
  {
    name: 'joined typing at several carets',
    input: DOC,
    ranges: car(3, 14, 26),
    main: 1,
    steps: [type('a', 1000), type('b', 1100), type('c', 1200)],
  },
  {
    name: 'typing after a pause opens a step',
    input: DOC,
    ranges: car(3, 14),
    main: 0,
    steps: [type('a', 1000), type('b', 1100), type('c', 2000)],
  },
  {
    name: 'typing, a selection change, typing',
    input: DOC,
    ranges: car(3, 14),
    main: 0,
    steps: [
      type('a', 1000),
      { kind: 'select', ranges: car(5, 17), main: 0, t: 1100 },
      type('b', 1200),
    ],
  },
  {
    name: 'empty text over carets after typing, then typing',
    input: DOC,
    ranges: car(3, 14),
    main: 1,
    steps: [type('a', 1000), type('', 1100), type('b', 1200)],
  },
  {
    name: 'two carets deleting touching ranges until they merge, then typing',
    input: DOC,
    ranges: [span(3, 4), span(4, 5)],
    main: 0,
    steps: [remove(1000), type('x', 1200)],
  },
  {
    name: 'merged carets, then a composition after a selection change and a pause',
    input: DOC,
    ranges: [span(3, 4), span(4, 5)],
    main: 1,
    steps: [
      remove(1000),
      {
        kind: 'replace',
        text: 'k',
        t: 1100,
        userEvent: 'input.type.compose.start',
      },
      { kind: 'select', ranges: car(8), main: 0, t: 1200 },
      {
        kind: 'replace',
        text: 'm',
        t: 3000,
        userEvent: 'input.type.compose',
      },
    ],
  },
  {
    name: 'typing at carets, undone, a selection change, then redone',
    input: DOC,
    ranges: car(3, 14),
    main: 0,
    steps: [
      type('a', 1000),
      { kind: 'undo', t: 1500 },
      { kind: 'select', ranges: car(6, 18), main: 1, t: 1600 },
      { kind: 'redo', t: 1700 },
    ],
  },
  {
    name: 'a selection change after the second of two steps',
    input: DOC,
    ranges: car(3, 14),
    main: 1,
    steps: [
      type('a', 1000),
      type('b', 2000),
      { kind: 'select', ranges: car(5, 17), main: 0, t: 2100 },
    ],
  },
  {
    name: 'a selection change before the first step',
    input: DOC,
    ranges: car(3, 14),
    main: 0,
    steps: [
      { kind: 'select', ranges: car(4, 15), main: 0, t: 900 },
      type('a', 1000),
    ],
  },
];
// Text that holds `\r\n` and a lone `\r`: `replaceSelection` makes each a break, as
// the core's conversion of the text does, so the lines and the carets are those of
// the same text with `\n`. The breaks of the document are named, one style after
// another, so that the bytes after the change are recorded too.
const CR_TEXTS: [string, string][] = [
  ['a CRLF inside', 'p\r\nq'],
  ['a lone CR inside', 'p\rq'],
  ['a CR and a CRLF in a row', 'p\r\r\nq'],
  ['breaks only', '\r\r\n\r'],
];
const CR_SETS = SETS.filter((set) =>
  [
    'adjacent carets',
    'touching ranges',
    'carets around a break',
    'a range across a break and a caret',
  ].includes(set.name),
);
const STYLES = ['\n', '\r\n', '\r'];
// The break of each `\n` of `input`, in turn from style `from`, but for a lone `\r`
// where another `\n` follows at once, which would read as one CRLF.
const breaksOf = (input: string, from: number): string[] => {
  const out: string[] = [];
  for (
    let at = input.indexOf('\n');
    at !== -1;
    at = input.indexOf('\n', at + 1)
  ) {
    const style = STYLES[(out.length + from) % STYLES.length] as string;
    out.push(style === '\r' && input[at + 1] === '\n' ? '\r\n' : style);
  }
  return out;
};
const CR_CASES: Case[] = CR_SETS.flatMap((set, k) =>
  CR_TEXTS.map(([label, text], i): Case => ({
    name: `${set.name} replaced by text with ${label}`,
    input: set.input,
    breaks: breaksOf(set.input, i + k),
    ranges: set.ranges,
    main: set.main,
    steps: [type(text, 1000)],
  })),
);
// Cases whose breaks are written as named, which a change can leave as a lone `\r`
// directly before a bare `\n`: the front end's `junctionRewrites` rewrites it.
const LONE = '\r';
const named = (
  name: string,
  input: string,
  breaks: string[],
  ranges: Spec[],
  main: number,
  steps: Step[],
): Case => ({ name, input, breaks, ranges, main, steps });
const NAMED: Case[] = [
  named(
    'a deletion joining a lone break to a bare one',
    'a\nx\nb',
    [LONE, '\n'],
    [span(2, 3)],
    0,
    [remove(1000)],
  ),
  named(
    'a replacement that keeps the lone break apart',
    'a\nx\nb',
    [LONE, '\n'],
    [span(2, 3)],
    0,
    [type('y', 1000)],
  ),
  named(
    'a replacement by a line break after a lone break',
    'a\nx\nb',
    [LONE, '\n'],
    [span(2, 3)],
    0,
    [type('\n', 1000)],
  ),
  named(
    'a line break typed just after a lone break',
    'a\nb',
    [LONE],
    car(2),
    0,
    [type('\nq', 1000)],
  ),
  named('a CRLF typed just after a lone break', 'a\nb', [LONE], car(2), 0, [
    type('\r\nq', 1000),
  ]),
  named('a lone CR typed just after a lone break', 'a\nb', [LONE], car(2), 0, [
    type('\rq', 1000),
  ]),
  named(
    'touching ranges deleted between a lone break and a bare one',
    'a\nxy\nb',
    [LONE, '\n'],
    [span(2, 3), span(3, 4)],
    1,
    [remove(1000)],
  ),
  named(
    'a deletion after a run of lone breaks',
    'a\n\nx\nb',
    [LONE, LONE, '\n'],
    [span(3, 4)],
    0,
    [remove(1000)],
  ),
  named(
    'a run of lone breaks joined across an earlier deletion',
    'a\nq\nx\nb',
    [LONE, LONE, '\n'],
    [span(2, 3), span(4, 5)],
    1,
    [remove(1000)],
  ),
  named(
    'carets between consecutive lone breaks inserting a line break',
    'a\n\n\nb',
    [LONE, LONE, LONE],
    car(2, 3),
    0,
    [type('\n', 1000)],
  ),
  named(
    'a deletion at the start of a text that opens on a lone break',
    '\nx\nb',
    [LONE, '\n'],
    [span(1, 2)],
    0,
    [remove(1000)],
  ),
  named(
    'typing just after the rewrite, joined and after a pause',
    'a\nx\nb',
    [LONE, '\n'],
    [span(2, 3)],
    0,
    [remove(1000), type('z', 1100), type('w', 3000)],
  ),
  named(
    'a lone break before a CRLF is left alone',
    'a\nx\nb',
    [LONE, '\r\n'],
    [span(2, 3)],
    0,
    [remove(1000)],
  ),
  named(
    'a CRLF before a bare break is left alone',
    'a\nx\nb',
    ['\r\n', '\n'],
    [span(2, 3)],
    0,
    [remove(1000)],
  ),
];
const CASES: Case[] = [...BASE, ...GROUPING, ...CR_CASES, ...NAMED].map(
  (c) => ({
    ...c,
    steps: [...c.steps, ...TAIL],
  }),
);

describe('cm-run fixture', () => {
  it('has a case for every set of ranges and every text, with unique names', () => {
    expect(new Set(CASES.map((c) => c.name)).size).toBe(CASES.length);
    for (const set of SETS) {
      expect(
        BASE.filter((c) => c.name.startsWith(`${set.name} replaced by`)).length,
        set.name,
      ).toBe(TEXTS.filter(([, text]) => worth(set, text)).length);
    }
  });
  it('holds what CodeMirror does for every case', async () => {
    const rows = CASES.map(record);
    if (process.env['UPDATE_FIXTURE'] === '1') {
      // Written as Prettier formats it, so that `format:check` and a second
      // recording agree with the file.
      const path = fileURLToPath(FIXTURE);
      const options = await resolveConfig(path);
      writeFileSync(
        FIXTURE,
        await format(JSON.stringify(rows), { ...options, filepath: path }),
      );
    }
    // Parsed values are compared, never the formatting.
    const stored: unknown = JSON.parse(readFileSync(FIXTURE, 'utf8'));
    expect(stored).toEqual(rows);
  });
  it('ends every case with the undo, redo and undo of its last step', () => {
    for (const fixture of CASES.map(record)) {
      const kinds = fixture.rows.map((r) => r.kind).slice(-3);
      expect(kinds, fixture.name).toEqual(['undo', 'redo', 'undo']);
    }
  });
  it('merges the carets that meet, and keeps the ones that do not', () => {
    const rows = (name: string): Row[] =>
      CASES.map(record).find((f) => f.name === name)?.rows ?? [];
    const merged = rows(
      'ranges whose carets meet after mapping replaced by nothing',
    )[0];
    expect(merged?.before.ranges.length).toBe(2);
    expect(merged?.after.ranges.length).toBe(1);
    const apart = rows(
      'ranges whose carets meet after mapping replaced by one character',
    )[0];
    expect(apart?.after.ranges.length).toBe(2);
  });
  it('joins typing at the carets into one step, and seals one at a selection change', () => {
    const rows = (name: string): Row[] =>
      CASES.map(record).find((f) => f.name === name)?.rows ?? [];
    expect(
      rows('joined typing at several carets')
        .slice(0, 3)
        .map((r) => r.undos),
    ).toEqual([1, 1, 1]);
    expect(
      rows('typing, a selection change, typing')
        .slice(0, 3)
        .map((r) => r.undos),
    ).toEqual([1, 1, 2]);
    expect(
      rows('typing after a pause opens a step')
        .slice(0, 3)
        .map((r) => r.undos),
    ).toEqual([1, 1, 2]);
  });
  it('makes no step of empty text over carets, and seals the one before', () => {
    const rows =
      CASES.map(record).find(
        (f) => f.name === 'empty text over carets after typing, then typing',
      )?.rows ?? [];
    expect(rows.slice(0, 3).map((r) => [r.changed, r.undos])).toEqual([
      [true, 1],
      [false, 1],
      [true, 2],
    ]);
  });
  it('has cases where a change leaves a lone break before a bare one, and the front end rewrites it', () => {
    const rewriting = (f: Fixture): boolean =>
      f.rows.some((r) => (r.rewrites?.lf ?? 0) > 0);
    const both = (f: Fixture): boolean =>
      f.rows.some((r) => (r.rewrites?.crlf ?? 0) > 0);
    const fixtures = CASES.filter((c) => c.breaks !== undefined).map(record);
    const find = (name: string): Fixture => {
      const found = fixtures.find((f) => f.name === name);
      if (found === undefined) {
        throw new Error(name);
      }
      return found;
    };
    for (const name of [
      'a deletion joining a lone break to a bare one',
      'a replacement by a line break after a lone break',
      'a line break typed just after a lone break',
      'a CRLF typed just after a lone break',
      'a lone CR typed just after a lone break',
      'touching ranges deleted between a lone break and a bare one',
      'a deletion after a run of lone breaks',
      'a run of lone breaks joined across an earlier deletion',
      'carets between consecutive lone breaks inserting a line break',
      'a deletion at the start of a text that opens on a lone break',
      'typing just after the rewrite, joined and after a pause',
    ]) {
      expect(rewriting(find(name)), name).toBe(true);
    }
    // A lone break before a bare one joins it with either separator; one before
    // an inserted CRLF does not.
    expect(both(find('a deletion joining a lone break to a bare one'))).toBe(
      true,
    );
    expect(both(find('a line break typed just after a lone break'))).toBe(
      false,
    );
    for (const name of [
      'a replacement that keeps the lone break apart',
      'a lone break before a CRLF is left alone',
      'a CRLF before a bare break is left alone',
    ]) {
      expect(rewriting(find(name)), name).toBe(false);
    }
    // The rewrite is one more byte with a CRLF separator, for a run of lone
    // breaks the whole run with a `\n`.
    const run = find('a deletion after a run of lone breaks').rows[0];
    expect(run?.raw).toEqual({ lf: 'a\n\n\nb', crlf: 'a\r\r\n\nb' });
    const stored = find(
      'typing just after the rewrite, joined and after a pause',
    );
    expect(stored.rows.map((r) => r.undos)).toEqual([1, 1, 2, 1, 2, 1]);
  });
  it('joins a composition after a pause whatever the selection did', () => {
    const rows =
      CASES.map(record).find((f) =>
        f.name.startsWith('merged carets, then a composition'),
      )?.rows ?? [];
    expect(rows.slice(0, 4).map((r) => r.undos)).toEqual([1, 1, 1, 1]);
    expect(rows[3]?.compose).toBe(true);
    expect(rows[3]?.newGroup).toBe(false);
  });
});
