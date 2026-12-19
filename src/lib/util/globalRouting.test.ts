// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
/// <reference types="node" />
import { describe, expect, it } from 'vitest';
import { readFileSync, writeFileSync } from 'node:fs';
import {
  EditorSelection,
  EditorState,
  type StateCommand,
  type Transaction,
} from '@codemirror/state';
import { Direction, type Command, type KeyBinding } from '@codemirror/view';
import {
  cursorCharRight,
  cursorDocEnd,
  cursorDocStart,
  cursorGroupLeft,
  cursorGroupRight,
  cursorLineDown,
  cursorPageDown,
  cursorPageUp,
  cursorSyntaxLeft,
  cursorSyntaxRight,
  indentLess,
  indentMore,
  indentSelection,
  insertNewlineAndIndent,
  selectDocEnd,
  selectDocStart,
  selectLine,
  selectLineDown,
  selectLineUp,
  selectSyntaxLeft,
  selectSyntaxRight,
  simplifySelection,
} from '@codemirror/commands';
import { REBINDABLE, buildKeymap } from '../editor/keymap';
import {
  afterBracketAnswer,
  afterShadowStop,
  bracketOf,
  classifyCommand,
  cutRemoveArgs,
  dequeueStep,
  docEdgeOutside,
  docEdgeSelect,
  globalItemAction,
  globalOpPath,
  globalSelectAction,
  globalStartAction,
  groupDecision,
  groupPlan,
  inputOutside,
  isReindentChain,
  joinAfterStep,
  keepsInput,
  needsEndPos,
  NOTE_IDLE,
  noteArm,
  noteEnd,
  noteWrite,
  normalizeBreaks,
  opText,
  reindentAction,
  reindentKey,
  selectionOutside,
  shadowStep,
  trackOf,
  trackReason,
  undoJump,
  undoSelection,
  writeClass,
  type GlobalAction,
  type OwnCommands,
  type RoutedItem,
  type SelWriteTag,
  type SelectSpec,
  type WindowLines,
} from './globalRouting';
import {
  commandChain,
  composingInWindow,
  copiedRange,
  coreKeyBindings,
  keptScrollAfter,
  type KeyLayers,
} from './replayKeys';
import {
  replayReady,
  type LinePos,
  type LineSelection,
  type ReachDecision,
  type WindowHoles,
} from './windowSelection';
interface At {
  line: number;
  col: number;
}
type Op = 'indent' | 'outdent' | 'enter';
// One case of the shared fixture: the Rust tests read the same file, run the
// core commands on `input` (breaks as written) and compare the lines and the
// selection with what CodeMirror produced here.
interface Row {
  name: string;
  op: Op;
  input: string;
  anchor: At;
  head: At;
  lines: string[];
  resultAnchor: At;
  resultHead: At;
}
interface Case {
  name: string;
  op: Op;
  input: string;
  anchor: At;
  head: At;
}
const FIXTURE = new URL('./__fixtures__/cm-indent-enter.json', import.meta.url);
function at(line: number, col: number): At {
  return { line, col };
}
function pos(state: EditorState, p: At): number {
  return state.doc.line(p.line + 1).from + p.col;
}
function where(state: EditorState, offset: number): At {
  const line = state.doc.lineAt(offset);
  return { line: line.number - 1, col: offset - line.from };
}
const COMMANDS = {
  indent: indentMore,
  outdent: indentLess,
  enter: insertNewlineAndIndent,
};
function run(c: Case): Row {
  const state = EditorState.create({ doc: c.input });
  const selected = state.update({
    selection: EditorSelection.single(pos(state, c.anchor), pos(state, c.head)),
  }).state;
  let after = selected;
  COMMANDS[c.op]({
    state: selected,
    dispatch: (tr) => {
      after = tr.state;
    },
  });
  const range = after.selection.main;
  return {
    ...c,
    lines: after.doc.toJSON(),
    resultAnchor: where(after, range.anchor),
    resultHead: where(after, range.head),
  };
}
const long = (n: number): string => ' '.repeat(n);
const CASES: Case[] = [
  {
    name: 'indent: empty lines and a ragged text are all indented',
    op: 'indent',
    input: 'a\n\n  b\n\t\nc',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'indent: a selection ending at column 0 skips that line',
    op: 'indent',
    input: 'one\ntwo\nthree\nfour',
    anchor: at(0, 1),
    head: at(2, 0),
  },
  {
    name: 'indent: a reversed selection ending at column 0',
    op: 'indent',
    input: 'one\ntwo\nthree\nfour',
    anchor: at(2, 0),
    head: at(0, 2),
  },
  {
    name: 'indent: the anchor at the start of a tab-indented line',
    op: 'indent',
    input: '\tx\n\ty\n\tz',
    anchor: at(0, 0),
    head: at(2, 2),
  },
  {
    name: 'indent: a selection ending inside the last line',
    op: 'indent',
    input: 'ab\ncd\nef',
    anchor: at(0, 1),
    head: at(2, 1),
  },
  {
    name: 'indent: CJK, a surrogate pair and a CRLF line',
    op: 'indent',
    input: '日本語\r\n😀x\r\n\r\nend',
    anchor: at(0, 2),
    head: at(3, 2),
  },
  {
    name: 'indent: lone CR and mixed breaks',
    op: 'indent',
    input: 'a\rb\r\nc\nd\re',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'outdent: two tabs become six spaces',
    op: 'outdent',
    input: '\t\tx\ny',
    anchor: at(0, 0),
    head: at(1, 1),
  },
  {
    name: 'outdent: the anchor at the start of a tab-indented line',
    op: 'outdent',
    input: '\tx\n\ty\n\tz',
    anchor: at(0, 0),
    head: at(2, 2),
  },
  {
    name: 'outdent: the anchor inside a replaced indent',
    op: 'outdent',
    input: '     x\n   y\n z\nw',
    anchor: at(0, 3),
    head: at(3, 1),
  },
  {
    name: 'outdent: mixed indentation',
    op: 'outdent',
    input: ' \tx\n\t y\n  \t\tz\n    w\n   v',
    anchor: at(0, 0),
    head: at(4, 4),
  },
  {
    name: 'outdent: lines without indentation do not change',
    op: 'outdent',
    input: 'a\nb\nc',
    anchor: at(0, 0),
    head: at(2, 1),
  },
  {
    name: 'outdent: whitespace-only lines and empty lines',
    op: 'outdent',
    input: '    \n\n  \n \t\nx',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'outdent: U+3000, U+00A0 and U+FEFF indentation',
    op: 'outdent',
    input: '　a\n  b\n﻿c\n  d\nx',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'outdent: U+0085 is not whitespace',
    op: 'outdent',
    input: '\u0085  a\n  b\nc',
    anchor: at(0, 0),
    head: at(2, 1),
  },
  {
    name: 'outdent: a selection ending at column 0 skips that line',
    op: 'outdent',
    input: '  a\n  b\n  c',
    anchor: at(0, 1),
    head: at(2, 0),
  },
  {
    name: 'outdent: CRLF lines',
    op: 'outdent',
    input: '  a\r\n    b\r\n\t\tc\r\nd',
    anchor: at(0, 0),
    head: at(3, 1),
  },
  {
    name: 'outdent: a lone CR before an emptied line keeps its line',
    op: 'outdent',
    input: 'a\r  \nb\r  \n  c',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'outdent: a run of lone CR before an emptied line',
    op: 'outdent',
    input: 'a\r\r\r  \nb',
    anchor: at(0, 0),
    head: at(4, 1),
  },
  {
    name: 'outdent: lone CR lines with indentation',
    op: 'outdent',
    input: '  a\r  b\r c\r\n  d\re',
    anchor: at(1, 1),
    head: at(4, 0),
  },
  {
    name: 'outdent: a reversed selection',
    op: 'outdent',
    input: '    a\n    b\n    c',
    anchor: at(2, 3),
    head: at(0, 2),
  },
  {
    name: 'enter: the start inside the indent of the first line moves',
    op: 'enter',
    input: '  abc\ndef\nghi',
    anchor: at(0, 1),
    head: at(2, 1),
  },
  {
    name: 'enter: byte 0 takes no indentation',
    op: 'enter',
    input: '    abc\ndef\nghi',
    anchor: at(0, 0),
    head: at(1, 2),
  },
  {
    name: 'enter: a first line start after text keeps the text',
    op: 'enter',
    input: '  abc\ndef\nghi',
    anchor: at(0, 4),
    head: at(2, 1),
  },
  {
    name: 'enter: a later line starting inside its indent does not move',
    op: 'enter',
    input: 'x\n  abc\ndef\nghi',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: a later all-whitespace line moves',
    op: 'enter',
    input: 'x\n   \nabc\nghi',
    anchor: at(1, 2),
    head: at(3, 1),
  },
  {
    name: 'enter: the second line from column 1 with a longer indent moves',
    op: 'enter',
    input: 'x\n    y\nz\nw',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: the lower bound, CJK before the line',
    op: 'enter',
    input: '日本語日本語\n  abc\ndef\nghi',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: the upper bound, a short line start and a long indent',
    op: 'enter',
    input: 'ab\n      abc\ndef\nghi',
    anchor: at(1, 2),
    head: at(3, 1),
  },
  {
    name: 'enter: exact count moves, CJK before the line',
    op: 'enter',
    input: '日日日\n      x\ny\nz',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: exact count does not move, CJK and ASCII before the line',
    op: 'enter',
    input: '日日a\n    x\ny\nz',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: exact count does not move, a surrogate pair and a CRLF',
    op: 'enter',
    input: '😀\r\n   x\ny\nz',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: exact count moves, a surrogate pair and a CRLF',
    op: 'enter',
    input: '😀\r\n    x\ny\nz',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: exact count with lone CR breaks before the line',
    op: 'enter',
    input: '日\r日\r     x\ny\nz',
    anchor: at(2, 1),
    head: at(4, 0),
  },
  {
    name: 'enter: the start at column 100 or later does not move',
    op: 'enter',
    input: `${long(150)}abc\ndef\nghi`,
    anchor: at(0, 100),
    head: at(2, 1),
  },
  {
    name: 'enter: the start at column 99 of a blank first line moves',
    op: 'enter',
    input: `${long(150)}abc\ndef\nghi`,
    anchor: at(0, 99),
    head: at(2, 1),
  },
  {
    name: 'enter: tabs count to the next multiple of 4',
    op: 'enter',
    input: 'a\n \t\t foo\nbar\nbaz',
    anchor: at(1, 5),
    head: at(3, 1),
  },
  {
    name: 'enter: U+3000 and U+00A0 are whitespace',
    op: 'enter',
    input: 'x\n　 　y\nz\nw',
    anchor: at(1, 1),
    head: at(3, 0),
  },
  {
    name: 'enter: a start after non-whitespace text',
    op: 'enter',
    input: 'ab  cd\n  ef\ngh',
    anchor: at(0, 3),
    head: at(2, 1),
  },
  {
    name: 'enter: a reversed selection',
    op: 'enter',
    input: '  abc\ndef\nghi',
    anchor: at(2, 1),
    head: at(0, 1),
  },
  {
    name: 'enter: a lone CR before the line start',
    op: 'enter',
    input: 'a\r  b\nc\nd',
    anchor: at(1, 1),
    head: at(3, 0),
  },
  {
    name: 'enter: a run of lone CR before the line start',
    op: 'enter',
    input: 'a\r\r\r   b\nc\nd',
    anchor: at(3, 1),
    head: at(5, 0),
  },
  {
    name: 'enter: CRLF lines',
    op: 'enter',
    input: 'x\r\n  y\r\nz\r\nw',
    anchor: at(1, 1),
    head: at(3, 1),
  },
  {
    name: 'enter: an empty line start in the middle of the file',
    op: 'enter',
    input: 'ab\n\ncd\nef',
    anchor: at(1, 0),
    head: at(3, 1),
  },
];
describe('cm-indent-enter fixture', () => {
  it('has a row for every case, with names that are unique', () => {
    expect(new Set(CASES.map((c) => c.name)).size).toBe(CASES.length);
  });
  it('holds what CodeMirror does for every case', () => {
    const rows = CASES.map(run);
    if (process.env['UPDATE_FIXTURE'] === '1') {
      writeFileSync(FIXTURE, `${JSON.stringify(rows, null, 2)}\n`);
    }
    // Parsed values are compared, never the formatting.
    const stored: unknown = JSON.parse(readFileSync(FIXTURE, 'utf8'));
    expect(stored).toEqual(rows);
  });
  it('changes something in the indent and enter cases', () => {
    for (const row of CASES.map(run)) {
      const same = row.lines.join('\n') === row.input.replace(/\r\n?/g, '\n');
      if (row.op !== 'outdent' || !row.name.includes('do not change')) {
        expect(same, row.name).toBe(false);
      }
    }
  });
});
// One case of the Re-indent fixture: what `indentSelection` does with no
// language. `dispatched` is whether it made a change at all.
interface ReindentRow {
  name: string;
  input: string;
  anchor: At;
  head: At;
  dispatched: boolean;
  lines: string[];
  resultAnchor: At;
  resultHead: At;
}
type ReindentCase = Pick<ReindentRow, 'name' | 'input' | 'anchor' | 'head'>;
const REINDENT_FIXTURE = new URL(
  './__fixtures__/cm-reindent.json',
  import.meta.url,
);
function runReindent(c: ReindentCase): ReindentRow {
  const state = EditorState.create({ doc: c.input });
  const selected = state.update({
    selection: EditorSelection.single(pos(state, c.anchor), pos(state, c.head)),
  }).state;
  let after = selected;
  let dispatched = false;
  indentSelection({
    state: selected,
    dispatch: (tr) => {
      dispatched = true;
      after = tr.state;
    },
  });
  const range = after.selection.main;
  return {
    ...c,
    dispatched,
    lines: after.doc.toJSON(),
    resultAnchor: where(after, range.anchor),
    resultHead: where(after, range.head),
  };
}
const REINDENT_CASES: ReindentCase[] = [
  {
    name: 'spaces: a caret before the run',
    input: '  abc\ndef',
    anchor: at(0, 0),
    head: at(0, 0),
  },
  {
    name: 'spaces: a caret inside the run',
    input: '    abc\ndef',
    anchor: at(0, 2),
    head: at(0, 2),
  },
  {
    name: 'spaces: a caret at the end of the run',
    input: '  abc\ndef',
    anchor: at(0, 2),
    head: at(0, 2),
  },
  {
    name: 'spaces: a caret after the run',
    input: '  abc\ndef',
    anchor: at(0, 4),
    head: at(0, 4),
  },
  {
    name: 'tabs: a caret inside the run',
    input: '\t\tx\ny',
    anchor: at(0, 1),
    head: at(0, 1),
  },
  {
    name: 'U+00A0: a caret after the run',
    input: '\u00a0\u00a0x\ny',
    anchor: at(0, 3),
    head: at(0, 3),
  },
  {
    name: 'U+3000: a caret at the end of the run',
    input: '\u3000x\ny',
    anchor: at(0, 1),
    head: at(0, 1),
  },
  {
    name: 'U+FEFF: a caret inside the run',
    input: '\ufeff \ufeffx\ny',
    anchor: at(0, 1),
    head: at(0, 1),
  },
  {
    name: 'U+2028 inside the run',
    input: ' \u2028 x\ny',
    anchor: at(0, 3),
    head: at(0, 3),
  },
  {
    name: 'a mixed run of tab, space and U+00A0',
    input: ' \t\u00a0x y\nz',
    anchor: at(0, 5),
    head: at(0, 5),
  },
  {
    name: 'a run that is the whole line',
    input: '   \nabc',
    anchor: at(0, 2),
    head: at(0, 2),
  },
  {
    name: 'an empty run',
    input: 'abc\n  def',
    anchor: at(0, 1),
    head: at(0, 1),
  },
  {
    name: 'U+0085 is no whitespace',
    input: '\u0085  x\ny',
    anchor: at(0, 2),
    head: at(0, 2),
  },
  {
    name: 'an empty document',
    input: '',
    anchor: at(0, 0),
    head: at(0, 0),
  },
  {
    name: 'a range inside the run',
    input: '      abc\ndef',
    anchor: at(0, 1),
    head: at(0, 4),
  },
  {
    name: 'a range from inside the run to after it',
    input: '    abc\ndef',
    anchor: at(0, 2),
    head: at(0, 6),
  },
  {
    name: 'a reversed range from after the run into it',
    input: '    abc\ndef',
    anchor: at(0, 6),
    head: at(0, 2),
  },
  {
    name: 'a range across lines from the run',
    input: '  a\n  b\n  c',
    anchor: at(0, 1),
    head: at(2, 2),
  },
  {
    name: 'a range across lines ending at column 0',
    input: '  a\n  b\nc',
    anchor: at(0, 1),
    head: at(2, 0),
  },
  {
    name: 'a range ending at column 0 of line 2',
    input: '  a\nb',
    anchor: at(0, 0),
    head: at(1, 0),
  },
  {
    name: 'a reversed range across lines',
    input: '  a\n  b\n  c',
    anchor: at(2, 1),
    head: at(0, 0),
  },
  {
    name: 'a caret on line 2 with whitespace',
    input: '  a\n  b',
    anchor: at(1, 1),
    head: at(1, 1),
  },
  {
    name: 'a range of the lines after line 1',
    input: '  a\n  b\n  c',
    anchor: at(1, 0),
    head: at(2, 2),
  },
];
describe('cm-reindent fixture', () => {
  it('has a row for every case, with names that are unique', () => {
    expect(new Set(REINDENT_CASES.map((c) => c.name)).size).toBe(
      REINDENT_CASES.length,
    );
  });
  it('holds what CodeMirror does for every case', () => {
    const rows = REINDENT_CASES.map(runReindent);
    if (process.env['UPDATE_FIXTURE'] === '1') {
      writeFileSync(REINDENT_FIXTURE, `${JSON.stringify(rows, null, 2)}\n`);
    }
    // Parsed values are compared, never the formatting.
    const stored: unknown = JSON.parse(readFileSync(REINDENT_FIXTURE, 'utf8'));
    expect(stored).toEqual(rows);
  });
  it('changes only the first line, and only when the selection covers it and its run is not empty', () => {
    for (const row of REINDENT_CASES.map(runReindent)) {
      const before = row.input.split('\n');
      for (let i = 1; i < before.length; i += 1) {
        expect(row.lines[i], `${row.name} line ${i}`).toBe(before[i]);
      }
      const run = /^\s*/.exec(before[0] ?? '')?.[0] ?? '';
      const covers = Math.min(row.anchor.line, row.head.line) === 0;
      expect(row.dispatched, row.name).toBe(covers && run !== '');
      expect(row.lines[0], row.name).toBe(
        covers ? (before[0] ?? '').slice(run.length) : before[0],
      );
    }
  });
  it('moves a column of the first line left by the run, to 0 at the least', () => {
    for (const row of REINDENT_CASES.map(runReindent)) {
      if (!row.dispatched) {
        expect(row.resultAnchor, row.name).toEqual(row.anchor);
        expect(row.resultHead, row.name).toEqual(row.head);
        continue;
      }
      const run = (/^\s*/.exec(row.input)?.[0] ?? '').length;
      for (const [from, to] of [
        [row.anchor, row.resultAnchor],
        [row.head, row.resultHead],
      ] as const) {
        const col = from.line === 0 ? Math.max(0, from.col - run) : from.col;
        expect(to, row.name).toEqual({ line: from.line, col });
      }
    }
  });
});
// --- Routing -----------------------------------------------------------------
const sel = (
  anchorLine: number,
  anchorCol: number,
  headLine: number,
  headCol: number,
): LineSelection => ({
  anchor: { line: anchorLine, col: anchorCol },
  head: { line: headLine, col: headCol },
});
const caret = (line: number, col: number): LineSelection =>
  sel(line, col, line, col);
