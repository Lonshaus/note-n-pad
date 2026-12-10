// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
/// <reference types="node" />
import { describe, expect, it } from 'vitest';
import { readFileSync, writeFileSync } from 'node:fs';
import {
  EditorSelection,
  EditorState,
  Transaction,
  type ChangeSet,
  type Text,
  type TransactionSpec,
} from '@codemirror/state';
import {
  history,
  historyField,
  indentLess,
  indentMore,
  insertBlankLine,
  redo,
  undo,
} from '@codemirror/commands';
import { COALESCE_MS, decideNewGroup } from './windowedEdit';
// What CodeMirror's `history()` does with the steps of a case, for the Rust
// tests to compare with the core's journal: the selection each undo and redo
// installs, the selections a step records, and the sections of its change. The
// breaks of `input` are `\n`; the Rust tests write them as `\n`, `\r\n` and `\r`.
interface At {
  line: number;
  col: number;
}
interface Sel {
  anchor: At;
  head: At;
}
type Step =
  | {
      kind: 'edit';
      from: number;
      to: number;
      insert: string;
      userEvent: string;
      t: number;
      // The selection the transaction sets, when it sets one: a caret, or a
      // range, as Replace sets the next match.
      caret?: number;
      select?: [number, number];
      // The core is given the delete and the typed text as two calls.
      split?: boolean;
    }
  | { kind: 'blank-line'; t: number }
  | { kind: 'select'; anchor: number; head: number; t: number }
  | { kind: 'indent' | 'outdent'; t: number }
  | { kind: 'undo' | 'redo'; t: number };
interface Case {
  name: string;
  input: string;
  anchor: number;
  head: number;
  steps: Step[];
  // The bytes of the case as the Rust test writes them, and the separator the
  // editor inserts, when the breaks are not the ones of `input` rewritten.
  bytes?: string;
  sep?: string;
}
interface Change {
  from: number;
  to: number;
  insert: string;
}
interface Row {
  kind: Step['kind'];
  t: number;
  userEvent: string;
  changes: Change[];
  // The sections of the transaction's own change (length, inserted length or
  // -1), and of the change of the step it ended in.
  txSections: number[];
  stepSections: number[] | null;
  split: boolean;
  // What the editor tells the core: a new step, a composition after its first.
  newGroup: boolean;
  compose: boolean;
  // The step took the one before it.
  joined: boolean;
  selBefore: Sel;
  selAfter: Sel;
  lines: string[];
  // The newest step: the selection recorded before it, and the first one after.
  top: { start: Sel; after: Sel | null } | null;
}
interface Fixture {
  name: string;
  input: string;
  bytes?: string;
  sep?: string;
  anchor: At;
  head: At;
  rows: Row[];
}
const FIXTURE = new URL('./__fixtures__/cm-history.json', import.meta.url);

function whereIn(doc: Text, offset: number): At {
  const line = doc.lineAt(offset);
  return { line: line.number - 1, col: offset - line.from };
}
function selIn(doc: Text, anchor: number, head: number): Sel {
  return { anchor: whereIn(doc, anchor), head: whereIn(doc, head) };
}
interface Event {
  changes?: ChangeSet;
  startSelection?: EditorSelection;
  selectionsAfter: EditorSelection[];
}
function doneOf(state: EditorState): Event[] {
  return (state.field(historyField) as { done: Event[] }).done;
}
// The sections of a change, which CodeMirror keeps to itself in its types.
function sectionsOf(change: object): number[] {
  return [...(change as unknown as { sections: number[] }).sections];
}
function kindOf(userEvent: string): string {
  if (userEvent === 'input.paste') {
    return 'paste';
  }
  if (userEvent.startsWith('delete')) {
    return 'delete';
  }
  return userEvent.startsWith('input') ? 'input' : 'other';
}
// The steps before the first of `kind` are the ones whose sections the Rust
// tests rebuild.
const UNDOS = new Set(['undo', 'redo']);

