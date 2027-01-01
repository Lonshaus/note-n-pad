// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
/// <reference types="node" />
import { describe, expect, it } from 'vitest';
import { readFileSync, writeFileSync } from 'node:fs';
import {
  EditorSelection,
  EditorState,
  Text,
  Transaction,
} from '@codemirror/state';
import {
  cursorMatchingBracket,
  selectMatchingBracket,
} from '@codemirror/commands';
import { matchBrackets } from '@codemirror/language';
import { holeExtensions, holeSetOf, livePos, type ReadHole } from './holes';
import {
  bracketScrollRange,
  bracketSel,
  bracketTransaction,
  gateBracket,
  heldSelection,
  liveRecord,
  partnerCheckAction,
  partnerShown,
  readyWithPartner,
  recordsAfterSet,
  recordsCarriedTo,
  retryTarget,
  viewPos,
  windowBracket,
  type BracketFocus,
  type PartnerOwed,
} from './bracketScan';
import {
  replayReady,
  windowStartFor,
  type LinePos,
  type LineSelection,
} from '../util/windowSelection';
import { MARGIN_LINES, WINDOW_LINES, nextWindow } from '../util/windowedEdit';

interface At {
  line: number;
  col: number;
}
// A small deterministic generator, so a failure repeats.
function random(seed: number): () => number {
  let state = seed >>> 0;
  return () => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return state / 2 ** 32;
  };
}
function where(doc: Text, offset: number): LinePos {
  const line = doc.lineAt(offset);
  return { line: line.number - 1, col: offset - line.from };
}
function offsetOf(doc: Text, p: LinePos): number {
  return doc.line(p.line + 1).from + p.col;
}
interface CommandResult {
  moved: boolean;
  selection: EditorSelection;
  scroll: boolean;
  event: string | undefined;
}
// CodeMirror's command on `state`, as the editor would dispatch it.
function run(
  command: (target: {
    state: EditorState;
    dispatch: (tr: Transaction) => void;
  }) => boolean,
  state: EditorState,
): CommandResult {
  let result: CommandResult = {
    moved: false,
    selection: state.selection,
    scroll: false,
    event: undefined,
  };
  command({
    state,
    dispatch: (tr) => {
      result = {
        moved: true,
        selection: tr.selection ?? state.selection,
        scroll: tr.scrollIntoView,
        event: tr.annotation(Transaction.userEvent),
      };
    },
  });
  return result;
}
// The start of the partner bracket CodeMirror's command goes to from `head`:
// its four tries in order, as `toMatchingBracket` runs them. Null for no move.
function partnerStart(state: EditorState, head: number): number | null {
  const match =
    matchBrackets(state, head, -1) ||
    matchBrackets(state, head, 1) ||
    (head > 0 && matchBrackets(state, head - 1, 1)) ||
    (head < state.doc.length && matchBrackets(state, head + 1, -1));
  return match && match.end ? match.end.from : null;
}
const PIECES = [
  '(',
  ')',
  '[',
  ']',
  '{',
  '}',
  'a',
  'b',
  ' ',
  '\n',
  '\r\n',
  '\r',
  '\u{1F600}',
  '(',
  ')',
];
function randomText(next: () => number, length: number): string {
  let out = '';
  for (let i = 0; i < length; i += 1) {
    out += PIECES[Math.floor(next() * PIECES.length)] ?? '';
  }
  return out;
}
// The positions of `doc` a head can be at: not inside a surrogate pair.
function headsOf(doc: Text): number[] {
  const out: number[] = [];
  const text = doc.toString();
  for (let i = 0; i <= doc.length; i += 1) {
    const low = text.charCodeAt(i);
    if (i > 0 && i < doc.length && low >= 0xdc00 && low < 0xe000) {
      continue;
    }
    out.push(i);
  }
  return out;
}