const LARGE = sel(0, 0, 5000, 0);
const SMALL = sel(100, 0, 110, 0);
const TOTAL = 9000;
const WIN = { startLine: 0, lineCount: 100 };
const win = { startLine: 1000, lineCount: 2000 };

describe('inputOutside', () => {
  it('is true for a selection one window holds that lies outside the loaded one', () => {
    expect(selectionOutside(SMALL, win)).toBe(true);
    expect(inputOutside(SMALL, win)).toBe(true);
  });
  it('is false for a selection one window holds that lies inside the loaded one', () => {
    const inside = sel(1500, 0, 1510, 0);
    expect(inputOutside(inside, win)).toBe(false);
    expect(inputOutside(caret(1500, 3), win)).toBe(false);
  });
  it('is true for a selection no window holds, wherever the window is', () => {
    expect(globalOpPath(LARGE)).toBe(true);
    for (const startLine of [0, 1000, 3000, 4500, 10000]) {
      expect(inputOutside(LARGE, { startLine, lineCount: 2000 })).toBe(true);
    }
  });
  it('is false for a selection no window holds only through selectionOutside', () => {
    expect(selectionOutside(LARGE, win)).toBe(false);
  });
});

describe('keepsInput', () => {
  const base = {
    swapping: true,
    replaySwap: true,
    locked: false,
    holds: 0,
    gateReadOnly: false,
    ownGlobalOp: false,
  };
  it('keeps the editor open to a composition during the swap back to the caret', () => {
    expect(keepsInput(base)).toBe(true);
  });
  it('keeps it while this editor own global operation holds the gate', () => {
    expect(keepsInput({ ...base, gateReadOnly: true, ownGlobalOp: true })).toBe(
      true,
    );
  });
  it('does not when the gate is read-only for work of another kind', () => {
    expect(
      keepsInput({ ...base, gateReadOnly: true, ownGlobalOp: false }),
    ).toBe(false);
  });
  it('does not outside a replay swap, when locked or while a hold runs', () => {
    expect(keepsInput({ ...base, swapping: false })).toBe(false);
    expect(keepsInput({ ...base, replaySwap: false })).toBe(false);
    expect(keepsInput({ ...base, locked: true })).toBe(false);
    expect(keepsInput({ ...base, holds: 1 })).toBe(false);
  });
});

describe('globalStartAction', () => {
  const idle = {
    gone: false,
    locked: false,
    swapping: false,
    capturing: false,
    composing: false,
    holds: 0,
  };
  it('waits for a composition no capture covers', () => {
    expect(globalStartAction({ ...idle, composing: true })).toBe('wait');
  });
  it('runs with a captured composition open, or none', () => {
    expect(
      globalStartAction({ ...idle, composing: true, capturing: true }),
    ).toBe('run');
    expect(globalStartAction(idle)).toBe('run');
  });
  it('waits for a swap or a hold and drops for a locked editor', () => {
    expect(globalStartAction({ ...idle, swapping: true })).toBe('wait');
    expect(globalStartAction({ ...idle, holds: 1 })).toBe('wait');
    expect(globalStartAction({ ...idle, locked: true })).toBe('drop');
  });
});

describe('normalizeBreaks', () => {
  const text = 'a\r\nb\rc\n';
  it('writes the breaks of a CRLF file', () => {
    expect(normalizeBreaks(text, '\r\n')).toBe('a\r\nb\r\nc\r\n');
  });
  it('writes the breaks of an LF file', () => {
    expect(normalizeBreaks(text, '\n')).toBe('a\nb\nc\n');
  });
});

describe('opText', () => {
  const text = 'a\r\nb\rc\n';
  it('writes a replace with the breaks of a CRLF file', () => {
    expect(opText('replace', text, '\r\n')).toBe('a\r\nb\r\nc\r\n');
  });
  it('writes a replace with the breaks of an LF file', () => {
    expect(opText('replace', text, '\n')).toBe('a\nb\nc\n');
  });
  it('writes a split line as the file separator', () => {
    expect(opText('split', 'ignored', '\r\n')).toBe('\r\n');
    expect(opText('split', 'ignored', '\n')).toBe('\n');
  });
  it('writes nothing for a delete', () => {
    expect(opText('delete', 'typed', '\n')).toBe('');
  });
});

describe('trackOf', () => {
  it('hands over both ends of a selection too large for a window only', () => {
    expect(trackOf(LARGE)).toEqual([LARGE.anchor, LARGE.head]);
    expect(trackOf(SMALL)).toBeUndefined();
  });
});

describe('trackOf with holes', () => {
  const holes = (
    hiddenAt: (pos: LinePos) => boolean,
    readFor: LineSelection | null,
  ): WindowHoles => ({
    hidden: hiddenAt,
    hiddenText: () => false,
    readFor,
  });
  const hiddenHead = (pos: LinePos) => pos.line === 110;
  const caret = sel(110, 7, 110, 7);
  it('tracks a hidden caret for its hidden end', () => {
    expect(trackReason(caret, holes(hiddenHead, null))).toBe('hidden');
    expect(trackOf(caret, holes(hiddenHead, null))).toEqual([
      caret.anchor,
      caret.head,
    ]);
  });

  it('tracks a hidden end the window was read for as a core operation', () => {
    expect(trackReason(SMALL, holes(hiddenHead, SMALL))).toBe('core-op');
  });

  it('tracks a hidden end of a selection no read was made for as hidden', () => {
    expect(trackReason(SMALL, holes(hiddenHead, null))).toBe('hidden');
  });

  it('tracks a selection too large for a window as a core operation', () => {
    expect(
      trackReason(
        LARGE,
        holes(() => false, null),
      ),
    ).toBe('core-op');
  });

  it('does not track a selection with no hidden end, nor without holes', () => {
    expect(
      trackReason(
        SMALL,
        holes(() => false, SMALL),
      ),
    ).toBeNull();
    expect(
      trackOf(
        SMALL,
        holes(() => false, SMALL),
      ),
    ).toBeUndefined();
    expect(trackReason(SMALL)).toBeNull();
  });
});

describe('undoJump', () => {
  const tracked: [LinePos, LinePos] = [
    { line: 50, col: 1 },
    { line: 60, col: 2 },
  ];
  it('reveals the tracked selection of a core operation', () => {
    expect(undoJump(tracked, 'core-op')).toEqual({
      sel: { anchor: tracked[0], head: tracked[1] },
      mode: 'reveal',
    });
  });

  it('jumps to the change when the selection was tracked for a hidden end', () => {
    expect(undoJump(tracked, 'hidden')).toEqual({ sel: null, mode: 'goto' });
  });

  it('jumps to the change for a selection that was not tracked', () => {
    expect(undoJump(undefined, null)).toEqual({ sel: null, mode: 'goto' });
  });
});

describe('groupDecision', () => {
  const prev = { time: 1000, kind: 'input', composing: false };
  const current = {
    time: 1100,
    kind: 'input',
    composing: false,
    compositionStart: false,
  };
  it('joins the group of the global delete before it', () => {
    expect(
      groupDecision({
        joinNextApply: true,
        forceNewGroup: false,
        prev,
        current,
      }),
    ).toBe(false);
  });
  it('joins even where the kind changed', () => {
    expect(
      groupDecision({
        joinNextApply: true,
        forceNewGroup: false,
        prev,
        current: { ...current, kind: 'delete' },
      }),
    ).toBe(false);
  });
  it('follows the usual rules without the flag', () => {
    expect(
      groupDecision({
        joinNextApply: false,
        forceNewGroup: false,
        prev,
        current: { ...current, kind: 'delete' },
      }),
    ).toBe(true);
    expect(
      groupDecision({
        joinNextApply: false,
        forceNewGroup: false,
        prev,
        current,
      }),
    ).toBe(false);
    expect(
      groupDecision({
        joinNextApply: false,
        forceNewGroup: true,
        prev,
        current,
      }),
    ).toBe(true);
  });
  it('clears the flag when anything but the edit comes first', () => {
    for (const step of [
      'select',
      'undo',
      'global',
      'keySelect',
      'drop',
      'done',
    ] as const) {
      expect(joinAfterStep(true, step), step).toBe(false);
    }
    for (const step of ['run', 'wait', 'swap', 'map'] as const) {
      expect(joinAfterStep(true, step), step).toBe(true);
    }
    expect(joinAfterStep(false, 'run')).toBe(false);
  });
});

describe('undoSelection', () => {
  const tracked: [LinePos, LinePos] = [
    { line: 3, col: 1 },
    { line: 9000, col: 4 },
  ];
  const want = { anchor: tracked[0], head: tracked[1] };
  it('gives the tracked selection to the mirror branch', () => {
    expect(undoSelection({ tracked, branch: 'mirror' })).toEqual({
      sel: want,
      mode: 'none',
    });
  });
  it('gives it to the reload-only branch, which reads the window again', () => {
    expect(undoSelection({ tracked, branch: 'reload_only' })).toEqual({
      sel: want,
      mode: 'reload',
    });
  });
  it('reveals the tracked head after a jump, not a caret at the change', () => {
    expect(undoSelection({ tracked, branch: 'goto' })).toEqual({
      sel: want,
      mode: 'reveal',
    });
  });
  it('jumps to the change when nothing was tracked', () => {
    expect(undoSelection({ tracked: undefined, branch: 'goto' })).toEqual({
      sel: null,
      mode: 'goto',
    });
    expect(
      undoSelection({ tracked: undefined, branch: 'mirror' }).sel,
    ).toBeNull();
  });
});
// --- The command table -------------------------------------------------------
const own: OwnCommands = {
  closeBox: () => false,
  selectVisible: () => true,
  undo: () => true,
  redo: () => true,
};
// The editor-scope defaults of the shortcut registry: id, macOS, Windows.
const DEFAULTS: [string, string, string][] = [
  ['editor.move-line-up', 'Alt+ArrowUp', 'Alt+ArrowUp'],
  ['editor.move-line-down', 'Alt+ArrowDown', 'Alt+ArrowDown'],
  ['editor.copy-line-up', 'Alt+Shift+ArrowUp', 'Alt+Shift+ArrowUp'],
  ['editor.copy-line-down', 'Alt+Shift+ArrowDown', 'Alt+Shift+ArrowDown'],
  ['editor.add-cursor-above', 'Alt+Cmd+ArrowUp', 'Ctrl+Alt+ArrowUp'],
  ['editor.add-cursor-below', 'Alt+Cmd+ArrowDown', 'Ctrl+Alt+ArrowDown'],
  ['editor.insert-line-below', 'Cmd+Enter', 'Ctrl+Enter'],
  ['editor.select-line', 'Ctrl+L', 'Alt+L'],
  ['editor.expand-selection', 'Cmd+I', 'Ctrl+I'],
  ['editor.outdent', 'Cmd+[', 'Ctrl+['],
  ['editor.indent', 'Cmd+]', 'Ctrl+]'],
  ['editor.reindent', 'Alt+Cmd+\\', 'Ctrl+Alt+\\'],
  ['editor.delete-line', 'Shift+Cmd+K', 'Ctrl+Shift+K'],
  ['editor.go-to-bracket', 'Shift+Cmd+\\', 'Ctrl+Shift+\\'],
  ['editor.toggle-line-comment', 'Cmd+/', 'Ctrl+/'],
  ['editor.toggle-block-comment', 'Ctrl+Shift+A', 'Alt+Shift+A'],
  ['editor.toggle-tab-focus', 'Ctrl+Shift+M', 'Ctrl+M'],
];
const OSES = ['macos', 'windows', 'linux'] as const;
function layersFor(os: string): KeyLayers {
  const mac = os === 'macos';
  const { offscreen, normal } = buildKeymap('windowed', os, (id) => {
    const row = DEFAULTS.find(([rowId]) => rowId === id);
    return row === undefined ? null : mac ? row[1] : row[2];
  });
  return [offscreen, coreKeyBindings(own), normal];
}
interface Ev {
  key: string;
  keyCode: number;
  ctrlKey: boolean;
  altKey: boolean;
  metaKey: boolean;
  shiftKey: boolean;
}
function ev(key: string, keyCode: number, mods: Partial<Ev> = {}): Ev {
  return {
    key,
    keyCode,
    ctrlKey: false,
    altKey: false,
    metaKey: false,
    shiftKey: false,
    ...mods,
  };
}
const KEYS = {
  Backspace: 8,
  Tab: 9,
  Enter: 13,
  Escape: 27,
  End: 35,
  Home: 36,
  ArrowLeft: 37,
  ArrowUp: 38,
  ArrowRight: 39,
  ArrowDown: 40,
  Delete: 46,
} as const;
function keyEv(name: keyof typeof KEYS, mods: Partial<Ev> = {}): Ev {
  return ev(name, KEYS[name], mods);
}
function actionOf(
  os: string,
  e: Ev,
  over: { panelOpen?: boolean; sel?: LineSelection; item?: RoutedItem } = {},
): GlobalAction {
  return globalItemAction({
    item: over.item ?? { kind: 'key' },
    sel: over.sel ?? LARGE,
    commands: commandChain(layersFor(os), e, os),
    panelOpen: over.panelOpen ?? false,
    own,
    totalLines: TOTAL,
    win: WIN,
  });
}
const op = (o: string): GlobalAction => ({ type: 'op', op: o }) as GlobalAction;
const select = (select: SelectSpec): GlobalAction => ({
  type: 'select',
  select,
});
// The four syntax moves of each platform and the class each one has.
const SYNTAX_ROWS: [string, Ev, SelectSpec][] = [
  [
    'macos',
    keyEv('ArrowLeft', { ctrlKey: true }),
    { type: 'docEdge', end: false },
  ],
  [
    'macos',
    keyEv('ArrowRight', { ctrlKey: true }),
    { type: 'docEdge', end: false },
  ],
  [
    'macos',
    keyEv('ArrowLeft', { ctrlKey: true, shiftKey: true }),
    { type: 'extendSyntax', forward: false },
  ],
  [
    'macos',
    keyEv('ArrowRight', { ctrlKey: true, shiftKey: true }),
    { type: 'extendSyntax', forward: true },
  ],
  [
    'windows',
    keyEv('ArrowLeft', { altKey: true }),
    { type: 'docEdge', end: false },
  ],
  [
    'windows',
    keyEv('ArrowRight', { altKey: true }),
    { type: 'docEdge', end: false },
  ],
  [
    'windows',
    keyEv('ArrowLeft', { altKey: true, shiftKey: true }),
    { type: 'extendSyntax', forward: false },
  ],
  [
    'windows',
    keyEv('ArrowRight', { altKey: true, shiftKey: true }),
    { type: 'extendSyntax', forward: true },
  ],
];