function record(c: Case): Fixture {
  let state = EditorState.create({
    doc: c.input,
    selection: EditorSelection.single(c.anchor, c.head),
    extensions: [history({ newGroupDelay: COALESCE_MS })],
  });
  const first = state.doc;
  const rows: Row[] = [];
  // The editor's grouping decision, as `groupFor` makes it.
  let prev: { time: number; kind: string | null; composing: boolean } = {
    time: 0,
    kind: null,
    composing: false,
  };
  for (const step of c.steps) {
    const before = state;
    const doneBefore = doneOf(before);
    const mainBefore = before.selection.main;
    let tx: Transaction | null = null;
    let userEvent = '';
    if (step.kind === 'edit') {
      userEvent = step.userEvent;
      const spec: TransactionSpec = {
        changes: { from: step.from, to: step.to, insert: step.insert },
        userEvent,
        annotations: Transaction.time.of(step.t),
      };
      if (step.select !== undefined) {
        spec.selection = EditorSelection.single(...step.select);
      } else if (step.caret !== undefined) {
        spec.selection = EditorSelection.single(step.caret);
      }
      tx = before.update(spec);
    } else if (step.kind === 'select') {
      userEvent = 'select';
      tx = before.update({
        selection: EditorSelection.single(step.anchor, step.head),
        userEvent,
        annotations: Transaction.time.of(step.t),
      });
    } else if (step.kind === 'undo' || step.kind === 'redo') {
      const run = step.kind === 'undo' ? undo : redo;
      expect(
        run({
          state: before,
          dispatch: (made) => {
            tx = made;
          },
        }),
      ).toBe(true);
    } else {
      const command =
        step.kind === 'blank-line'
          ? insertBlankLine
          : step.kind === 'indent'
            ? indentMore
            : indentLess;
      let made: Transaction | null = null;
      expect(
        command({
          state: before,
          dispatch: (m) => {
            made = m;
          },
        }),
      ).toBe(true);
      const command_tx = made as Transaction | null;
      if (command_tx === null) {
        throw new Error(`${step.kind} made no transaction`);
      }
      userEvent = step.kind === 'blank-line' ? 'input' : 'input.indent';
      // The command's own change and selection, with the time of the step.
      const spec: TransactionSpec = {
        changes: command_tx.changes,
        userEvent,
        annotations: Transaction.time.of(step.t),
      };
      if (command_tx.selection !== undefined) {
        spec.selection = command_tx.selection;
      }
      tx = before.update(spec);
    }
    const done = tx as Transaction | null;
    if (done === null) {
      throw new Error(`${step.kind} made no transaction`);
    }
    state = done.state;
    const changes: Change[] = [];
    done.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
      changes.push({ from: fromA, to: toA, insert: inserted.toString() });
    });
    const kind = kindOf(userEvent);
    const composing = userEvent.startsWith('input.type.compose');
    const compositionStart = userEvent === 'input.type.compose.start';
    const typed = step.kind === 'edit' || step.kind === 'blank-line';
    const newGroup = typed
      ? decideNewGroup(prev, {
          time: step.t,
          kind,
          composing,
          compositionStart,
        })
      : true;
    if (typed) {
      prev = { time: step.t, kind, composing };
    }
    const doneAfter = doneOf(state);
    const topBefore = doneBefore[doneBefore.length - 1];
    const top = doneAfter[doneAfter.length - 1];
    const changing =
      step.kind !== 'select' && step.kind !== 'undo' && step.kind !== 'redo';
    const joined =
      changing &&
      doneAfter.length === doneBefore.length &&
      topBefore?.changes !== undefined &&
      top !== topBefore;
    const main = state.selection.main;
    const topRow =
      top?.changes !== undefined && top.startSelection !== undefined
        ? {
            start: selIn(
              top.changes.apply(state.doc),
              top.startSelection.main.anchor,
              top.startSelection.main.head,
            ),
            after:
              top.selectionsAfter[0] === undefined
                ? null
                : selIn(
                    state.doc,
                    top.selectionsAfter[0].main.anchor,
                    top.selectionsAfter[0].main.head,
                  ),
          }
        : null;
    rows.push({
      kind: step.kind,
      t: step.t,
      userEvent,
      changes,
      txSections: changing ? sectionsOf(done.changes) : [],
      stepSections:
        changing && top?.changes !== undefined
          ? sectionsOf(top.changes.invertedDesc)
          : null,
      split: step.kind === 'edit' && step.split === true,
      newGroup,
      compose: composing && !compositionStart,
      joined,
      selBefore: selIn(before.doc, mainBefore.anchor, mainBefore.head),
      selAfter: selIn(state.doc, main.anchor, main.head),
      lines: state.doc.toJSON(),
      top: topRow,
    });
  }
  const out: Fixture = {
    name: c.name,
    input: c.input,
    anchor: whereIn(first, c.anchor),
    head: whereIn(first, c.head),
    rows,
  };
  if (c.bytes !== undefined) {
    out.bytes = c.bytes;
  }
  if (c.sep !== undefined) {
    out.sep = c.sep;
  }
  return out;
}
// Every case is followed by an undo, a redo and an undo.
const TAIL: Step[] = [
  { kind: 'undo', t: 9000 },
  { kind: 'redo', t: 9100 },
  { kind: 'undo', t: 9200 },
];
const TEXT = 'hello world\nsecond line\nthird';
const typed = (
  from: number,
  to: number,
  insert: string,
  caret: number,
  t: number,
  extra: Partial<Extract<Step, { kind: 'edit' }>> = {},
): Step => ({
  kind: 'edit',
  from,
  to,
  insert,
  userEvent: 'input.type',
  t,
  caret,
  ...extra,
});
const BASE: Case[] = [
  {
    name: 'type at a caret, then more typing and a pause',
    input: TEXT,
    anchor: 5,
    head: 5,
    steps: [
      typed(5, 5, 'x', 6, 1000),
      typed(6, 6, 'y', 7, 1100),
      typed(7, 7, 'z', 8, 5000),
    ],
  },
  {
    name: 'select and Delete',
    input: TEXT,
    anchor: 3,
    head: 8,
    steps: [
      {
        kind: 'edit',
        from: 3,
        to: 8,
        insert: '',
        userEvent: 'delete.selection',
        t: 1000,
        caret: 3,
      },
    ],
  },
  {
    name: 'select a word and type',
    input: TEXT,
    anchor: 6,
    head: 11,
    steps: [typed(6, 11, 'x', 7, 1000, { split: true })],
  },
  {
    name: 'type, move, type',
    input: TEXT,
    anchor: 5,
    head: 5,
    steps: [
      typed(5, 5, 'a', 6, 1000),
      { kind: 'select', anchor: 0, head: 0, t: 1200 },
      typed(0, 0, 'b', 1, 1300),
    ],
  },
  {
    name: 'Select All then type',
    input: TEXT,
    anchor: 0,
    head: 0,
    steps: [
      { kind: 'select', anchor: 0, head: TEXT.length, t: 1000 },
      typed(0, TEXT.length, 'x', 1, 1500, { split: true }),
    ],
  },
  {
    name: 'a cut at a caret',
    input: TEXT,
    anchor: 14,
    head: 14,
    steps: [
      {
        kind: 'edit',
        from: 12,
        to: 24,
        insert: '',
        userEvent: 'delete.cut',
        t: 1000,
      },
    ],
  },
  {
    name: 'a composition joined after a selection move',
    input: TEXT,
    anchor: 5,
    head: 5,
    steps: [
      {
        kind: 'edit',
        from: 5,
        to: 5,
        insert: 'k',
        userEvent: 'input.type.compose.start',
        t: 1000,
        caret: 6,
      },
      { kind: 'select', anchor: 0, head: 0, t: 1200 },
      {
        kind: 'edit',
        from: 5,
        to: 6,
        insert: 'ka',
        userEvent: 'input.type.compose',
        t: 1300,
        caret: 7,
      },
    ],
  },
  {
    name: 'Replace with a next match',
    input: TEXT,
    anchor: 6,
    head: 11,
    steps: [
      {
        kind: 'edit',
        from: 6,
        to: 11,
        insert: 'ab',
        userEvent: 'input.replace',
        t: 1000,
        select: [9, 15],
      },
    ],
  },
  {
    name: 'a selection ending at a line end, then Insert Blank Line',
    input: TEXT,
    anchor: 6,
    head: 11,
    steps: [{ kind: 'blank-line', t: 1000 }],
  },
  {
    name: 'after an undo, a selection move, then redo',
    input: TEXT,
    anchor: 5,
    head: 5,
    steps: [
      typed(5, 5, 'x', 6, 1000),
      { kind: 'undo', t: 2000 },
      { kind: 'select', anchor: 20, head: 20, t: 2500 },
      { kind: 'redo', t: 3000 },
    ],
  },
  {
    name: 'typing right after a lone CR break',
    input: 'a\nb\nc',
    anchor: 2,
    head: 2,
    steps: [typed(2, 2, '\n', 3, 1000)],
  },
  {
    name: 'Select All then Tab',
    input: 'one\ntwo\nthree',
    anchor: 0,
    head: 0,
    steps: [
      { kind: 'select', anchor: 0, head: 13, t: 1000 },
      { kind: 'indent', t: 1100 },
    ],
  },
  {
    name: 'Shift+Tab on tab-indented lines with both ends mid-line',
    input: '\tone\n\ttwo\n\tthree',
    anchor: 2,
    head: 12,
    steps: [{ kind: 'outdent', t: 1000 }],
  },
  {
    name: 'both ends mid-line, then Tab',
    input: 'one\ntwo\nthree',
    anchor: 1,
    head: 9,
    steps: [{ kind: 'indent', t: 1000 }],
  },
  {
    name: 'both ends mid-line, then Tab and Shift+Tab',
    input: 'one\ntwo\nthree',
    anchor: 1,
    head: 9,
    steps: [
      { kind: 'indent', t: 1000 },
      { kind: 'outdent', t: 6000 },
    ],
  },
  {
    name: 'a lone CR joined to a LF by a delete',
    input: 'a\nx\nb',
    bytes: 'a\rx\nb',
    sep: '\r\n',
    anchor: 2,
    head: 3,
    steps: [
      {
        kind: 'edit',
        from: 2,
        to: 3,
        insert: '',
        userEvent: 'delete.selection',
        t: 1000,
        caret: 2,
      },
    ],
  },
];
const CASES: Case[] = BASE.map((c) => ({
  ...c,
  steps: [...c.steps, ...TAIL],
}));

describe('cm-history fixture', () => {
  it('has a row for every case, with names that are unique', () => {
    expect(new Set(CASES.map((c) => c.name)).size).toBe(CASES.length);
  });
  it('holds what CodeMirror does for every case', () => {
    const rows = CASES.map(record);
    if (process.env['UPDATE_FIXTURE'] === '1') {
      writeFileSync(FIXTURE, `${JSON.stringify(rows, null, 2)}\n`);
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
  it('joins typing, and seals a step at a selection change but not a composition', () => {
    const byName = new Map(CASES.map((c) => [c.name, record(c)]));
    const joined = (name: string): boolean[] =>
      (byName.get(name)?.rows ?? []).map((r) => r.joined);
    expect(
      joined('type at a caret, then more typing and a pause').slice(0, 3),
    ).toEqual([false, true, false]);
    expect(joined('type, move, type').slice(0, 3)).toEqual([
      false,
      false,
      false,
    ]);
    expect(
      joined('a composition joined after a selection move').slice(0, 3),
    ).toEqual([false, false, true]);
  });
});