describe('the gate on a whole file', () => {
  it('gives the selection the real commands give, for every head and anchor', () => {
    const next = random(7);
    let found = 0;
    let none = 0;
    for (let n = 0; n < 160; n += 1) {
      const state = EditorState.create({ doc: randomText(next, 3 + (n % 24)) });
      const doc = state.doc;
      const heads = headsOf(doc);
      for (const head of heads) {
        const anchors = [head, 0, doc.length].filter(
          (a) => a === head || heads.includes(a),
        );
        for (const anchor of anchors) {
          for (const undirectional of [false, true]) {
            if (undirectional && anchor === head) {
              continue;
            }
            const at = undirectional
              ? EditorSelection.create([
                  EditorSelection.undirectionalRange(
                    Math.min(anchor, head),
                    Math.max(anchor, head),
                  ),
                ])
              : EditorSelection.single(anchor, head);
            const placed = state.update({ selection: at }).state;
            const range = placed.selection.main;
            const sel: LineSelection = {
              anchor: where(doc, range.anchor),
              head: where(doc, range.head),
              ...(undirectional ? { undirectional: true } : {}),
            };
            const gate = gateBracket(placed, 0, sel, true, true);
            expect(gate.type).not.toBe('core');
            for (const extend of [false, true]) {
              const real = run(
                extend ? selectMatchingBracket : cursorMatchingBracket,
                placed,
              );
              if (gate.type !== 'found') {
                expect(real.moved, `${JSON.stringify(doc.toString())}`).toBe(
                  false,
                );
                none += 1;
                continue;
              }
              found += 1;
              expect(real.moved).toBe(true);
              expect(
                offsetOf(doc, gate.at),
                `at: ${JSON.stringify(doc.toString())} ${head}`,
              ).toBe(partnerStart(placed, range.head));
              const want = real.selection.main;
              const got = bracketSel(sel, extend, gate.head);
              expect(
                [offsetOf(doc, got.anchor), offsetOf(doc, got.head)],
                `${JSON.stringify(doc.toString())} ${anchor} ${head} ${extend}`,
              ).toEqual([want.anchor, want.head]);
              expect(got.undirectional).toBeUndefined();
              // The transaction the editor dispatches is the command's.
              const tr = placed.update(
                bracketTransaction(
                  offsetOf(doc, got.anchor),
                  offsetOf(doc, got.head),
                ),
              );
              expect(tr.selection?.eq(real.selection, true)).toBe(true);
              expect(tr.scrollIntoView).toBe(real.scroll);
              expect(tr.annotation(Transaction.userEvent)).toBe(real.event);
            }
          }
        }
      }
    }
    expect(found).toBeGreaterThan(500);
    expect(none).toBeGreaterThan(500);
  });

  it('reads an undirectional selection as CodeMirror holds it', () => {
    const sel: LineSelection = {
      anchor: { line: 3, col: 4 },
      head: { line: 1, col: 2 },
      undirectional: true,
    };
    expect(heldSelection(sel)).toEqual({
      anchor: { line: 1, col: 2 },
      head: { line: 3, col: 4 },
      undirectional: true,
    });
    const plain: LineSelection = { anchor: sel.anchor, head: sel.head };
    expect(heldSelection(plain)).toBe(plain);
  });

  it('leaves a caret between a pair where it is, and the selection as stored when there is no partner', () => {
    const state = EditorState.create({ doc: '()' });
    const gate = gateBracket(
      state,
      0,
      { anchor: { line: 0, col: 1 }, head: { line: 0, col: 1 } },
      true,
      true,
    );
    // The head stays; the partner is the `)` after it.
    expect(gate).toEqual({
      type: 'found',
      head: { line: 0, col: 1 },
      at: { line: 0, col: 1 },
    });
    const stored: LineSelection = {
      anchor: { line: 0, col: 0 },
      head: { line: 0, col: 1 },
      undirectional: true,
    };
    expect(
      gateBracket(EditorState.create({ doc: 'ab' }), 0, stored, true, true),
    ).toEqual({ type: 'none' });
  });
});
// A window of lines `[from, to)` of `lines` joined as the core reads them: each
// line with its break, so the document ends with an empty stand-in line unless
// the window ends the file. `holes` replace a span of a line by the placeholder.
interface Cut {
  state: EditorState;
  startLine: number;
  startsFile: boolean;
  endsFile: boolean;
}
function cut(
  lines: string[],
  from: number,
  to: number,
  holes: { line: number; at: number; units: number }[],
): Cut {
  const rows = lines.slice(from, to).map((text, i) => {
    const mine = holes
      .filter((h) => h.line === from + i)
      .sort((a, b) => b.at - a.at);
    let out = text;
    for (const h of mine) {
      out = `${out.slice(0, h.at)}￼${out.slice(h.at + h.units)}`;
    }
    return out;
  });
  const endsFile = to === lines.length;
  const doc = Text.of(endsFile ? rows : [...rows, '']);
  const read: ReadHole[] = [];
  holes.forEach((h) => {
    if (h.line >= from && h.line < to) {
      const before = holes
        .filter((o) => o.line === h.line && o.at < h.at)
        .reduce((sum, o) => sum + o.units - 1, 0);
      read.push({
        line: h.line - from,
        at: h.at - before,
        bytes: h.units,
        units: h.units,
        budget: false,
        in_view: false,
      });
    }
  });
  const state = EditorState.create({
    doc,
    extensions: [
      holeExtensions(
        holeSetOf(doc, read, (b) => `${b} B`),
        null,
        {
          onMarker: () => {},
        },
      ),
    ],
  });
  return { state, startLine: from, startsFile: from === 0, endsFile };
}
// Brackets at about one place in 250, otherwise filler.
function wideLine(next: () => number, length: number): string {
  let out = '';
  for (let i = 0; i < length; i += 1) {
    const r = next();
    if (r < 0.002) {
      out += '([{'.charAt(Math.floor(next() * 3));
    } else if (r < 0.004) {
      out += ')]}'.charAt(Math.floor(next() * 3));
    } else {
      out += 'x';
    }
  }
  return out;
}