describe('the command table', () => {
  it('has a row for every command of the windowed keymap on every platform', () => {
    for (const os of OSES) {
      const layers = layersFor(os);
      for (const layer of layers) {
        for (const binding of layer as readonly KeyBinding[]) {
          for (const command of [binding.run, binding.shift]) {
            if (command === undefined) {
              continue;
            }
            expect(
              classifyCommand(command as Command, own),
              `${os} ${binding.key ?? binding.mac ?? binding.linux ?? binding.win}`,
            ).not.toBeUndefined();
          }
        }
      }
    }
  });

  it('classifies Mod-a of the core layer as normal once Select All is gone', () => {
    for (const os of OSES) {
      const e =
        os === 'macos'
          ? ev('a', 65, { metaKey: true })
          : ev('a', 65, { ctrlKey: true });
      const chain = commandChain(layersFor(os), e, os);
      expect(chain, os).toEqual([own.selectVisible]);
      expect(classifyCommand(chain[0] as Command, own), os).toEqual({
        type: 'normal',
      });
    }
  });

  it('has a row for every command a user can bind in the windowed editor', () => {
    for (const command of REBINDABLE) {
      if (command.profiles.includes('windowed')) {
        expect(
          classifyCommand(command.run, own),
          command.id,
        ).not.toBeUndefined();
      }
    }
  });

  it('classes the syntax moves as the start of the file', () => {
    for (const [os, e, spec] of SYNTAX_ROWS) {
      const classes = commandChain(layersFor(os), e, os).map((c) =>
        classifyCommand(c, own),
      );
      expect(classes, `${os} ${e.key}`).toContainEqual({
        type: 'select',
        select: spec,
      });
      expect(
        actionOf(os, e, { sel: LARGE }),
        `${os} ${e.key} ${e.shiftKey}`,
      ).toEqual(select(spec));
    }
  });
});

describe('globalItemAction', () => {
  it('answers normal for every item when one window holds the selection', () => {
    const items: RoutedItem[] = [
      { kind: 'text', userEvent: 'input.type' },
      { kind: 'text', userEvent: 'input.paste' },
      { kind: 'key' },
    ];
    for (const item of items) {
      expect(actionOf('macos', keyEv('Delete'), { sel: SMALL, item })).toEqual({
        type: 'normal',
      });
    }
  });

  it('deletes first for typed text and for the text a composition committed', () => {
    const item: RoutedItem = { kind: 'text', userEvent: 'input.type' };
    expect(actionOf('macos', keyEv('Enter'), { item })).toEqual({
      type: 'deleteFirst',
    });
  });

  it('replaces the selection with pasted text', () => {
    const item: RoutedItem = { kind: 'text', userEvent: 'input.paste' };
    expect(actionOf('macos', keyEv('Enter'), { item })).toEqual(op('replace'));
  });

  it('runs a handled selection key on the window as it is', () => {
    const item: RoutedItem = { kind: 'key', handled: true };
    expect(
      actionOf('macos', keyEv('ArrowRight', { shiftKey: true }), { item }),
    ).toEqual({ type: 'normal' });
  });

  it('leaves the other kinds of item to the drain', () => {
    for (const kind of ['select', 'undo', 'redo', 'slot'] as const) {
      expect(
        actionOf('macos', keyEv('Delete'), { item: { kind } }),
        kind,
      ).toEqual({ type: 'normal' });
    }
  });

  it('deletes the selection for every delete key', () => {
    const mac: Ev[] = [
      keyEv('Backspace'),
      keyEv('Backspace', { shiftKey: true }),
      keyEv('Delete'),
      keyEv('Backspace', { altKey: true }),
      keyEv('Delete', { altKey: true }),
      keyEv('Backspace', { metaKey: true }),
      keyEv('Delete', { metaKey: true }),
      ev('d', 68, { ctrlKey: true }),
      ev('h', 72, { ctrlKey: true }),
      ev('k', 75, { ctrlKey: true }),
      ev('h', 72, { ctrlKey: true, altKey: true }),
    ];
    for (const e of mac) {
      expect(actionOf('macos', e), JSON.stringify(e)).toEqual(op('delete'));
    }
    for (const os of ['windows', 'linux']) {
      const others: Ev[] = [
        keyEv('Backspace'),
        keyEv('Delete'),
        keyEv('Backspace', { ctrlKey: true }),
        keyEv('Delete', { ctrlKey: true }),
      ];
      for (const e of others) {
        expect(actionOf(os, e), `${os} ${JSON.stringify(e)}`).toEqual(
          op('delete'),
        );
      }
    }
  });

  it('turns Enter and Shift+Enter into the global Enter', () => {
    for (const os of OSES) {
      expect(actionOf(os, keyEv('Enter'))).toEqual(op('enter'));
      expect(actionOf(os, keyEv('Enter', { shiftKey: true }))).toEqual(
        op('enter'),
      );
    }
  });

  it('splits the line with the Emacs key on macOS', () => {
    expect(actionOf('macos', ev('o', 79, { ctrlKey: true }))).toEqual(
      op('split'),
    );
  });

  it('indents and outdents with Tab, the bracket keys and their Shift forms', () => {
    for (const os of OSES) {
      const mod = os === 'macos' ? { metaKey: true } : { ctrlKey: true };
      expect(actionOf(os, keyEv('Tab'))).toEqual(op('indent'));
      expect(actionOf(os, ev(']', 221, mod))).toEqual(op('indent'));
      expect(actionOf(os, keyEv('Tab', { shiftKey: true }))).toEqual(
        op('outdent'),
      );
      expect(actionOf(os, ev('[', 219, mod))).toEqual(op('outdent'));
    }
  });

  it('turns the undo and redo keys into undo and redo items', () => {
    expect(actionOf('macos', ev('z', 90, { metaKey: true }))).toEqual({
      type: 'undo',
    });
    expect(
      actionOf('macos', ev('z', 90, { metaKey: true, shiftKey: true })),
    ).toEqual({ type: 'redo' });
    expect(actionOf('windows', ev('z', 90, { ctrlKey: true }))).toEqual({
      type: 'undo',
    });
  });

  it('drops the edits that are no goal of the global path', () => {
    expect(actionOf('macos', keyEv('ArrowUp', { altKey: true }))).toEqual({
      type: 'drop',
    });
    expect(actionOf('macos', keyEv('Enter', { metaKey: true }))).toEqual({
      type: 'drop',
    });
    expect(
      actionOf('windows', ev('k', 75, { ctrlKey: true, shiftKey: true })),
    ).toEqual({ type: 'drop' });
    expect(actionOf('windows', ev('i', 73, { ctrlKey: true }))).toEqual({
      type: 'drop',
    });
  });

  it('drops a key that no command of the table answers', () => {
    expect(
      actionOf('macos', ev('q', 81, { altKey: true, metaKey: true })),
    ).toEqual({ type: 'drop' });
  });

  it('leaves the tab-focus toggle, Select All and the visible Select All as they are', () => {
    expect(actionOf('windows', ev('m', 77, { ctrlKey: true }))).toEqual({
      type: 'normal',
    });
    for (const os of OSES) {
      const mod = os === 'macos' ? { metaKey: true } : { ctrlKey: true };
      expect(actionOf(os, ev('a', 65, mod))).toEqual({ type: 'normal' });
    }
  });

  describe('Escape', () => {
    it('collapses the selection to its head when no panel is open', () => {
      expect(actionOf('macos', keyEv('Escape'))).toEqual(
        select({ type: 'simplify' }),
      );
    });
    it('closes the panel when one is open', () => {
      expect(actionOf('macos', keyEv('Escape'), { panelOpen: true })).toEqual({
        type: 'normal',
      });
    });
  });

  it('moves the selection with the arrows, Home, End and the page keys', () => {
    expect(actionOf('macos', keyEv('ArrowRight'))).toEqual(
      select({ type: 'collapse', forward: true }),
    );
    expect(actionOf('macos', keyEv('ArrowLeft'))).toEqual(
      select({ type: 'collapse', forward: false }),
    );
    expect(actionOf('macos', keyEv('ArrowDown'))).toEqual(
      select({ type: 'collapse', forward: true }),
    );
    expect(actionOf('macos', keyEv('End'))).toEqual(
      select({ type: 'lineBoundary' }),
    );
    expect(actionOf('macos', keyEv('ArrowRight', { shiftKey: true }))).toEqual(
      select({ type: 'extend', forward: true }),
    );
    expect(actionOf('macos', keyEv('ArrowUp', { shiftKey: true }))).toEqual(
      select({ type: 'extend', forward: false }),
    );
    expect(actionOf('macos', keyEv('ArrowUp', { metaKey: true }))).toEqual(
      select({ type: 'docEdge', end: false }),
    );
    expect(
      actionOf('macos', keyEv('ArrowDown', { metaKey: true, shiftKey: true })),
    ).toEqual(select({ type: 'extendDoc', end: true }));
    expect(actionOf('windows', keyEv('Home', { ctrlKey: true }))).toEqual(
      select({ type: 'docEdge', end: false }),
    );
    expect(
      actionOf('windows', keyEv('End', { ctrlKey: true, shiftKey: true })),
    ).toEqual(select({ type: 'extendDoc', end: true }));
    expect(actionOf('windows', ev('l', 76, { altKey: true }))).toEqual(
      select({ type: 'line' }),
    );
  });
});

describe('Re-indent', () => {
  const REINDENT: Record<(typeof OSES)[number], Ev> = {
    macos: ev('\\', 220, { altKey: true, metaKey: true }),
    windows: ev('\\', 220, { altKey: true, ctrlKey: true }),
    linux: ev('\\', 220, { altKey: true, ctrlKey: true }),
  };
  const chainOf = (os: (typeof OSES)[number]) =>
    commandChain(layersFor(os), REINDENT[os], os);
  const OP = op('reindentFirst');
  // A window of 2000 lines from `startLine`; `core` is what its first line's
  // whitespace needs.
  const windowAt = (startLine: number, core: boolean): WindowLines => ({
    startLine,
    lineCount: 2000,
    reindentCore: () => core,
  });
  const routed = (
    os: (typeof OSES)[number],
    sel: LineSelection,
    win: WindowLines,
  ) =>
    globalItemAction({
      item: { kind: 'key' },
      sel,
      commands: chainOf(os),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win,
    });
  const keyOf = (
    os: (typeof OSES)[number],
    sel: LineSelection,
    win: WindowLines,
  ) =>
    reindentKey({
      commands: chainOf(os),
      panelOpen: false,
      own,
      sel,
      win,
    });
  it('is the Re-indent class on every platform', () => {
    for (const os of OSES) {
      expect(chainOf(os), os).toHaveLength(1);
      expect(classifyCommand(chainOf(os)[0] as Command, own), os).toEqual({
        type: 'reindentFirst',
      });
      expect(isReindentChain(chainOf(os), false, own), os).toBe(true);
    }
    expect(
      isReindentChain(
        commandChain(layersFor('macos'), keyEv('Tab'), 'macos'),
        false,
        own,
      ),
    ).toBe(false);
  });
  it('runs the operation for a core-op selection starting on line 0', () => {
    for (const os of OSES) {
      expect(routed(os, LARGE, windowAt(0, false)), os).toEqual(OP);
      expect(routed(os, sel(5000, 0, 0, 3), windowAt(1000, false)), os).toEqual(
        OP,
      );
    }
  });
  it('drops it for a core-op selection starting on a later line', () => {
    for (const os of OSES) {
      expect(routed(os, sel(1, 0, 5000, 0), windowAt(0, true)), os).toEqual({
        type: 'drop',
      });
    }
  });
  it('runs the operation for a caret on line 0 when the first line needs the core', () => {
    for (const os of OSES) {
      const win = windowAt(0, true);
      expect(routed(os, caret(0, 2), win), os).toEqual(OP);
      expect(keyOf(os, caret(0, 2), win), os).toBe(true);
    }
  });
  it('leaves the key to the view when the window shows the first line whole', () => {
    for (const os of OSES) {
      expect(routed(os, caret(0, 2), windowAt(0, false)), os).toEqual({
        type: 'normal',
      });
      expect(keyOf(os, caret(0, 2), windowAt(0, false)), os).toBe(false);
    }
  });
  it('leaves a selection the window holds that does not start on line 0 to the view', () => {
    for (const os of OSES) {
      for (const win of [windowAt(0, true), windowAt(0, false)]) {
        expect(routed(os, caret(5, 0), win), os).toEqual({ type: 'normal' });
        expect(keyOf(os, caret(5, 0), win), os).toBe(false);
      }
      expect(routed(os, caret(1500, 0), windowAt(1000, false)), os).toEqual({
        type: 'normal',
      });
    }
  });
  it('covers the five branches of reindentAction', () => {
    const win = windowAt(1000, false);
    // A core-op selection: line 0 runs, later lines drop.
    expect(reindentAction(sel(0, 0, 5000, 0), win, true)).toEqual(OP);
    expect(reindentAction(sel(2, 0, 5000, 0), win, true)).toEqual({
      type: 'drop',
    });
    // Held: the view runs it unless the first line needs the core.
    expect(reindentAction(caret(1200, 0), win, false)).toEqual({
      type: 'normal',
    });
    expect(reindentAction(caret(0, 1), windowAt(0, true), false)).toEqual(OP);
    // Not held, on line 0 or not.
    expect(reindentAction(sel(0, 0, 10, 0), win, false)).toEqual(OP);
    expect(reindentAction(sel(10, 0, 20, 0), win, false)).toEqual({
      type: 'drop',
    });
  });
  it('runs the operation from a window that starts above 0, whatever its first line holds', () => {
    // Line 1 of the window has no leading whitespace: `reindentCore` is false.
    const win = windowAt(1000, false);
    for (const os of OSES) {
      expect(routed(os, LARGE, win), os).toEqual(OP);
      expect(keyOf(os, LARGE, win), os).toBe(true);
      expect(routed(os, sel(0, 0, 10, 0), win), os).toEqual(OP);
      expect(keyOf(os, sel(0, 0, 10, 0), win), os).toBe(true);
      expect(routed(os, sel(10, 0, 20, 0), win), os).toEqual({ type: 'drop' });
      expect(keyOf(os, sel(10, 0, 20, 0), win), os).toBe(true);
    }
  });
  it('is the drain and the shadow that hand the operation to the whole-file path', () => {
    const commands = chainOf('macos');
    const input = {
      item: { kind: 'key' } as RoutedItem,
      sel: LARGE,
      commands,
      panelOpen: false,
      own,
      headMapping: false,
      ready: false,
      totalLines: TOTAL,
      win: windowAt(0, false),
    };
    expect(
      dequeueStep({ ...input, swapping: false, holds: 0, composing: false }),
    ).toEqual({
      step: 'global',
      action: OP,
    });
    expect(shadowStep(input)).toEqual({ step: 'global', action: OP });
    expect(afterShadowStop(OP)).toBe('reread');
  });
  it('drops the key as a step, and with the scroll kept an empty queue after it is done', () => {
    const commands = chainOf('macos');
    const dropped = dequeueStep({
      item: { kind: 'key' },
      sel: sel(10, 0, 5000, 0),
      commands,
      panelOpen: false,
      own,
      swapping: false,
      holds: 0,
      headMapping: false,
      ready: false,
      composing: false,
      totalLines: TOTAL,
      win: windowAt(0, false),
    });
    expect(dropped.step).toBe('drop');
    const kept = keptScrollAfter(
      dropped.step,
      isReindentChain(commands, false, own),
      false,
    );
    expect(kept).toBe(true);
    const next = (keptScroll: boolean) =>
      dequeueStep({
        item: undefined,
        sel: sel(10, 0, 5000, 0),
        commands: [],
        panelOpen: false,
        own,
        swapping: false,
        holds: 0,
        headMapping: false,
        ready: false,
        composing: false,
        totalLines: TOTAL,
        win: windowAt(0, false),
        keptScroll,
      }).step;
    expect(next(kept)).toBe('done');
    expect(next(false)).toBe('swap');
  });
});

describe('dequeueStep', () => {
  const base = {
    sel: LARGE,
    commands: [] as Command[],
    panelOpen: false,
    own,
    swapping: false,
    holds: 0,
    composing: false,
    headMapping: false,
    ready: false,
    totalLines: TOTAL,
    win: WIN,
  };
  it('runs typed text as a global delete, not a swap, when the head is outside the window', () => {
    const r = dequeueStep({
      ...base,
      item: { kind: 'text', userEvent: 'input.type' },
    });
    expect(r.step).toBe('global');
    expect(r.action).toEqual({ type: 'deleteFirst' });
  });
  it('would swap for the same text under a selection one window holds', () => {
    expect(
      dequeueStep({
        ...base,
        sel: SMALL,
        item: { kind: 'text', userEvent: 'input.type' },
      }).step,
    ).toBe('swap');
  });
  it('waits for a swap or a hold before a global operation', () => {
    const item: RoutedItem = { kind: 'text', userEvent: 'input.paste' };
    expect(dequeueStep({ ...base, item, swapping: true }).step).toBe('wait');
    expect(dequeueStep({ ...base, item, holds: 1 }).step).toBe('wait');
  });
  it('applies a selection key and drops what has no meaning', () => {
    const chain = (e: Ev) => commandChain(layersFor('macos'), e, 'macos');
    expect(
      dequeueStep({
        ...base,
        item: { kind: 'key' },
        commands: chain(keyEv('ArrowRight', { shiftKey: true })),
      }).step,
    ).toBe('keySelect');
    expect(
      dequeueStep({
        ...base,
        item: { kind: 'key' },
        commands: chain(keyEv('ArrowUp', { altKey: true })),
      }).step,
    ).toBe('drop');
  });
  it('runs an undo key as an undo', () => {
    const commands = commandChain(
      layersFor('macos'),
      ev('z', 90, { metaKey: true }),
      'macos',
    );
    const r = dequeueStep({ ...base, item: { kind: 'key' }, commands });
    expect(r.step).toBe('undo');
    expect(r.action).toEqual({ type: 'undo' });
  });
  it('waits at a queued undo or redo while a composition no capture covers is open', () => {
    for (const kind of ['undo', 'redo'] as const) {
      for (const sel of [SMALL, LARGE]) {
        const item: RoutedItem = { kind };
        expect(
          dequeueStep({ ...base, item, sel, composing: true }).step,
          `${kind} ${sel === SMALL ? 'small' : 'large'} composing`,
        ).toBe('wait');
        expect(
          dequeueStep({ ...base, item, sel, composing: false }).step,
          `${kind} ${sel === SMALL ? 'small' : 'large'} idle`,
        ).toBe('undo');
      }
    }
  });
  it('runs a queued undo once the composition is given up', () => {
    const composing = (givenUp: boolean) =>
      composingInWindow({ started: true, capturing: false, givenUp });
    const item: RoutedItem = { kind: 'undo' };
    expect(
      dequeueStep({ ...base, item, composing: composing(true) }).step,
    ).toBe('undo');
    expect(
      dequeueStep({ ...base, item, composing: composing(false) }).step,
    ).toBe('wait');
  });
  it('waits at an undo key while a composition no capture covers is open', () => {
    const commands = commandChain(
      layersFor('macos'),
      ev('z', 90, { metaKey: true }),
      'macos',
    );
    const item: RoutedItem = { kind: 'key' };
    const sel = LARGE;
    expect(
      dequeueStep({ ...base, item, commands, sel, composing: true }).step,
    ).toBe('wait');
    expect(
      dequeueStep({ ...base, item, commands, sel, composing: false }).step,
    ).toBe('undo');
  });
  it('lets a composition hold back no item but an undo or redo', () => {
    const item: RoutedItem = { kind: 'text', userEvent: 'input.type' };
    expect(dequeueStep({ ...base, item, composing: true }).step).toBe(
      dequeueStep({ ...base, item, composing: false }).step,
    );
    const key: RoutedItem = { kind: 'key', handled: true };
    expect(
      dequeueStep({ ...base, item: key, ready: true, composing: true }).step,
    ).toBe('run');
  });
  it('is the drain step for an item that stays on the window', () => {
    expect(
      dequeueStep({
        ...base,
        item: { kind: 'key', handled: true },
        ready: true,
      }).step,
    ).toBe('run');
    expect(dequeueStep({ ...base, item: undefined, ready: true }).step).toBe(
      'done',
    );
    expect(dequeueStep({ ...base, item: undefined, ready: false }).step).toBe(
      'swap',
    );
  });
});