describe('the gate on a window', () => {
  it('answers what the whole file answers wherever it is not the core that must', () => {
    const next = random(11);
    let core = 0;
    let decided = 0;
    for (let n = 0; n < 24; n += 1) {
      const lines = Array.from({ length: 9 }, (_, i) =>
        wideLine(next, i === 5 ? 40 : 2900 + Math.floor(next() * 200)),
      );
      const whole = EditorState.create({ doc: Text.of(lines) });
      const from = Math.floor(next() * 4);
      const to =
        n % 3 === 0
          ? lines.length
          : Math.min(lines.length, from + 3 + Math.floor(next() * 4));
      const holes: { line: number; at: number; units: number }[] = [];
      for (let h = 0; h < n % 3; h += 1) {
        const line = from + Math.floor(next() * (to - from));
        const text = lines[line] ?? '';
        const at = 100 + Math.floor(next() * 2000);
        const units = 20 + Math.floor(next() * 300);
        if (
          at + units < text.length &&
          !holes.some((o) => o.line === line && Math.abs(o.at - at) < 400)
        ) {
          holes.push({ line, at, units });
        }
      }
      const win = cut(lines, from, to, holes);
      const doc = win.state.doc;
      // Heads next to every bracket, and some anywhere.
      const heads = new Set<number>();
      const text = doc.toString();
      for (let i = 0; i < text.length; i += 1) {
        if ('()[]{}'.includes(text.charAt(i)) && next() < 0.15) {
          heads.add(i);
          heads.add(i + 1);
        }
      }
      for (let k = 0; k < 20; k += 1) {
        heads.add(Math.floor(next() * (doc.length + 1)));
      }
      heads.add(0);
      heads.add(doc.length);
      for (const head of heads) {
        const live = livePos(win.state, head);
        const global: LinePos = {
          line: win.startLine + live.line,
          col: live.col,
        };
        if (viewPos(win.state, win.startLine, win.endsFile, global) !== head) {
          continue;
        }
        const gate = gateBracket(
          win.state,
          win.startLine,
          { anchor: global, head: global },
          win.startsFile,
          win.endsFile,
        );
        if (gate.type === 'core') {
          core += 1;
          continue;
        }
        decided += 1;
        const placed = whole.update({
          selection: EditorSelection.cursor(offsetOf(whole.doc, global)),
        }).state;
        const real = run(cursorMatchingBracket, placed);
        if (gate.type === 'none') {
          expect(real.moved, `${n} ${JSON.stringify(global)}`).toBe(false);
        } else {
          expect(real.moved, `${n} ${JSON.stringify(global)}`).toBe(true);
          expect(
            offsetOf(whole.doc, gate.head),
            `${n} ${JSON.stringify(global)}`,
          ).toBe(real.selection.main.head);
          expect(
            offsetOf(whole.doc, gate.at),
            `at ${n} ${JSON.stringify(global)}`,
          ).toBe(partnerStart(placed, offsetOf(whole.doc, global)));
        }
      }
    }
    expect(core).toBeGreaterThan(0);
    expect(decided).toBeGreaterThan(100);
  });
  // A caret between `)(` on the fifth line of a window that does not start the
  // file: the first try runs backwards past 10000 units before the window's
  // start, so it gives null there as on the whole file, and the second try finds
  // the `)` below.
  it('decides the first try that runs out of distance at a window start that is no file start', () => {
    const lines = [
      'pre',
      ...Array.from({ length: 4 }, () => 'x'.repeat(3100)),
      'ab)(cd',
      'ef)gh',
    ];
    const head: LinePos = { line: 5, col: 3 };
    const win = cut(lines, 1, lines.length, []);
    const gate = gateBracket(
      win.state,
      win.startLine,
      { anchor: head, head },
      win.startsFile,
      win.endsFile,
    );
    const whole = EditorState.create({ doc: Text.of(lines) });
    const placed = whole.update({
      selection: EditorSelection.cursor(offsetOf(whole.doc, head)),
    }).state;
    const real = run(cursorMatchingBracket, placed);
    expect(gate.type).toBe('found');
    expect(real.moved).toBe(true);
    expect(gate.type === 'found' && offsetOf(whole.doc, gate.head)).toBe(
      real.selection.main.head,
    );
    // CodeMirror's own command on the window stops at the window's start.
    const alone = win.state.update({
      selection: EditorSelection.cursor(
        offsetOf(win.state.doc, { line: head.line - 1, col: head.col }),
      ),
    }).state;
    expect(run(cursorMatchingBracket, alone).moved).toBe(false);
  });

  it('gives the core a try that reaches the window start within the distance', () => {
    const lines = ['pre', 'x'.repeat(4000), 'ab)(cd', 'ef)gh'];
    const win = cut(lines, 1, lines.length, []);
    const head: LinePos = { line: 2, col: 3 };
    expect(
      gateBracket(
        win.state,
        win.startLine,
        { anchor: head, head },
        win.startsFile,
        win.endsFile,
      ),
    ).toEqual({ type: 'core' });
  });

  it('gives the core a scan that reaches the end of a window that does not end the file', () => {
    const lines = ['a(b', 'cd', 'ef'];
    const win = cut(lines, 0, 2, []);
    const head: LinePos = { line: 0, col: 1 };
    expect(
      gateBracket(
        win.state,
        0,
        { anchor: head, head },
        win.startsFile,
        win.endsFile,
      ),
    ).toEqual({ type: 'core' });
    const whole = cut(lines, 0, 3, []);
    expect(
      gateBracket(
        whole.state,
        0,
        { anchor: head, head },
        whole.startsFile,
        whole.endsFile,
      ),
    ).toEqual({ type: 'none' });
  });

  it('gives the core a head on the stand-in line, which holds the file’s next character', () => {
    const lines = ['ab', 'cd', ')ef'];
    const win = cut(lines, 0, 2, []);
    expect(
      gateBracket(
        win.state,
        0,
        { anchor: { line: 2, col: 0 }, head: { line: 2, col: 0 } },
        true,
        false,
      ),
    ).toEqual({ type: 'core' });
    expect(viewPos(win.state, 0, false, { line: 2, col: 0 })).toBe(6);
    expect(viewPos(win.state, 0, false, { line: 2, col: 1 })).toBeNull();
    expect(viewPos(win.state, 0, false, { line: 3, col: 0 })).toBeNull();
  });

  it('gives the core a try that starts on or scans a placeholder', () => {
    const lines = [`${'x'.repeat(50)}(${'y'.repeat(200)})`];
    const win = cut(lines, 0, 1, [{ line: 0, at: 60, units: 100 }]);
    const before: LinePos = { line: 0, col: 50 };
    // The partner lies behind the placeholder.
    expect(
      gateBracket(win.state, 0, { anchor: before, head: before }, true, true),
    ).toEqual({ type: 'core' });
    // A head right of the placeholder: the character before it is the one the
    // placeholder stands for.
    const next: LinePos = { line: 0, col: 160 };
    expect(viewPos(win.state, 0, true, next)).toBe(61);
    expect(
      gateBracket(win.state, 0, { anchor: next, head: next }, true, true),
    ).toEqual({ type: 'core' });
    // A partner before the placeholder is found without the core.
    const closed = cut([`x(y)${'z'.repeat(80)}`], 0, 1, [
      { line: 0, at: 10, units: 40 },
    ]);
    expect(windowBracket(closed.state, 1, true, true)).toEqual({
      type: 'found',
      pos: 4,
      at: 3,
    });
  });

  it('does not hold a head inside a part not loaded', () => {
    const win = cut(['a'.repeat(300)], 0, 1, [
      { line: 0, at: 100, units: 100 },
    ]);
    expect(viewPos(win.state, 0, true, { line: 0, col: 150 })).toBeNull();
    expect(viewPos(win.state, 0, true, { line: 0, col: 100 })).toBe(100);
    expect(viewPos(win.state, 0, true, { line: 0, col: 200 })).toBe(101);
  });

  it('does not show a partner that lies in the part not loaded at the end of its line', () => {
    // `(`, filler and a `)` that the placeholder at the line end stands for: the
    // new head is the line end, which the view has, but the `)` is not there.
    const line = `(${'x'.repeat(98)})`;
    const win = cut([line], 0, 1, [{ line: 0, at: 51, units: 49 }]);
    const head: LinePos = { line: 0, col: 100 };
    const at: LinePos = { line: 0, col: 99 };
    expect(viewPos(win.state, 0, true, head)).not.toBeNull();
    expect(partnerShown(win.state, 0, true, at)).toBe(false);
    // The held test of the move: the head and the partner both.
    const held =
      viewPos(win.state, 0, true, head) !== null &&
      partnerShown(win.state, 0, true, at);
    expect(held).toBe(false);
    // The window answers that only the core can tell, from before the `(`.
    expect(
      gateBracket(
        win.state,
        0,
        { anchor: { line: 0, col: 0 }, head: { line: 0, col: 0 } },
        true,
        true,
      ),
    ).toEqual({ type: 'core' });
  });

  it('shows a partner on loaded text, also with a placeholder elsewhere on its line', () => {
    const line = `(${'x'.repeat(98)})`;
    const win = cut([line], 0, 1, [{ line: 0, at: 10, units: 40 }]);
    expect(partnerShown(win.state, 0, true, { line: 0, col: 99 })).toBe(true);
    expect(partnerShown(win.state, 0, true, { line: 0, col: 0 })).toBe(true);
  });

  it('does not show a partner a placeholder starts at, or one inside a part not loaded', () => {
    const line = `(${'x'.repeat(98)})`;
    const win = cut([line], 0, 1, [{ line: 0, at: 99, units: 1 }]);
    const at: LinePos = { line: 0, col: 99 };
    // The view has the position the placeholder starts at.
    expect(viewPos(win.state, 0, true, at)).not.toBeNull();
    expect(partnerShown(win.state, 0, true, at)).toBe(false);
    const inside = cut([line], 0, 1, [{ line: 0, at: 40, units: 50 }]);
    expect(partnerShown(inside.state, 0, true, { line: 0, col: 60 })).toBe(
      false,
    );
  });

  it('does not show a partner on the stand-in line of a window that does not end the file', () => {
    const lines = ['ab', 'cd', ')ef'];
    const partial = cut(lines, 0, 2, []);
    const at: LinePos = { line: 2, col: 0 };
    // The view accepts column 0 of the stand-in line, which holds no `)`.
    expect(viewPos(partial.state, 0, false, at)).not.toBeNull();
    expect(partnerShown(partial.state, 0, false, at)).toBe(false);
    const whole = cut(lines, 0, 3, []);
    expect(partnerShown(whole.state, 0, true, at)).toBe(true);
    // A window that starts later counts lines from its own start.
    const later = cut(lines, 1, 2, []);
    expect(partnerShown(later.state, 1, false, { line: 1, col: 0 })).toBe(true);
    expect(partnerShown(later.state, 1, false, { line: 2, col: 0 })).toBe(
      false,
    );
    expect(partnerShown(later.state, 1, false, { line: 0, col: 0 })).toBe(
      false,
    );
  });

  it('scrolls to the partner character whichever end of it the head is at', () => {
    const state = EditorState.create({ doc: '(a)' });
    for (const head of [0, 3]) {
      const answer = windowBracket(state, head, true, true);
      expect(answer.type).toBe('found');
      if (answer.type !== 'found') {
        continue;
      }
      const range = bracketScrollRange(answer.at);
      expect([range.from, range.to]).toEqual([answer.at, answer.at + 1]);
      expect(answer.pos === answer.at || answer.pos === answer.at + 1).toBe(
        true,
      );
    }
    expect(bracketScrollRange(7).from).toBe(7);
    expect(bracketScrollRange(7).to).toBe(8);
  });
});
// --- What an install does about a partner still owed ---------------------------
const sel = (a: number, h: number): LineSelection => ({
  anchor: { line: a, col: 0 },
  head: { line: h, col: 0 },
});
const owedAt = (
  at: LinePos,
  s: LineSelection,
  editSeq: number,
  retried = false,
): PartnerOwed => ({ at, sel: s, editSeq, retried });
describe('partnerCheckAction', () => {
  const s = sel(3, 5);
  const base = {
    owed: owedAt({ line: 5, col: 9 }, s, 4),
    editSeq: 4,
    sel: s,
    goto: false,
    mode: 'reveal' as const,
    atLine: 5,
    readStart: 0,
    docLines: 11,
    endsFile: false,
    shownOnLine: true,
    readForSel: true,
  };
  it('clears for no debt, a moved edit count, another selection, a goto or a click or budget read', () => {
    expect(partnerCheckAction({ ...base, owed: null })).toBe('clear');
    expect(partnerCheckAction({ ...base, editSeq: 5 })).toBe('clear');
    expect(partnerCheckAction({ ...base, sel: sel(3, 6) })).toBe('clear');
    expect(partnerCheckAction({ ...base, goto: true, mode: 'goto' })).toBe(
      'clear',
    );
    expect(partnerCheckAction({ ...base, mode: 'preserve' })).toBe('clear');
    expect(partnerCheckAction({ ...base, mode: 'reload' })).toBe('clear');
    // Not even a read that shows the partner is marked.
    expect(partnerCheckAction({ ...base, mode: 'preserve' })).not.toBe('mark');
  });
  it('marks a reveal that shows the partner for the selection', () => {
    expect(partnerCheckAction(base)).toBe('mark');
  });
  it('reads once more when the partner is not shown, or the read was for another selection', () => {
    expect(partnerCheckAction({ ...base, shownOnLine: false })).toBe('retry');
    expect(partnerCheckAction({ ...base, readForSel: false })).toBe('retry');
    expect(
      partnerCheckAction({
        ...base,
        shownOnLine: false,
        readForSel: false,
      }),
    ).toBe('retry');
  });
  it('marks after the retry whatever the read was for, and clears when the partner is still not shown', () => {
    const again = { ...base.owed, retried: true };
    expect(partnerCheckAction({ ...base, owed: again })).toBe('mark');
    expect(
      partnerCheckAction({ ...base, owed: again, readForSel: false }),
    ).toBe('mark');
    expect(
      partnerCheckAction({ ...base, owed: again, shownOnLine: false }),
    ).toBe('clear');
  });
  it('does not count the stand-in line as read unless the read ends the file', () => {
    const last = { ...base, atLine: 10, docLines: 11 };
    expect(partnerCheckAction({ ...last, endsFile: false })).toBe('retry');
    expect(partnerCheckAction({ ...last, endsFile: true })).toBe('mark');
    expect(
      partnerCheckAction({
        ...last,
        endsFile: false,
        owed: { ...base.owed, retried: true },
      }),
    ).toBe('clear');
    // A line before the read, or past it.
    expect(partnerCheckAction({ ...base, readStart: 6 })).toBe('retry');
    expect(partnerCheckAction({ ...base, atLine: 11, endsFile: true })).toBe(
      'retry',
    );
  });
});
describe('retryTarget', () => {
  it('reads around a selection a window can hold so that it holds both ends', () => {
    const s = sel(100, 900);
    const total = 100000;
    const target = retryTarget(s, total, false);
    expect(target).toBe(windowStartFor(s, total) + MARGIN_LINES);
    const w = nextWindow(target, total, WINDOW_LINES, MARGIN_LINES);
    expect(w.startLine).toBeLessThanOrEqual(100);
    expect(w.endLine).toBeGreaterThan(900);
    // The head's line alone starts too late to hold the anchor.
    expect(nextWindow(900, total, WINDOW_LINES, MARGIN_LINES).startLine).toBe(
      400,
    );
  });
  it('reads around the head for a selection a window cannot show whole', () => {
    expect(retryTarget(sel(100, 900), 100000, true)).toBe(900);
  });
});
describe('the records of a bracket move', () => {
  const s = sel(2, 4);
  const owed = owedAt({ line: 4, col: 1 }, s, 7);
  const focus: BracketFocus = { at: { line: 4, col: 1 }, sel: s, editSeq: 7 };
  const records = { partnerOwed: owed, bracketFocus: focus };
  it('keeps both for the same selection whatever sets it, and drops both for another', () => {
    for (const tag of ['shadow', 'selectionAfterSwap', 'bracket']) {
      expect(recordsAfterSet(records, { ...s }, tag)).toEqual(records);
      expect(recordsAfterSet(records, sel(2, 5), tag)).toEqual({
        partnerOwed: null,
        bracketFocus: null,
      });
    }
    // An undirectional flag does not make another selection.
    expect(
      recordsAfterSet(records, { ...s, undirectional: true }, 'x'),
    ).toEqual(records);
  });
  it('drops only the record of another selection', () => {
    const other = { ...records, bracketFocus: { ...focus, sel: sel(2, 5) } };
    expect(recordsAfterSet(other, s, 'x')).toEqual({
      partnerOwed: owed,
      bracketFocus: null,
    });
  });
  it('treats a record of an older edit count as absent, and carries a current one over an operation that changed nothing', () => {
    expect(liveRecord(owed, 7)).toBe(owed);
    expect(liveRecord(owed, 8)).toBeNull();
    expect(liveRecord(null, 8)).toBeNull();
    const carried = recordsCarriedTo(records, 7, 8);
    expect(carried.partnerOwed?.editSeq).toBe(8);
    expect(carried.bracketFocus?.editSeq).toBe(8);
    // A record that was already stale stays so.
    const old = recordsCarriedTo(records, 6, 7);
    expect(old).toEqual(records);
  });
});
describe('readyWithPartner', () => {
  it('is not ready while a partner is owed, though the selection is in the window', () => {
    // The shape of a bracket move to the end of a long line: the head is at the
    // end of a loaded line, so the window holds the selection.
    const head: LinePos = { line: 0, col: 100 };
    const caret: LineSelection = { anchor: head, head };
    const ready = replayReady(caret, 0, 2, undefined, 'run', true);
    expect(ready).toBe(true);
    const owed = owedAt({ line: 0, col: 99 }, caret, 3);
    expect(readyWithPartner(ready, owed, 3)).toBe(false);
    expect(readyWithPartner(ready, null, 3)).toBe(true);
    // An edit since: the debt is void.
    expect(readyWithPartner(ready, owed, 4)).toBe(true);
    expect(readyWithPartner(false, null, 3)).toBe(false);
  });
});
// --- The fixture the core is held to ------------------------------------------
// One case: what CodeMirror's Go to Bracket does with the head at `head` in
// `input` (breaks as written). `result` is the new head, null for no move. The
// Rust tests read the same file and run the core on `input` with every break
// style.
interface Row {
  name: string;
  input: string;
  head: At;
  result: At | null;
}
type Case = Pick<Row, 'name' | 'input' | 'head'>;
const FIXTURE = new URL(
  '../util/__fixtures__/cm-bracket.json',
  import.meta.url,
);
const at = (line: number, col: number): At => ({ line, col });
const x = (n: number): string => 'x'.repeat(n);
// `(`, a break, `a` filler, a break and `)`: the `)` piece starts at distance
// `a + 3`. The mirror image goes backward from the `)`.
const forward = (a: number): string => `(\n${x(a)}\n)`;
const CASES: Case[] = [
  { name: 'forward: before an opening bracket', input: '(a)', head: at(0, 0) },
  { name: 'backward: after a closing bracket', input: '(a)', head: at(0, 3) },
  {
    name: 'forward: one after an opening bracket',
    input: '(a)',
    head: at(0, 1),
  },
  {
    name: 'backward: one before a closing bracket',
    input: '(a)',
    head: at(0, 2),
  },
  {
    name: 'a caret between () stays and is found',
    input: '()',
    head: at(0, 1),
  },
  {
    name: 'a caret between )( with no opening bracket before it stops the tries',
    input: ')(a)',
    head: at(0, 1),
  },
  { name: 'a caret between )( with no partner', input: ')(', head: at(0, 1) },
  { name: 'a caret on text, nothing near', input: 'abc', head: at(0, 1) },
  {
    name: 'two kinds, the partner of any kind counts',
    input: '([)]',
    head: at(0, 0),
  },
  { name: 'two kinds nested', input: '{[()]}', head: at(0, 0) },
  { name: 'two kinds nested, backward', input: '{[()]}', head: at(0, 6) },
  {
    name: 'unmatched: no partner stops the tries',
    input: '(abc',
    head: at(0, 0),
  },
  { name: 'unmatched closing', input: 'abc)', head: at(0, 4) },
  { name: 'nested depth forward', input: '((a)(b))', head: at(0, 0) },
  { name: 'nested depth backward', input: '((a)(b))', head: at(0, 8) },
  { name: 'across lines with LF', input: '(a\nb\nc)', head: at(0, 0) },
  { name: 'across lines with CRLF', input: '(a\r\nb\r\nc)', head: at(0, 0) },
  { name: 'across lines with a lone CR', input: '(a\rb\rc)', head: at(0, 0) },
  {
    name: 'backward across mixed breaks',
    input: '(a\r\nb\rc\nd)',
    head: at(3, 2),
  },
  {
    name: 'columns after a surrogate pair',
    input: '\u{1F600}\u{1F600}(a)',
    head: at(0, 4),
  },
  {
    name: 'a partner after a surrogate pair',
    input: '(\u{1F600})',
    head: at(0, 0),
  },
  { name: 'a partner after a CJK line', input: '(日本語\nあ)', head: at(0, 0) },
  {
    name: 'file start: the head at column 0 goes forward',
    input: '(a)',
    head: at(0, 0),
  },
  { name: 'file end: forward at the end', input: 'ab(', head: at(0, 3) },
  { name: 'an empty last line', input: '(a\n', head: at(0, 0) },
  { name: 'an empty last line, head on it', input: 'a)\n', head: at(1, 0) },
  {
    name: 'only empty lines after the bracket',
    input: '(\n\n\n',
    head: at(0, 0),
  },
  {
    name: 'only empty lines before the bracket',
    input: '\n\n)',
    head: at(2, 1),
  },
  { name: 'forward at distance 9999', input: forward(9996), head: at(0, 0) },
  { name: 'forward at distance 10000', input: forward(9997), head: at(0, 0) },
  { name: 'forward at distance 10001', input: forward(9998), head: at(0, 0) },
  { name: 'backward at distance 9999', input: forward(9996), head: at(2, 1) },
  { name: 'backward at distance 10000', input: forward(9997), head: at(2, 1) },
  { name: 'backward at distance 10001', input: forward(9998), head: at(2, 1) },
  {
    name: 'forward, the partner at the start of a piece at distance 10001 after a break piece',
    input: `(\n${x(9997)}\n\n)`,
    head: at(0, 0),
  },
  {
    name: 'a long piece: the partner lies past the limit inside it, forward',
    input: `(${x(20000)})`,
    head: at(0, 0),
  },
  {
    name: 'a long piece: the partner lies past the limit inside it, backward',
    input: `(${x(20000)})`,
    head: at(0, 20002),
  },
  {
    name: 'a long second piece is scanned whole',
    input: `(\n${x(12000)})`,
    head: at(0, 0),
  },
  {
    name: 'a long second piece is scanned whole, backward',
    input: `(${x(12000)}\n)`,
    head: at(1, 1),
  },
  {
    name: 'the first try runs out, the second finds the partner',
    input: `(\n${x(6000)}\n${x(6000)}\nab)(cd)`,
    head: at(3, 3),
  },
  {
    name: 'every try: after an opening bracket inside a pair',
    input: 'a(bc)d',
    head: at(0, 2),
  },
  {
    name: 'every try: before a closing bracket inside a pair',
    input: 'a(bc)d',
    head: at(0, 4),
  },
  {
    name: 'every try: after a closing bracket',
    input: 'a(bc)d',
    head: at(0, 5),
  },
  {
    name: 'every try: before an opening bracket',
    input: 'a(bc)d',
    head: at(0, 1),
  },
];