describe('shadowStep', () => {
  const base = {
    sel: LARGE,
    commands: [] as Command[],
    panelOpen: false,
    own,
    headMapping: false,
    ready: false,
    totalLines: TOTAL,
    win: WIN,
  };
  it('stops for the operations the read loop runs', () => {
    expect(
      shadowStep({
        ...base,
        item: { kind: 'text', userEvent: 'input.type' },
      }).step,
    ).toBe('global');
    expect(
      shadowStep({
        ...base,
        item: { kind: 'text', userEvent: 'input.paste' },
      }).step,
    ).toBe('global');
    expect(
      shadowStep({
        ...base,
        item: { kind: 'key' },
        commands: commandChain(layersFor('macos'), keyEv('Delete'), 'macos'),
      }).step,
    ).toBe('global');
  });
  it('runs a selection key itself', () => {
    expect(
      shadowStep({
        ...base,
        item: { kind: 'key' },
        commands: commandChain(
          layersFor('macos'),
          keyEv('End', { shiftKey: true }),
          'macos',
        ),
      }).step,
    ).toBe('keySelect');
  });
  it('judges by the selection it is given', () => {
    const item: RoutedItem = { kind: 'text', userEvent: 'input.type' };
    expect(shadowStep({ ...base, item, sel: SMALL, ready: true }).step).toBe(
      'run',
    );
    expect(shadowStep({ ...base, item, sel: LARGE, ready: true }).step).toBe(
      'global',
    );
  });
});
describe('a move to the start or end of the file from inside the window', () => {
  const TOP = { startLine: 0, lineCount: 100 };
  const MID = { startLine: 4000, lineCount: 100 };
  const BOTTOM = { startLine: 8900, lineCount: 100 };
  const WHOLE = { startLine: 0, lineCount: TOTAL };
  const START: SelectSpec = { type: 'docEdge', end: false };
  const END_SPEC: SelectSpec = { type: 'docEdge', end: true };
  const EXTEND_START: SelectSpec = { type: 'extendDoc', end: false };
  const EXTEND_END: SelectSpec = { type: 'extendDoc', end: true };
  // The four keys of each platform and the selection command each one is.
  const KEY_ROWS: [string, Ev, SelectSpec][] = [
    ['macos', keyEv('ArrowUp', { metaKey: true }), START],
    ['macos', keyEv('ArrowDown', { metaKey: true }), END_SPEC],
    [
      'macos',
      keyEv('ArrowUp', { metaKey: true, shiftKey: true }),
      EXTEND_START,
    ],
    [
      'macos',
      keyEv('ArrowDown', { metaKey: true, shiftKey: true }),
      EXTEND_END,
    ],
    ['windows', keyEv('Home', { ctrlKey: true }), START],
    ['windows', keyEv('End', { ctrlKey: true }), END_SPEC],
    ['windows', keyEv('Home', { ctrlKey: true, shiftKey: true }), EXTEND_START],
    ['windows', keyEv('End', { ctrlKey: true, shiftKey: true }), EXTEND_END],
  ];
  const actionIn = (
    os: string,
    e: Ev,
    inWin: { startLine: number; lineCount: number },
    from: LineSelection = SMALL,
  ): GlobalAction =>
    globalItemAction({
      item: { kind: 'key' },
      sel: from,
      commands: commandChain(layersFor(os), e, os),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: inWin,
    });
  const stepBase = {
    sel: SMALL,
    panelOpen: false,
    own,
    headMapping: false,
    ready: true,
    composing: false,
    totalLines: TOTAL,
  };

  it('is outside the window only when the window lacks the target line', () => {
    expect(docEdgeOutside(START, TOP, TOTAL)).toBe(false);
    expect(docEdgeOutside(START, MID, TOTAL)).toBe(true);
    expect(docEdgeOutside(START, BOTTOM, TOTAL)).toBe(true);
    expect(docEdgeOutside(END_SPEC, TOP, TOTAL)).toBe(true);
    expect(docEdgeOutside(END_SPEC, MID, TOTAL)).toBe(true);
    expect(docEdgeOutside(END_SPEC, BOTTOM, TOTAL)).toBe(false);
    expect(docEdgeOutside(EXTEND_START, TOP, TOTAL)).toBe(false);
    expect(docEdgeOutside(EXTEND_START, MID, TOTAL)).toBe(true);
    expect(docEdgeOutside(EXTEND_END, BOTTOM, TOTAL)).toBe(false);
    expect(docEdgeOutside(EXTEND_END, MID, TOTAL)).toBe(true);
    expect(docEdgeOutside(START, WHOLE, TOTAL)).toBe(false);
    expect(docEdgeOutside(END_SPEC, WHOLE, TOTAL)).toBe(false);
  });

  it('is never outside for another selection command', () => {
    for (const spec of [
      { type: 'collapse', forward: true },
      { type: 'lineBoundary' },
      { type: 'extend', forward: false },
      { type: 'simplify' },
      { type: 'line' },
      { type: 'restore' },
    ] as SelectSpec[]) {
      expect(docEdgeOutside(spec, MID, TOTAL), spec.type).toBe(false);
    }
  });

  it('is a selection action when the target lies outside the window', () => {
    for (const [os, e, spec] of KEY_ROWS) {
      const away = 'end' in spec && spec.end ? TOP : BOTTOM;
      expect(actionIn(os, e, away), `${os} ${e.key}`).toEqual(select(spec));
      expect(actionIn(os, e, MID), `${os} ${e.key}`).toEqual(select(spec));
    }
  });

  it('is left to the window when it holds the target', () => {
    for (const [os, e, spec] of KEY_ROWS) {
      const holds = 'end' in spec && spec.end ? BOTTOM : TOP;
      expect(actionIn(os, e, holds), `${os} ${e.key}`).toEqual({
        type: 'normal',
      });
      expect(actionIn(os, e, WHOLE), `${os} ${e.key}`).toEqual({
        type: 'normal',
      });
    }
  });

  it('leaves other keys and a handled key alone', () => {
    expect(actionIn('macos', keyEv('ArrowDown'), MID)).toEqual({
      type: 'normal',
    });
    expect(actionIn('windows', keyEv('End'), MID)).toEqual({ type: 'normal' });
    expect(
      globalItemAction({
        item: { kind: 'key', handled: true },
        sel: SMALL,
        commands: commandChain(
          layersFor('macos'),
          keyEv('ArrowUp', { metaKey: true }),
          'macos',
        ),
        panelOpen: false,
        own,
        totalLines: TOTAL,
        win: MID,
      }),
    ).toEqual({ type: 'normal' });
  });

  it('is not a selection action for an item that is not a key', () => {
    expect(
      globalItemAction({
        item: { kind: 'text', userEvent: 'input.type' },
        sel: SMALL,
        commands: commandChain(
          layersFor('macos'),
          keyEv('ArrowUp', { metaKey: true }),
          'macos',
        ),
        panelOpen: false,
        own,
        totalLines: TOTAL,
        win: MID,
      }),
    ).toEqual({ type: 'normal' });
  });

  it('is a keySelect step in the drain and in the shadow when the target is outside', () => {
    for (const [os, e, spec] of KEY_ROWS) {
      const input = {
        ...stepBase,
        item: { kind: 'key' } as RoutedItem,
        commands: commandChain(layersFor(os), e, os),
        win: MID,
      };
      const drain = dequeueStep({ ...input, swapping: false, holds: 0 });
      expect(drain.step, `drain ${os} ${e.key}`).toBe('keySelect');
      expect(drain.action).toEqual(select(spec));
      const shadow = shadowStep(input);
      expect(shadow.step, `shadow ${os} ${e.key}`).toBe('keySelect');
      expect(shadow.action).toEqual(select(spec));
    }
  });

  it('is a run step in the drain and in the shadow when the window holds the target', () => {
    for (const [os, e, spec] of KEY_ROWS) {
      const input = {
        ...stepBase,
        item: { kind: 'key' } as RoutedItem,
        commands: commandChain(layersFor(os), e, os),
        win: 'end' in spec && spec.end ? BOTTOM : TOP,
      };
      expect(
        dequeueStep({ ...input, swapping: false, holds: 0 }).step,
        `drain ${os} ${e.key}`,
      ).toBe('run');
      expect(shadowStep(input).step, `shadow ${os} ${e.key}`).toBe('run');
    }
  });

  it('puts the cursor at the start or end of the file, or extends to it', () => {
    const cursor = caret(4050, 3);
    expect(act(START, cursor).sel).toEqual(caret(0, 0));
    expect(act(END_SPEC, cursor).sel).toEqual({
      anchor: END,
      head: END,
    });
    expect(act(EXTEND_START, cursor).sel).toEqual(sel(4050, 3, 0, 0));
    expect(act(EXTEND_END, cursor).sel).toEqual({
      anchor: { line: 4050, col: 3 },
      head: END,
    });
    expect(act(EXTEND_END, cursor).replay).toBe(false);
  });
});
describe('the syntax moves without a language', () => {
  const TOP = { startLine: 0, lineCount: 100 };
  const MID = { startLine: 4000, lineCount: 100 };
  const BOTTOM = { startLine: 8900, lineCount: 100 };
  const flagged = (s: LineSelection): LineSelection => ({
    ...s,
    undirectional: true,
  });
  const chainOf = (os: string, e: Ev): Command[] =>
    commandChain(layersFor(os), e, os);
  const docEdgeFor = (
    os: string,
    e: Ev,
    inWin: WindowLines,
    from: LineSelection,
  ): SelectSpec | undefined =>
    docEdgeSelect({
      commands: chainOf(os, e),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: inWin,
      sel: from,
    });
  const actionIn = (
    os: string,
    e: Ev,
    inWin: WindowLines,
    from: LineSelection,
  ): GlobalAction =>
    globalItemAction({
      item: { kind: 'key' },
      sel: from,
      commands: chainOf(os, e),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: inWin,
    });
  const MAC_SELECT_ROWS = SYNTAX_ROWS.filter(
    ([os, e]) => os === 'macos' && e.shiftKey,
  );

  it('is outside the window only when the window does not start the file', () => {
    for (const forward of [false, true]) {
      const spec: SelectSpec = { type: 'extendSyntax', forward };
      expect(docEdgeOutside(spec, TOP, TOTAL), String(forward)).toBe(false);
      expect(docEdgeOutside(spec, MID, TOTAL), String(forward)).toBe(true);
      expect(docEdgeOutside(spec, BOTTOM, TOTAL), String(forward)).toBe(true);
    }
  });

  it('is a selection action for a selection the window holds only when the window does not start the file', () => {
    for (const [os, e, spec] of SYNTAX_ROWS) {
      const held = sel(4010, 0, 4020, 0);
      expect(docEdgeFor(os, e, MID, held), `${os} ${e.key}`).toEqual(spec);
      expect(actionIn(os, e, MID, held), `${os} ${e.key}`).toEqual(
        select(spec),
      );
      const top = sel(10, 0, 20, 0);
      expect(docEdgeFor(os, e, TOP, top), `${os} ${e.key}`).toBeUndefined();
      expect(actionIn(os, e, TOP, top), `${os} ${e.key}`).toEqual({
        type: 'normal',
      });
    }
  });

  it('is a selection action for the selecting key at a window that starts the file but does not hold the selection', () => {
    const spec = (e: Ev): SelectSpec | undefined =>
      MAC_SELECT_ROWS.find(([, row]) => row === e)?.[2];
    const outside = flagged(sel(200, 0, 210, 0));
    const large = flagged(sel(300, 0, 5000, 0));
    for (const from of [outside, large]) {
      for (const [os, e] of MAC_SELECT_ROWS) {
        expect(docEdgeFor(os, e, TOP, from), e.key).toEqual(spec(e));
        expect(actionIn(os, e, TOP, from), e.key).toEqual(
          select(spec(e) as SelectSpec),
        );
      }
      const [os, left] = MAC_SELECT_ROWS[0] as [string, Ev, SelectSpec];
      const action = actionIn(os, left, TOP, from);
      if (action.type !== 'select') {
        throw new Error('not a selection action');
      }
      expect(globalSelectAction(action.select, from, END).sel).toEqual(
        sel(from.head.line, from.head.col, 0, 0),
      );
    }
  });

  it('leaves the moving key to the window that starts the file, whatever the selection', () => {
    const outside = sel(200, 0, 210, 0);
    for (const [os, e, spec] of SYNTAX_ROWS) {
      if (spec.type !== 'docEdge') {
        continue;
      }
      expect(docEdgeFor(os, e, TOP, outside), `${os} ${e.key}`).toBeUndefined();
      expect(actionIn(os, e, TOP, outside), `${os} ${e.key}`).toEqual({
        type: 'normal',
      });
    }
  });

  it('is a selection action for a selection too large for a window wherever the window is', () => {
    for (const [os, e, spec] of SYNTAX_ROWS) {
      for (const inWin of [TOP, MID, BOTTOM]) {
        expect(actionIn(os, e, inWin, LARGE), `${os} ${e.key}`).toEqual(
          select(spec),
        );
      }
    }
  });

  it('is a keySelect step in the drain and in the shadow', () => {
    for (const [os, e, spec] of SYNTAX_ROWS) {
      const input = {
        item: { kind: 'key' } as RoutedItem,
        sel: sel(4010, 0, 4020, 0),
        commands: chainOf(os, e),
        panelOpen: false,
        own,
        headMapping: false,
        ready: true,
        composing: false,
        totalLines: TOTAL,
        win: MID,
      };
      const drain = dequeueStep({ ...input, swapping: false, holds: 0 });
      expect(drain.step, `drain ${os} ${e.key}`).toBe('keySelect');
      expect(drain.action).toEqual(select(spec));
      const shadow = shadowStep(input);
      expect(shadow.step, `shadow ${os} ${e.key}`).toBe('keySelect');
      expect(shadow.action).toEqual(select(spec));
    }
  });

  describe('the selection after a Shift syntax move', () => {
    const left: SelectSpec = { type: 'extendSyntax', forward: false };
    const right: SelectSpec = { type: 'extendSyntax', forward: true };
    const mine = (spec: SelectSpec, from: LineSelection) =>
      globalSelectAction(spec, from, END);

    it('puts the head at the start of the file without a replay', () => {
      for (const spec of [left, right]) {
        expect(mine(spec, sel(2000, 5, 4000, 7))).toEqual({
          sel: sel(2000, 5, 0, 0),
          replay: false,
          restore: null,
        });
      }
    });

    it('keeps the anchor of a caret, a forward range and a backward range', () => {
      for (const spec of [left, right]) {
        expect(mine(spec, caret(40, 3)).sel).toEqual(sel(40, 3, 0, 0));
        expect(mine(spec, sel(10, 2, 20, 5)).sel).toEqual(sel(10, 2, 0, 0));
        expect(mine(spec, sel(20, 5, 10, 2)).sel).toEqual(sel(20, 5, 0, 0));
      }
    });

    it('turns an undirectional range toward the key first', () => {
      const lines = flagged(sel(10, 0, 20, 0));
      expect(mine(left, lines).sel).toEqual(sel(20, 0, 0, 0));
      expect(mine(right, lines).sel).toEqual(sel(10, 0, 0, 0));
      const backward = flagged(sel(20, 0, 10, 0));
      expect(mine(left, backward).sel).toEqual(sel(20, 0, 0, 0));
      expect(mine(right, backward).sel).toEqual(sel(10, 0, 0, 0));
    });

    it('does not need the end of the file', () => {
      expect(needsEndPos(left)).toBe(false);
      expect(needsEndPos(right)).toBe(false);
    });
  });

  describe('against the commands of CodeMirror without a language', () => {
    const text = 'alpha beta\ngamma delta\nepsilon zeta\neta theta';
    const base = EditorState.create({ doc: text });
    const offset = (p: LinePos): number =>
      base.doc.line(p.line + 1).from + p.col;
    const lineOf = (offsetAt: number): LinePos => {
      const line = base.doc.lineAt(offsetAt);
      return { line: line.number - 1, col: offsetAt - line.from };
    };
    // The members of a view that moveBySyntax and the commands read.
    const run = (
      command: Command,
      from: LineSelection,
    ): { anchor: LinePos; head: LinePos } => {
      const range = from.undirectional
        ? EditorSelection.undirectionalRange(
            offset(from.anchor),
            offset(from.head),
          )
        : EditorSelection.range(offset(from.anchor), offset(from.head));
      let state = EditorState.create({
        doc: text,
        selection: EditorSelection.create([range]),
      });
      command({
        state,
        dispatch: (tr: Transaction) => {
          state = tr.state;
        },
        textDirectionAt: () => Direction.LTR,
      } as never);
      const main = state.selection.main;
      return { anchor: lineOf(main.anchor), head: lineOf(main.head) };
    };
    const SELECTIONS: [string, LineSelection][] = [
      ['a caret', caret(2, 4)],
      ['a forward range', sel(1, 2, 2, 5)],
      ['a backward range', sel(2, 5, 1, 2)],
      ['an undirectional range', flagged(sel(1, 2, 2, 5))],
    ];
    const COMMANDS: [string, Command][] = [
      ['cursorSyntaxLeft', cursorSyntaxLeft],
      ['cursorSyntaxRight', cursorSyntaxRight],
      ['selectSyntaxLeft', selectSyntaxLeft],
      ['selectSyntaxRight', selectSyntaxRight],
    ];

    it('gives what the table says for every selection', () => {
      for (const [name, command] of COMMANDS) {
        const cls = classifyCommand(command, own);
        if (cls?.type !== 'select') {
          throw new Error(`${name} is not a selection command`);
        }
        for (const [what, from] of SELECTIONS) {
          const got = run(command, from);
          const want = globalSelectAction(cls.select, from, END).sel;
          expect(got, `${name} on ${what}`).toEqual({
            anchor: want.anchor,
            head: want.head,
          });
        }
      }
    });
  });
});
describe('a copy or cut through a clip', () => {
  const route = (
    item: RoutedItem,
    from: LineSelection,
    totalLines = TOTAL,
  ): GlobalAction =>
    globalItemAction({
      item,
      sel: from,
      commands: [],
      panelOpen: false,
      own,
      totalLines,
      win: WIN,
    });
  const clipCopy = { kind: 'copy', clip: true } as const;
  const clipCut = { kind: 'cut', clip: true } as const;
  const supplyCopy = { kind: 'copy' } as const;
  const supplyCut = { kind: 'cut' } as const;
  const copyOf = (from: LineSelection) => ({
    anchor: from.anchor,
    head: from.head,
  });

  it('copies through a clip whatever the size of the selection', () => {
    for (const from of [LARGE, SMALL]) {
      expect(route(clipCopy, from)).toEqual({
        type: 'clipCopy',
        copy: copyOf(from),
        linewise: false,
        refuseSupply: false,
      });
    }
  });
  it('cuts through a clip whatever the size of the selection', () => {
    for (const from of [LARGE, SMALL]) {
      expect(route(clipCut, from)).toEqual({
        type: 'op',
        op: 'clipCut',
        cut: {
          copy: copyOf(from),
          remove: copyOf(from),
          linewise: false,
          refuseSupply: false,
        },
      });
    }
  });
  it('turns a copy that supplies the web clipboard into a clip once the selection outgrew a window, and refuses the supply', () => {
    expect(route(supplyCopy, LARGE)).toEqual({
      type: 'clipCopy',
      copy: copyOf(LARGE),
      linewise: false,
      refuseSupply: true,
    });
    expect(route(supplyCut, LARGE)).toEqual({
      type: 'op',
      op: 'clipCut',
      cut: {
        copy: copyOf(LARGE),
        remove: copyOf(LARGE),
        linewise: false,
        refuseSupply: true,
      },
    });
  });
  it('leaves a copy that supplies the web clipboard as it is while one window holds the selection', () => {
    expect(route(supplyCopy, SMALL)).toEqual({ type: 'normal' });
    expect(route(supplyCut, SMALL)).toEqual({ type: 'normal' });
  });
  it('takes the same range for a cut that turned into a clip as for a queued clip', () => {
    const queued = route(clipCut, LARGE);
    const grown = route(supplyCut, LARGE);
    if (queued.type !== 'op' || grown.type !== 'op') {
      throw new Error('not an operation');
    }
    if (queued.op !== 'clipCut' || grown.op !== 'clipCut') {
      throw new Error('not a cut');
    }
    expect({ ...grown.cut, refuseSupply: false }).toEqual(queued.cut);
  });

  describe('with a caret, against CodeMirror', () => {
    const text = 'abc\ndef\nghi';
    const base = EditorState.create({ doc: text });
    const total = base.doc.lines;
    const caretAt = (line: number): LineSelection => sel(line, 1, line, 1);
    const stateAt = (line: number): EditorState =>
      base.update({
        selection: EditorSelection.cursor(base.doc.line(line + 1).from + 1),
      }).state;
    // The offset of a position, a column past the end standing for the end of
    // the line as the core reads it.
    const offset = (p: LinePos): number => {
      const line = base.doc.line(p.line + 1);
      return Math.min(line.from + p.col, line.to);
    };

    for (let line = 0; line < total; line += 1) {
      it(`copies the text of line ${line + 1} without its break, as a line`, () => {
        const action = route(clipCopy, caretAt(line), total);
        const cm = copiedRange(stateAt(line));
        if (action.type !== 'clipCopy') {
          throw new Error('not a clip copy');
        }
        expect(
          text.slice(offset(action.copy.anchor), offset(action.copy.head)),
        ).toBe(cm.text);
        expect(action.linewise).toBe(cm.linewise);
        expect(action.linewise).toBe(true);
      });
      it(`cuts line ${line + 1} and the break after it, the last line to the end`, () => {
        const action = route(clipCut, caretAt(line), total);
        const cm = copiedRange(stateAt(line));
        if (action.type !== 'op' || action.op !== 'clipCut') {
          throw new Error('not a clip cut');
        }
        const { cut } = action;
        expect(text.slice(offset(cut.copy.anchor), offset(cut.copy.head))).toBe(
          cm.text,
        );
        const head =
          cut.remove.head === 'end' ? base.doc.length : offset(cut.remove.head);
        expect([offset(cut.remove.anchor), head]).toEqual([
          cm.ranges[0]?.from,
          cm.ranges[0]?.to,
        ]);
        expect(cut.remove.head === 'end').toBe(line === total - 1);
        expect(cut.linewise).toBe(true);
      });
    }
    it('copies and cuts the line of a caret that stands in a file of one line', () => {
      const action = route(clipCut, caretAt(0), 1);
      if (action.type !== 'op' || action.op !== 'clipCut') {
        throw new Error('not a clip cut');
      }
      expect(action.cut.remove.head).toBe('end');
    });
    it('copies the text of a range with the same ends it was given', () => {
      const from = sel(0, 1, 2, 2);
      const action = route(clipCopy, from, total);
      if (action.type !== 'clipCopy') {
        throw new Error('not a clip copy');
      }
      const cmState = base.update({
        selection: EditorSelection.single(
          offset(from.anchor),
          offset(from.head),
        ),
      }).state;
      expect(
        text.slice(offset(action.copy.anchor), offset(action.copy.head)),
      ).toBe(copiedRange(cmState).text);
      expect(action.linewise).toBe(false);
    });
  });
});

describe('the steps of a copy through a clip', () => {
  const base = {
    sel: LARGE,
    commands: [] as Command[],
    panelOpen: false,
    own,
    headMapping: false,
    ready: false,
    composing: false,
    totalLines: TOTAL,
    win: WIN,
  };
  const copy: RoutedItem = { kind: 'copy', clip: true };
  const cut: RoutedItem = { kind: 'cut', clip: true };
  it('is a step of its own, which does not wait for the window to hold the selection', () => {
    const r = dequeueStep({ ...base, item: copy, swapping: false, holds: 0 });
    expect(r.step).toBe('clipCopy');
    expect(r.action.type).toBe('clipCopy');
  });
  it('waits for a swap or a hold', () => {
    expect(
      dequeueStep({ ...base, item: copy, swapping: true, holds: 0 }).step,
    ).toBe('wait');
    expect(
      dequeueStep({ ...base, item: copy, swapping: false, holds: 1 }).step,
    ).toBe('wait');
  });
  it('makes a cut a whole-file operation', () => {
    const r = dequeueStep({ ...base, item: cut, swapping: false, holds: 0 });
    expect(r.step).toBe('global');
    expect(r.action).toMatchObject({ type: 'op', op: 'clipCut' });
  });
  it('stops the shadow for a copy and for a cut', () => {
    expect(shadowStep({ ...base, item: copy }).step).toBe('global');
    expect(shadowStep({ ...base, item: cut }).step).toBe('global');
    expect(shadowStep({ ...base, item: copy }).action.type).toBe('clipCopy');
  });
  it('does not keep the flag that joins the next edit to a delete', () => {
    expect(joinAfterStep(true, 'clipCopy')).toBe(false);
  });
});

describe('afterShadowStop', () => {
  it('reads the window again after a copy through a clip, a cut and any other whole-file operation', () => {
    const copy = actionFor({ kind: 'copy', clip: true });
    const cut = actionFor({ kind: 'cut', clip: true });
    expect(afterShadowStop(copy)).toBe('reread');
    expect(afterShadowStop(cut)).toBe('reread');
    expect(afterShadowStop({ type: 'op', op: 'delete' })).toBe('reread');
    expect(afterShadowStop({ type: 'op', op: 'indent' })).toBe('reread');
    expect(afterShadowStop({ type: 'deleteFirst' })).toBe('reread');
  });
  it('has nothing to read again for an action that is none', () => {
    expect(afterShadowStop({ type: 'normal' })).toBe('end');
    expect(afterShadowStop({ type: 'drop' })).toBe('end');
  });
});

describe('opText of a cut through a clip', () => {
  it('puts nothing in place of the selection', () => {
    expect(opText('clipCut', 'abc', '\n')).toBe('');
  });
});

function actionFor(item: RoutedItem): GlobalAction {
  return globalItemAction({
    item,
    sel: LARGE,
    commands: [],
    panelOpen: false,
    own,
    totalLines: TOTAL,
    win: WIN,
  });
}
// --- Selection keys ----------------------------------------------------------
const END: LinePos = { line: 9000, col: 12 };
const act = (spec: SelectSpec, from: LineSelection) =>
  globalSelectAction(spec, from, END);

describe('globalSelectAction', () => {
  const FROM = sel(2000, 5, 4000, 7);
  const BACK = sel(4000, 7, 2000, 5);

  it('collapses a move to the later end going forward and the earlier going back', () => {
    for (const from of [FROM, BACK]) {
      expect(act({ type: 'collapse', forward: true }, from)).toEqual({
        sel: caret(4000, 7),
        replay: false,
        restore: null,
      });
      expect(act({ type: 'collapse', forward: false }, from).sel).toEqual(
        caret(2000, 5),
      );
    }
  });

  it('matches the end CodeMirror takes with a range collapsed by an arrow key', () => {
    const range = EditorSelection.range(30, 10);
    expect(range.to).toBe(30);
    expect(range.from).toBe(10);
  });

  it('puts a line boundary move at the head and replays it there', () => {
    expect(act({ type: 'lineBoundary' }, FROM)).toEqual({
      sel: caret(4000, 7),
      replay: true,
      restore: null,
    });
    expect(act({ type: 'lineBoundary' }, BACK).sel).toEqual(caret(2000, 5));
  });

  it('leaves the caret at the head when End finds the head at the end of its line', () => {
    const all = sel(0, 0, 9000, 12);
    expect(act({ type: 'lineBoundary' }, all).sel).toEqual(caret(9000, 12));
  });

  it('moves a document edge without a replay', () => {
    expect(act({ type: 'docEdge', end: false }, FROM)).toEqual({
      sel: caret(0, 0),
      replay: false,
      restore: null,
    });
    expect(act({ type: 'docEdge', end: true }, FROM).sel).toEqual(
      caret(9000, 12),
    );
  });

  it('moves the head to a document edge and keeps the anchor', () => {
    expect(act({ type: 'extendDoc', end: false }, FROM)).toEqual({
      sel: sel(2000, 5, 0, 0),
      replay: false,
      restore: null,
    });
    expect(act({ type: 'extendDoc', end: true }, BACK).sel).toEqual(
      sel(4000, 7, 9000, 12),
    );
  });

  it('replays a Shift move on the window of the head, anchor unchanged', () => {
    expect(act({ type: 'extend', forward: true }, FROM)).toEqual({
      sel: FROM,
      replay: true,
      restore: null,
    });
  });

  it('collapses at the head on Escape', () => {
    expect(act({ type: 'simplify' }, FROM)).toEqual({
      sel: caret(4000, 7),
      replay: false,
      restore: null,
    });
    expect(act({ type: 'simplify' }, BACK).sel).toEqual(caret(2000, 5));
  });

  it('puts the caret at the head for Add Cursor Above and Below and restores the selection when they do nothing', () => {
    expect(act({ type: 'restore' }, FROM)).toEqual({
      sel: caret(4000, 7),
      replay: true,
      restore: FROM,
    });
  });

  it('knows which keys need the end of the file', () => {
    expect(needsEndPos({ type: 'line' })).toBe(true);
    expect(needsEndPos({ type: 'docEdge', end: true })).toBe(true);
    expect(needsEndPos({ type: 'extendDoc', end: true })).toBe(true);
    expect(needsEndPos({ type: 'docEdge', end: false })).toBe(false);
    expect(needsEndPos({ type: 'simplify' })).toBe(false);
  });

  describe('Select Line', () => {
    const text = ['l0', 'l1', 'l2', 'l3', 'l4', 'l5'].join('\n');
    const state = (from: LinePos, to: LinePos): EditorState => {
      const base = EditorState.create({ doc: text });
      const pos = (p: LinePos): number =>
        base.doc.line(p.line + 1).from + p.col;
      return base.update({
        selection: EditorSelection.single(pos(from), pos(to)),
      }).state;
    };
    const cm = (from: LinePos, to: LinePos) => {
      let after = state(from, to);
      selectLine({
        state: after,
        dispatch: (tr) => {
          after = tr.state;
        },
      });
      const r = after.selection.main;
      const at = (p: number): LinePos => {
        const line = after.doc.lineAt(p);
        return { line: line.number - 1, col: p - line.from };
      };
      return { anchor: at(r.anchor), head: at(r.head), un: r.undirectional };
    };
    const end: LinePos = { line: 5, col: 2 };
    const mine = (from: LinePos, to: LinePos) =>
      globalSelectAction({ type: 'line' }, { anchor: from, head: to }, end).sel;

    it('selects the lines of the range, as CodeMirror does', () => {
      const cases: [LinePos, LinePos][] = [
        [
          { line: 1, col: 1 },
          { line: 3, col: 1 },
        ],
        [
          { line: 3, col: 1 },
          { line: 1, col: 1 },
        ],
        [
          { line: 2, col: 0 },
          { line: 2, col: 1 },
        ],
        [
          { line: 1, col: 0 },
          { line: 4, col: 2 },
        ],
        [
          { line: 2, col: 1 },
          { line: 5, col: 2 },
        ],
      ];
      for (const [from, to] of cases) {
        const want = cm(from, to);
        const got = mine(from, to);
        expect(got.anchor, JSON.stringify([from, to])).toEqual(want.anchor);
        expect(got.head, JSON.stringify([from, to])).toEqual(want.head);
        expect(got.undirectional).toBe(want.un);
      }
    });

    it('leaves out a last line the selection only reaches the start of', () => {
      const from = { line: 1, col: 1 };
      const to = { line: 4, col: 0 };
      const want = cm(from, to);
      expect(want.head).toEqual({ line: 4, col: 0 });
      expect(mine(from, to).head).toEqual(want.head);
      expect(mine(from, to).anchor).toEqual({ line: 1, col: 0 });
    });

    it('ends at the end of the file when the last line is the last of the file', () => {
      expect(mine({ line: 3, col: 1 }, { line: 5, col: 1 }).head).toEqual(end);
      expect(cm({ line: 3, col: 1 }, { line: 5, col: 1 }).head).toEqual(end);
    });

    it('marks the result undirectional', () => {
      expect(act({ type: 'line' }, sel(10, 3, 5000, 0)).sel.undirectional).toBe(
        true,
      );
    });

    it('turns toward Shift+Up, and again toward Shift+Down', () => {
      const lines = act({ type: 'line' }, sel(0, 0, 9000, 12)).sel;
      expect(lines).toEqual({
        anchor: { line: 0, col: 0 },
        head: { line: 9000, col: 12 },
        undirectional: true,
      });
      // Up: the head is after the anchor and the key goes back, so the ends swap.
      const up = act({ type: 'extend', forward: false }, lines);
      expect(up.sel.anchor).toEqual({ line: 9000, col: 12 });
      expect(up.sel.head).toEqual({ line: 0, col: 0 });
      expect(up.replay).toBe(true);
      // Down: the head is after the anchor and the key goes on, nothing swaps.
      const down = act({ type: 'extend', forward: true }, lines);
      expect(down.sel.anchor).toEqual({ line: 0, col: 0 });
      expect(down.sel.head).toEqual({ line: 9000, col: 12 });
    });

    it('turns a selection whose head lies before the anchor toward Shift+Down', () => {
      const back: LineSelection = {
        anchor: { line: 50, col: 0 },
        head: { line: 10, col: 0 },
        undirectional: true,
      };
      const down = act({ type: 'extend', forward: true }, back);
      expect(down.sel.anchor).toEqual({ line: 10, col: 0 });
      expect(down.sel.head).toEqual({ line: 50, col: 0 });
    });

    it('leaves a plain selection unturned', () => {
      expect(act({ type: 'extend', forward: false }, FROM_PLAIN).sel).toEqual(
        FROM_PLAIN,
      );
      expect(act({ type: 'extend', forward: true }, FROM_PLAIN).sel).toEqual(
        FROM_PLAIN,
      );
    });
  });

  describe('Shift+Up and Shift+Down after Select All and Select Line, against CodeMirror', () => {
    const text = ['l0', 'l1', 'l2', 'l3', 'l4'].join('\n');
    // CodeMirror's own selectLineUp and selectLineDown on a view that moves the
    // head to a fixed place: the anchor they keep is what is compared.
    const cmAnchor = (down: boolean, head: number): [number, number] => {
      let state = EditorState.create({
        doc: text,
        selection: EditorSelection.single(0, text.length),
      });
      selectLine({
        state,
        dispatch: (tr: Transaction) => {
          state = tr.state;
        },
      });
      const lines = state.selection.main;
      expect(lines.undirectional).toBe(true);
      const view = {
        get state() {
          return state;
        },
        dispatch: (tr: Transaction) => {
          state = tr.state;
        },
        moveVertically: () => EditorSelection.cursor(head),
      };
      (down ? selectLineDown : selectLineUp)(view as never);
      const range = state.selection.main;
      return [range.anchor, range.head];
    };
    const at = (state: EditorState, p: number): LinePos => {
      const line = state.doc.lineAt(p);
      return { line: line.number - 1, col: p - line.from };
    };
    const base = EditorState.create({ doc: text });
    const endOfDoc = at(base, base.doc.length);
    const lines = globalSelectAction(
      { type: 'line' },
      { anchor: { line: 0, col: 0 }, head: endOfDoc },
      endOfDoc,
    ).sel;

    it('keeps the anchor CodeMirror keeps going up', () => {
      const [anchor] = cmAnchor(false, 0);
      const mine = globalSelectAction(
        { type: 'extend', forward: false },
        lines,
        endOfDoc,
      );
      expect(mine.sel.anchor).toEqual(at(base, anchor));
      expect(mine.replay).toBe(true);
    });

    it('keeps the anchor CodeMirror keeps going down', () => {
      const [anchor] = cmAnchor(true, text.length);
      const mine = globalSelectAction(
        { type: 'extend', forward: true },
        lines,
        endOfDoc,
      );
      expect(mine.sel.anchor).toEqual(at(base, anchor));
    });
  });

  describe('against CodeMirror', () => {
    const text = 'abc\ndef\nghi\njkl';
    const run = (command: StateCommand, anchor: number, head: number) => {
      let state = EditorState.create({
        doc: text,
        selection: EditorSelection.single(anchor, head),
      });
      command({
        state,
        dispatch: (tr: Transaction) => {
          state = tr.state;
        },
      });
      return state.selection.main;
    };
    const at = (state: EditorState, p: number): LinePos => {
      const line = state.doc.lineAt(p);
      return { line: line.number - 1, col: p - line.from };
    };
    const base = EditorState.create({ doc: text });
    const pos = (p: LinePos): number => base.doc.line(p.line + 1).from + p.col;
    const endOfDoc = at(base, base.doc.length);

    it('puts the caret where the document-edge commands do', () => {
      const from = sel(0, 2, 3, 2);
      const mineStart = globalSelectAction(
        { type: 'docEdge', end: false },
        from,
        endOfDoc,
      );
      const cmStart = run(cursorDocStart, pos(from.anchor), pos(from.head));
      expect(pos(mineStart.sel.head)).toBe(cmStart.head);
      expect(pos(mineStart.sel.anchor)).toBe(cmStart.anchor);
      const mineEnd = globalSelectAction(
        { type: 'docEdge', end: true },
        from,
        endOfDoc,
      );
      const cmEnd = run(cursorDocEnd, pos(from.anchor), pos(from.head));
      expect(pos(mineEnd.sel.head)).toBe(cmEnd.head);
    });

    it('moves the head of a range the way the Shift document-edge commands do', () => {
      const from = sel(1, 1, 2, 2);
      const mine1 = globalSelectAction(
        { type: 'extendDoc', end: false },
        from,
        endOfDoc,
      );
      const cm1 = run(selectDocStart, pos(from.anchor), pos(from.head));
      expect([pos(mine1.sel.anchor), pos(mine1.sel.head)]).toEqual([
        cm1.anchor,
        cm1.head,
      ]);
      const mine2 = globalSelectAction(
        { type: 'extendDoc', end: true },
        from,
        endOfDoc,
      );
      const cm2 = run(selectDocEnd, pos(from.anchor), pos(from.head));
      expect([pos(mine2.sel.anchor), pos(mine2.sel.head)]).toEqual([
        cm2.anchor,
        cm2.head,
      ]);
    });

    it('collapses at the head the way Escape does', () => {
      for (const [a, h] of [
        [2, 11],
        [11, 2],
      ] as const) {
        const cmSel = run(simplifySelection, a, h);
        const from: LineSelection = {
          anchor: at(base, a),
          head: at(base, h),
        };
        const mine = globalSelectAction({ type: 'simplify' }, from, endOfDoc);
        expect(pos(mine.sel.head)).toBe(cmSel.head);
        expect(pos(mine.sel.anchor)).toBe(cmSel.anchor);
      }
    });
  });
});

const FROM_PLAIN = sel(2000, 5, 4000, 7);