function runCase(c: Case): Row {
  const doc = Text.of(c.input.split(/\r\n?|\n/));
  const state = EditorState.create({
    doc,
    selection: EditorSelection.cursor(offsetOf(doc, c.head)),
  });
  const go = run(cursorMatchingBracket, state);
  const select = run(selectMatchingBracket, state);
  expect(select.moved, c.name).toBe(go.moved);
  expect(select.selection.main.head, c.name).toBe(go.selection.main.head);
  return {
    ...c,
    result: go.moved ? where(doc, go.selection.main.head) : null,
  };
}

describe('cm-bracket fixture', () => {
  it('has a row for every case, with names that are unique', () => {
    expect(new Set(CASES.map((c) => c.name)).size).toBe(CASES.length);
  });

  it('holds what CodeMirror does for every case', () => {
    const rows = CASES.map(runCase);
    if (process.env['UPDATE_FIXTURE'] === '1') {
      writeFileSync(FIXTURE, `${JSON.stringify(rows, null, 2)}\n`);
    }
    // Parsed values are compared, never the formatting.
    const stored: unknown = JSON.parse(readFileSync(FIXTURE, 'utf8'));
    expect(stored).toEqual(rows);
  });

  it('is the gate\u2019s answer on a whole file too, for every case', () => {
    for (const row of CASES.map(runCase)) {
      const doc = Text.of(row.input.split(/\r\n?|\n/));
      const gate = gateBracket(
        EditorState.create({ doc }),
        0,
        { anchor: row.head, head: row.head },
        true,
        true,
      );
      expect(gate.type === 'found' ? gate.head : null, row.name).toEqual(
        row.result,
      );
    }
  });

  it('finds and misses on both sides of the distance limit', () => {
    const results = new Map(
      CASES.map((c) => [c.name, runCase(c).result] as const),
    );
    for (const side of ['forward', 'backward']) {
      expect(results.get(`${side} at distance 9999`)).not.toBeNull();
      expect(results.get(`${side} at distance 10000`)).not.toBeNull();
      expect(results.get(`${side} at distance 10001`)).toBeNull();
    }
    expect(
      results.get(
        'forward, the partner at the start of a piece at distance 10001 after a break piece',
      ),
    ).toBeNull();
    expect(results.get('a caret between () stays and is found')).toEqual(
      at(0, 1),
    );
  });
});