describe('a queued clip paste', () => {
  const paste: RoutedItem = { kind: 'clipPaste' };
  const base = {
    commands: [] as Command[],
    panelOpen: false,
    own,
    headMapping: false,
    ready: false,
    composing: false,
    totalLines: TOTAL,
    win: WIN,
  };

  it('is its own action whatever the selection, since what it holds is not known', () => {
    expect(actionFor(paste)).toEqual({ type: 'clipPaste' });
    expect(
      globalItemAction({
        item: paste,
        sel: SMALL,
        commands: [],
        panelOpen: false,
        own,
        totalLines: TOTAL,
        win: WIN,
      }),
    ).toEqual({ type: 'clipPaste' });
  });

  it('is a whole-file step, taken without the window holding the selection', () => {
    for (const sel of [LARGE, SMALL]) {
      const r = dequeueStep({
        ...base,
        sel,
        item: paste,
        swapping: false,
        holds: 0,
      });
      expect(r.step).toBe('global');
      expect(r.action).toEqual({ type: 'clipPaste' });
    }
  });

  it('waits for a swap or a hold, as a whole-file operation does', () => {
    expect(
      dequeueStep({
        ...base,
        sel: LARGE,
        item: paste,
        swapping: true,
        holds: 0,
      }).step,
    ).toBe('wait');
    expect(
      dequeueStep({
        ...base,
        sel: LARGE,
        item: paste,
        swapping: false,
        holds: 1,
      }).step,
    ).toBe('wait');
  });

  it('stops the shadow like a whole-file operation', () => {
    const r = shadowStep({ ...base, sel: LARGE, item: paste });
    expect(r.step).toBe('global');
    expect(r.action).toEqual({ type: 'clipPaste' });
  });

  it('has the read loop read the window again once it has run', () => {
    expect(afterShadowStop({ type: 'clipPaste' })).toBe('reread');
  });
});
// A window from global line 1000 with 2000 lines, where the position at line
// 1510, column 5 lies in a part not loaded.
describe('a selection with an end in a part not loaded', () => {
  const HIDDEN = sel(1500, 0, 1510, 5);
  const hole = (pos: LinePos): boolean => pos.line === 1510 && pos.col === 5;
  const holesFor = (
    readFor: LineSelection | null,
    hiddenText = true,
  ): WindowHoles => ({ hidden: hole, hiddenText: () => hiddenText, readFor });
  const lines = { startLine: 1000, lineCount: 2000 };
  const readHere: WindowLines = { ...lines, holes: holesFor(HIDDEN) };
  const readElsewhere: WindowLines = { ...lines, holes: holesFor(null) };
  interface Over {
    sel?: LineSelection;
    win?: WindowLines;
  }
  const item = (i: RoutedItem, over: Over = {}) =>
    globalItemAction({
      item: i,
      sel: HIDDEN,
      commands: [],
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: readHere,
      ...over,
    });
  const key = (e: Ev, over: Over = {}): GlobalAction =>
    globalItemAction({
      item: { kind: 'key' },
      sel: HIDDEN,
      commands: commandChain(layersFor('macos'), e, 'macos'),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: readHere,
      ...over,
    });

  describe('selectionOutside and inputOutside', () => {
    it("are today's without holes", () => {
      expect(selectionOutside(HIDDEN, lines)).toBe(false);
      expect(inputOutside(HIDDEN, lines)).toBe(false);
    });

    it('count a hidden caret as outside the window', () => {
      const here = caret(1510, 5);
      expect(selectionOutside(here, readElsewhere)).toBe(true);
      expect(inputOutside(here, readElsewhere)).toBe(true);
      // It is never core-op, so it stays outside after a read for it too.
      expect(selectionOutside(here, { ...lines, holes: holesFor(here) })).toBe(
        true,
      );
    });

    it('send a hidden end no read was made for to a focused read', () => {
      expect(selectionOutside(HIDDEN, readElsewhere)).toBe(true);
      expect(inputOutside(HIDDEN, readElsewhere)).toBe(true);
    });

    it('act through the replay, as a core operation, for a hidden end the window was read for', () => {
      expect(selectionOutside(HIDDEN, readHere)).toBe(false);
      expect(inputOutside(HIDDEN, readHere)).toBe(true);
    });

    it('leave a selection with no hidden end inside the window', () => {
      expect(inputOutside(sel(1500, 0, 1510, 4), readHere)).toBe(false);
    });
  });

  describe('globalItemAction for a core-op selection made by a hidden end', () => {
    it('deletes first for typed text and replaces the selection with pasted text', () => {
      expect(item({ kind: 'text', userEvent: 'input.type' })).toEqual({
        type: 'deleteFirst',
      });
      expect(item({ kind: 'text', userEvent: 'input.paste' })).toEqual(
        op('replace'),
      );
    });

    it('deletes the selection for a delete key, indents for Tab and breaks the line for Enter', () => {
      expect(key(keyEv('Delete'))).toEqual(op('delete'));
      expect(key(keyEv('Backspace'))).toEqual(op('delete'));
      expect(key(keyEv('Tab'))).toEqual(op('indent'));
      expect(key(keyEv('Enter'))).toEqual(op('enter'));
    });

    it('collapses the selection for an arrow key', () => {
      expect(key(keyEv('ArrowRight'))).toEqual(
        select({ type: 'collapse', forward: true }),
      );
    });

    it('runs on the window as it is for a hidden end no read was made for', () => {
      expect(
        item({ kind: 'text', userEvent: 'input.type' }, { win: readElsewhere }),
      ).toEqual({ type: 'normal' });
      expect(key(keyEv('Delete'), { win: readElsewhere })).toEqual({
        type: 'normal',
      });
    });

    it("is today's answer without holes", () => {
      expect(
        item({ kind: 'text', userEvent: 'input.type' }, { win: lines }),
      ).toEqual({ type: 'normal' });
    });
  });

  describe('a copy or cut whose text in the window is not the text in the file', () => {
    const supply = { kind: 'copy' } as const;
    const supplyCut = { kind: 'cut' } as const;
    const range = sel(1500, 0, 1500, 4);

    it('goes through a clip, refusing the supply, once the selection has hidden text', () => {
      const win = { ...lines, holes: holesFor(range) };
      expect(item(supply, { sel: range, win })).toEqual({
        type: 'clipCopy',
        copy: { anchor: range.anchor, head: range.head },
        linewise: false,
        refuseSupply: true,
      });
      expect(item(supplyCut, { sel: range, win }).type).toBe('op');
    });

    it('copies the whole line of a caret on a line with a hole, as a linewise clip', () => {
      const here = caret(1500, 2);
      const r = item(supply, {
        sel: here,
        win: { ...lines, holes: holesFor(null) },
      });
      expect(r).toEqual({
        type: 'clipCopy',
        copy: {
          anchor: { line: 1500, col: 0 },
          head: { line: 1500, col: Number.MAX_SAFE_INTEGER },
        },
        linewise: true,
        refuseSupply: true,
      });
    });

    it('stays on the window for a selection with no hidden text', () => {
      const win = { ...lines, holes: holesFor(null, false) };
      expect(item(supply, { sel: range, win })).toEqual({ type: 'normal' });
      expect(item(supplyCut, { sel: range, win })).toEqual({ type: 'normal' });
    });

    it('goes through a clip for a core-op selection from a hidden end, whatever the item', () => {
      expect(item(supply).type).toBe('clipCopy');
    });
  });
});

describe('the drain and the shadow for a head key that reaches a part not loaded', () => {
  const lines = { startLine: 1000, lineCount: 2000 };
  const here = caret(1500, 3);
  const backspace: Command[] = commandChain(
    layersFor('macos'),
    keyEv('Backspace'),
    'macos',
  );
  const base = {
    sel: here,
    commands: backspace,
    panelOpen: false,
    own,
    headMapping: false,
    composing: false,
    totalLines: TOTAL,
    win: lines,
    item: { kind: 'key' } as RoutedItem,
  };
  const drain = {
    ...base,
    swapping: false,
    holds: 0,
  };
  const ready = (decision: ReachDecision): boolean =>
    replayReady(here, lines.startLine, lines.lineCount, undefined, decision);

  it('swaps to read the window around the caret for a reload', () => {
    expect(
      dequeueStep({ ...drain, ready: ready('reload'), decision: 'reload' })
        .step,
    ).toBe('swap');
    expect(
      shadowStep({ ...base, ready: ready('reload'), decision: 'reload' }).step,
    ).toBe('swap');
  });

  it('drops a refused key, in the drain and in the shadow', () => {
    expect(
      dequeueStep({ ...drain, ready: ready('refuse'), decision: 'refuse' })
        .step,
    ).toBe('drop');
    expect(
      shadowStep({ ...base, ready: ready('refuse'), decision: 'refuse' }).step,
    ).toBe('drop');
  });

  it('runs a key that does not reach', () => {
    expect(
      dequeueStep({ ...drain, ready: ready('run'), decision: 'run' }).step,
    ).toBe('run');
    expect(dequeueStep({ ...drain, ready: ready('run') }).step).toBe('run');
    expect(
      shadowStep({ ...base, ready: ready('run'), decision: 'run' }).step,
    ).toBe('run');
  });

  it('waits behind a swap or a hold, a refused key too', () => {
    expect(
      dequeueStep({
        ...drain,
        holds: 1,
        ready: ready('refuse'),
        decision: 'refuse',
      }).step,
    ).toBe('wait');
    expect(
      dequeueStep({
        ...drain,
        swapping: true,
        ready: ready('refuse'),
        decision: 'refuse',
      }).step,
    ).toBe('wait');
  });

  it('drops a refused key only when the step would have run it', () => {
    // Not ready: the window is swapped first.
    expect(
      dequeueStep({ ...drain, ready: false, decision: 'refuse' }).step,
    ).toBe('swap');
  });
});

describe('the selection keys the end-to-end run no longer sends', () => {
  const text = Array.from({ length: 12 }, (_, i) => `alpha beta ${i}`).join(
    '\n',
  );
  const base = EditorState.create({ doc: text });
  const offset = (p: LinePos): number => base.doc.line(p.line + 1).from + p.col;
  const lineOf = (offsetAt: number): LinePos => {
    const line = base.doc.lineAt(offsetAt);
    return { line: line.number - 1, col: offsetAt - line.from };
  };
  const docEnd = lineOf(text.length);
  const refuse = (): never => {
    throw new Error('the empty-range path ran');
  };
  // The members of a view that the commands read on a non-empty range.
  const run = (
    command: Command,
    from: LineSelection,
  ): { anchor: LinePos; head: LinePos } => {
    let state = EditorState.create({
      doc: text,
      selection: EditorSelection.create([
        EditorSelection.range(offset(from.anchor), offset(from.head)),
      ]),
    });
    command({
      state,
      dispatch: (tr: Transaction) => {
        state = tr.state;
      },
      textDirectionAt: () => Direction.LTR,
      scrollDOM: { clientHeight: 400, scrollHeight: 400 },
      dom: { ownerDocument: { defaultView: { innerHeight: 800 } } },
      defaultLineHeight: 20,
      moveVertically: refuse,
      moveByChar: refuse,
      moveByGroup: refuse,
    } as never);
    const main = state.selection.main;
    return { anchor: lineOf(main.anchor), head: lineOf(main.head) };
  };
  const RANGES: [string, LineSelection][] = [
    ['a forward range', sel(2, 3, 7, 5)],
    ['a backward range', sel(7, 5, 2, 3)],
  ];
  // The first layer with a binding for the key.
  const layerOf = (os: string, e: Ev): number =>
    layersFor(os).findIndex((layer) => commandChain([layer], e, os).length > 0);
  const PAGE_UP = ev('PageUp', 33);
  const PAGE_DOWN = ev('PageDown', 34);
  const ALT = { altKey: true };
  const ALT_SHIFT = { altKey: true, shiftKey: true };
  // Per key: platform, event, class, stock command, the kept key that must
  // resolve in the same layer, and that layer (0 offscreen, 2 normal).
  const ROWS: [string, string, Ev, SelectSpec, Command, Ev, number][] = [
    ...(['macos', 'windows', 'linux'] as const).flatMap(
      (os): [string, string, Ev, SelectSpec, Command, Ev, number][] => [
        [
          `${os} right`,
          os,
          keyEv('ArrowRight'),
          { type: 'collapse', forward: true },
          cursorCharRight,
          keyEv('ArrowLeft'),
          2,
        ],
        [
          `${os} down`,
          os,
          keyEv('ArrowDown'),
          { type: 'collapse', forward: true },
          cursorLineDown,
          keyEv('ArrowUp'),
          0,
        ],
        [
          `${os} pageup`,
          os,
          PAGE_UP,
          { type: 'collapse', forward: false },
          cursorPageUp,
          keyEv('ArrowLeft'),
          2,
        ],
        [
          `${os} pagedown`,
          os,
          PAGE_DOWN,
          { type: 'collapse', forward: true },
          cursorPageDown,
          keyEv('ArrowLeft'),
          2,
        ],
      ],
    ),
    [
      'macos wleft',
      'macos',
      keyEv('ArrowLeft', ALT),
      { type: 'collapse', forward: false },
      cursorGroupLeft,
      keyEv('ArrowLeft'),
      2,
    ],
    [
      'macos wright',
      'macos',
      keyEv('ArrowRight', ALT),
      { type: 'collapse', forward: true },
      cursorGroupRight,
      keyEv('ArrowLeft'),
      2,
    ],
    ...(['windows', 'linux'] as const).flatMap(
      (os): [string, string, Ev, SelectSpec, Command, Ev, number][] => [
        [
          `${os} sxright`,
          os,
          keyEv('ArrowRight', ALT),
          { type: 'docEdge', end: false },
          cursorSyntaxRight,
          keyEv('ArrowLeft', ALT),
          2,
        ],
        [
          `${os} ssxleft`,
          os,
          keyEv('ArrowLeft', ALT_SHIFT),
          { type: 'extendSyntax', forward: false },
          selectSyntaxLeft,
          keyEv('ArrowRight', ALT_SHIFT),
          2,
        ],
      ],
    ),
  ];

  it('resolves each key to its selection spec on a large selection', () => {
    for (const [name, os, e, spec] of ROWS) {
      expect(actionOf(os, e, { sel: LARGE }), name).toEqual(select(spec));
    }
  });

  it('gives what the stock command gives on a forward and a backward range', () => {
    for (const [name, , , spec, command] of ROWS) {
      for (const [what, from] of RANGES) {
        const want = globalSelectAction(spec, from, docEnd).sel;
        expect(run(command, from), `${name} on ${what}`).toEqual({
          anchor: want.anchor,
          head: want.head,
        });
      }
    }
  });

  it('resolves each key in the layer of the kept key next to it', () => {
    for (const [name, os, e, , , kept, layer] of ROWS) {
      expect(layerOf(os, e), name).toBe(layer);
      expect(layerOf(os, kept), `${name} kept`).toBe(layer);
    }
  });
});

describe('the bracket keys', () => {
  // Go to Bracket has a default key, Select to Bracket is bound here.
  const BOUND: [string, string, string][] = [
    ...DEFAULTS,
    ['editor.select-to-bracket', 'Shift+Cmd+E', 'Ctrl+Shift+E'],
  ];
  function bracketLayers(os: string): KeyLayers {
    const mac = os === 'macos';
    const { offscreen, normal } = buildKeymap('windowed', os, (id) => {
      const row = BOUND.find(([rowId]) => rowId === id);
      return row === undefined ? null : mac ? row[1] : row[2];
    });
    return [offscreen, coreKeyBindings(own), normal];
  }
  const KEYS_OF: [string, string, Ev, boolean][] = [
    [
      'macos',
      'Go to Bracket',
      ev('|', 220, { metaKey: true, shiftKey: true }),
      false,
    ],
    [
      'macos',
      'Select to Bracket',
      ev('E', 69, { metaKey: true, shiftKey: true }),
      true,
    ],
    [
      'windows',
      'Go to Bracket',
      ev('|', 220, { ctrlKey: true, shiftKey: true }),
      false,
    ],
    [
      'windows',
      'Select to Bracket',
      ev('E', 69, { ctrlKey: true, shiftKey: true }),
      true,
    ],
  ];
  const chainOf = (os: string, e: Ev) => commandChain(bracketLayers(os), e, os);
  const routed = (os: string, e: Ev, sel: LineSelection, kind = 'key') =>
    globalItemAction({
      item: { kind: kind as RoutedItem['kind'] },
      sel,
      commands: chainOf(os, e),
      panelOpen: false,
      own,
      totalLines: TOTAL,
      win: WIN,
    });

  it('are the bracket class on macOS and Windows', () => {
    for (const [os, name, e, extend] of KEYS_OF) {
      expect(bracketOf(chainOf(os, e), false, own), `${os} ${name}`).toEqual({
        extend,
      });
    }
  });
  it('leave the other keys, the panel\u2019s Escape included, to their own class', () => {
    expect(
      bracketOf(chainOf('macos', keyEv('ArrowRight')), false, own),
    ).toBeUndefined();
    expect(
      bracketOf(chainOf('macos', keyEv('Escape')), false, own),
    ).toBeUndefined();
  });
  it('are judged by the selection alone, whatever its size', () => {
    for (const [os, name, e, extend] of KEYS_OF) {
      for (const sel of [LARGE, SMALL, caret(5, 0), caret(5000, 3)]) {
        expect(routed(os, e, sel), `${os} ${name}`).toEqual({
          type: 'bracket',
          extend,
        });
      }
    }
  });
  it('are not judged again once their effect is done, nor for text', () => {
    const [, , e] = KEYS_OF[0] ?? [];
    expect(e).toBeDefined();
    const item: RoutedItem = { kind: 'key', handled: true };
    expect(
      globalItemAction({
        item,
        sel: LARGE,
        commands: chainOf('macos', e as Ev),
        panelOpen: false,
        own,
        totalLines: TOTAL,
        win: WIN,
      }),
    ).toEqual({ type: 'normal' });
    expect(routed('macos', e as Ev, LARGE, 'text')).toEqual({
      type: 'deleteFirst',
    });
  });
  it('are no longer a selection command of the table', () => {
    for (const [os, , e] of KEYS_OF) {
      for (const command of chainOf(os, e)) {
        expect(classifyCommand(command, own)?.type).not.toBe('select');
      }
    }
  });
  it('keep Add Cursor Above and Below in their class', () => {
    expect(
      routed('macos', keyEv('ArrowUp', { altKey: true, metaKey: true }), LARGE),
    ).toEqual({ type: 'select', select: { type: 'restore' } });
  });

  describe('as a step of the drain', () => {
    const [os, , e] = KEYS_OF[0] ?? [];
    const base = {
      item: { kind: 'key' } as RoutedItem,
      sel: LARGE,
      commands: chainOf(os ?? 'macos', e as Ev),
      panelOpen: false,
      own,
      swapping: false,
      holds: 0,
      composing: false,
      headMapping: false,
      ready: false,
      totalLines: TOTAL,
      win: WIN,
    };
    const action = { type: 'bracket', extend: false };
    it('is a bracket step, wherever the window is', () => {
      for (const ready of [true, false]) {
        expect(dequeueStep({ ...base, ready })).toEqual({
          step: 'bracket',
          action,
        });
      }
      expect(dequeueStep({ ...base, sel: SMALL }).step).toBe('bracket');
    });
    it('waits for a swap, a hold or a composition no capture covers', () => {
      expect(dequeueStep({ ...base, swapping: true }).step).toBe('wait');
      expect(dequeueStep({ ...base, holds: 1 }).step).toBe('wait');
      expect(dequeueStep({ ...base, composing: true }).step).toBe('wait');
    });
    it('swaps first when an earlier step left the selection unshown', () => {
      expect(dequeueStep({ ...base, revealOwed: true }).step).toBe('swap');
      expect(dequeueStep({ ...base, revealOwed: false }).step).toBe('bracket');
      expect(
        dequeueStep({ ...base, revealOwed: true, swapping: true }).step,
      ).toBe('wait');
    });
    it('is the same step in the shadow, which has no swap or hold', () => {
      const { swapping, holds, composing, ...shadowBase } = base;
      expect(swapping || holds > 0 || composing).toBe(false);
      expect(shadowStep(shadowBase)).toEqual({ step: 'bracket', action });
    });
  });

  describe('once the core has answered', () => {
    const answer = (
      partner: boolean,
      held: boolean,
      capturing = false,
      slotAtHead = false,
    ) => afterBracketAnswer({ partner, held, capturing, slotAtHead });
    it('shows a partner the view has, and reads the window for one it has not', () => {
      expect(answer(true, true)).toBe('here');
      expect(answer(true, false)).toBe('reveal');
    });
    it('does nothing when there is no partner', () => {
      expect(answer(false, false)).toBe('nothing');
      expect(answer(false, true)).toBe('nothing');
    });
    it('does not write the view while a composition is captured', () => {
      expect(answer(true, true, true)).toBe('captureSwap');
      expect(answer(true, false, true, true)).toBe('captureSwap');
    });
    it('hands what stands before the composition\u2019s slot to the swap, and waits for the commit when nothing does', () => {
      expect(answer(false, false, true, false)).toBe('captureSwap');
      expect(answer(false, false, true, true)).toBe('nothing');
    });
  });
});

describe('docEdgeOutside with the window ending the file or not', () => {
  const END_SPEC: SelectSpec = { type: 'docEdge', end: true };
  const EXTEND_END: SelectSpec = { type: 'extendDoc', end: true };
  const START: SelectSpec = { type: 'docEdge', end: false };
  // A window of lines 0 to 1999 of a file of 2001 lines, which holds the
  // empty stand-in line as its 2001st line.
  const reaching = { startLine: 0, lineCount: 2001 };
  it('is outside for a window whose stand-in line reaches the file\u2019s line count', () => {
    for (const spec of [END_SPEC, EXTEND_END]) {
      expect(docEdgeOutside(spec, reaching, 2001)).toBe(false);
      expect(
        docEdgeOutside(spec, { ...reaching, endsFile: false }, 2001),
        spec.type,
      ).toBe(true);
    }
  });
  it('is not outside for a window that ends the file', () => {
    for (const spec of [END_SPEC, EXTEND_END]) {
      expect(
        docEdgeOutside(spec, { ...reaching, endsFile: true }, 2001),
        spec.type,
      ).toBe(false);
      expect(
        docEdgeOutside(
          spec,
          { startLine: 0, lineCount: 100, endsFile: true },
          2001,
        ),
        spec.type,
      ).toBe(false);
    }
  });
  it('leaves the start of the file to the line count, as before', () => {
    expect(docEdgeOutside(START, { ...reaching, endsFile: false }, 2001)).toBe(
      false,
    );
    expect(
      docEdgeOutside(
        START,
        { startLine: 50, lineCount: 100, endsFile: true },
        2001,
      ),
    ).toBe(true);
  });
  it('is outside again for a caret on the stand-in line at a column after 0', () => {
    const win = { ...reaching, endsFile: false };
    expect(selectionOutside(caret(2000, 3), win)).toBe(true);
    expect(selectionOutside(caret(2000, 0), win)).toBe(false);
    expect(selectionOutside(caret(2000, 3), { ...win, endsFile: true })).toBe(
      false,
    );
    expect(selectionOutside(caret(2000, 3), reaching)).toBe(false);
  });
});

describe('undoJump with the selection a step put back', () => {
  const tracked: [LinePos, LinePos] = [
    { line: 50, col: 1 },
    { line: 60, col: 2 },
  ];
  const restored: LineSelection = {
    anchor: { line: 7, col: 1 },
    head: { line: 9, col: 4 },
  };
  it('reveals it, not the tracked one, for a selection tracked for a core operation', () => {
    expect(undoJump(tracked, 'core-op', restored)).toEqual({
      sel: restored,
      mode: 'reveal',
    });
  });
  it('keeps it for a selection tracked only for a hidden end, and reveals it', () => {
    expect(undoJump(tracked, 'hidden', restored)).toEqual({
      sel: restored,
      mode: 'reveal',
    });
    expect(undoJump(undefined, null, restored)).toEqual({
      sel: restored,
      mode: 'reveal',
    });
  });
  it('is the selection after the undo in every branch', () => {
    for (const branch of ['mirror', 'reload_only', 'goto'] as const) {
      expect(undoSelection({ tracked, branch, restored }).sel, branch).toBe(
        restored,
      );
    }
    expect(undoSelection({ tracked, branch: 'mirror' }).sel).toEqual({
      anchor: tracked[0],
      head: tracked[1],
    });
  });
});

describe('groupPlan', () => {
  const prev = { time: 1000, kind: 'input', composing: false };
  const current = {
    time: 1100,
    kind: 'input',
    composing: false,
    compositionStart: false,
  };
  const plan = (
    over: Partial<typeof current>,
    joinNextApply = false,
    forceNewGroup = false,
  ) =>
    groupPlan({
      joinNextApply,
      forceNewGroup,
      prev,
      current: { ...current, ...over },
    });
  it('composes the edits of a composition after its first, and no other', () => {
    expect(plan({ composing: true, compositionStart: true })).toEqual({
      newGroup: true,
      compose: false,
      fuse: false,
    });
    expect(plan({ composing: true })).toEqual({
      newGroup: false,
      compose: true,
      fuse: false,
    });
    expect(plan({})).toEqual({ newGroup: false, compose: false, fuse: false });
  });
  it('fuses the text typed after a global delete with the delete', () => {
    expect(plan({}, true)).toEqual({
      newGroup: false,
      compose: false,
      fuse: true,
    });
    expect(plan({ kind: 'delete' }, true).fuse).toBe(true);
    expect(plan({ kind: 'delete' }, false).fuse).toBe(false);
  });
  it('opens a step for a Replace, whatever the time', () => {
    expect(plan({}, false, true).newGroup).toBe(true);
  });
});

describe('the core call that removes what a cut took', () => {
  const route = (from: LineSelection, totalLines: number): GlobalAction =>
    globalItemAction({
      item: { kind: 'cut', clip: true },
      sel: from,
      commands: [],
      panelOpen: false,
      own,
      totalLines,
      win: WIN,
    });
  it('carries the selection the cut acted on, not the line it removes', () => {
    const at = caret(3, 5);
    const action = route(at, 10);
    if (action.type !== 'op' || action.op !== 'clipCut') {
      throw new Error('not a clip cut');
    }
    const { remove } = action.cut;
    if (remove.head === 'end') {
      throw new Error('not the last line');
    }
    expect(
      cutRemoveArgs({
        sessionId: 7,
        remove,
        head: remove.head,
        sel: at,
        sep: '\r\n',
      }),
    ).toEqual({
      sessionId: 7,
      anchor: { line: 3, col: 0 },
      head: { line: 4, col: 0 },
      text: '',
      insertSep: '\r\n',
      newGroup: true,
      selBefore: at,
    });
  });
  it('carries a range as it is', () => {
    const from = sel(2, 1, 6, 3);
    const action = route(from, 10);
    if (action.type !== 'op' || action.op !== 'clipCut') {
      throw new Error('not a clip cut');
    }
    const { remove } = action.cut;
    if (remove.head === 'end') {
      throw new Error('not the last line');
    }
    const args = cutRemoveArgs({
      sessionId: 1,
      remove,
      head: remove.head,
      sel: from,
      sep: '\n',
    });
    expect([args.anchor, args.head, args.selBefore]).toEqual([
      from.anchor,
      from.head,
      from,
    ]);
  });
});

describe('the selection a step records after its change', () => {
  const A = caret(1, 1);
  const B = caret(2, 2);
  const C = caret(3, 3);
  // Every writer of the selection the editor holds, by class. The shadow's are
  // the ones of `sh.sel`: the line of its assignment is named.
  const classes: [SelWriteTag, ReturnType<typeof writeClass>, object?][] = [
    ['listener', 'user'],
    ['listener', 'part', { docChanged: true }],
    ['listenerHeld', 'part'],
    ['endSwapFold', 'user'],
    ['swapFold', 'user'],
    ['swapFold', 'history', { docChanged: true }],
    ['undoJump', 'history'],
    ['undoReload', 'history'],
    ['undoMirror', 'history'],
    ['bracket', 'user'],
    ['runSelectA', 'user'],
    ['runSelectB', 'user'],
    ['restoreMain', 'twoWrites'],
    ['globalResult', 'part'],
    ['keySelect', 'user'],
    ['keySelect', 'start', { replay: true }],
    ['drainClamp', 'window'],
    ['shadow', 'window'],
    ['gotoLoad', 'user'],
    ['selectionAfterSwap', 'window'],
    ['clickCaret', 'user'],
    ['runSelectAll', 'user'],
    ['findHit', 'user'],
    ['findHit', 'part', { replacing: true }],
    ['replaceAll', 'part'],
    ['gotoPanelA', 'user'],
    ['gotoPanelB', 'user'],
    ['mount', 'window'],
    // sh.sel: the selection-only update (3548), and its document change
    ['shadowUpdate', 'user'],
    ['shadowUpdate', 'part', { docChanged: true }],
    ['shadowUpdate', 'history', { docChanged: true, remote: true }],
    // placeShadow after an undo's jump (3631), and on every read (3641)
    ['shadowGoto', 'history'],
    ['shadowSwap', 'window'],
    // shadowUndo: reload (3824), jump (3839), refused mirror (3852), mirror (3888)
    ['shadowUndoReload', 'history'],
    ['shadowUndoJump', 'history'],
    ['shadowUndoMirror', 'history'],
    // shadowSelect (3935, 3937), shadowBracket (3989)
    ['shadowSelect', 'user'],
    ['shadowBracket', 'user'],
    // the shadow's key select (4111) and its replay restore (4149)
    ['shadowKeySelect', 'user'],
    ['shadowKeySelect', 'start', { replay: true }],
    ['shadowRestore', 'twoWrites'],
  ];
  it('classes every writer', () => {
    for (const [tag, want, ctx] of classes) {
      expect(writeClass(tag, ctx), `${tag} ${JSON.stringify(ctx)}`).toBe(want);
    }
    expect(new Set(classes.map(([tag]) => tag)).size).toBe(34);
  });
  it('notes the selection before the first move after a journaled call, once', () => {
    let state = noteArm();
    let step = noteWrite(state, 'user', A, B);
    expect(step.note).toBe(A);
    state = step.state;
    expect(state).toEqual(NOTE_IDLE);
    step = noteWrite(state, 'user', B, C);
    expect(step.note).toBeNull();
  });
  it('notes nothing before a call, for a move that leaves the selection, or for a write that is no move of the user', () => {
    expect(noteWrite(NOTE_IDLE, 'user', A, B).note).toBeNull();
    expect(noteWrite(noteArm(), 'user', A, A).note).toBeNull();
    for (const cls of ['part', 'history', 'window', 'twoWrites'] as const) {
      const step = noteWrite(noteArm(), cls, A, B);
      expect(step.note, cls).toBeNull();
      expect(step.state, cls).toEqual(noteArm());
    }
  });
  it('compares a change in two writes once, at its end', () => {
    let state = noteArm();
    // The key sets the selection, the replay on the window moves it again, and
    // the restore puts the first back.
    let step = noteWrite(state, 'start', A, B);
    expect(step).toEqual({ state: { armed: true, held: A }, note: null });
    state = step.state;
    step = noteWrite(state, 'user', B, C);
    expect(step.note).toBeNull();
    step = noteWrite(step.state, 'twoWrites', C, B);
    expect(step.note).toBeNull();
    step = noteEnd(step.state, C);
    expect(step.note).toBe(A);
    expect(step.state).toEqual(NOTE_IDLE);
  });
  it('notes nothing for a change in two writes that leaves the selection', () => {
    let step = noteWrite(noteArm(), 'start', A, B);
    step = noteEnd(step.state, A);
    expect(step.note).toBeNull();
    expect(step.state).toEqual({ armed: true, held: null });
    expect(noteEnd(noteArm(), B)).toEqual({ state: noteArm(), note: null });
  });
  it('does not hold a change of the user before a call is armed', () => {
    const step = noteWrite(NOTE_IDLE, 'start', A, B);
    expect(step.state).toEqual(NOTE_IDLE);
    expect(noteWrite(step.state, 'user', B, C).note).toBeNull();
  });
  it('is armed again by the next call, which drops a change left open', () => {
    const open = noteWrite(noteArm(), 'start', A, B).state;
    expect(open.held).toEqual(A);
    expect(noteArm().held).toBeNull();
  });
});
